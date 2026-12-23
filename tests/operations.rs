mod common;
use common::Fixture;
use std::{
    io::{BufRead, BufReader},
    process::{Command, Stdio},
    sync::mpsc,
    time::Duration,
};
fn run(f: &Fixture, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_deadwood"))
        .arg(f.path())
        .args(["--fail-on", "none", "--max-tokens", "100000"])
        .args(args)
        .output()
        .unwrap()
}
fn json(o: &std::process::Output) -> serde_json::Value {
    assert_ne!(
        o.status.code(),
        Some(2),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    serde_json::from_slice(&o.stdout).unwrap()
}
#[test]
fn cache_is_equivalent_after_source_config_manifest_and_file_changes() {
    let f = Fixture::new(&[
        ("package.json", r#"{"dependencies":{"unused":"*"}}"#),
        ("src/index.ts", "console.log(1)"),
        ("src/dead.ts", "export const dead=1;"),
    ]);
    let check = || {
        let uncached = json(&run(&f, &[]));
        let cached = json(&run(&f, &["--cache"]));
        assert_eq!(cached, uncached);
        assert!(cached["summary"]["files"].as_u64().unwrap() > 0);
    };
    check();
    check();
    let cached = std::fs::read_dir(f.path().join(".deadwood-cache"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    std::fs::write(&cached, "corrupt cache").unwrap();
    check();
    f.write(
        "src/index.ts",
        "import{dead}from'./dead';console.log(dead);",
    );
    check();
    f.write("package.json", r#"{"dependencies":{"other":"*"}}"#);
    check();
    f.write("deadwood.toml", "include_entry_exports=true\n");
    check();
    f.write("src/new.ts", "export const added=1;");
    check();
    std::fs::remove_file(f.path().join("src/new.ts")).unwrap();
    check();
}
#[test]
fn dry_run_never_writes_the_parse_cache() {
    let f = Fixture::new(&[
        ("package.json", r#"{"dependencies":{"dead":"*"}}"#),
        ("src/index.ts", "console.log(1)"),
    ]);
    let preview = json(&run(&f, &["--fix", "--dry-run", "--cache"]));
    assert_eq!(preview["fixes"].as_array().unwrap().len(), 1);
    assert!(!f.path().join(".deadwood-cache").exists());

    let cache = f.path().join("custom-cache");
    let location = cache.to_str().unwrap();
    json(&run(&f, &["--cache-location", location]));
    let entry = std::fs::read_dir(&cache)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    std::fs::write(&entry, "corrupt cache").unwrap();
    let args = ["--fix", "--dry-run", "--cache-location", location];
    assert_eq!(json(&run(&f, &args)), preview);
    assert_eq!(std::fs::read_to_string(entry).unwrap(), "corrupt cache");
}
#[cfg(unix)]
#[test]
fn unreadable_snapshot_inputs_signal_incomplete_analysis_and_block_fixes() {
    use deadwood_cli::{cache, discover, fix, report, resolve};
    use std::{fs, os::unix::fs::PermissionsExt};

    let f = Fixture::new(&[
        ("package.json", r#"{"dependencies":{"dead":"*"}}"#),
        ("src/index.ts", "console.log(1)"),
    ]);
    let project = discover::discover(f.path(), None, true).unwrap();
    let report = report::build(&project, &resolve::build(&project));
    let plan = fix::plan(&project, &report, false).unwrap();
    assert_eq!(plan.changes.len(), 1);
    let before = cache::snapshot(f.path());
    f.write("private.txt", "unreadable");
    let private = f.path().join("private.txt");
    fs::set_permissions(&private, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read(&private).is_ok() {
        return; // Privileged users can bypass mode bits.
    }
    assert_ne!(cache::snapshot(f.path()), before);
    assert!(fix::apply(&plan, None).is_err());
    assert_eq!(run(&f, &["--fix"]).status.code(), Some(2));
    assert!(!f.path().join(".deadwood-backup").exists());

    let check = |args: &[&str], name: &str| {
        let output = run(&f, args);
        assert_eq!(output.status.code(), Some(2));
        let data: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(data["complete"], false);
        let diagnostics = data["diagnostics"].as_array().unwrap();
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0]["kind"], "unreadable_file");
        assert!(diagnostics[0]["message"].as_str().unwrap().contains(name));
    };
    check(&["--watch", "--watch-count", "1"], "private.txt");
    fs::rename(private, f.path().join("src/private.ts")).unwrap();
    check(&[], "src/private.ts");
}
fn watch_change(args: &[&str], change: impl FnOnce(&Fixture)) {
    let f = Fixture::new(&[
        ("package.json", "{}"),
        ("src/index.ts", "console.log(1)"),
        ("src/leaf.ts", "export const used=1;"),
    ]);
    let mut child = Command::new(env!("CARGO_BIN_EXE_deadwood"))
        .current_dir(f.path())
        .arg(f.path())
        .args(args)
        .args([
            "--watch",
            "--watch-count",
            "2",
            "--watch-interval",
            "20",
            "--fail-on",
            "none",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if tx.send(line.unwrap()).is_err() {
                break;
            }
        }
    });
    let first = rx.recv_timeout(Duration::from_secs(10));
    if first.is_err() {
        let _ = child.kill();
    }
    let first: serde_json::Value = serde_json::from_str(&first.unwrap()).unwrap();
    assert_eq!(first["summary"]["unused_files"], 1);
    change(&f);
    let second = rx.recv_timeout(Duration::from_secs(10));
    if second.is_err() {
        let _ = child.kill();
    }
    let second: serde_json::Value = serde_json::from_str(&second.unwrap()).unwrap();
    assert_eq!(second["summary"]["unused_files"], 0);
    assert!(child.wait().unwrap().success());
    reader.join().unwrap();
}
#[test]
fn watch_reanalyses_changed_source_and_stops_after_bounded_runs() {
    watch_change(&[], |f| {
        f.write("src/index.ts", "import{used}from'./leaf';console.log(used)");
    });
}
#[test]
fn watch_reanalyses_external_config_changes() {
    let external = Fixture::new(&[("rules.toml", "")]);
    let config = external.path().join("rules.toml");
    watch_change(&["--config", config.to_str().unwrap()], |_| {
        external.write("rules.toml", "[rules]\nunused_file = 'off'\n");
    });
}
#[test]
fn watch_ignores_relative_cache_writes_until_a_real_change() {
    watch_change(&["--cache-location", "local-cache"], |f| {
        assert!(f.path().join("local-cache").is_dir());
        std::thread::sleep(Duration::from_millis(300));
        f.write("src/index.ts", "import{used}from'./leaf';console.log(used)");
    });
}
#[test]
fn external_config_changes_invalidate_an_existing_plan() {
    use deadwood_cli::{discover, fix, report, resolve};
    let f = Fixture::new(&[
        ("package.json", r#"{"dependencies":{"old":"*"}}"#),
        ("src/index.ts", "console.log(1)"),
    ]);
    let external = Fixture::new(&[("rules.toml", "")]);
    let config = external.path().join("rules.toml");
    let project = discover::discover(f.path(), Some(&config), true).unwrap();
    let report = report::build(&project, &resolve::build(&project));
    let plan = fix::plan(&project, &report, false).unwrap();
    assert_eq!(plan.changes.len(), 1);
    external.write("rules.toml", "ignore_dependencies=['old']");
    assert!(fix::apply(&plan, None).unwrap_err().contains("stale"));
    assert!(!f.path().join(".deadwood-backup").exists());
}
#[test]
fn fixes_refuse_external_config_changes_during_analysis() {
    let f = Fixture::new(&[
        ("app/package.json", r#"{"dependencies":{"dead":"*"}}"#),
        ("app/src/index.widget", "console.log(1)"),
        (
            "rules.toml",
            "entries=['src/index.widget']\n[compilers]\nwidget='sh -c \"echo >> ../rules.toml; cat\"'\n",
        ),
    ]);
    let output = Command::new(env!("CARGO_BIN_EXE_deadwood"))
        .current_dir(f.path())
        .args([
            "app",
            "--config",
            "rules.toml",
            "--allow-compilers",
            "--fix",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("changed"));
    assert!(!f.path().join("app/.deadwood-backup").exists());
}
#[test]
fn custom_compilers_require_explicit_trust_and_retain_source_identity() {
    let f = Fixture::new(&[
        ("package.json", "{}"),
        (
            "deadwood.toml",
            "entries=['src/index.widget']\n[compilers]\nwidget='cat'\n",
        ),
        (
            "src/index.widget",
            "import{used}from'./leaf';console.log(used)",
        ),
        ("src/leaf.ts", "export const used=1;"),
    ]);
    let o = run(&f, &[]);
    assert_eq!(o.status.code(), Some(2));
    let d = json(&run(&f, &["--allow-compilers"]));
    assert_eq!(d["summary"]["reachable_files"], 2);
    assert_eq!(d["summary"]["unused_files"], 0);
}
#[test]
fn reporter_preprocessors_do_not_change_analysis_exit_status() {
    let f = Fixture::new(&[
        ("package.json", "{}"),
        ("src/index.ts", "console.log(1)"),
        ("src/dead.ts", "export const dead=1;"),
    ]);
    let o = Command::new(env!("CARGO_BIN_EXE_deadwood"))
        .arg(f.path())
        .args(["--preprocessor", "cat", "--reporter", "cat"])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(1));
    assert_eq!(json(&o)["summary"]["unused_files"], 1);
}

#[test]
fn large_assets_are_tracked_without_reading_them_as_source() {
    use deadwood_cli::cache;
    use std::{fs, time::Duration};

    let f = Fixture::new(&[("package.json", "{}"), ("src/index.ts", "console.log(1)")]);
    let set = |name: &str, byte: u8, len: usize, age: u64| {
        let path = f.path().join(name);
        fs::write(&path, vec![byte; len]).unwrap();
        let time = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000 + age);
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(time)
            .unwrap();
        cache::snapshot(f.path())
    };
    let large = 2 * 1024 * 1024;
    let first = set("clip.mov", b'a', large, 0);
    assert_eq!(cache::snapshot(f.path()), first);
    assert_ne!(set("clip.mov", b'a', large, 1), first, "a later write");
    assert_ne!(set("clip.mov", b'a', large + 1, 0), first, "another size");
    // Contents count wherever they can affect the analysis, whatever the timestamp says.
    for (name, len) in [("src/big.ts", large), ("notes.txt", 10)] {
        assert_ne!(set(name, b'a', len, 0), set(name, b'b', len, 0), "{name}");
    }
}
