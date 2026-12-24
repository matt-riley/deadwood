//! Explains issue types, and single findings with the evidence behind them.
use crate::{
    lang,
    model::{Finding, Graph, Language, Project, Report, Trace},
    output,
};
use serde::Serialize;
use std::path::Path;

#[derive(Debug, Serialize)]
pub struct Explanation {
    pub v: u8,
    pub kind: String,
    pub meaning: &'static str,
    pub why: Vec<String>,
    pub fix: Vec<String>,
    pub suppress: Vec<String>,
    pub configure: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finding: Option<Finding>,
    /// Whether the scan behind the finding was complete.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub complete: Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub traces: Vec<Trace>,
    #[serde(skip_serializing_if = "is_zero")]
    pub references_not_shown: usize,
}
fn is_zero(count: &usize) -> bool {
    *count == 0
}

/// Whether `target` could be a finding id. No issue type looks like one.
pub fn is_id(target: &str) -> bool {
    target.len() == 16 && target.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn kind(kind: &str) -> Option<Explanation> {
    let (meaning, why, fix, configure) = guidance(kind)?;
    Some(Explanation {
        v: 1,
        kind: kind.into(),
        meaning,
        why: vec![why.into()],
        fix: vec![fix.into()],
        suppress: vec![
            format!(
                "Set `{kind} = \"off\"` or `\"warn\"` under [rules] in deadwood.toml, or pass --exclude {kind}."
            ),
            format!(
                "For some files only, add `\"path/or/glob\" = [\"{kind}\"]` under [ignore_issues]."
            ),
            format!(
                "In source code, put a `deadwood-ignore: {kind}` comment on the reported line or the line above."
            ),
        ],
        configure,
        finding: None,
        complete: None,
        traces: Vec::new(),
        references_not_shown: 0,
    })
}

pub fn finding(
    project: &Project,
    graph: &Graph,
    report: &Report,
    finding: &Finding,
) -> Option<Explanation> {
    let mut result = kind(&finding.kind)?;
    let traces = traces(project, graph, finding);
    result.why = vec![format!("{}: {}.", finding.name, finding.message)];
    result.why.extend(finding.evidence.iter().cloned());
    for trace in &traces {
        result.why.push(if trace.references.is_empty() {
            format!(
                "Nothing in the scan refers to {} {}.",
                trace.kind, trace.name
            )
        } else {
            format!(
                "{} {} is mentioned in {} place(s), listed under traces, but no live code uses it.",
                trace.kind,
                trace.name,
                trace.references.len()
            )
        });
    }
    if !report.complete {
        result.why.push(
            "The analysis was incomplete, so check the scan's diagnostics before relying on this."
                .into(),
        );
    }
    result.fix.push(if finding.fixable {
        let flags: String = finding
            .fix_requires
            .iter()
            .map(|flag| match flag.as_str() {
                "--verify-command" => " --verify-command '<test command>'".to_string(),
                flag => format!(" {flag}"),
            })
            .collect();
        format!("`deadwood --fix{flags}` can do this. Add --dry-run to preview it.")
    } else {
        "`--fix` cannot change this finding in this scan; edit it by hand.".into()
    });
    result.suppress = suppress(project, finding);
    result.finding = Some(finding.clone());
    result.complete = Some(report.complete);
    result.traces = traces;
    Some(result)
}

fn traces(project: &Project, graph: &Graph, finding: &Finding) -> Vec<Trace> {
    let (file, name) = (finding.file.as_str(), finding.name.as_str());
    let (found, kinds): (_, &[&str]) = match finding.kind.as_str() {
        "unused_file" => (
            output::traces(project, graph, Some(file), None, None),
            &["file"],
        ),
        "unused_export" | "unused_type" | "unused_symbol" => (
            output::traces(project, graph, Some(file), Some(name), None),
            &["export", "symbol"],
        ),
        "unused_dependency" | "unused_dev_dependency" => (
            output::traces(project, graph, None, None, Some(name)),
            &["dependency"],
        ),
        _ => return Vec::new(),
    };
    let mut found: Vec<_> = found
        .into_iter()
        .filter(|t| t.file == file && kinds.contains(&t.kind.as_str()))
        .collect();
    // A dependency listed in several sections has the same trace for each.
    found.dedup_by(|a, b| a.kind == b.kind && a.references == b.references);
    found
}

fn suppress(project: &Project, finding: &Finding) -> Vec<String> {
    let kind = &finding.kind;
    let text = |value: &str| toml::Value::from(value).to_string();
    let mut ways = Vec::new();
    if project.files.iter().any(|f| f.display_path == finding.file) {
        let marker = match lang::from_path(Path::new(&finding.file)) {
            Some(Language::Lua) => "--",
            _ => "//",
        };
        ways.push(format!(
            "Put `{marker} deadwood-ignore: {kind}` on line {} of {} or the line above.",
            finding.line, finding.file
        ));
    }
    let setting = match kind.as_str() {
        "unused_dependency"
        | "unused_dev_dependency"
        | "unlisted_dependency"
        | "optional_peer_dependency" => Some("ignore_dependencies"),
        "unlisted_binary" => Some("ignore_binaries"),
        "unresolved" => Some("ignore_unresolved"),
        "unused_enum_member" | "unused_class_member" | "unused_namespace_member" => {
            Some("ignore_members")
        }
        _ => None,
    };
    if let Some(setting) = setting {
        ways.push(format!(
            "Add {} to `{setting}` in deadwood.toml.",
            text(&finding.name)
        ));
    }
    ways.push(format!(
        "Add `{} = [{}]` under [ignore_issues] in deadwood.toml.",
        text(&finding.file),
        text(kind)
    ));
    ways.push("Record it with --write-baseline and scan with --baseline.".into());
    ways
}

/// What an issue type means, why it is reported, how to fix it and which settings affect it.
fn guidance(kind: &str) -> Option<(&'static str, &'static str, &'static str, &'static str)> {
    const EXPORTS: &str = "`include_entry_exports` decides whether exports of entry files count; `ignore_exports_used_in_file` and `tags` narrow the rule.";
    const MEMBERS: &str = "`ignore_members` takes names or globs such as `Internal.*`.";
    const CATALOG: &str = "Catalogs are read from pnpm-workspace.yaml and package.json.";
    Some(match kind {
        "unused_file" => (
            "A source file that no entry point reaches.",
            "Following imports from every entry point never arrived at the file.",
            "Delete the file, or import it from code that runs.",
            "If something outside the scan loads the file, add it to `entries`. Use `exclude` for files that are not part of the project, and `plugins` for framework conventions.",
        ),
        "unused_dependency" => (
            "A runtime or build dependency that the package never uses.",
            "No reachable file, script or tool configuration of the package refers to it.",
            "Remove it from the manifest.",
            "`ignore_dependencies` takes names or globs for dependencies that are used in ways the source does not show.",
        ),
        "unused_dev_dependency" => (
            "A development dependency that the package never uses.",
            "No reachable file, test, script or tool configuration of the package refers to it.",
            "Remove it from the manifest.",
            "`ignore_dependencies` takes names or globs. Leaving tests out of the scan hides the uses they contain.",
        ),
        "unused_export" => (
            "An exported value that no other reachable file imports.",
            "The file is in use, but no reachable import takes this name from it.",
            "Remove the `export` keyword, and the declaration too if the file does not use it.",
            EXPORTS,
        ),
        "unused_type" => (
            "An exported type or interface that no other reachable file imports.",
            "The file is in use, but no reachable import takes this name from it.",
            "Remove the `export` keyword, and the declaration too if the file does not use it.",
            EXPORTS,
        ),
        "unused_symbol" => (
            "A Go, Rust or Lua declaration that nothing uses.",
            "No reachable code refers to the name. With --semantic-go, the compiler's references are followed instead.",
            "Delete the declaration.",
            "Public items of a library are kept unless `include_entry_exports` is set. Build settings such as `features`, `go_tags` and `target` decide which code is seen.",
        ),
        "unused_enum_member" => (
            "A member of a used TypeScript enum that nothing refers to.",
            "The enum is in use, but no reachable code names this member.",
            "Remove the member, after checking that its value is not stored or received from elsewhere.",
            MEMBERS,
        ),
        "unused_class_member" => (
            "A method or property of a used TypeScript class that nothing refers to.",
            "The class is in use, but no reachable code names a member like this one.",
            "Remove the member, after checking that no framework calls it by name.",
            MEMBERS,
        ),
        "unused_namespace_member" => (
            "A member of a used TypeScript namespace that nothing refers to.",
            "The namespace is in use, but no reachable code names this member.",
            "Remove the member.",
            MEMBERS,
        ),
        "unused_namespace_export" => (
            "An exported value of a TypeScript namespace that nothing uses.",
            "No reachable code refers to the export through its namespace.",
            "Remove the export.",
            MEMBERS,
        ),
        "unused_namespace_type" => (
            "An exported type of a TypeScript namespace that nothing uses.",
            "No reachable code refers to the type through its namespace.",
            "Remove the export.",
            MEMBERS,
        ),
        "unlisted_dependency" => (
            "An imported package that the manifest does not declare.",
            "A reachable file imports it, but its package does not list it, so it only works if something else installs it.",
            "Add the package to the manifest that owns the file.",
            "`ignore_dependencies` takes names or globs, and `paths` describes import aliases. `strict` stops a workspace from relying on its parent's dependencies.",
        ),
        "unlisted_binary" => (
            "A command in package scripts that no dependency provides.",
            "A script runs it, but no declared dependency is known to install it.",
            "Add the package that provides the command to the manifest.",
            "`ignore_binaries` takes names or globs for tools installed by other means.",
        ),
        "unresolved" => (
            "An import that leads to no file or package.",
            "The path was looked up as the language would and nothing was found. Until it is resolved, fixes are held back in the packages it could affect.",
            "Correct the path, or restore or generate the missing file.",
            "`ignore_unresolved` takes specifiers or globs such as `virtual:*`. `paths`, `lua_paths` and `lua_modules` describe custom lookups, and `compilers` handles other file types.",
        ),
        "optional_peer_dependency" => (
            "A package that is imported but only declared as an optional peer.",
            "Reachable code imports it, so it fails for anyone who did not install the peer.",
            "Make it a normal dependency, or guard the import and ignore the finding.",
            "`ignore_dependencies` takes names or globs.",
        ),
        "duplicate_export" => (
            "One value exported from a file under several names.",
            "Several exports in the file refer to the same local value.",
            "Keep one name and update the imports of the others.",
            "Turn the rule off if the aliases are deliberate.",
        ),
        "unused_catalog" => (
            "A dependency catalog entry that no package uses.",
            "No workspace manifest refers to the entry with `catalog:`.",
            "Remove the entry from the catalog.",
            CATALOG,
        ),
        "catalog_reference" => (
            "A `catalog:` dependency with no matching catalog entry.",
            "The manifest refers to a catalog entry that is not defined, so installing fails.",
            "Add the entry to the catalog, or give the dependency a version.",
            CATALOG,
        ),
        "cycle" => (
            "Files that import each other in a loop at run time.",
            "Following runtime imports from the file leads back to it. Type-only imports do not count.",
            "Move the shared code into a file that both sides import.",
            "This rule is off by default. Turn it on with --include cycle, or `cycle` under [rules].",
        ),
        _ => return None,
    })
}

impl Explanation {
    /// JSON within the token budget, giving up references before anything else.
    pub fn json(&mut self, max_tokens: usize) -> Result<String, String> {
        loop {
            let text = serde_json::to_string(self).map_err(|e| e.to_string())?;
            if max_tokens == 0 || text.len() <= max_tokens.saturating_mul(4) {
                return Ok(text);
            }
            let Some(trace) = self
                .traces
                .iter_mut()
                .max_by_key(|t| t.references.len())
                .filter(|t| !t.references.is_empty())
            else {
                return Err("--max-tokens is too small for this explanation".into());
            };
            let keep = trace.references.len() / 2;
            self.references_not_shown += trace.references.len() - keep;
            trace.references.truncate(keep);
        }
    }

    pub fn text(&self) -> String {
        let mut lines = vec![match &self.finding {
            Some(f) => format!("{} {} {}:{} {}", f.id, f.kind, f.file, f.line, f.name),
            None => self.kind.clone(),
        }];
        lines.push(self.meaning.into());
        let configure = [self.configure.to_string()];
        for (title, items) in [
            ("Why", &self.why[..]),
            ("Fix", &self.fix),
            ("Suppress", &self.suppress),
            ("Configure", &configure),
        ] {
            lines.push(format!("\n{title}:"));
            lines.extend(items.iter().map(|item| format!("  {item}")));
        }
        for trace in self.traces.iter().filter(|t| !t.references.is_empty()) {
            lines.push(format!("\nReferences to {} {}:", trace.kind, trace.name));
            lines.extend(trace.references.iter().map(|r| format!("  {r}")));
        }
        lines.join("\n")
    }
}
