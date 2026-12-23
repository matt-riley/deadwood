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
