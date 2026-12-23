//! Findings about a manifest point at the line that declares the entry.
mod common;
use common::Fixture;
use deadwood_cli::model::Report;

fn line(report: &Report, kind: &str, file: &str, name: &str) -> u32 {
    let found: Vec<_> = report
        .findings
        .iter()
        .filter(|f| f.kind == kind && f.file == file && f.name == name)
        .collect();
    assert_eq!(found.len(), 1, "{kind} {name}: {:?}", report.findings);
    found[0].line
}
/// The 1-based line holding `marker`, which must appear once.
fn marked(source: &str, marker: &str) -> u32 {
    assert_eq!(source.matches(marker).count(), 1, "{marker}");
    source.lines().position(|l| l.contains(marker)).unwrap() as u32 + 1
}

const PACKAGE: &str = r#"{
  "name": "probe",
  "main": "index.ts",
  "scripts": {
    "dead": "echo dead",
    "old-dev": "echo old-dev",
    "build": "echo ok && missing-tool --flag",
    "again": "missing-tool"
  },
  "peerDependenciesMeta": {
    "maybe": { "optional": true }
  },
  "peerDependencies": {
    "maybe": "^1"
  },
  "config": { "dependencies": { "dead": "nested" } },
  "devDependencies": {
    "old-dev": "1.0.0"
  },
  "dependencies": {
    "d\u0065ad": "2.0.0",
    "shared": "catalog:"
  },
  "catalog": {
    "stale": "3.0.0"
  },
  "catalogs": {
    "other": {
      "stale-named": "4.0.0"
    }
  }
}
"#;

#[test]
fn package_json_findings_point_at_their_own_section() {
    let f = Fixture::new(&[
        ("package.json", PACKAGE),
        ("index.ts", "import 'maybe';\nimport 'shared';\n"),
    ]);
    let r = f.report();
    for (kind, name, marker) in [
        ("unused_dependency", "dead", "2.0.0"),
        ("unused_dev_dependency", "old-dev", "1.0.0"),
        ("unlisted_binary", "missing-tool", "--flag"),
        ("optional_peer_dependency", "maybe", "^1"),
        ("catalog_reference", "shared", "catalog:"),
        ("unused_catalog", "stale", "3.0.0"),
        ("unused_catalog", "stale-named", "4.0.0"),
    ] {
        assert_eq!(
            line(&r, kind, "package.json", name),
            marked(PACKAGE, marker),
            "{name}"
        );
    }
}

#[test]
fn cargo_findings_cover_targets_tables_and_workspace_entries() {
    let root = "[workspace]\nmembers = ['member']\n[workspace.dependencies]\nshared-dep = '1'\n";
    let member = r#"[package]
name = "member"
version = "0.1.0"
edition = "2024"

[features]
default = ["plain", "table-dep"]
plain = []

[dependencies]
"plain" = "1.0"
shared-dep.workspace = true
inline = { version = "2.0" }

[dependencies.table-dep]
version = "3.0"

[build-dependencies]
builder = "4.0"

[target.'cfg(unix)'.dependencies]
unix-only = "5.0"

[target.'cfg(windows)'.dev-dependencies.win-dev]
version = "6.0"
"#;
    let f = Fixture::new(&[
        ("Cargo.toml", root),
        ("member/Cargo.toml", member),
        ("member/src/main.rs", "fn main() {}\n"),
    ]);
    let r = f.report();
    for (kind, name, marker) in [
        ("unused_dependency", "plain", "\"1.0\""),
        ("unused_dependency", "shared_dep", "shared-dep.workspace"),
        ("unused_dependency", "inline", "2.0"),
        ("unused_dependency", "table_dep", "[dependencies.table-dep]"),
        ("unused_dependency", "builder", "4.0"),
        ("unused_dependency", "unix_only", "5.0"),
        ("unused_dev_dependency", "win_dev", "dev-dependencies"),
    ] {
        assert_eq!(
            line(&r, kind, "member/Cargo.toml", name),
            marked(member, marker),
            "{name}"
        );
    }
}

#[test]
fn go_findings_point_at_the_require_line() {
    let manifest = "module example.test/app\n\ngo 1.26\n\n// example.test/block is old.\nreplace example.test/block => ./block\n\nrequire example.test/single v1.0.0\n\nrequire (\n\t// example.test/block\n\texample.test/block v2.0.0\n)\n";
    let f = Fixture::new(&[
        ("go.mod", manifest),
        ("main.go", "package main\nfunc main(){}\n"),
    ]);
    let r = f.report();
    for (name, marker) in [
        ("example.test/single", "v1.0.0"),
        ("example.test/block", "v2.0.0"),
    ] {
        assert_eq!(
            line(&r, "unused_dependency", "go.mod", name),
            marked(manifest, marker)
        );
    }
}

#[test]
fn rockspec_findings_use_the_runtime_dependency_table() {
    let manifest = r#"package = "probe"
-- dependencies = { "penlight" }
build_dependencies = {
  "penlight 1",
}
dependencies = {
  "lua >= 5.1",
  "luasocket", "penlight 2",
  platforms = { unix = { "luaposix 3" } },
}
"#;
    let f = Fixture::new(&[
        ("probe-1.rockspec", manifest),
        ("package.json", "{}"),
        ("init.lua", "local s = require('socket')\nreturn s\n"),
        ("deadwood.toml", "[lua_modules]\nsocket = 'luasocket'\n"),
    ]);
    let r = f.report();
    let unused: Vec<_> = r
        .findings
        .iter()
        .filter(|f| f.kind == "unused_dependency")
        .map(|f| (f.name.as_str(), f.line))
        .collect();
    assert_eq!(unused, [("penlight", marked(manifest, "penlight 2"))]);
}

#[test]
fn reporters_carry_the_line_and_fixes_still_apply() {
    let manifest = "{\n  \"main\": \"index.ts\",\n  \"dependencies\": {\n    \"kept\": \"1\",\n    \"dead\": \"1\"\n  }\n}\n";
    let f = Fixture::new(&[("package.json", manifest), ("index.ts", "import 'kept';\n")]);
    let run = |args: &[&str]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_deadwood"))
            .arg(f.path())
            .args(args)
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    let sarif: serde_json::Value = serde_json::from_str(&run(&["--format", "sarif"])).unwrap();
    let region = &sarif["runs"][0]["results"][0]["locations"][0]["physicalLocation"]["region"];
    assert_eq!(region["startLine"], 5, "{sarif}");
    assert!(run(&["--format", "github-actions"]).contains("file=package.json,line=5,"));
    run(&["--fix"]);
    let fixed = std::fs::read_to_string(f.path().join("package.json")).unwrap();
    assert!(fixed.contains("kept") && !fixed.contains("dead"), "{fixed}");
}
