//! Conservative, backed-up source edits. Planning never writes.
use crate::{
    lang,
    model::{Finding, FixAction, Project, Report, SkippedFixes, SymbolKind},
    scope::Scope,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use tree_sitter::{Node, Parser};
#[derive(Debug)]
pub struct Change {
    pub file: String,
    original: Vec<u8>,
    replacement: Option<Vec<u8>>,
}
/// The kind and name of each finding that an edit resolves.
type Edited = HashSet<(String, String)>;
const DEPENDENCY_KINDS: &[&str] = &[
    "unused_dependency",
    "unused_dev_dependency",
    "unused_catalog",
];
fn has(issues: &[&Finding], kind: &str, name: &str) -> bool {
    issues.iter().any(|f| f.kind == kind && f.name == name)
}
#[derive(Debug)]
pub struct Plan {
    pub actions: Vec<FixAction>,
    pub changes: Vec<Change>,
    /// Packages left alone because incomplete analysis could affect them.
    pub skipped: Vec<SkippedFixes>,
    /// The file, kind and name of every finding the changes resolve.
    fixed: HashSet<(String, String, String)>,
    root: PathBuf,
    stamp: u64,
    config_input: Option<(PathBuf, u64)>,
    cache: Option<PathBuf>,
}
pub fn plan(project: &Project, report: &Report, remove_files: bool) -> Result<Plan, String> {
    plan_with(project, report, remove_files, false)
}
const REFUSED: &str = "refusing fixes: analysis is incomplete or has unresolved references";
/// Why no fix may run on this report.
fn refusal(report: &Report) -> Option<String> {
    (partial(report) && report.scope.is_none()).then(|| REFUSED.into())
}
/// Whether only the packages that problems cannot affect may be fixed.
fn partial(report: &Report) -> bool {
    !report.complete || report.summary.unresolved > 0
}
pub fn plan_with(
    project: &Project,
    report: &Report,
    remove_files: bool,
    native: bool,
) -> Result<Plan, String> {
    if let Some(reason) = refusal(report) {
        return Err(reason);
    }
    if !project.is_current() {
        return Err("refusing fixes: project changed since analysis".into());
    }
    let findings: Vec<_> = report.findings.iter().collect();
    let plan = plan_findings(
        project,
        report.scope.as_ref(),
        &findings,
        remove_files,
        native,
    )?;
    if partial(report) && plan.actions.is_empty() {
        return Err(REFUSED.into());
    }
    Ok(plan)
}
/// Records which findings `--fix` can change, by planning those fixes.
pub fn mark_fixable(project: &Project, report: &mut Report) {
    for finding in &mut report.findings {
        finding.fixable = false;
        finding.fix_requires.clear();
    }
    if refusal(report).is_some() {
        return;
    }
    const REMOVE: &str = "--allow-remove-files";
    const VERIFY: &str = "--verify-command";
    let attempts: [&[&str]; 4] = [&[], &[REMOVE], &[VERIFY], &[REMOVE, VERIFY]];
    for flags in attempts {
        let (remove, native) = (flags.contains(&REMOVE), flags.contains(&VERIFY));
        let pending: Vec<_> = report
            .findings
            .iter()
            .filter(|f| {
                !f.fixable
                    && (flags.is_empty()
                        || remove && f.kind == "unused_file"
                        || !remove && DEPENDENCY_KINDS.contains(&f.kind.as_str()))
            })
            .collect();
        if pending.is_empty() {
            continue;
        }
        let Ok(plan) = plan_findings(project, report.scope.as_ref(), &pending, remove, native)
        else {
            // An error stops the whole fix, whatever other flags are given.
            if flags.is_empty() {
                return;
            }
            continue;
        };
        for finding in &mut report.findings {
            let key = (
                finding.file.clone(),
                finding.kind.clone(),
                finding.name.clone(),
            );
            if !finding.fixable && plan.fixed.contains(&key) {
                finding.fixable = true;
                finding.fix_requires = flags.iter().map(|f| f.to_string()).collect();
            }
        }
    }
}
fn plan_findings(
    project: &Project,
    scope: Option<&Scope>,
    findings: &[&Finding],
    remove_files: bool,
    native: bool,
) -> Result<Plan, String> {
    let mut by_file = BTreeMap::<String, Vec<_>>::new();
    let mut skipped = BTreeMap::<String, (usize, BTreeSet<String>)>::new();
    for &finding in findings {
        if finding.severity == "error" {
            if let Some(scope) = scope
                && let Some((package, reasons)) = scope.skip(project, finding)
            {
                if fixable(finding, remove_files) {
                    let entry = skipped.entry(package).or_default();
                    entry.0 += 1;
                    entry.1.extend(reasons);
                }
                continue;
            }
            by_file
                .entry(finding.file.clone())
                .or_default()
                .push(finding);
        }
    }
    let mut plan = Plan {
        root: project.root.clone(),
        stamp: project.stamp,
        config_input: project.config_input.clone(),
        cache: project.config.cache.clone(),
        actions: Vec::new(),
        changes: Vec::new(),
        skipped: skipped
            .into_iter()
            .map(|(package, (findings, reasons))| SkippedFixes {
                package,
                findings,
                reasons: summarized(reasons),
            })
            .collect(),
        fixed: HashSet::new(),
    };
    for (file, issues) in by_file {
        let path = checked_path(&project.root, &file)?;
        let original = fs::read(&path).map_err(|e| e.to_string())?;
        if remove_files
            && issues
                .iter()
                .any(|f| f.kind == "unused_file" && f.confidence == "high")
        {
            if project.config.semantic_go
                && lang::from_path(&path) == Some(crate::model::Language::Go)
                && !native
            {
                return Err("Go semantic file removal requires --verify-command".into());
            }
            plan.fixed
                .insert((file.clone(), "unused_file".into(), file.clone()));
            plan.actions.push(FixAction {
                file: file.clone(),
                action: "remove_file".into(),
                names: vec![file.clone()],
            });
            plan.changes.push(Change {
                file,
                original,
                replacement: None,
            });
            continue;
        }
        let mut edited = Edited::new();
        let replacement = replacement_for(
            project,
            &path,
            &file,
            &original,
            &issues,
            native,
            &mut edited,
        )?;
        if let Some(replacement) = replacement.filter(|r| !edited.is_empty() && r != &original) {
            let mut names = Vec::new();
            for issue in &issues {
                if edited.contains(&(issue.kind.clone(), issue.name.clone())) {
                    plan.fixed
                        .insert((file.clone(), issue.kind.clone(), issue.name.clone()));
                    if !names.contains(&issue.name) {
                        names.push(issue.name.clone());
                    }
                }
            }
            plan.actions.push(FixAction {
                file: file.clone(),
                action: "edit".into(),
                names,
            });
            plan.changes.push(Change {
                file,
                original,
                replacement: Some(replacement),
            });
        }
    }
    Ok(plan)
}
fn fixable(finding: &crate::model::Finding, remove_files: bool) -> bool {
    match finding.kind.as_str() {
        "unused_file" => remove_files,
        kind => matches!(
            kind,
            "unused_dependency"
                | "unused_dev_dependency"
                | "unused_catalog"
                | "unused_export"
                | "unused_type"
        ),
    }
}
/// Keeps the report short when one package has many problems.
fn summarized(reasons: BTreeSet<String>) -> Vec<String> {
    let hidden = reasons.len().saturating_sub(5);
    let mut shown: Vec<_> = reasons.into_iter().take(5).collect();
    if hidden > 0 {
        shown.push(format!("{hidden} more"));
    }
    shown
}
fn replacement_for(
    project: &Project,
    path: &Path,
    file: &str,
    original: &[u8],
    issues: &[&Finding],
    native: bool,
    edited: &mut Edited,
) -> Result<Option<Vec<u8>>, String> {
    let dependencies = issues
        .iter()
        .any(|f| DEPENDENCY_KINDS.contains(&f.kind.as_str()));
    Ok(if path.file_name().is_some_and(|n| n == "package.json") {
        fix_package_json(original, issues, edited)?
    } else if path.file_name().is_some_and(|n| n == "pnpm-workspace.yaml") && dependencies {
        Some(
            fix_catalog(
                std::str::from_utf8(original).map_err(|e| e.to_string())?,
                issues,
                edited,
            )?
            .into_bytes(),
        )
    } else if native
        && dependencies
        && (path
            .file_name()
            .is_some_and(|n| n == "Cargo.toml" || n == "go.mod")
            || path.extension().is_some_and(|n| n == "rockspec"))
    {
        Some(
            fix_native_manifest(
                path,
                std::str::from_utf8(original).map_err(|e| e.to_string())?,
                issues,
                edited,
            )?
            .into_bytes(),
        )
    } else if lang::from_path(path).is_some_and(|l| l.is_typescript())
        && !project.files.iter().any(|f| f.path == path && f.compiled)
    {
        if !issues
            .iter()
            .any(|f| matches!(f.kind.as_str(), "unused_export" | "unused_type"))
        {
            None
        } else {
            Some(
                fix_exports(
                    std::str::from_utf8(original).map_err(|e| e.to_string())?,
                    file,
                    issues,
                    edited,
                )?
                .into_bytes(),
            )
        }
    } else {
        None
    })
}
fn checked_path(root: &Path, file: &str) -> Result<PathBuf, String> {
    let relative = Path::new(file);
    if relative.is_absolute()
        || relative
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return Err(format!("unsafe fix path: {file}"));
    }
    let path = root.join(relative);
    let canonical = fs::canonicalize(&path).map_err(|e| e.to_string())?;
    if canonical != path || !canonical.starts_with(root) {
        return Err(format!("refusing symlink or escaped fix target: {file}"));
    }
    Ok(path)
}
fn apply_edits(source: &str, edits: &[(std::ops::Range<usize>, String)]) -> Result<String, String> {
    let mut result = source.to_string();
    let mut edits = edits.to_vec();
    edits.sort_by_key(|(range, _)| range.start);
    if edits.windows(2).any(|pair| pair[0].0.end > pair[1].0.start) {
        return Err("overlapping source fixes".into());
    }
    for (range, replacement) in edits.into_iter().rev() {
        result.replace_range(range, &replacement);
    }
    Ok(result)
}
fn fix_exports(
    source: &str,
    file: &str,
    issues: &[&Finding],
    edited: &mut Edited,
) -> Result<String, String> {
    let record = crate::parse::parse(PathBuf::from(file), file.into(), source);
    let kind = |export: &crate::model::ExportSymbol| match export.kind {
        SymbolKind::Type => "unused_type",
        SymbolKind::Value => "unused_export",
    };
    // A type and a value can share a name; leave both alone unless both were selected.
    let mut unused: HashSet<_> = record.exports.iter().map(|e| e.name.clone()).collect();
    for export in &record.exports {
        if !has(issues, kind(export), &export.name) {
            unused.remove(&export.name);
        }
    }
    let mut parser = Parser::new();
    parser
        .set_language(&lang::grammar(record.language))
        .unwrap();
    let tree = parser.parse(source, None).unwrap();
    let mut edits = Vec::new();
    let mut c = tree.root_node().walk();
    for node in tree
        .root_node()
        .named_children(&mut c)
        .filter(|n| n.kind() == "export_statement")
    {
        if node.child_by_field_name("source").is_some() {
            continue;
        }
        let raw = &source[node.byte_range()];
        let line = node.start_position().row as u32 + 1;
        let exports: Vec<_> = record.exports.iter().filter(|e| e.line == line).collect();
        if exports.is_empty() {
            continue;
        }
        if let Some(clause) = named_child(node, "export_clause") {
            let mut cursor = clause.walk();
            let members: Vec<_> = clause
                .named_children(&mut cursor)
                .filter(|n| n.kind() == "export_specifier")
                .collect();
            let kept: Vec<_> = members
                .iter()
                .filter(|n| {
                    let name = n
                        .child_by_field_name("alias")
                        .or_else(|| n.child_by_field_name("name"))
                        .map(|n| source[n.byte_range()].trim_matches(['\'', '"']))
                        .unwrap_or("");
                    !unused.contains(name)
                })
                .map(|n| &source[n.byte_range()])
                .collect();
            if kept.len() == members.len() {
                continue;
            }
            let replacement = if kept.is_empty() {
                String::new()
            } else {
                format!("{{ {} }}", kept.join(", "))
            };
            edits.push((
                if kept.is_empty() {
                    node.byte_range()
                } else {
                    clause.byte_range()
                },
                replacement,
            ));
        } else if exports.iter().all(|e| unused.contains(e.name.as_str())) {
            if let Some(declaration) = node.child_by_field_name("declaration") {
                // Anonymous default declarations cannot safely become local declarations.
                if raw.trim_start().starts_with("export default")
                    && declaration.child_by_field_name("name").is_none()
                {
                    continue;
                }
                edits.push((node.start_byte()..declaration.start_byte(), String::new()));
            } else if let Some(value) = node.child_by_field_name("value") {
                // Retain evaluation of default expressions; skip anonymous functions/classes.
                if matches!(value.kind(), "function_expression" | "class") {
                    continue;
                }
                edits.push((node.start_byte()..value.start_byte(), String::new()));
            }
        }
    }
    let result = apply_edits(source, &edits)?;
    let updated = crate::parse::parse(PathBuf::from(file), file.into(), &result);
    if updated.parse_error {
        return Err(format!("fix would introduce syntax errors: {file}"));
    }
    let remaining: HashSet<_> = updated.exports.iter().map(|e| &e.name).collect();
    for export in record.exports {
        if unused.contains(export.name.as_str()) && !remaining.contains(&export.name) {
            edited.insert((kind(&export).into(), export.name));
        }
    }
    Ok(result)
}
fn named_child<'a>(node: Node<'a>, kind: &str) -> Option<Node<'a>> {
    let mut c = node.walk();
    node.named_children(&mut c).find(|n| n.kind() == kind)
}
fn atomic_write(
    path: &Path,
    bytes: &[u8],
    permissions: &fs::Permissions,
    create: bool,
) -> Result<(), String> {
    let tmp = path.with_extension(format!("deadwood-{}-tmp", std::process::id()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(|e| e.to_string())?;
    let result = (|| {
        file.set_permissions(permissions.clone())
            .map_err(|e| e.to_string())?;
        file.write_all(bytes).map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        if create {
            // Publish a restored deletion only if the path is still vacant.
            fs::hard_link(&tmp, path).map_err(|e| e.to_string())
        } else {
            fs::rename(&tmp, path).map_err(|e| e.to_string())
        }
    })();
    let _ = fs::remove_file(&tmp);
    result
}
pub fn apply(plan: &Plan, verify: Option<&str>) -> Result<Option<PathBuf>, String> {
    if !crate::cache::is_current(
        &plan.root,
        plan.cache.as_deref(),
        plan.stamp,
        plan.config_input.as_ref(),
    ) {
        return Err("refusing fixes: stale project snapshot".into());
    }
    for change in &plan.changes {
        let path = checked_path(&plan.root, &change.file)?;
        if fs::read(path).map_err(|e| e.to_string())? != change.original {
            return Err(format!("refusing stale fix: {}", change.file));
        }
    }
    if plan.changes.is_empty() {
        return Ok(None);
    }
    let backup_root = plan.root.join(".deadwood-backup");
    if fs::symlink_metadata(&backup_root).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err("backup directory must not be a symlink".into());
    }
    fs::create_dir_all(&backup_root).map_err(|e| e.to_string())?;
    let id = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let backup = backup_root.join(format!("{id}-{}", std::process::id()));
    fs::create_dir(&backup).map_err(|e| e.to_string())?;
    for change in &plan.changes {
        let saved = backup.join(&change.file);
        fs::create_dir_all(saved.parent().unwrap()).map_err(|e| e.to_string())?;
        fs::copy(plan.root.join(&change.file), saved).map_err(|e| e.to_string())?;
    }
    fs::write(
        backup.join("changes.json"),
        serde_json::to_vec_pretty(&plan.actions).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let mut applied = Vec::new();
    let result = (|| {
        for change in &plan.changes {
            let path = checked_path(&plan.root, &change.file)?;
            if fs::read(&path).map_err(|e| e.to_string())? != change.original {
                return Err(format!("file changed during fix: {}", change.file));
            }
            let permissions = fs::metadata(&path)
                .map_err(|e| e.to_string())?
                .permissions();
            if let Some(bytes) = &change.replacement {
                atomic_write(&path, bytes, &permissions, false)?;
            } else {
                fs::remove_file(&path).map_err(|e| e.to_string())?;
            }
            applied.push((change, permissions));
        }
        if let Some(command) = verify {
            crate::output::command(command, "", &plan.root)?;
        }
        Ok(())
    })();
    if let Err(error) = result {
        let mut errors = Vec::new();
        for (change, permissions) in applied.into_iter().rev() {
            let path = plan.root.join(&change.file);
            let unchanged = match &change.replacement {
                Some(bytes) => {
                    checked_path(&plan.root, &change.file).is_ok()
                        && fs::metadata(&path)
                            .is_ok_and(|m| m.is_file() && m.permissions() == permissions)
                        && fs::read(&path).is_ok_and(|current| current == *bytes)
                }
                None => {
                    let parent = path.parent().unwrap();
                    fs::canonicalize(parent).is_ok_and(|p| p == parent)
                        && fs::symlink_metadata(&path)
                            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
                }
            };
            if !unchanged {
                errors.push(format!(
                    "rollback refused because {} changed externally",
                    change.file
                ));
            } else if let Err(e) = atomic_write(
                &path,
                &change.original,
                &permissions,
                change.replacement.is_none(),
            ) {
                errors.push(format!("rollback {}: {e}", change.file));
            }
        }
        if !errors.is_empty() {
            return Err(format!(
                "{error}; {}; backup: {}",
                errors.join("; "),
                backup.display()
            ));
        }
        return Err(format!(
            "fix rolled back: {error}; backup: {}",
            backup.display()
        ));
    }
    Ok(Some(backup))
}

fn fix_native_manifest(
    path: &Path,
    source: &str,
    issues: &[&Finding],
    edited: &mut Edited,
) -> Result<String, String> {
    if path.file_name().is_some_and(|n| n == "Cargo.toml") {
        let value: toml::Value = toml::from_str(source).map_err(|e| e.to_string())?;
        let protected: HashSet<_> = value
            .get("features")
            .and_then(toml::Value::as_table)
            .into_iter()
            .flat_map(|m| m.values())
            .filter_map(toml::Value::as_array)
            .flatten()
            .filter_map(toml::Value::as_str)
            .map(|s| {
                s.trim_start_matches("dep:")
                    .split('/')
                    .next()
                    .unwrap_or(s)
                    .trim_end_matches('?')
                    .replace('-', "_")
            })
            .collect();
        let mut document: toml_edit::DocumentMut = source
            .parse::<toml_edit::DocumentMut>()
            .map_err(|e| e.to_string())?;
        fn remove(
            table: &mut toml_edit::Table,
            issues: &[&Finding],
            protected: &HashSet<String>,
            edited: &mut Edited,
        ) {
            for (section, kind) in [
                ("dependencies", "unused_dependency"),
                ("dev-dependencies", "unused_dev_dependency"),
                ("build-dependencies", "unused_dependency"),
            ] {
                if let Some(deps) = table
                    .get_mut(section)
                    .and_then(toml_edit::Item::as_table_mut)
                {
                    let names: Vec<_> = deps
                        .iter()
                        .map(|(n, _)| n.to_string())
                        .filter(|name| {
                            has(issues, kind, &name.replace('-', "_"))
                                && !protected.contains(&name.replace('-', "_"))
                        })
                        .collect();
                    for name in names {
                        deps.remove(&name);
                        edited.insert((kind.into(), name.replace('-', "_")));
                    }
                }
            }
        }
        remove(document.as_table_mut(), issues, &protected, edited);
        if let Some(targets) = document
            .get_mut("target")
            .and_then(toml_edit::Item::as_table_mut)
        {
            for (_, target) in targets.iter_mut() {
                if let Some(table) = target.as_table_mut() {
                    remove(table, issues, &protected, edited);
                }
            }
        }
        return Ok(document.to_string());
    }
    if path.file_name().is_some_and(|n| n == "go.mod") {
        let mut block = false;
        let mut output = String::new();
        for line in source.split_inclusive('\n') {
            let text = line.trim();
            if text.starts_with("require (") {
                block = true;
                output.push_str(line);
                continue;
            }
            if block && text == ")" {
                block = false;
                output.push_str(line);
                continue;
            }
            let dep = if block {
                Some(text)
            } else {
                text.strip_prefix("require ")
            };
            if let Some(name) = dep.and_then(|s| s.split_whitespace().next())
                && has(issues, "unused_dependency", name)
            {
                edited.insert(("unused_dependency".into(), name.to_string()));
                continue;
            }
            output.push_str(line);
        }
        return Ok(output);
    }
    let mut parser = Parser::new();
    parser
        .set_language(&lang::grammar(crate::model::Language::Lua))
        .unwrap();
    let tree = parser.parse(source, None).unwrap();
    let mut edits = Vec::new();
    fn tables<'a>(node: Node<'a>, out: &mut Vec<Node<'a>>) {
        if node.kind() == "assignment_statement" {
            out.push(node);
        }
        let mut c = node.walk();
        for child in node.named_children(&mut c) {
            tables(child, out);
        }
    }
    let mut assignments = Vec::new();
    tables(tree.root_node(), &mut assignments);
    for assignment in assignments {
        if !assignment
            .named_child(0)
            .is_some_and(|n| source[n.byte_range()].trim() == "dependencies")
        {
            continue;
        }
        let table = assignment
            .named_child(1)
            .and_then(|n| n.named_child(0))
            .filter(|n| n.kind() == "table_constructor");
        if let Some(table) = table {
            let mut c = table.walk();
            let fields: Vec<_> = table
                .named_children(&mut c)
                .filter(|n| n.kind() == "field")
                .collect();
            if fields.iter().any(|f| {
                f.child_by_field_name("name").is_some()
                    || f.child_by_field_name("value")
                        .is_none_or(|v| v.kind() != "string")
            }) {
                continue;
            }
            let kept: Vec<_> = fields
                .iter()
                .filter(|field| {
                    let raw = field
                        .child_by_field_name("value")
                        .map(|n| source[n.byte_range()].trim_matches(['\'', '"']))
                        .unwrap_or("");
                    if let Some(name) = raw.split_whitespace().next()
                        && has(issues, "unused_dependency", name)
                    {
                        edited.insert(("unused_dependency".into(), name.to_string()));
                        return false;
                    }
                    true
                })
                .map(|n| &source[n.byte_range()])
                .collect();
            if kept.len() != fields.len() {
                edits.push((table.byte_range(), format!("{{ {} }}", kept.join(", "))));
            }
        }
    }
    let result = apply_edits(source, &edits)?;
    if parser.parse(&result, None).unwrap().root_node().has_error() {
        return Err("rockspec fix introduced syntax errors".into());
    }
    Ok(result)
}

fn fix_package_json(
    original: &[u8],
    issues: &[&Finding],
    edited: &mut Edited,
) -> Result<Option<Vec<u8>>, String> {
    let mut v: serde_json::Value = serde_json::from_slice(original).map_err(|e| e.to_string())?;
    let catalogs: HashSet<_> = issues
        .iter()
        .filter(|f| f.kind == "unused_catalog")
        .filter_map(|f| {
            f.evidence
                .first()
                .and_then(|e| e.strip_prefix("catalog: "))
                .map(|ns| (ns, f.name.as_str()))
        })
        .collect();
    let mut keep = |kind: &str, name: &str, unused: bool| {
        if unused {
            edited.insert((kind.into(), name.to_string()));
        }
        !unused
    };
    for (key, kind) in [
        ("dependencies", "unused_dependency"),
        ("devDependencies", "unused_dev_dependency"),
    ] {
        if let Some(m) = v.get_mut(key).and_then(serde_json::Value::as_object_mut) {
            m.retain(|name, _| keep(kind, name, has(issues, kind, name)));
        }
    }
    for key in ["catalog", "catalogs"] {
        if let Some(m) = v.get_mut(key).and_then(serde_json::Value::as_object_mut) {
            if key == "catalog" {
                m.retain(|name, _| {
                    keep(
                        "unused_catalog",
                        name,
                        catalogs.contains(&("default", name.as_str())),
                    )
                });
            } else {
                for (namespace, catalog) in m.iter_mut() {
                    if let Some(catalog) = catalog.as_object_mut() {
                        catalog.retain(|name, _| {
                            keep(
                                "unused_catalog",
                                name,
                                catalogs.contains(&(namespace.as_str(), name.as_str())),
                            )
                        });
                    }
                }
            }
        }
    }
    Ok(if edited.is_empty() {
        None
    } else {
        Some(
            format!(
                "{}\n",
                serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?
            )
            .into_bytes(),
        )
    })
}

fn fix_catalog(source: &str, issues: &[&Finding], edited: &mut Edited) -> Result<String, String> {
    let lines: Vec<_> = source.split_inclusive('\n').collect();
    let mut offset = 0;
    let mut edits = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        for issue in issues {
            if issue.kind == "unused_catalog"
                && issue.line as usize == i + 1
                && line
                    .trim()
                    .split_once(':')
                    .is_some_and(|(key, _)| key.trim_matches(['\'', '"']) == issue.name)
            {
                edits.push((offset..offset + line.len(), String::new()));
                edited.insert((issue.kind.clone(), issue.name.clone()));
            }
        }
        offset += line.len();
    }
    apply_edits(source, &edits)
}
