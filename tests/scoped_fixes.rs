//! Incomplete analysis in one package must not block fixes it cannot affect elsewhere.
mod common;
use common::Fixture;
use serde_json::Value;

const EXPORTS: &str = "export const used=1;\nexport const dead=2;\n";
const USES: &str = "import{used}from'./leaf';console.log(used);";

/// A workspace where `a` depends on `lib`, `caller` depends on `a`, and `b` stands alone.
fn workspace(extra: &[(&str, &str)]) -> Fixture {
    let mut files = vec![
        (
            "package.json",
            r#"{"private":true,"workspaces":["packages/*"],"dependencies":{"root-old":"*"}}"#,
        ),
        (
            "packages/a/package.json",
            r#"{"name":"@x/a","dependencies":{"a-old":"*","@x/lib":"*"}}"#,
        ),
        ("packages/a/src/index.ts", "import '@x/lib';"),
        (
            "packages/lib/package.json",
            r#"{"name":"@x/lib","dependencies":{"lib-old":"*"}}"#,
        ),
        ("packages/lib/src/index.ts", USES),
        ("packages/lib/src/leaf.ts", EXPORTS),
        (
            "packages/caller/package.json",
            r#"{"name":"@x/caller","dependencies":{"caller-old":"*","@x/a":"*"}}"#,
        ),
        ("packages/caller/src/index.ts", "import '@x/a';"),
        (
            "packages/b/package.json",
            r#"{"name":"@x/b","dependencies":{"b-old":"*"}}"#,
        ),
        ("packages/b/src/index.ts", USES),
        ("packages/b/src/leaf.ts", EXPORTS),
    ];
    files.extend_from_slice(extra);
    Fixture::new(&files)
}
fn run(f: &Fixture, args: &[&str]) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_deadwood"))
        .arg(f.path())
        .args(["--fix", "--fail-on", "none", "--max-tokens", "0"])
        .args(args)
        .output()
        .unwrap()
}
fn read(f: &Fixture, name: &str) -> String {
    std::fs::read_to_string(f.path().join(name)).unwrap()
}
/// Applies fixes, then returns the report and the files that were changed.
fn fix(f: &Fixture, args: &[&str]) -> (Value, Vec<String>) {
    let o = run(f, args);
    let report: Value = serde_json::from_slice(&o.stdout)
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&o.stderr)));
    let changed = report["fixes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["file"].as_str().unwrap().to_string())
        .collect();
    (report, changed)
}
fn skipped(report: &Value) -> Vec<&str> {
    report["skipped_fixes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["package"].as_str().unwrap())
        .collect()
}
fn assert_refused(f: &Fixture, args: &[&str]) {
    let o = run(f, args);
    assert_eq!(o.status.code(), Some(2));
    let error = String::from_utf8_lossy(&o.stderr);
    assert!(error.contains("refusing fixes"), "{error}");
    assert!(!f.path().join(".deadwood-backup").exists());
}
const B_ONLY: [&str; 2] = ["packages/b/package.json", "packages/b/src/leaf.ts"];

#[test]
fn a_missing_import_only_blocks_the_packages_it_could_reach() {
    let f = workspace(&[(
        "packages/a/src/index.ts",
        "import '@x/lib'; import './missing';",
    )]);
    let (report, changed) = fix(&f, &[]);
    assert_eq!(
        changed,
        [
            B_ONLY[0],
            B_ONLY[1],
            // Nothing in `a` can use what its own consumers declare.
            "packages/caller/package.json"
        ]
    );
    assert_eq!(skipped(&report), [".", "packages/a", "packages/lib"]);
    let reason = report["skipped_fixes"][1]["reasons"][0].as_str().unwrap();
    assert!(
        reason.contains("packages/a/src/index.ts:1 could not resolve ./missing"),
        "{reason}"
    );
    assert!(read(&f, "packages/a/package.json").contains("a-old"));
    assert!(read(&f, "packages/lib/src/leaf.ts").contains("export const dead"));
    assert!(read(&f, "package.json").contains("root-old"));
    assert!(!read(&f, B_ONLY[0]).contains("b-old"));
    assert!(!read(&f, B_ONLY[1]).contains("export const dead"));
}

#[test]
fn a_syntax_error_only_blocks_the_packages_it_could_reach() {
    let f = workspace(&[("packages/a/src/index.ts", "import '@x/lib';\nconst = ;")]);
    let o = run(&f, &["--dry-run"]);
    assert_eq!(o.status.code(), Some(2), "still incomplete");
    let (report, changed) = fix(&f, &[]);
    assert_eq!(report["complete"], false);
    assert!(changed.contains(&B_ONLY[0].to_string()));
    assert!(changed.contains(&B_ONLY[1].to_string()));
    assert_eq!(skipped(&report), [".", "packages/a", "packages/lib"]);
}

#[test]
fn a_syntax_error_blocks_packages_named_in_the_unparsed_text() {
    for text in [
        "import {dead} from '../../b/src/leaf' const = ;",
        "import {dead} from '@x/b' const = ;",
        "import {dead} from \"@x/b/src/leaf\" const = ;",
        "const = ; require(name)",
        "const = ; import /* any */ (name)",
        "const = ; require.resolve('x')",
    ] {
        let f = workspace(&[("packages/a/src/index.ts", text)]);
        let o = run(&f, &["--allow-remove-files"]);
        assert_eq!(o.status.code(), Some(2), "{text}");
        assert_eq!(read(&f, "packages/b/src/leaf.ts"), EXPORTS, "{text}");
    }
}

#[test]
fn a_computed_import_could_name_any_file_but_not_other_packages_dependencies() {
    let f = workspace(&[("packages/a/src/index.ts", "import(process.argv[2]);")]);
    let (report, changed) = fix(&f, &["--allow-remove-files"]);
    assert_eq!(changed, ["packages/b/package.json"]);
    assert_eq!(report["complete"], false);
    assert_eq!(read(&f, "packages/b/src/leaf.ts"), EXPORTS);
    // Its callers could pass it the names of their own dependencies.
    assert!(read(&f, "packages/caller/package.json").contains("caller-old"));
    assert_eq!(
        skipped(&report),
        [
            ".",
            "packages/a",
            "packages/b",
            "packages/caller",
            "packages/lib"
        ]
    );
}

#[test]
fn a_computed_import_blocks_dependencies_of_code_only_it_could_load() {
    for (name, content) in [
        ("packages/b/src/plugin.ts", "import 'b-old';"),
        ("packages/b/src/View.vue", "<script>import 'b-old'</script>"),
        (
            "packages/b/src/View.marko",
            "<script>import 'b-old'</script>",
        ),
    ] {
        let f = workspace(&[
            ("packages/a/src/index.ts", "import(process.argv[2]);"),
            (name, content),
        ]);
        assert_refused(&f, &["--allow-remove-files"]);
        assert!(f.path().join(name).exists());
    }
}

#[test]
fn a_computed_import_in_a_tool_run_by_the_root_blocks_everything() {
    let f = workspace(&[
        (
            "package.json",
            r#"{"private":true,"workspaces":["packages/*"],"devDependencies":{"@x/a":"*"}}"#,
        ),
        ("packages/a/src/index.ts", "import(process.argv[2]);"),
    ]);
    assert_refused(&f, &["--allow-remove-files"]);
}

#[test]
fn an_import_of_unscanned_code_could_lead_anywhere() {
    for (import, name) in [
        ("./View.marko", "packages/a/src/View.marko"),
        ("./View", "packages/a/src/View.marko"),
        ("./skip/hidden", "packages/a/src/skip/hidden.ts"),
    ] {
        let f = workspace(&[
            ("deadwood.toml", "exclude=['packages/a/src/skip/**']"),
            (
                "packages/a/src/index.ts",
                &format!("import '{import}';") as &str,
            ),
            (name, "import '../../b/src/leaf';"),
        ]);
        let (_, changed) = fix(&f, &[]);
        assert_eq!(changed, ["packages/b/package.json"], "{import}");
    }
}

#[test]
fn a_missing_import_blocks_the_package_it_points_into() {
    for import in ["../../b/src/generated", "@x/b/generated"] {
        let source = format!("import '{import}';");
        let f = workspace(&[("packages/a/src/index.ts", &source)]);
        let (report, changed) = fix(&f, &[]);
        assert!(
            !changed.iter().any(|c| c.starts_with("packages/b/")),
            "{import}"
        );
        assert!(skipped(&report).contains(&"packages/b"));
    }
}

#[test]
fn reach_follows_relative_imports_aliases_and_local_dependency_paths() {
    let missing = "import './missing';";
    for (name, content) in [
        ("packages/a/src/other.ts", "import '../../b/src/index';"),
        (
            "packages/a/tsconfig.json",
            r#"{"compilerOptions":{"paths":{"~/*":["../b/src/*"]}}}"#,
        ),
        (
            "packages/a/package.json",
            r#"{"name":"@x/a","dependencies":{"other":"file:../b"}}"#,
        ),
        (
            "packages/a/package.json",
            r#"{"name":"@x/a","dependencies":{"other":"npm:@x/b@1"}}"#,
        ),
        // Through another package.
        (
            "packages/lib/package.json",
            r#"{"name":"@x/lib","devDependencies":{"@x/b":"*"}}"#,
        ),
    ] {
        let source = format!("import '@x/lib'; {missing}");
        let f = workspace(&[("packages/a/src/index.ts", &source), (name, content)]);
        run(&f, &[]);
        assert_eq!(read(&f, "packages/b/src/leaf.ts"), EXPORTS, "{content}");
        assert!(read(&f, "packages/b/package.json").contains("b-old"));
    }
}

#[test]
fn problems_without_a_safe_scope_still_block_everything() {
    for (name, content) in [
        // The root package contains every other package.
        ("index.ts", "import './missing';"),
        ("deadwood.toml", "entries=['nowhere.ts']"),
    ] {
        assert_refused(&workspace(&[(name, content)]), &[]);
    }
    // No package owns the file.
    let f = Fixture::new(&[
        (
            "deadwood.toml",
            "entries=['tool.ts']\n[workspaces.'packages/*']\n",
        ),
        ("tool.ts", "import './missing';"),
        (
            "packages/b/package.json",
            r#"{"name":"b","dependencies":{"b-old":"*"}}"#,
        ),
        ("packages/b/src/index.ts", "console.log(1)"),
    ]);
    assert_refused(&f, &[]);
}

#[test]
fn a_problem_in_a_file_dropped_from_the_analysis_blocks_everything() {
    let f = workspace(&[
        (
            "deadwood.toml",
            "[workspaces.'packages/a']\nexclude=['src/broken.ts']\n",
        ),
        ("packages/a/src/broken.ts", "const = ;"),
    ]);
    assert_refused(&f, &[]);
}

#[test]
fn rust_and_lua_problems_are_scoped_or_block_everything() {
    let crates = |a: &str| {
        Fixture::new(&[
            ("Cargo.toml", "[workspace]\nmembers=['crates/*']\n"),
            (
                "crates/a/Cargo.toml",
                "[package]\nname='a'\n[dependencies]\na_old='1'\n",
            ),
            ("crates/a/src/main.rs", a),
            (
                "crates/b/Cargo.toml",
                "[package]\nname='b-lib'\n[dependencies]\nb_old='1'\n",
            ),
            ("crates/b/src/lib.rs", "pub fn api(){}"),
        ])
    };
    let verify = ["--verify-command", "true"];
    let f = crates("mod missing; fn main(){}");
    assert_eq!(fix(&f, &verify).1, ["crates/b/Cargo.toml"]);
    // The unparsed text names the other crate.
    assert_refused(&crates("fn main(){ let = ; b_lib::api() }"), &verify);

    let f = workspace(&[
        ("tool/x-1.rockspec", "dependencies = { 'lua' }"),
        ("tool/init.lua", "require('b.leaf')"),
        ("deadwood.toml", "[workspaces.tool]\n"),
    ]);
    // Lua search paths are set at run time, so the module could be anywhere.
    let (_, changed) = fix(&f, &["--allow-remove-files"]);
    assert!(changed.iter().all(|c| c.ends_with("package.json")));
}

#[test]
fn text_output_names_skipped_packages_and_reasons() {
    let f = workspace(&[("packages/a/src/index.ts", "import './missing';")]);
    let o = run(&f, &["--dry-run", "--format", "text"]);
    let text = String::from_utf8_lossy(&o.stdout);
    assert!(text.contains("fix edit: packages/b/package.json (b-old)"));
    assert!(
        text.contains("fixes skipped in packages/a (2 findings): packages/a/src/index.ts:1 could not resolve ./missing"),
        "{text}"
    );
    assert!(read(&f, "packages/b/package.json").contains("b-old"));
}

#[test]
fn complete_analysis_reports_nothing_skipped() {
    let f = workspace(&[]);
    let (report, changed) = fix(&f, &[]);
    assert!(report.get("skipped_fixes").is_none());
    assert_eq!(changed.len(), 7);
}

#[test]
fn prose_does_not_count_as_code_that_could_be_loaded() {
    let f = workspace(&[
        ("packages/a/src/index.ts", "import(process.argv[2]);"),
        ("packages/b/README.md", "Install `b-old` and run it."),
    ]);
    let (_, changed) = fix(&f, &[]);
    assert_eq!(changed, ["packages/b/package.json"]);
}

#[test]
fn fixable_agrees_with_what_a_partial_fix_changes() {
    let files: &[(&str, &str)] = &[
        ("packages/a/src/index.ts", "import './gone';"),
        ("packages/b/src/dead.ts", "console.log(1);"),
    ];
    let f = workspace(files);
    let scan = std::process::Command::new(env!("CARGO_BIN_EXE_deadwood"))
        .arg(f.path())
        .args(["--max-tokens", "0"])
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&scan.stdout).unwrap();
    let fixable: Vec<_> = report["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["fixable"] == true)
        .map(|f| {
            (
                f["file"].as_str().unwrap().to_string(),
                f["fix_requires"][0].as_str().unwrap_or("").to_string(),
            )
        })
        .collect();
    let remove = "--allow-remove-files";
    let expected = [
        ("packages/b/package.json", ""),
        ("packages/b/src/dead.ts", remove),
        ("packages/b/src/leaf.ts", ""),
        ("packages/caller/package.json", ""),
    ];
    let mut sorted = fixable;
    sorted.sort();
    assert_eq!(
        sorted,
        expected.map(|(a, b)| (a.to_string(), b.to_string()))
    );
    let (_, mut changed) = fix(&f, &[remove]);
    changed.sort();
    assert_eq!(changed, expected.map(|(file, _)| file));
    assert!(read(&f, "packages/caller/package.json").contains("@x/a"));

    // Only a removal is safe here, so a plain fix is refused but the finding is still fixable.
    let f = workspace(&[
        ("packages/a/src/index.ts", "import './gone';"),
        ("packages/b/package.json", r#"{"name":"@x/b"}"#),
        ("packages/b/src/leaf.ts", "export const used=1;"),
        ("packages/caller/package.json", r#"{"name":"@x/caller"}"#),
        ("packages/b/src/dead.ts", "console.log(1);"),
    ]);
    assert_refused(&f, &[]);
    let (_, changed) = fix(&f, &[remove]);
    assert_eq!(changed, ["packages/b/src/dead.ts"]);
}
