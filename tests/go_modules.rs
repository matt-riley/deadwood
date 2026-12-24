//! `--semantic-go` on repositories that hold several Go modules without a root `go.work`.
mod common;
use common::{Fixture, has};
use deadwood_cli::{discover, model::Report, report, resolve};
use std::{collections::BTreeMap, path::Path};

fn analyze(f: &Fixture) -> (deadwood_cli::model::Project, Report) {
    let project = discover::discover_with(f.path(), None, true, |c| c.semantic_go = true).unwrap();
    let report = report::build(&project, &resolve::build(&project));
    (project, report)
}
fn complete(f: &Fixture) -> Report {
    let (_, report) = analyze(f);
    assert!(report.complete, "{:?}", report.diagnostics);
    report
}
fn errors(report: &Report) -> Vec<&str> {
    report
        .diagnostics
        .iter()
        .filter(|d| d.kind == "semantic_error")
        .map(|d| d.message.as_str())
        .collect()
}
fn contents(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let bytes = std::fs::read(&path).unwrap();
                files.insert(path.to_string_lossy().into_owned(), bytes);
            }
        }
    }
    files
}
const LIB: (&str, &str) = (
    "lib/lib.go",
    "package lib\nfunc Used(){helper()}\nfunc helper(){}\nfunc Dead(){}\n",
);

#[test]
fn a_symbol_used_through_replace_from_another_module_is_live() {
    let f = Fixture::new(&[
        ("deadwood.toml", "include_entry_exports = true\n"),
        (
            "app/go.mod",
            "module example.test/app\ngo 1.26\nrequire example.test/lib v0.0.0\nreplace example.test/lib => ../lib\n",
        ),
        (
            "app/main.go",
            "package main\nimport \"example.test/lib\"\nfunc main(){lib.Used()}\nfunc appDead(){}\n",
        ),
        ("lib/go.mod", "module example.test/lib\ngo 1.26\n"),
        LIB,
        ("tool/go.mod", "module example.test/tool\ngo 1.26\n"),
        (
            "tool/main.go",
            "package main\nfunc main(){}\nfunc toolDead(){}\n",
        ),
    ]);
    let before = contents(f.path());
    let r = complete(&f);
    for name in ["Dead", "appDead", "toolDead"] {
        assert!(has(&r, "unused_symbol", name), "{name}: {:?}", r.findings);
    }
    assert_eq!(r.findings.len(), 3, "{:?}", r.findings);
    assert_eq!(before, contents(f.path()), "the scan wrote to the project");
}

#[test]
fn a_nested_workspace_links_the_modules_it_lists() {
    let f = Fixture::new(&[
        ("deadwood.toml", "include_entry_exports = true\n"),
        ("go/go.work", "go 1.26\nuse (\n ./app\n ./lib\n)\n"),
        (
            "go/app/go.mod",
            "module example.test/app\ngo 1.26\nrequire example.test/lib v0.0.0\n",
        ),
        (
            "go/app/main.go",
            "package main\nimport \"example.test/lib\"\nfunc main(){lib.Used()}\n",
        ),
        ("go/lib/go.mod", "module example.test/lib\ngo 1.26\n"),
        ("go/lib/lib.go", LIB.1),
    ]);
    let r = complete(&f);
    assert!(has(&r, "unused_symbol", "Dead"), "{:?}", r.findings);
    assert_eq!(r.findings.len(), 1, "{:?}", r.findings);
}

#[test]
fn a_root_module_and_the_modules_below_it_are_all_analysed() {
    let f = Fixture::new(&[
        ("go.mod", "module example.test/root\ngo 1.26\n"),
        (
            "main.go",
            "package main\nfunc main(){}\nfunc rootDead(){}\n",
        ),
        (
            "tools/go.mod",
            "module example.test/tools\ngo 1.26\nrequire example.test/extra v0.0.0\nreplace example.test/extra => ./extra\n",
        ),
        (
            "tools/main.go",
            "package main\nfunc main(){}\nfunc toolDead(){}\n",
        ),
        ("tools/extra/go.mod", "module example.test/extra\ngo 1.26\n"),
        ("tools/extra/extra.go", "package extra\nfunc Public(){}\n"),
    ]);
    let r = complete(&f);
    for name in ["rootDead", "toolDead"] {
        assert!(has(&r, "unused_symbol", name), "{name}: {:?}", r.findings);
    }
    let dependency = r
        .findings
        .iter()
        .find(|f| f.kind == "unused_dependency")
        .unwrap();
    assert_eq!(dependency.file, "tools/go.mod");
    assert_eq!(r.findings.len(), 3, "{:?}", r.findings);
}

#[test]
fn the_module_that_fails_to_load_is_named_and_blocks_fixes() {
    let f = Fixture::new(&[
        ("good/go.mod", "module example.test/good\ngo 1.26\n"),
        ("good/main.go", "package main\nfunc main(){}\nfunc dead(){}"),
        ("bad/go.mod", "module example.test/bad\ngo 1.26\n"),
        ("bad/main.go", "package main\nfunc main(){missing()}\n"),
        ("newer/go.mod", "module example.test/newer\ngo 1.999\n"),
        ("newer/main.go", "package main\nfunc main(){}\n"),
    ]);
    let (project, r) = analyze(&f);
    assert!(!r.complete && !r.ok);
    assert!(!has(&r, "unused_symbol", "dead"));
    let errors = errors(&r);
    for (module, reason) in [("bad", "undefined: missing"), ("newer", "1.999")] {
        assert!(
            errors
                .iter()
                .any(|e| e.starts_with(&format!("Go module {module}: ")) && e.contains(reason)),
            "{errors:?}"
        );
    }
    assert!(!errors.iter().any(|e| e.contains("module good")));
    assert!(deadwood_cli::fix::plan(&project, &r, true).is_err());
}

#[test]
fn modules_that_are_test_data_ignored_or_excluded_are_not_loaded() {
    let broken = "package main\nfunc main(){missing()}\n";
    let f = Fixture::new(&[
        (
            "deadwood.toml",
            "ignore_workspaces = ['skipped']\nexclude = ['excluded']\n",
        ),
        ("app/go.mod", "module example.test/app\ngo 1.26\n"),
        ("app/main.go", "package main\nfunc main(){}\n"),
        ("app/testdata/m/go.mod", "module example.test/m\ngo 1.26\n"),
        ("app/testdata/m/main.go", broken),
        ("_old/go.mod", "module example.test/old\ngo 1.26\n"),
        ("_old/main.go", broken),
        ("skipped/go.mod", "module example.test/skipped\ngo 1.26\n"),
        ("skipped/main.go", broken),
        ("excluded/go.mod", "module example.test/excluded\ngo 1.26\n"),
        ("excluded/main.go", broken),
    ]);
    let r = complete(&f);
    assert!(r.findings.is_empty(), "{:?}", r.findings);
}

#[test]
fn a_root_workspace_still_decides_which_modules_load() {
    let f = Fixture::new(&[
        ("go.work", "go 1.26\nuse ./app\n"),
        ("app/go.mod", "module example.test/app\ngo 1.26\n"),
        (
            "app/main.go",
            "package main\nfunc main(){}\nfunc appDead(){}\n",
        ),
        ("other/go.mod", "module example.test/other\ngo 1.26\n"),
        ("other/main.go", "package main\nfunc main(){missing()}\n"),
    ]);
    let r = complete(&f);
    assert!(has(&r, "unused_symbol", "appDead"));
    assert_eq!(r.findings.len(), 1, "{:?}", r.findings);
}
