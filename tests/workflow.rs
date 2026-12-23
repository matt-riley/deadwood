mod common;
use common::Fixture;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::Path,
    process::{Command, Output},
};

fn deadwood(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_deadwood"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap()
}
fn json(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|e| {
        panic!(
            "{e}: {:?} / {:?}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}
fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}
/// Scans the fixture without a token limit and checks the exit status.
fn scan(f: &Fixture, args: &[&str], code: i32) -> Value {
    let output = deadwood(f.path(), &[&[".", "--max-tokens", "0"], args].concat());
    assert_eq!(output.status.code(), Some(code), "{}", stderr(&output));
    json(&output)
}
fn findings(report: &Value) -> &Vec<Value> {
    report["findings"].as_array().unwrap()
}
/// Finding ids by kind and name.
fn ids(report: &Value) -> BTreeMap<(String, String), String> {
    findings(report)
        .iter()
        .map(|f| {
            let text = |key: &str| f[key].as_str().unwrap().to_string();
            ((text("kind"), text("name")), text("id"))
        })
        .collect()
}
/// One finding of several kinds, severities and confidences.
fn mixed() -> Fixture {
    Fixture::new(&[
        (
            "package.json",
            r#"{"dependencies":{"old":"*"},"devDependencies":{"stale":"*"}}"#,
        ),
        ("deadwood.toml", "[rules]\nduplicate_export = 'warn'\n"),
        (
            "src/index.ts",
            "import {a} from './leaf'; import 'undeclared'; console.log(a);",
        ),
        (
            "src/leaf.ts",
            "export const a = 1;\nexport { a as b };\nexport const spare = 2;\n",
        ),
        ("src/dead.ts", "export const dead = 1;"),
    ])
}

#[test]
fn truncation_keeps_the_most_useful_findings_and_counts_the_rest() {
    let f = mixed();
    let full = scan(&f, &[], 1);
    let total = findings(&full).len();
    let mut expected = BTreeMap::<String, usize>::new();
    for finding in findings(&full) {
        *expected
            .entry(finding["kind"].as_str().unwrap().into())
            .or_default() += 1;
    }
    let expected = serde_json::to_value(expected).unwrap();
    assert_eq!(full["summary"]["by_kind"], expected);
    assert!(full["dropped"].get("by_kind").is_none());

    let mut sizes = std::collections::BTreeSet::new();
    let mut longest = Vec::new();
    for limit in (100..700).step_by(10) {
        let limit = limit.to_string();
        let output = deadwood(f.path(), &[".", "--max-tokens", &limit]);
        assert_eq!(output.stdout, {
            deadwood(f.path(), &[".", "--max-tokens", &limit]).stdout
        });
        let cut = json(&output);
        let Some(shown) = cut["findings"].as_array() else {
            continue;
        };
        if shown.len() == total {
            break;
        }
        assert_eq!(cut["summary"]["by_kind"], expected, "all findings");
        let dropped = cut["dropped"]["by_kind"].as_object().unwrap();
        for (kind, count) in expected.as_object().unwrap() {
            let shown = shown.iter().filter(|f| f["kind"] == **kind).count() as u64;
            let dropped = dropped.get(kind).map_or(0, |n| n.as_u64().unwrap());
            assert_eq!(shown + dropped, count.as_u64().unwrap(), "{kind}");
        }
        sizes.insert(shown.len());
        longest = shown.clone();
    }
    assert!(sizes.len() > 2, "{sizes:?}");
    let kinds: Vec<_> = longest
        .iter()
        .map(|f| f["kind"].as_str().unwrap())
        .collect();
    let ranked = [
        "unused_file",         // high confidence, fixable
        "unlisted_dependency", // high confidence, not fixable
        "unused_dependency",
        "unused_dev_dependency",
        "unused_export",
        "duplicate_export", // a warning
    ];
    let order: Vec<_> = kinds
        .iter()
        .map(|k| ranked.iter().position(|r| r == k).unwrap())
        .collect();
    assert!(order.is_sorted(), "{kinds:?}");
    assert!(!kinds.contains(&"duplicate_export"));
}

#[test]
fn ids_survive_line_shifts_and_unrelated_edits() {
    let f = mixed();
    let before = ids(&scan(&f, &[], 1));
    assert_eq!(
        before[&("unused_export".into(), "spare".into())],
        // FNV-1a of the kind, file and name. Changing it would orphan every saved baseline.
        "f7b16fee6a300ba3"
    );
    f.write(
        "src/leaf.ts",
        "// moved\n\n\nexport const other = 0;\nexport const a = 1;\nexport { a as b };\nexport const spare = 2;\n",
    );
    f.write("src/also-dead.ts", "export const x = 1;");
    let after = ids(&scan(&f, &[], 1));
    for (key, id) in &before {
        assert_eq!(after.get(key), Some(id), "{key:?}");
    }
    assert_eq!(after.len(), before.len() + 2);
    let unique: std::collections::HashSet<_> = after.values().collect();
    assert_eq!(unique.len(), after.len());
}

#[test]
fn colliding_ids_are_separated_in_order() {
    let mut findings: Vec<_> = [5, 9]
        .map(|line| {
            deadwood_cli::report::finding(
                "unused_symbol",
                "a.rs",
                line,
                "run",
                "medium",
                "",
                vec![],
            )
        })
        .into();
    deadwood_cli::report::assign_ids(&mut findings);
    assert_ne!(findings[0].id, findings[1].id);
    let mut again = findings.clone();
    again.iter_mut().for_each(|f| f.id.clear());
    deadwood_cli::report::assign_ids(&mut again);
    assert_eq!(
        findings.iter().map(|f| &f.id).collect::<Vec<_>>(),
        again.iter().map(|f| &f.id).collect::<Vec<_>>()
    );
    let mut single = vec![findings[0].clone()];
    single[0].id.clear();
    deadwood_cli::report::assign_ids(&mut single);
    assert_eq!(single[0].id, findings[0].id, "the first keeps its id");
}

/// The flags each finding needs, or none for findings `--fix` cannot change.
fn fixable(report: &Value) -> BTreeMap<String, Option<Vec<String>>> {
    findings(report)
        .iter()
        .map(|f| {
            let needs = f
                .get("fix_requires")
                .map(|v| serde_json::from_value(v.clone()).unwrap())
                .unwrap_or_default();
            (
                format!(
                    "{} {}",
                    f["kind"].as_str().unwrap(),
                    f["name"].as_str().unwrap()
                ),
                f["fixable"].as_bool().unwrap().then_some(needs),
            )
        })
        .collect()
}

#[test]
fn fixable_says_exactly_what_fix_changes() {
    let files = [
        (
            "package.json",
            r#"{"dependencies":{"old":"*","pkg":"*"},"scripts":{"build":"missing-tool"}}"#,
        ),
        (
            "deadwood.toml",
            "entries=['src/main.rs','src/index.ts']\n[rules]\nunused_type='warn'\n",
        ),
        (
            "Cargo.toml",
            "[package]\nname='app'\nversion='0.1.0'\n[dependencies]\nserde='1'\noptional={version='1',optional=true}\n[features]\nextra=['dep:optional']\n",
        ),
        ("src/main.rs", "fn main(){}\nfn idle(){}\n"),
        ("src/index.ts", "import './leaf';"),
        (
            "src/leaf.ts",
            "export { skipped } from 'pkg';\nexport const removed=1;\nexport type Quiet=1;\n",
        ),
        ("src/dead.ts", "export const dead=1;"),
    ];
    let f = Fixture::new(&files);
    let before = fixable(&scan(&f, &[], 1));
    let need = |flag: &str| Some(vec![flag.to_string()]);
    let expected: BTreeMap<_, _> = [
        ("unlisted_binary missing-tool", None),
        ("unused_dependency old", Some(vec![])),
        ("unused_dependency optional", None),
        ("unused_dependency serde", need("--verify-command")),
        ("unused_export removed", Some(vec![])),
        ("unused_export skipped", None),
        ("unused_file src/dead.ts", need("--allow-remove-files")),
        ("unused_symbol idle", None),
        ("unused_type Quiet", None),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    assert_eq!(before, expected);

    // Each set of flags must remove what the report promised and nothing else.
    for flags in [
        &[][..],
        &["--allow-remove-files"],
        &["--verify-command"],
        &["--allow-remove-files", "--verify-command"],
    ] {
        let f = Fixture::new(&files);
        let mut args = vec!["--fix"];
        for flag in flags {
            args.push(flag);
            if *flag == "--verify-command" {
                args.push("true");
            }
        }
        let after = fixable(&scan(&f, &args, 1));
        let kept: BTreeMap<_, _> = expected
            .iter()
            .filter(|(_, needs)| {
                !needs
                    .as_ref()
                    .is_some_and(|n| n.iter().all(|n| flags.contains(&n.as_str())))
            })
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        assert_eq!(after, kept, "{flags:?}");
    }
}

#[test]
fn nothing_is_fixable_when_fix_would_refuse() {
    let f = mixed();
    f.write("src/index.ts", "import './leaf'; import './missing';");
    let report = scan(&f, &[], 1);
    assert!(findings(&report).iter().all(|f| f["fixable"] == false));
    assert_eq!(deadwood(f.path(), &[".", "--fix"]).status.code(), Some(2));
}

#[test]
fn a_fix_leaves_the_same_name_in_another_section_alone() {
    let f = Fixture::new(&[
        (
            "package.json",
            r#"{"dependencies":{"both":"*"},"devDependencies":{"both":"*"}}"#,
        ),
        ("deadwood.toml", "[rules]\nunused_dev_dependency = 'off'\n"),
        ("src/index.ts", "console.log(1)"),
    ]);
    scan(&f, &["--fix"], 0);
    let package: Value =
        serde_json::from_slice(&std::fs::read(f.path().join("package.json")).unwrap()).unwrap();
    assert!(package["dependencies"].get("both").is_none());
    assert_eq!(package["devDependencies"]["both"], "*");
}

#[test]
fn sarif_fingerprints_match_finding_ids() {
    let f = mixed();
    let report = scan(&f, &[], 1);
    let output = deadwood(f.path(), &[".", "--format", "sarif"]);
    let sarif = json(&output);
    let results = sarif["runs"][0]["results"].as_array().unwrap();
    assert_eq!(results.len(), findings(&report).len());
    for (result, finding) in results.iter().zip(findings(&report)) {
        assert_eq!(
            result["partialFingerprints"]["deadwoodId/v1"],
            finding["id"]
        );
        assert_eq!(result["properties"]["fixable"], finding["fixable"]);
    }
}

#[test]
fn preprocessors_that_predate_ids_still_work() {
    let f = mixed();
    let report = scan(&f, &[], 1);
    f.write(
        "strip.py",
        "import json,sys\nr=json.load(sys.stdin)\nr['summary'].pop('by_kind')\nfor f in r['findings']:\n  f.pop('id'); f.pop('fixable'); f.pop('fix_requires',None)\njson.dump(r,sys.stdout)\n",
    );
    let stripped = scan(&f, &["--preprocessor", "python3 strip.py"], 1);
    assert_eq!(ids(&stripped), ids(&report));
    assert_eq!(stripped["summary"], report["summary"]);
}

fn names(report: &Value) -> Vec<&str> {
    findings(report)
        .iter()
        .map(|f| f["name"].as_str().unwrap())
        .collect()
}
fn fails(f: &Fixture, args: &[&str], message: &str) {
    let output = deadwood(f.path(), &[&["."], args].concat());
    assert_eq!(output.status.code(), Some(2), "{args:?}");
    assert!(output.stdout.is_empty(), "{args:?}");
    let error = stderr(&output);
    assert!(error.contains(message), "{args:?}: {error}");
}

#[test]
fn a_baseline_hides_recorded_findings_until_something_new_appears() {
    let f = mixed();
    let all = findings(&scan(&f, &[], 1)).len();
    let recorded = scan(&f, &["--write-baseline", "baseline.json"], 0);
    assert_eq!(recorded["baseline"]["suppressed"], all);
    let text = std::fs::read_to_string(f.path().join("baseline.json")).unwrap();
    let saved: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(saved["v"], 1);
    let keys = |v: &Value| ["file", "kind", "name"].map(|key| v[key].as_str().unwrap().to_string());
    let entries: Vec<_> = saved["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(keys)
        .collect();
    assert_eq!(entries.len(), all);
    assert!(entries.is_sorted());
    assert_eq!(text.lines().count(), all + 5, "one line for each finding");

    let clean = scan(&f, &["--baseline", "baseline.json", "--fail-on", "warn"], 0);
    assert!(findings(&clean).is_empty());
    assert_eq!(clean["ok"], true);
    assert_eq!(clean["summary"]["unused_files"], 0);
    assert_eq!(clean["baseline"]["suppressed"], all);
    assert_eq!(clean["baseline"]["stale"], 0);

    f.write("src/leaf.ts", "\n\nexport const a = 1;\nexport { a as b };\nexport const spare = 2;\nexport const fresh = 3;\n");
    let new = scan(&f, &["--baseline", "baseline.json"], 1);
    assert_eq!(names(&new), ["fresh"]);
    assert_eq!(
        new["summary"]["by_kind"],
        serde_json::json!({"unused_export": 1})
    );

    // Writing again brings the file up to date.
    scan(&f, &["--write-baseline", "baseline.json"], 0);
    scan(&f, &["--baseline", "baseline.json"], 0);
}

#[test]
fn stale_entries_are_listed_only_when_they_are_certain() {
    let f = mixed();
    scan(&f, &["--write-baseline", "baseline.json"], 0);
    std::fs::remove_file(f.path().join("src/dead.ts")).unwrap();
    let report = scan(&f, &["--baseline", "baseline.json"], 0);
    assert_eq!(report["baseline"]["stale"], 1);
    let entry = &report["baseline"]["stale_entries"][0];
    assert_eq!(entry["file"], "src/dead.ts");
    let text = deadwood(
        f.path(),
        &[".", "--baseline", "baseline.json", "--format", "text"],
    );
    assert!(String::from_utf8_lossy(&text.stdout).contains("stale baseline entry"));

    // Issue types that were not checked say nothing about their entries.
    for args in [
        &["--include", "unused_export"][..],
        &["--exclude", "unused_file"],
    ] {
        let args = [&["--baseline", "baseline.json"], args].concat();
        assert_eq!(scan(&f, &args, 0)["baseline"]["stale"], 0, "{args:?}");
    }
    f.write("src/leaf.ts", "export const a = ;");
    let broken = scan(&f, &["--baseline", "baseline.json"], 2);
    assert_eq!(broken["complete"], false);
    assert_eq!(broken["baseline"]["stale"], 0);
}

#[test]
fn stale_entries_give_way_to_findings_in_a_small_budget() {
    let f = mixed();
    for i in 0..40 {
        f.write(&format!("src/gone{i}.ts"), "export const x = 1;");
    }
    scan(&f, &["--write-baseline", "baseline.json"], 0);
    for i in 0..40 {
        std::fs::remove_file(f.path().join(format!("src/gone{i}.ts"))).unwrap();
    }
    f.write("src/new.ts", "export const x = 1;");
    let output = deadwood(
        f.path(),
        &[".", "--baseline", "baseline.json", "--max-tokens", "400"],
    );
    assert!(output.stdout.len() <= 1601);
    let report = json(&output);
    assert_eq!(names(&report), ["src/new.ts"]);
    assert_eq!(report["baseline"]["stale"], 40);
}

#[test]
fn unusable_baselines_are_errors_and_other_files_are_never_overwritten() {
    let f = mixed();
    fails(&f, &["--baseline", "missing.json"], "missing.json");
    for text in ["", "{", "[]", r#"{"v":2,"findings":[]}"#, r#"{"v":1}"#] {
        f.write("bad.json", text);
        fails(&f, &["--baseline", "bad.json"], "bad.json");
    }
    let package = std::fs::read(f.path().join("package.json")).unwrap();
    fails(&f, &["--write-baseline", "package.json"], "overwrite");
    assert_eq!(
        std::fs::read(f.path().join("package.json")).unwrap(),
        package
    );
    for flag in [&["--fix"][..], &["--since", "HEAD"], &["--workspace", "."]] {
        let args = [&["--write-baseline", "new.json"], flag].concat();
        fails(&f, &args, "cannot be used with");
    }
    assert!(!f.path().join("new.json").exists());
}

#[test]
fn fix_leaves_baselined_findings_alone() {
    let f = mixed();
    scan(&f, &["--write-baseline", "baseline.json"], 0);
    let before = std::fs::read(f.path().join("package.json")).unwrap();
    f.write(
        "src/leaf.ts",
        "export const a = 1;\nexport { a as b };\nexport const spare = 2;\nexport const fresh = 3;\n",
    );
    let fixed = scan(
        &f,
        &[
            "--baseline",
            "baseline.json",
            "--fix",
            "--allow-remove-files",
        ],
        0,
    );
    assert_eq!(fixed["fixes"].as_array().unwrap().len(), 1);
    assert_eq!(fixed["fixes"][0]["names"], serde_json::json!(["fresh"]));
    assert!(fixed["baseline"]["suppressed"].as_u64().unwrap() > 0);
    assert_eq!(
        std::fs::read(f.path().join("package.json")).unwrap(),
        before
    );
    assert!(f.path().join("src/dead.ts").exists());
    let leaf = std::fs::read_to_string(f.path().join("src/leaf.ts")).unwrap();
    assert!(leaf.contains("export const spare") && leaf.contains("\nconst fresh"));
}

fn git(f: &Fixture, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(f.path())
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(["-c", "commit.gpgsign=false", "-c", "core.hooksPath="])
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {}", stderr(&output));
    String::from_utf8_lossy(&output.stdout).trim().into()
}
fn commit(f: &Fixture) {
    git(f, &["add", "-A"]);
    git(f, &["commit", "-qm", "change"]);
}
/// A repository on `main` with an old unused file and export, and a branch checked out.
fn repository() -> Fixture {
    let f = Fixture::new(&[
        ("package.json", "{}"),
        (
            "src/index.ts",
            "import {a} from './leaf';\nimport {b} from './other';\nconsole.log(a, b);\n",
        ),
        (
            "src/leaf.ts",
            "export const a = 1;\nexport const old = 2;\n",
        ),
        (
            "src/other.ts",
            "export const b = 1;\nexport const older = 2;\n",
        ),
        ("src/dead.ts", "export const dead = 1;"),
    ]);
    git(&f, &["init", "-q", "-b", "main"]);
    commit(&f);
    git(&f, &["switch", "-qc", "feature"]);
    f
}

#[test]
fn since_reports_changed_files_and_what_the_changes_caused_elsewhere() {
    let f = repository();
    let clean = scan(&f, &["--since", "main"], 0);
    assert!(findings(&clean).is_empty());
    assert_eq!(clean["since"]["ref"], "main");
    assert_eq!(
        clean["since"]["merge_base"],
        git(&f, &["rev-parse", "main"])
    );
    assert_eq!(clean["since"]["changed_files"], 0);
    assert_eq!(clean["since"]["hidden"], 3);

    // Removing the last use makes `b` unused in a file that did not change.
    f.write(
        "src/index.ts",
        "import {a} from './leaf';\nimport './other';\nconsole.log(a);\n",
    );
    f.write("src/untracked name.ts", "export const x = 1;");
    let status = git(&f, &["status", "--porcelain"]);
    let report = scan(&f, &["--since", "main"], 1);
    assert_eq!(names(&report), ["b", "src/untracked name.ts"]);
    assert_eq!(report["since"]["changed_files"], 2);
    assert_eq!(report["since"]["hidden"], 3);
    assert_eq!(report["summary"]["unused_files"], 1);
    assert_eq!(
        git(&f, &["status", "--porcelain"]),
        status,
        "nothing touched"
    );
    scan(&f, &["--since", "main", "--fail-on", "none"], 0);

    // The same after committing, and when main moves on without this branch.
    commit(&f);
    git(&f, &["switch", "-q", "main"]);
    f.write("src/leaf.ts", "export const a = 1;\n");
    commit(&f);
    git(&f, &["switch", "-q", "feature"]);
    let report = scan(&f, &["--since", "main"], 1);
    assert_eq!(names(&report), ["b", "src/untracked name.ts"]);

    // Every finding in a changed file counts, however old it is.
    f.write(
        "src/leaf.ts",
        "// touched\nexport const a = 1;\nexport const old = 2;\n",
    );
    git(&f, &["add", "src/leaf.ts"]);
    let report = scan(&f, &["--since", "main"], 1);
    assert_eq!(names(&report), ["old", "b", "src/untracked name.ts"]);
}

#[test]
fn since_works_from_a_nested_project_with_unchanged_settings() {
    let f = repository();
    f.write("app/package.json", r#"{"dependencies":{"old":"*"}}"#);
    f.write("app/src/index.ts", "import {a} from './a'; console.log(a);");
    f.write(
        "app/src/a.ts",
        "export const a = 1; export const quiet = 2;",
    );
    commit(&f);
    // Settings apply to both sides, so a stricter rule is not a new finding.
    f.write("app/deadwood.toml", "include_entry_exports = true\n");
    let run = |code| {
        let args = ["app", "--since", "HEAD", "--max-tokens", "0"];
        let output = deadwood(f.path(), &args);
        assert_eq!(output.status.code(), Some(code), "{}", stderr(&output));
        json(&output)
    };
    assert!(findings(&run(0)).is_empty());
    f.write("app/src/index.ts", "import './a';");
    let report = run(1);
    assert_eq!(names(&report), ["a"]);
    assert_eq!(findings(&report)[0]["file"], "src/a.ts");
}

#[test]
fn since_says_when_it_cannot_compare_the_ref() {
    let f = repository();
    f.write(
        "src/index.ts",
        "import {a} from './leaf';\nimport {b} from ;\n",
    );
    commit(&f);
    f.write(
        "src/index.ts",
        "import {a} from './leaf';\nimport './other';\nconsole.log(a);\n",
    );
    let report = scan(&f, &["--since", "HEAD"], 0);
    assert!(findings(&report).is_empty());
    assert_eq!(report["diagnostics"][0]["kind"], "since_comparison");
    assert_eq!(report["complete"], true);
    // Incomplete analysis of the current code still decides the exit status.
    f.write("src/index.ts", "import {");
    assert_eq!(scan(&f, &["--since", "main"], 2)["complete"], false);
}

#[test]
fn since_rejects_unusable_refs_and_directories() {
    let f = repository();
    for (git_ref, message) in [
        ("--since=nope", "unknown git ref"),
        ("--since=", "invalid git ref"),
        ("--since=--output=pwned", "invalid git ref"),
        ("--since=-h", "invalid git ref"),
    ] {
        fails(&f, &[git_ref], message);
    }
    assert!(!f.path().join("pwned").exists());
    git(&f, &["switch", "-q", "--orphan", "unrelated"]);
    git(&f, &["commit", "-q", "--allow-empty", "-m", "root"]);
    git(&f, &["checkout", "main", "--", "."]);
    fails(&f, &["--since", "main"], "no common commit");
    fails(&mixed(), &["--since", "HEAD"], "needs a git repository");
}

#[test]
fn since_combines_with_a_baseline_and_with_fix() {
    let f = repository();
    scan(&f, &["--write-baseline", "baseline.json"], 0);
    commit(&f);
    f.write(
        "src/index.ts",
        "import {a} from './leaf';\nimport './other';\nconsole.log(a);\n",
    );
    f.write(
        "src/leaf.ts",
        "\nexport const a = 1;\nexport const old = 2;\n",
    );
    let args = ["--since", "HEAD", "--baseline", "baseline.json"];
    let report = scan(&f, &args, 1);
    assert_eq!(
        names(&report),
        ["b"],
        "`old` is in a changed file but recorded"
    );
    assert_eq!(report["baseline"]["suppressed"], 1);
    assert_eq!(report["baseline"]["stale"], 0);

    // Fixing `b` edits other.ts, which must not bring its older finding into view or fix it.
    let args = ["--since", "HEAD", "--fix", "--allow-remove-files"];
    let fixed = scan(&f, &args, 0);
    assert!(findings(&fixed).is_empty(), "{fixed}");
    let mut edited: Vec<_> = fixed["fixes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["names"].clone())
        .collect();
    edited.sort_by_key(|n| n.to_string());
    assert_eq!(
        serde_json::json!(edited),
        serde_json::json!([["b"], ["old"]])
    );
    let read = |name: &str| std::fs::read_to_string(f.path().join(name)).unwrap();
    assert_eq!(
        read("src/other.ts"),
        "const b = 1;\nexport const older = 2;\n"
    );
    assert!(f.path().join("src/dead.ts").exists());
}

#[test]
fn filters_keep_every_format_valid() {
    let f = repository();
    f.write(
        "src/index.ts",
        "import {a} from './leaf';\nimport './other';\nconsole.log(a);\n",
    );
    let run = |format: &str| {
        let output = deadwood(f.path(), &[".", "--since", "main", "--format", format]);
        assert_eq!(output.status.code(), Some(1));
        String::from_utf8(output.stdout).unwrap()
    };
    let sarif: Value = serde_json::from_str(&run("sarif")).unwrap();
    assert_eq!(sarif["runs"][0]["results"].as_array().unwrap().len(), 1);
    assert_eq!(sarif["runs"][0]["properties"]["since"]["hidden"], 3);
    for line in run("github-actions").lines().filter(|l| !l.is_empty()) {
        assert!(line.starts_with("::error ") || line.starts_with("::notice "));
    }
    assert!(run("markdown").contains("3 findings hidden"));
    assert!(run("text").contains("3 findings hidden"));
}

fn config(f: &Fixture) -> String {
    std::fs::read_to_string(f.path().join("deadwood.toml")).unwrap()
}

#[test]
fn init_writes_detected_settings_once() {
    let f = Fixture::new(&[
        ("package.json", "{}"),
        ("src/index.ts", "import '../shared/fixtures/data';"),
        ("shared/fixtures/data.ts", "console.log(1);"),
        ("tests/fixtures/app/index.ts", "import './missing';"),
        ("plugin/setup.lua", "print(1)"),
    ]);
    let output = deadwood(f.path(), &["init"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let starter = json(&output);
    assert_eq!(starter["replaced"], false);
    assert_eq!(starter["languages"]["Lua"], 1);
    assert_eq!(starter["entries"], serde_json::json!(["src/index.ts"]));
    // The other fixture directory is left in because source code imports it.
    assert_eq!(starter["exclude"], serde_json::json!(["tests/fixtures"]));
    assert_eq!(starter["plugins"], serde_json::json!(["neovim"]));
    let text = config(&f);
    assert!(text.contains("exclude = [\"tests/fixtures\"]"), "{text}");
    let report = scan(&f, &[], 0);
    assert_eq!(report["summary"]["files"], 3);
    assert!(findings(&report).is_empty());

    f.write("deadwood.toml", "strict = true # mine\n");
    for args in [&["init"][..], &["init", "."], &["init", "src"]] {
        let output = deadwood(f.path(), args);
        assert_eq!(output.status.code(), Some(2));
        assert!(stderr(&output).contains("--force"));
        assert_eq!(config(&f), "strict = true # mine\n");
    }
    // A broken file must not stop its own replacement.
    f.write("deadwood.toml", "strict = ");
    let output = deadwood(f.path(), &["init", "--force", "--format", "text"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(String::from_utf8_lossy(&output.stdout).starts_with("replaced "));
    assert_eq!(config(&f), text);
}

#[test]
fn every_commented_setting_in_a_starter_file_is_valid() {
    let f = Fixture::new(&[("package.json", "{}"), ("lib/a.ts", "console.log(1)")]);
    let starter = json(&deadwood(f.path(), &["init", "."]));
    assert_eq!(starter["entries"], serde_json::json!([]));
    let text = config(&f);
    assert!(text.contains("No entry points were found"));
    let enabled: Vec<_> = text
        .lines()
        .map(|line| {
            let setting = line.strip_prefix("# ").unwrap_or(line);
            if setting.starts_with('[') || setting.contains(" = ") {
                setting.replace("src/main.ts", "lib/a.ts")
            } else {
                line.into()
            }
        })
        .collect();
    assert!(enabled.iter().filter(|l| !l.starts_with('#')).count() > 6);
    f.write("deadwood.toml", &enabled.join("\n"));
    scan(&f, &[], 0);
}

#[test]
fn command_words_are_paths_unless_they_come_first_with_something_to_do() {
    let project = [
        ("package.json", "{}"),
        ("init/package.json", "{}"),
        ("init/src/index.ts", "console.log(1)"),
        ("explain/package.json", "{}"),
        ("explain/src/index.ts", "console.log(1)"),
        ("src/index.ts", "console.log(1)"),
        ("src/two.ts", "import './index';"),
    ];
    let f = Fixture::new(&project);
    for args in [
        &["init"][..],
        &["explain"],
        &["./init"],
        &["./init", "--format", "json"],
        &["--format", "json", "init"],
        &["--", "init"],
    ] {
        let output = deadwood(f.path(), args);
        assert_eq!(
            output.status.code(),
            Some(0),
            "{args:?}: {}",
            stderr(&output)
        );
        assert_eq!(json(&output)["summary"]["files"], 1, "{args:?}");
        assert_eq!(
            stderr(&output).contains("for the command, run"),
            args.len() == 1 && !args[0].starts_with('.'),
            "{args:?}"
        );
    }
    assert!(!f.path().join("deadwood.toml").exists());
    assert!(!f.path().join("init/deadwood.toml").exists());

    let explained = deadwood(f.path(), &["explain", "cycle"]);
    assert_eq!(json(&explained)["kind"], "cycle");
    assert_eq!(deadwood(f.path(), &["init", "."]).status.code(), Some(0));
    assert!(f.path().join("deadwood.toml").exists());

    // Without such a path the word alone is the command.
    let f = Fixture::new(&project[..1]);
    assert_eq!(deadwood(f.path(), &["explain"]).status.code(), Some(2));
    assert_eq!(deadwood(f.path(), &["init"]).status.code(), Some(0));
    assert!(f.path().join("deadwood.toml").exists());
}

#[test]
fn every_issue_type_can_be_explained() {
    let f = Fixture::new(&[]);
    for kind in deadwood_cli::report::ISSUE_TYPES {
        let output = deadwood(f.path(), &["explain", kind]);
        assert_eq!(output.status.code(), Some(0), "{kind}");
        let explained = json(&output);
        assert_eq!(explained["kind"], *kind);
        for key in ["meaning", "configure"] {
            assert!(!explained[key].as_str().unwrap().is_empty());
        }
        for key in ["why", "fix", "suppress"] {
            assert!(!explained[key].as_array().unwrap().is_empty());
        }
    }
    let output = deadwood(f.path(), &["explain", "unused_fil"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("unused_file"));
}

#[test]
fn explaining_a_finding_shows_its_evidence_and_ways_out_that_work() {
    let f = mixed();
    f.write("src/also-dead.ts", "import {dead} from './dead'; dead;");
    let all = ids(&scan(&f, &[], 1));
    let explain = |kind: &str, name: &str| {
        let id = &all[&(kind.to_string(), name.to_string())];
        let output = deadwood(f.path(), &["explain", id]);
        assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
        let explained = json(&output);
        assert_eq!(explained["finding"]["id"], **id);
        assert_eq!(explained["complete"], true);
        explained
    };
    let file = explain("unused_file", "src/dead.ts");
    assert_eq!(
        file["traces"][0]["references"],
        serde_json::json!(["src/also-dead.ts"])
    );
    assert!(
        file["fix"]
            .to_string()
            .contains("--fix --allow-remove-files")
    );
    assert!(
        file["suppress"]
            .to_string()
            .contains("deadwood-ignore: unused_file")
    );

    let dependency = explain("unused_dependency", "old");
    assert_eq!(dependency["traces"][0]["kind"], "dependency");
    let ways = dependency["suppress"].to_string();
    assert!(ways.contains("ignore_dependencies") && !ways.contains("deadwood-ignore"));

    let export = explain("unused_export", "spare");
    assert_eq!(export["traces"][0]["kind"], "export");
    let way = export["suppress"][0].as_str().unwrap();
    let comment = way.split('`').nth(1).unwrap();
    f.write(
        "src/leaf.ts",
        &format!("export const a = 1;\nexport {{ a as b }};\n{comment}\nexport const spare = 2;\n"),
    );
    let after = ids(&scan(&f, &[], 1));
    let key = ("unused_export".to_string(), "spare".to_string());
    assert!(!after.contains_key(&key));

    let output = deadwood(f.path(), &["explain", &all[&key]]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("no finding has the id"));
}

#[test]
fn explain_takes_scan_flags_and_stays_within_its_budget() {
    let f = mixed();
    for i in 0..200 {
        f.write(&format!("src/dead{i}.ts"), "import './dead';");
    }
    let id =
        ids(&scan(&f, &[], 1))[&("unused_file".to_string(), "src/dead.ts".to_string())].clone();
    let output = deadwood(f.path(), &["explain", &id, ".", "--max-tokens", "800"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(output.stdout.len() <= 3201);
    let shown = json(&output);
    assert_eq!(
        shown["traces"][0]["references"].as_array().unwrap().len() as u64
            + shown["references_not_shown"].as_u64().unwrap(),
        200
    );
    let text = deadwood(f.path(), &["explain", &id, "--format", "text"]);
    let text = String::from_utf8(text.stdout).unwrap();
    for part in ["Why:", "Fix:", "Suppress:", "Configure:", "src/dead199.ts"] {
        assert!(text.contains(part), "{part}");
    }
    // The finding only exists with this flag.
    let entry = scan(&f, &["--include-entry-exports"], 1);
    f.write(
        "src/index.ts",
        "import {a} from './leaf'; import 'undeclared'; console.log(a);\nexport const api = 1;",
    );
    let id = ids(&scan(&f, &["--include-entry-exports"], 1))
        [&("unused_export".to_string(), "api".to_string())]
        .clone();
    assert!(!ids(&entry).values().any(|other| *other == id));
    assert_eq!(deadwood(f.path(), &["explain", &id]).status.code(), Some(2));
    let args = ["explain", &id, "--include-entry-exports"];
    assert_eq!(deadwood(f.path(), &args).status.code(), Some(0));
    let output = deadwood(f.path(), &["explain", &id, "--fix"]);
    assert_eq!(output.status.code(), Some(2));
}
