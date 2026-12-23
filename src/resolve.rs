use crate::{
    discover::{self, Pattern},
    model::{Graph, ImportKind, Language, PackageUse, Project, Unresolved},
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

pub fn build(project: &Project) -> Graph {
    let (roots, mut diagnostics) = discover::roots(project);
    let mut edges = vec![Vec::new(); project.files.len()];
    let mut unresolved = Vec::new();
    let mut package_uses = Vec::new();
    let mut used_packages = HashSet::new();
    let mut used_modules = HashSet::new();
    let mut resolved = HashMap::new();
    let mut rust_uses = HashMap::new();
    collect_edges(
        project,
        &mut edges,
        &mut resolved,
        &mut rust_uses,
        &mut package_uses,
        &mut unresolved,
    );
    let mut reachable = vec![false; project.files.len()];
    let mut stack: Vec<_> = roots.iter().map(|r| r.file).collect();
    while let Some(file) = stack.pop() {
        if reachable[file] {
            continue;
        }
        reachable[file] = true;
        stack.extend(edges[file].iter().copied());
    }
    package_uses.retain(|p| reachable[p.file]);
    for usage in &package_uses {
        used_packages.insert(usage.name.clone());
        used_modules.insert(usage.raw.clone());
        if project.files[usage.file].language == Language::Lua
            && let Some(provider) = lua_provider(project, usage.file, &usage.raw)
        {
            used_packages.insert(provider);
        }
    }
    unresolved.retain(|u| reachable[u.file]);

    let mut used_symbols = HashSet::new();
    let mut used_enum_members = HashSet::new();
    let mut used_namespace_members = HashSet::new();
    // Public entry exports are an API boundary. Private applications can opt in to checking them.
    for root in &roots {
        if !include_entry_exports(project, root.file) {
            for export in &project.files[root.file].exports {
                propagate_symbol(
                    project,
                    &resolved,
                    root.file,
                    &export.name,
                    &mut used_symbols,
                    &mut HashSet::new(),
                );
            }
        }
    }
    mark_imported_symbols(
        project,
        &resolved,
        &reachable,
        &mut used_symbols,
        &mut used_enum_members,
        &mut used_namespace_members,
    );
    let associated = rust_associated_uses(project, &reachable);
    for (index, file) in project
        .files
        .iter()
        .enumerate()
        .filter(|(i, f)| reachable[*i] && !f.language.is_typescript())
    {
        native_usage(
            project,
            &edges,
            &rust_uses,
            &reachable,
            index,
            &mut used_symbols,
        );
        for symbol in &file.symbols {
            let Some(owner) = &symbol.owner else {
                continue;
            };
            let used = associated.get(symbol.name.as_str()).is_some_and(|uses| {
                uses.iter().any(|(source, namespace)| {
                    namespace.is_none_or(|n| n == owner)
                        // Only `pub` items can be reached from another crate.
                        && (symbol.public
                            || project.owner(*source).map(|m| &m.path)
                                == project.owner(index).map(|m| &m.path))
                })
            });
            if used {
                used_symbols.insert((index, symbol.name.clone()));
            }
        }
    }
    diagnostics.extend(unresolved.iter().map(|u| crate::model::Diagnostic {
        kind: "unresolved_reference".into(),
        message: format!(
            "{}:{} could not resolve {}",
            project.files[u.file].display_path, u.line, u.raw
        ),
    }));
    let cycles = runtime_cycles(project, &edges, &reachable);
    let mut graph = Graph {
        semantic: Vec::new(),
        edges,
        cycles,
        unresolved,
        used_packages: used_packages.into_iter().collect(),
        used_modules: used_modules.into_iter().collect(),
        package_uses,
        used_symbols: used_symbols.into_iter().collect(),
        used_enum_members: used_enum_members.into_iter().collect(),
        used_namespace_members: used_namespace_members.into_iter().collect(),
        roots,
        reachable,
        diagnostics,
    };
    if project.config.semantic_go {
        crate::go::analyze(project, &mut graph);
    }
    graph
}

pub fn include_entry_exports(project: &Project, file: usize) -> bool {
    project
        .workspace(file)
        .and_then(|w| w.include_entry_exports)
        .unwrap_or(project.config.include_entry_exports)
}
fn exported_names(
    project: &Project,
    resolved: &HashMap<(usize, String), Vec<usize>>,
    file: usize,
    seen: &mut HashSet<usize>,
) -> Vec<String> {
    if !seen.insert(file) {
        return Vec::new();
    }
    let mut names: Vec<_> = project.files[file]
        .exports
        .iter()
        .map(|e| e.name.clone())
        .collect();
    for import in project.files[file]
        .symbol_imports
        .iter()
        .filter(|i| i.reexport && i.bindings.iter().any(|b| b.imported == "*"))
    {
        for target in resolved
            .get(&(file, import.raw.clone()))
            .into_iter()
            .flatten()
        {
            names.extend(exported_names(project, resolved, *target, seen));
        }
    }
    names.sort();
    names.dedup();
    names
}
fn propagate_symbol(
    project: &Project,
    resolved: &HashMap<(usize, String), Vec<usize>>,
    file: usize,
    name: &str,
    used: &mut HashSet<(usize, String)>,
    seen: &mut HashSet<(usize, String)>,
) {
    if !seen.insert((file, name.into())) {
        return;
    }
    used.insert((file, name.into()));
    let explicit = project.files[file].exports.iter().any(|e| e.name == name);
    for import in project.files[file]
        .symbol_imports
        .iter()
        .filter(|i| i.reexport)
    {
        for binding in &import.bindings {
            if binding.local != name && (binding.imported != "*" || explicit) {
                continue;
            }
            let original = if binding.imported == "*" {
                name
            } else {
                &binding.imported
            };
            for target in resolved
                .get(&(file, import.raw.clone()))
                .into_iter()
                .flatten()
            {
                propagate_symbol(project, resolved, *target, original, used, seen);
            }
        }
    }
}
#[allow(clippy::too_many_arguments)]
fn propagate_member(
    project: &Project,
    resolved: &HashMap<(usize, String), Vec<usize>>,
    file: usize,
    namespace: &str,
    name: &str,
    enums: &mut HashSet<(usize, String, String)>,
    namespaces: &mut HashSet<(usize, String, String)>,
    seen: &mut HashSet<usize>,
) {
    if !seen.insert(file) {
        return;
    }
    enums.insert((file, namespace.into(), name.into()));
    namespaces.insert((file, namespace.into(), name.into()));
    for import in project.files[file]
        .symbol_imports
        .iter()
        .filter(|i| i.reexport)
    {
        for binding in &import.bindings {
            if binding.local != namespace && binding.imported != "*" {
                continue;
            }
            for target in resolved
                .get(&(file, import.raw.clone()))
                .into_iter()
                .flatten()
            {
                propagate_member(
                    project,
                    resolved,
                    *target,
                    if binding.imported == "*" {
                        namespace
                    } else {
                        &binding.imported
                    },
                    name,
                    enums,
                    namespaces,
                    seen,
                );
            }
        }
    }
}

pub fn resolve_import(project: &Project, source: usize, raw: &str, kind: ImportKind) -> Vec<usize> {
    let file = &project.files[source];
    if kind == ImportKind::Resource {
        let mut pattern = PathBuf::new();
        for part in file
            .path
            .parent()
            .unwrap_or(&project.root)
            .join(raw)
            .components()
        {
            match part {
                std::path::Component::CurDir => {}
                std::path::Component::ParentDir => {
                    pattern.pop();
                }
                other => pattern.push(other.as_os_str()),
            }
        }
        let pattern = Pattern::new(&pattern.to_string_lossy());
        return project
            .files
            .iter()
            .enumerate()
            .filter(|(_, target)| pattern.matches(&target.path.to_string_lossy()))
            .map(|(i, _)| i)
            .collect();
    }
    let dir = project
        .owner(source)
        .and_then(|m| m.path.parent())
        .unwrap_or(&project.root);
    let mut candidates = Vec::new();
    match file.language {
        Language::TypeScript | Language::Tsx => {
            candidates.extend(typescript_candidates(project, source, raw, dir))
        }
        Language::Go => return go_import(project, raw, dir),
        Language::Rust => candidates.extend(rust_candidates(project, source, raw, kind, dir)),
        Language::Lua => candidates.extend(lua_candidates(project, source, raw, dir)),
    }
    let targets = scanned(project, candidates);
    if targets.is_empty()
        && file.language == Language::Rust
        && let Some(path) = raw.strip_prefix("crate::")
    {
        return rust_root_item(
            project,
            source,
            path.split("::").next().unwrap_or(path),
            dir,
        );
    }
    targets
}
/// Where a reference that matched no scanned file could have led.
pub(crate) fn unresolved_candidates(project: &Project, unresolved: &Unresolved) -> Vec<PathBuf> {
    let (source, raw) = (unresolved.file, unresolved.raw.as_str());
    let dir = project
        .owner(source)
        .and_then(|m| m.path.parent())
        .unwrap_or(&project.root);
    match project.files[source].language {
        Language::TypeScript | Language::Tsx => typescript_candidates(project, source, raw, dir),
        Language::Rust => [ImportKind::RustModule, ImportKind::RustUse]
            .into_iter()
            .flat_map(|kind| rust_candidates(project, source, raw, kind, dir))
            .collect(),
        Language::Go | Language::Lua => Vec::new(),
    }
}
fn scanned(project: &Project, candidates: Vec<PathBuf>) -> Vec<usize> {
    candidates
        .into_iter()
        .filter_map(|p| project.file_at(&p))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect()
}
fn file_candidates(base: &Path, extensions: &[&str]) -> Vec<PathBuf> {
    let mut candidates = vec![base.to_path_buf()];
    // `./leaf.js` may name leaf.ts, but `./tool.generated` is a stem, not an extension.
    let written = base.extension().and_then(|e| e.to_str());
    let replaceable = written.is_some_and(|e| {
        matches!(
            e,
            "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts"
        )
    });
    for ext in extensions {
        if replaceable {
            candidates.push(base.with_extension(ext));
        }
        let mut appended = base.as_os_str().to_owned();
        appended.push(format!(".{ext}"));
        candidates.push(appended.into());
        candidates.push(base.join(format!("index.{ext}")));
    }
    candidates
}
const TYPESCRIPT_EXTENSIONS: [&str; 9] =
    ["ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs", "d.ts"];

fn alias_match(raw: &str, pattern: &str) -> Option<String> {
    if let Some((prefix, suffix)) = pattern.split_once('*') {
        raw.strip_prefix(prefix)?
            .strip_suffix(suffix)
            .map(str::to_string)
    } else {
        (raw == pattern).then(String::new)
    }
}
fn is_local_rust_use(raw: &str) -> bool {
    raw.starts_with("crate::") || raw.starts_with("self::") || raw.starts_with("super::")
}
fn local_rust_prefix(project: &Project, source: usize, raw: &str) -> bool {
    if !project.files[source].language.eq(&Language::Rust) {
        return false;
    }
    let first = raw.split("::").next().unwrap_or(raw);
    project.files[source]
        .imports
        .iter()
        .any(|i| i.kind == ImportKind::RustModule && i.raw == first)
}
fn rust_path_attribute(source: &str, name: &str) -> Option<String> {
    let declaration = format!("mod {name}");
    let before = source.split(&declaration).next()?;
    let attr = before.rsplit("#[path").next()?;
    if !attr.contains('=') {
        return None;
    }
    attr.split('"').nth(1).map(str::to_string)
}
pub fn package_name(raw: &str) -> String {
    let raw = raw.split("::").next().unwrap_or(raw);
    if raw.starts_with('@') {
        raw.split('/').take(2).collect::<Vec<_>>().join("/")
    } else {
        raw.split('/').next().unwrap_or(raw).into()
    }
}
pub fn lua_provider(project: &Project, source: usize, module: &str) -> Option<String> {
    if let Some(name) = project.config.lua_modules.get(module) {
        return Some(name.clone());
    }
    let manifest = project.owner(source)?;
    let mappings = [
        ("luafilesystem", "lfs"),
        ("luasocket", "socket"),
        ("luasocket", "mime"),
        ("luasec", "ssl"),
        ("lua-cjson", "cjson"),
        ("luabitop", "bit"),
        ("lpeg", "lpeg"),
    ];
    manifest
        .dependencies
        .iter()
        .find(|d| {
            d.name == module
                || module.starts_with(&format!("{}.", d.name))
                || mappings.iter().any(|(rock, prefix)| {
                    d.name == *rock
                        && (module == *prefix || module.starts_with(&format!("{prefix}.")))
                })
        })
        .map(|d| d.name.clone())
}
fn runtime_cycles(project: &Project, edges: &[Vec<usize>], reachable: &[bool]) -> Vec<Vec<usize>> {
    // Reachability-equivalent SCCs; sibling Go files are one compilation unit, not import cycles.
    let mut order = Vec::new();
    let mut visited = vec![false; edges.len()];
    fn visit(i: usize, edges: &[Vec<usize>], visited: &mut [bool], order: &mut Vec<usize>) {
        if visited[i] {
            return;
        }
        visited[i] = true;
        for next in &edges[i] {
            visit(*next, edges, visited, order);
        }
        order.push(i);
    }
    let filtered: Vec<Vec<usize>> = edges
        .iter()
        .enumerate()
        .map(|(i, targets)| {
            if !reachable[i] || targets.is_empty() || project.files[i].language == Language::Go {
                return Vec::new();
            }
            let imported: HashSet<_> = project.files[i]
                .imports
                .iter()
                .filter(|import| !import.type_only)
                .flat_map(|import| resolve_import(project, i, &import.raw, import.kind))
                .collect();
            targets
                .iter()
                .copied()
                .filter(|target| reachable[*target] && imported.contains(target))
                .collect()
        })
        .collect();
    for (i, is_reachable) in reachable.iter().enumerate() {
        if *is_reachable {
            visit(i, &filtered, &mut visited, &mut order);
        }
    }
    let mut reverse = vec![Vec::new(); edges.len()];
    for (i, targets) in filtered.iter().enumerate() {
        for target in targets {
            reverse[*target].push(i);
        }
    }
    visited.fill(false);
    let mut result = Vec::new();
    while let Some(i) = order.pop() {
        if visited[i] {
            continue;
        }
        let mut group = Vec::new();
        let mut stack = vec![i];
        while let Some(i) = stack.pop() {
            if visited[i] {
                continue;
            }
            visited[i] = true;
            group.push(i);
            stack.extend(&reverse[i]);
        }
        if group.len() > 1 {
            group.sort();
            result.push(group);
        }
    }
    result
}

fn collect_edges<'a>(
    project: &'a Project,
    edges: &mut [Vec<usize>],
    resolved: &mut HashMap<(usize, String), Vec<usize>>,
    rust_uses: &mut HashMap<usize, Definitions<'a>>,
    package_uses: &mut Vec<PackageUse>,
    unresolved: &mut Vec<Unresolved>,
) {
    let modules = RustModules::new(project);
    for (source, file) in project.files.iter().enumerate() {
        if file.is_test && !project.config.include_tests {
            continue;
        }
        if file.language == Language::Rust {
            // These only add uses: a name that also matches a crate must not hide that crate.
            let (definitions, files) = modules.definitions(source);
            for target in files {
                if target != source && !edges[source].contains(&target) {
                    edges[source].push(target);
                }
            }
            rust_uses.insert(source, definitions);
        }
        for import in &file.imports {
            let local_ts =
                file.language.is_typescript() && local_typescript_use(project, source, &import.raw);
            let targets = resolve_import(project, source, &import.raw, import.kind);
            resolved.insert((source, import.raw.clone()), targets.clone());
            for target in &targets {
                if *target != source && !edges[source].contains(target) {
                    edges[source].push(*target);
                }
            }
            let asset = (targets.is_empty()
                && file.language.is_typescript()
                && (local_ts
                    || import.kind == ImportKind::Module
                    // Stylesheets named by markup or configuration.
                    || import.inferred && import.kind == ImportKind::Resource))
                .then(|| asset_file(project, source, &import.raw))
                .flatten();
            if let Some(path) = &asset {
                let mut packages = Vec::new();
                style_packages(path, &mut HashSet::new(), &mut packages);
                for raw in packages {
                    package_uses.push(PackageUse {
                        file: source,
                        line: import.line,
                        name: package_name(&raw),
                        raw,
                        resolved: false,
                        inferred: true,
                    });
                }
            }
            if file.language.is_typescript()
                && let Some(provider) = platform_module(project, source, &import.raw)
            {
                package_uses.extend(provider.iter().map(|name| PackageUse {
                    file: source,
                    line: import.line,
                    name: (*name).into(),
                    raw: (*name).into(),
                    resolved: false,
                    inferred: true,
                }));
                continue;
            }
            let package = !local_ts
                && matches!(import.kind, ImportKind::Package | ImportKind::RustUse)
                && !is_local_rust_use(&import.raw)
                && !local_rust_prefix(project, source, &import.raw)
                || file.language == Language::Lua && targets.is_empty();
            if package {
                package_uses.push(PackageUse {
                    file: source,
                    line: import.line,
                    name: if file.language == Language::Go {
                        import.raw.clone()
                    } else {
                        package_name(&import.raw)
                    },
                    raw: import.raw.clone(),
                    resolved: !targets.is_empty(),
                    inferred: import.inferred
                        || file.language == Language::Rust && rust_local_name(file, import),
                });
            }
            if local_ts && import.kind == ImportKind::Package && !import.raw.starts_with('#') {
                // A dependency on another workspace package, or one that an alias stands for.
                package_uses.push(PackageUse {
                    file: source,
                    line: import.line,
                    name: package_name(&import.raw),
                    raw: import.raw.clone(),
                    resolved: !targets.is_empty(),
                    inferred: true,
                });
            }
            let external_lua = file.language == Language::Lua
                && lua_provider(project, source, &import.raw).is_some();
            let local_rust = file.language == Language::Rust
                && import.kind != ImportKind::RustModule
                && (!targets.is_empty() || local_rust_prefix(project, source, &import.raw));
            if targets.is_empty()
                && asset.is_none()
                && !external_lua
                && !local_rust
                && !(import.inferred && file.language.is_typescript())
                && (local_ts || matches!(import.kind, ImportKind::Module | ImportKind::RustModule))
                || targets.is_empty()
                    && import.kind == ImportKind::RustUse
                    // Only use declarations require a module target. A qualified
                    // expression can name an item defined at the crate root.
                    && import.alias.is_some()
                    && import.raw.starts_with("crate::")
            {
                unresolved.push(Unresolved {
                    file: source,
                    line: import.line,
                    raw: import.raw.clone(),
                    reason: "no source target matched this reference".into(),
                });
            }
        }
        if file.language == Language::Go {
            go_siblings(project, source, edges);
        }
    }
}

/// Reachable uses of Rust associated items by name: the using file and the type named, or
/// `None` where the type is unknown. A receiver's type can come from any file, so these do
/// not depend on what the using file imports.
fn rust_associated_uses<'a>(
    project: &'a Project,
    reachable: &[bool],
) -> HashMap<&'a str, HashSet<(usize, Option<&'a str>)>> {
    let files = || {
        project
            .files
            .iter()
            .enumerate()
            .filter(|(i, f)| reachable[*i] && f.language == Language::Rust)
    };
    // Renamed types are not traced back to their definitions.
    let mut aliases = HashSet::new();
    for (_, file) in files() {
        let lines: Vec<_> = file.source.lines().collect();
        aliases.extend(
            file.symbols
                .iter()
                .filter(|s| {
                    // `type Error = ...` in an `impl` is only reachable as `Self::Error`.
                    s.owner.is_none()
                        && s.kind == crate::model::SymbolKind::Type
                        && lines
                            .get(s.line.saturating_sub(1) as usize)
                            .is_some_and(|line| line.contains(&format!("type {}", s.name)))
                })
                .map(|s| s.name.as_str()),
        );
        aliases.extend(file.imports.iter().filter_map(|i| {
            i.alias
                .as_deref()
                .filter(|a| i.kind == ImportKind::RustUse && i.raw.rsplit("::").next() != Some(a))
        }));
    }
    let mut uses: HashMap<_, HashSet<_>> = HashMap::new();
    for (index, file) in files() {
        for reference in &file.member_references {
            let namespace = reference.namespace.as_str();
            // Generic arguments may themselves contain paths.
            let namespace = namespace.split('<').next().unwrap_or(namespace);
            let name = namespace
                .trim_end_matches("::")
                .rsplit("::")
                .next()
                .map(str::trim)
                .filter(|n| !n.is_empty() && *n != "Self" && !aliases.contains(n));
            uses.entry(reference.member.as_str())
                .or_default()
                .insert((index, name));
        }
    }
    uses
}

fn native_usage(
    project: &Project,
    edges: &[Vec<usize>],
    rust_uses: &HashMap<usize, Definitions<'_>>,
    reachable: &[bool],
    index: usize,
    used_symbols: &mut HashSet<(usize, String)>,
) {
    let file = &project.files[index];
    for symbol in &file.symbols {
        let own_definitions = file
            .symbols
            .iter()
            .filter(|s| s.name == symbol.name)
            .count();
        let used_locally = file
            .symbol_references
            .iter()
            .filter(|r| *r == &symbol.name)
            .count()
            > own_definitions;
        let used_elsewhere = project.files.iter().enumerate().any(|(source, consumer)| {
            // Associated items are matched by call and type instead, not by any mention.
            if source == index
                || !reachable[source]
                || consumer.language != file.language
                || symbol.owner.is_some()
            {
                return false;
            }
            let mentioned = || {
                consumer
                    .symbol_references
                    .iter()
                    .filter(|r| *r == &symbol.name)
                    .count()
                    > consumer
                        .symbols
                        .iter()
                        .filter(|s| s.name == symbol.name)
                        .count()
            };
            if file.language == Language::Go && consumer.path.parent() == file.path.parent() {
                return mentioned();
            }
            if !edges[source].contains(&index) {
                return false;
            }
            if file.language == Language::Rust {
                if project.owner(source).map(|m| &m.path) == project.owner(index).map(|m| &m.path) {
                    return mentioned();
                }
                // Another crate must name the item, or bring its module into scope.
                return rust_uses.get(&source).is_some_and(|uses| {
                    uses.contains(&(index, Some(symbol.name.as_str())))
                        || uses.contains(&(index, None)) && mentioned()
                });
            }
            consumer
                .member_references
                .iter()
                .any(|r| !r.namespace.is_empty() && r.member == symbol.name)
        });
        if used_locally || used_elsewhere || symbol.name == "init" && file.language == Language::Go
        {
            used_symbols.insert((index, symbol.name.clone()));
        }
    }
}

fn mark_imported_symbols(
    project: &Project,
    resolved: &HashMap<(usize, String), Vec<usize>>,
    reachable: &[bool],
    used_symbols: &mut HashSet<(usize, String)>,
    used_enum_members: &mut HashSet<(usize, String, String)>,
    used_namespace_members: &mut HashSet<(usize, String, String)>,
) {
    for (index, file) in project
        .files
        .iter()
        .enumerate()
        .filter(|(i, _)| reachable[*i])
    {
        for import in &file.symbol_imports {
            let targets = resolved
                .get(&(index, import.raw.clone()))
                .cloned()
                .unwrap_or_default();
            for target in targets {
                for binding in &import.bindings {
                    if binding.imported == "*" {
                        if import.reexport && binding.local == "*" {
                            continue; // Plain export * forwards individual names on demand.
                        }
                        let mut members: Vec<_> = file
                            .member_references
                            .iter()
                            .filter(|r| r.namespace == binding.local)
                            .map(|r| r.member.clone())
                            .collect();
                        // A named namespace re-export escapes the current file.
                        if import.reexport || members.is_empty() {
                            members =
                                exported_names(project, resolved, target, &mut HashSet::new());
                        }
                        for member in members {
                            propagate_symbol(
                                project,
                                resolved,
                                target,
                                &member,
                                used_symbols,
                                &mut HashSet::new(),
                            );
                        }
                    } else {
                        propagate_symbol(
                            project,
                            resolved,
                            target,
                            &binding.imported,
                            used_symbols,
                            &mut HashSet::new(),
                        );
                        // Named re-exports require the provider binding but create no local one.
                        if import.reexport {
                            continue;
                        }
                        for reference in file
                            .member_references
                            .iter()
                            .filter(|r| r.namespace == binding.local)
                        {
                            propagate_member(
                                project,
                                resolved,
                                target,
                                &binding.imported,
                                &reference.member,
                                used_enum_members,
                                used_namespace_members,
                                &mut HashSet::new(),
                            );
                        }
                    }
                }
            }
        }
        for reference in &file.member_references {
            if file
                .enum_members
                .iter()
                .any(|m| m.namespace == reference.namespace && m.name == reference.member)
            {
                used_enum_members.insert((
                    index,
                    reference.namespace.clone(),
                    reference.member.clone(),
                ));
            }
            if file
                .namespace_members
                .iter()
                .any(|m| m.namespace == reference.namespace && m.name == reference.member)
            {
                used_namespace_members.insert((
                    index,
                    reference.namespace.clone(),
                    reference.member.clone(),
                ));
            }
        }
        if file.language.is_typescript() {
            if project.config.ignore_exports_used_in_file {
                for export in &file.exports {
                    if file
                        .symbol_references
                        .iter()
                        .filter(|r| *r == &export.name)
                        .count()
                        > 1
                    {
                        propagate_symbol(
                            project,
                            resolved,
                            index,
                            &export.name,
                            used_symbols,
                            &mut HashSet::new(),
                        );
                    }
                }
            }
            continue;
        }
    }
}

fn typescript_candidates(project: &Project, source: usize, raw: &str, dir: &Path) -> Vec<PathBuf> {
    let file = &project.files[source];
    // Bundler queries such as `?raw` select a loader, not a different file.
    let raw = raw.split('?').next().unwrap_or(raw);
    let mut candidates = Vec::new();
    if raw.starts_with('.') || Path::new(raw).is_absolute() {
        candidates.extend(file_candidates(
            &file.path.parent().unwrap_or(dir).join(raw),
            &TYPESCRIPT_EXTENSIONS,
        ));
    } else {
        let mut aliases = project
            .owner(source)
            .map(|m| m.aliases.clone())
            .unwrap_or_default();
        aliases.extend(project.config.paths.iter().map(|(k, v)| {
            (
                k.clone(),
                v.iter()
                    .map(|p| project.root.join(p).to_string_lossy().into())
                    .collect(),
            )
        }));
        if let Some(w) = project.workspace(source) {
            aliases.extend(w.paths.iter().map(|(k, v)| {
                (
                    k.clone(),
                    v.iter()
                        .map(|p| dir.join(p).to_string_lossy().into())
                        .collect(),
                )
            }));
        }
        for (pattern, values) in aliases {
            if let Some(capture) = alias_match(raw, &pattern) {
                for value in values {
                    candidates.extend(file_candidates(
                        &dir.join(value.replace('*', &capture)),
                        &TYPESCRIPT_EXTENSIONS,
                    ));
                }
            }
        }
        for manifest in project
            .manifests()
            .filter(|m| m.kind == crate::model::ManifestKind::Npm)
        {
            let Some(name) = &manifest.package_name else {
                continue;
            };
            if raw == name {
                let base = manifest.path.parent().unwrap_or(&project.root);
                for entry in &manifest.entries {
                    let entry = Pattern::new(entry);
                    for (i, target) in project.files.iter().enumerate() {
                        if target
                            .path
                            .strip_prefix(base)
                            .is_ok_and(|p| entry.matches(&p.to_string_lossy()))
                        {
                            candidates.push(project.files[i].path.clone());
                        }
                    }
                }
                if manifest.entries.is_empty() {
                    candidates.extend(file_candidates(
                        &base.join("src/index"),
                        &["ts", "tsx", "js"],
                    ));
                }
            } else if let Some(subpath) = raw.strip_prefix(&format!("{name}/")) {
                candidates.extend(npm_subpath(project, manifest, subpath));
            }
        }

        if raw.starts_with('#')
            && let Ok(value) = discover::read_jsonc(&dir.join("package.json"))
            && let Some(imports) = value.get("imports").and_then(serde_json::Value::as_object)
        {
            for (pattern, value) in imports {
                if let Some(capture) = alias_match(raw, pattern) {
                    let targets: Vec<_> = match value {
                        serde_json::Value::String(s) => vec![s.as_str()],
                        serde_json::Value::Object(m) => {
                            m.values().filter_map(serde_json::Value::as_str).collect()
                        }
                        _ => Vec::new(),
                    };
                    for target in targets {
                        candidates.extend(file_candidates(
                            &dir.join(target.replace('*', &capture)),
                            &["ts", "tsx", "js"],
                        ));
                    }
                }
            }
        }
    }
    candidates
}

/// Packages behind a module that a runtime or framework provides, or `None` for other modules.
fn platform_module(project: &Project, source: usize, raw: &str) -> Option<&'static [&'static str]> {
    let within = |prefix: &str| {
        raw.strip_prefix(prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    if raw.starts_with("cloudflare:") {
        return Some(&["@cloudflare/workers-types", "wrangler"]);
    }
    if raw == "bun" || raw.starts_with("bun:") {
        return Some(&["bun", "@types/bun", "bun-types"]);
    }
    // Bundler plugins make these up; no package or file can have such a name.
    if raw.starts_with("virtual:") {
        return Some(&[]);
    }
    let (framework, uses): (&str, &'static [&'static str]) = if raw.starts_with("astro:") {
        ("astro", &["astro"])
    } else if ["$app", "$env", "$service-worker"].into_iter().any(within) {
        ("@sveltejs/kit", &["@sveltejs/kit"])
    } else if ["#imports", "#app", "#components", "#build"]
        .into_iter()
        .any(within)
    {
        ("nuxt", &["nuxt"])
    } else {
        return None;
    };
    let path = &project.files[source].path;
    if framework == "astro" && path.extension().is_some_and(|e| e == "astro") {
        return Some(uses);
    }
    project
        .manifests()
        .filter(|m| {
            m.kind == crate::model::ManifestKind::Npm
                && m.path.parent().is_some_and(|dir| path.starts_with(dir))
        })
        .any(|m| m.dependencies.iter().any(|d| d.name == framework))
        .then_some(uses)
}

/// An existing file that is imported but is not source deadwood can parse.
fn asset_file(project: &Project, source: usize, raw: &str) -> Option<PathBuf> {
    let dir = project
        .owner(source)
        .and_then(|m| m.path.parent())
        .unwrap_or(&project.root);
    let query = raw.split_once('?').map_or("", |(_, query)| query);
    let opaque = query.split('&').any(|q| matches!(q, "raw" | "url"));
    typescript_candidates(project, source, raw, dir)
        .into_iter()
        .filter(|path| path.is_file())
        .find(|path| {
            // Unscanned code can hide imports, so it stays unresolved and keeps blocking fixes.
            let code = crate::lang::from_path(path).is_some()
                || path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| matches!(e, "mdx" | "marko" | "coffee"));
            opaque || !code
        })
}
/// Packages loaded by a stylesheet and the local stylesheets it imports.
fn style_packages(path: &Path, seen: &mut HashSet<PathBuf>, packages: &mut Vec<String>) {
    let style = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e, "css" | "scss" | "sass" | "less" | "pcss" | "postcss"));
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.into());
    if !style || !seen.insert(path.clone()) {
        return;
    }
    let source = fs::read_to_string(&path).unwrap_or_default();
    for target in style_targets(&source) {
        let local = path.parent().unwrap_or(&path).join(target);
        for file in style_files(&local) {
            style_packages(&file, seen, packages);
        }
        // An abbreviated name can also be a package, so a local match does not rule it out.
        if !target.starts_with(['.', '/']) && !target.contains(':') && !local.is_file() {
            packages.push(target.into());
        }
    }
}

/// What a stylesheet's rules load.
pub(crate) fn style_targets(source: &str) -> Vec<&str> {
    let mut found = Vec::new();
    for rule in source.split('@').skip(1) {
        let rule = rule.split([';', '\n']).next().unwrap_or(rule);
        let Some((name, rest)) = rule.split_once(char::is_whitespace) else {
            continue;
        };
        if !matches!(name, "import" | "use" | "forward" | "plugin" | "reference") {
            continue;
        }
        // Only `@import` takes a list; later strings in other rules are configuration.
        let limit = if name == "import" { usize::MAX } else { 1 };
        let mut targets: Vec<_> = rest
            .split(['"', '\''])
            .skip(1)
            .step_by(2)
            .take(limit)
            .collect();
        if targets.is_empty() {
            targets.extend(rest.split(['(', ')']).nth(1));
        }
        for target in targets {
            let target = target.trim().trim_start_matches('~');
            if !target.is_empty() {
                found.push(target);
            }
        }
    }
    // Bundlers also resolve fonts and images inside packages.
    for rest in source.split("url(").skip(1) {
        let target = rest.split(')').next().unwrap_or(rest);
        let target = target
            .trim()
            .trim_matches(['"', '\''])
            .trim_start_matches('~');
        if target.contains('/') && !target.starts_with(['.', '/', '#']) && !target.contains(':') {
            found.push(target);
        }
    }
    found
}

/// Files a stylesheet import can name, including omitted extensions and Sass partials.
fn style_files(path: &Path) -> Vec<PathBuf> {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str()))
    else {
        return Vec::new();
    };
    let mut files = vec![path.to_path_buf(), parent.join(format!("_{name}"))];
    for extension in ["scss", "sass", "css", "less"] {
        for stem in [name.into(), format!("_{name}")] {
            files.push(parent.join(format!("{stem}.{extension}")));
        }
        for stem in ["index", "_index"] {
            files.push(path.join(format!("{stem}.{extension}")));
        }
    }
    files.retain(|file| file.is_file());
    files
}

/// Whether a path's first segment can name something in scope other than a crate.
fn rust_local_name(file: &crate::model::FileRecord, import: &crate::model::Import) -> bool {
    let first = import.raw.split("::").next().unwrap_or(&import.raw);
    first.starts_with(|c: char| c.is_ascii_uppercase())
        || file.symbols.iter().any(|s| s.name == first)
        || file.source.contains(&format!("macro_rules! {first}"))
        || file.imports.iter().any(|other| {
            other.kind == ImportKind::RustUse
                && other.raw != import.raw
                && (other.alias.as_deref() == Some(first)
                    || import.alias.is_none() && module_glob(&other.raw))
        })
}

/// A module glob can bring any name into scope for expressions; an enum glob cannot.
fn module_glob(raw: &str) -> bool {
    raw.strip_suffix("::*").is_some_and(|path| {
        !path
            .rsplit("::")
            .next()
            .unwrap_or(path)
            .starts_with(|c: char| c.is_ascii_uppercase())
    })
}

/// Files that define or re-export `name` at the root of the crate containing `source`.
fn rust_root_item(project: &Project, source: usize, name: &str, dir: &Path) -> Vec<usize> {
    let path = &project.files[source].path;
    let harness = ["tests", "examples", "benches"]
        .iter()
        .map(|d| dir.join(d))
        .find(|d| path.starts_with(d));
    let base = rust_root_dir(project, source, dir);
    let entries = project
        .owner(source)
        .into_iter()
        .flat_map(|m| m.entries.iter().chain(&m.library))
        .map(|entry| dir.join(entry))
        .collect::<Vec<_>>();
    let mut queue: Vec<usize> = (0..project.files.len())
        .filter(|i| {
            let file = &project.files[*i].path;
            let Some(parent) = file.parent() else {
                return false;
            };
            match &harness {
                Some(top) => parent == top || file.ends_with("main.rs") && path.starts_with(parent),
                None => {
                    parent == base
                        && (file.ends_with("lib.rs")
                            || file.ends_with("main.rs")
                            || entries.contains(file))
                }
            }
        })
        .collect();
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    while let Some(index) = queue.pop() {
        if !seen.insert(index) {
            continue;
        }
        let file = &project.files[index];
        let module = file
            .imports
            .iter()
            .any(|i| i.kind == ImportKind::RustModule && i.raw == name);
        if module {
            found.extend(resolve_import(project, index, name, ImportKind::RustModule));
        }
        if module
            || file.symbols.iter().any(|s| s.name == name)
            || file.imports.iter().any(|i| {
                i.kind == ImportKind::RustUse && !i.nested && i.alias.as_deref() == Some(name)
            })
        {
            found.push(index);
            continue;
        }
        for glob in file.imports.iter().filter(|i| {
            i.kind == ImportKind::RustUse && !i.nested && i.alias.as_deref() == Some("*")
        }) {
            let first = glob.raw.split("::").next().unwrap_or(&glob.raw);
            let raw = if local_rust_prefix(project, index, &glob.raw) {
                format!("self::{}", glob.raw)
            } else {
                glob.raw.clone()
            };
            let targets = scanned(
                project,
                rust_candidates(project, index, &raw, ImportKind::RustUse, dir),
            );
            // Names behind a root glob over an enum, inline module or other crate cannot be enumerated here.
            if targets.is_empty() && !matches!(first, "std" | "core" | "alloc") {
                found.push(index);
            }
            queue.extend(targets);
        }
    }
    if found.is_empty() {
        // #[macro_export] places a macro at the crate root wherever it is defined.
        let definition = format!("macro_rules! {name}");
        found.extend((0..project.files.len()).filter(|i| {
            let file = &project.files[*i];
            file.language == Language::Rust
                && project.owner(*i).map(|m| &m.path) == project.owner(source).map(|m| &m.path)
                && file.source.contains(&definition)
        }));
    }
    found
}

/// Files with the item named in them, or `None` where a path names the module itself.
type Definitions<'a> = HashSet<(usize, Option<&'a str>)>;

/// The state of following one path, or several from the same file.
struct Walk<'a> {
    origin: usize,
    seen: HashSet<(usize, Vec<&'a str>, bool)>,
    /// Files whose globs are being resolved.
    busy: Vec<usize>,
}

impl Walk<'_> {
    fn new(origin: usize) -> Self {
        Self {
            origin,
            seen: HashSet::new(),
            busy: Vec::new(),
        }
    }
}

/// The module tree declared by `mod name;` items.
struct RustModules<'a> {
    project: &'a Project,
    /// Library roots by the name other crates use.
    crates: HashMap<&'a str, usize>,
    /// Library roots by Cargo package name.
    packages: HashMap<&'a str, usize>,
    /// Dependency names that stand for another package, for each file and across manifests.
    renamed: Vec<Option<&'a BTreeMap<String, String>>>,
    shared: HashMap<&'a str, &'a str>,
    children: HashMap<(usize, &'a str), Vec<usize>>,
    parents: HashMap<usize, Vec<usize>>,
}

impl<'a> RustModules<'a> {
    fn new(project: &'a Project) -> Self {
        let mut children = HashMap::new();
        let mut parents: HashMap<_, Vec<_>> = HashMap::new();
        for (index, file) in project.files.iter().enumerate() {
            for import in &file.imports {
                if import.kind != ImportKind::RustModule {
                    continue;
                }
                let targets = resolve_import(project, index, &import.raw, import.kind);
                for target in &targets {
                    parents.entry(*target).or_default().push(index);
                }
                children.insert((index, import.raw.as_str()), targets);
            }
        }
        let (mut crates, mut packages) = (HashMap::new(), HashMap::new());
        for (file, manifest) in rust_libraries(project) {
            crates.extend(manifest.crate_name.as_deref().map(|name| (name, file)));
            packages.extend(manifest.package_name.as_deref().map(|name| (name, file)));
        }
        let renamed = (0..project.files.len())
            .map(|file| project.owner(file).map(|m| &m.renamed))
            .collect();
        let shared = project
            .manifests()
            .flat_map(|m| &m.renamed)
            .map(|(name, package)| (name.as_str(), package.as_str()))
            .collect();
        Self {
            project,
            crates,
            packages,
            renamed,
            shared,
            children,
            parents,
        }
    }

    /// What the paths in `source` name, following globs and re-exports: everything its `use`
    /// declarations bring into scope and items named elsewhere, then every file involved.
    fn definitions(&self, source: usize) -> (Definitions<'a>, HashSet<usize>) {
        let record = &self.project.files[source];
        let (mut found, mut named) = (HashSet::new(), HashSet::new());
        let (mut walk, mut walk_named) = (Walk::new(source), Walk::new(source));
        for import in &record.imports {
            if import.kind == ImportKind::RustUse {
                let path: Vec<_> = import.raw.split("::").collect();
                if import.alias.is_some() {
                    self.follow(source, &path, true, &mut walk, &mut found);
                } else {
                    self.follow(source, &path, true, &mut walk_named, &mut named);
                }
            }
        }
        let imported: HashSet<_> = record
            .imports
            .iter()
            .filter(|i| i.kind == ImportKind::RustUse)
            .filter_map(|i| i.alias.as_deref())
            .collect();
        // Paths below an imported name are recorded only as member references.
        for reference in &record.member_references {
            let namespace = reference.namespace.as_str();
            let first = namespace.split("::").next().unwrap_or(namespace);
            if first.starts_with(|c: char| c.is_ascii_lowercase()) && imported.contains(first) {
                let path: Vec<_> = namespace
                    .split("::")
                    .chain([reference.member.as_str()])
                    .collect();
                self.follow(source, &path, true, &mut walk_named, &mut named);
            }
        }
        let files = found.iter().chain(&named).map(|(file, _)| *file).collect();
        // Mentioning a module in a longer path does not bring its items into scope.
        found.extend(named.into_iter().filter(|(_, name)| name.is_some()));
        (found, files)
    }

    /// The library that `name` refers to in the package holding `file`.
    fn library(&self, file: usize, name: &str) -> Option<usize> {
        if let Some(package) = self.renamed[file].and_then(|renamed| renamed.get(name)) {
            return self.packages.get(package.as_str()).copied();
        }
        // `name.workspace = true` takes its package from the workspace root.
        self.crates
            .get(name)
            .or_else(|| self.packages.get(self.shared.get(name)?))
            .copied()
    }

    /// Collects what `path` names from `file`: a module's file, or an item and its file.
    /// Only the first segment of a path as written (`leading`) can name another crate.
    fn follow(
        &self,
        file: usize,
        path: &[&'a str],
        leading: bool,
        walk: &mut Walk<'a>,
        found: &mut Definitions<'a>,
    ) {
        // Re-exports can refer to each other, growing the path each time round.
        if path.len() > 16 || !walk.seen.insert((file, path.to_vec(), leading)) {
            return;
        }
        let Some((name, rest)) = path.split_first() else {
            found.insert((file, None));
            return;
        };
        let modules = match *name {
            "self" => vec![file],
            "super" => self.parents.get(&file).cloned().unwrap_or_default(),
            "crate" => self.roots(file),
            _ => self
                .children
                .get(&(file, *name))
                .cloned()
                .unwrap_or_default(),
        };
        if !modules.is_empty() || matches!(*name, "self" | "super" | "crate") {
            for module in modules {
                self.follow(module, rest, false, walk, found);
            }
            return;
        }
        let record = &self.project.files[file];
        let uses = record.imports.iter().filter(|i| {
            // Uses inside a body or inline module are only in scope for that file's own paths.
            i.kind == ImportKind::RustUse && i.alias.is_some() && (!i.nested || file == walk.origin)
        });
        let (globs, named): (Vec<_>, Vec<_>) = uses.partition(|i| i.raw.ends_with('*'));
        if *name == "*" {
            found.insert((file, None));
        } else {
            let mut matched = record.symbols.iter().any(|s| s.name == *name);
            if matched {
                found.insert((file, Some(*name)));
            }
            for import in named {
                // `use name;` names a crate, so following it as an alias would lead back here.
                if import.alias.as_deref() == Some(*name) && !(leading && import.raw == *name) {
                    matched = true;
                    let path: Vec<_> = import.raw.split("::").chain(rest.iter().copied()).collect();
                    self.follow(file, &path, true, walk, found);
                }
            }
            if matched {
                return;
            }
            if leading && let Some(library) = self.library(file, name) {
                self.follow(library, rest, false, walk, found);
            }
        }
        // Resolving a glob's own path must not expand the globs beside it, or every unknown
        // name would try all their combinations.
        if walk.busy.contains(&file) {
            return;
        }
        let mut modules = HashSet::new();
        walk.busy.push(file);
        let seen = std::mem::take(&mut walk.seen);
        for glob in globs {
            let prefix = glob.raw.trim_end_matches('*').trim_end_matches("::");
            let prefix: Vec<_> = prefix.split("::").filter(|part| !part.is_empty()).collect();
            walk.seen.clear();
            self.follow(file, &prefix, true, walk, &mut modules);
        }
        walk.seen = seen;
        walk.busy.pop();
        for (module, item) in modules {
            if item.is_none() {
                self.follow(module, path, false, walk, found);
            }
        }
    }

    fn roots(&self, file: usize) -> Vec<usize> {
        let mut seen = HashSet::new();
        let mut roots = Vec::new();
        let mut stack = vec![file];
        while let Some(index) = stack.pop() {
            if seen.insert(index) {
                match self.parents.get(&index) {
                    Some(parents) => stack.extend(parents),
                    None => roots.push(index),
                }
            }
        }
        roots
    }
}

fn rust_libraries(
    project: &Project,
) -> impl Iterator<Item = (usize, &crate::model::PackageManifest)> {
    project
        .files
        .iter()
        .enumerate()
        .filter_map(|(index, file)| {
            let manifest = project.owner(index)?;
            let library = manifest.library.as_ref()?;
            let path = manifest
                .path
                .parent()
                .unwrap_or(&project.root)
                .join(library);
            (file.language == Language::Rust && path == file.path).then_some((index, manifest))
        })
}

/// What Rust library crates expose to other crates.
pub(crate) struct RustApi<'a> {
    project: &'a Project,
    modules: HashSet<usize>,
    items: HashSet<(usize, &'a str)>,
    /// Exposed types by the manifest of their crate, since any file can hold their methods.
    types: HashSet<(&'a Path, &'a str)>,
}

impl<'a> RustApi<'a> {
    pub(crate) fn new(project: &'a Project) -> Self {
        let mut api = Self {
            project,
            modules: HashSet::new(),
            items: HashSet::new(),
            types: HashSet::new(),
        };
        let mut stack: Vec<_> = rust_libraries(project).map(|(file, _)| file).collect();
        if stack.is_empty() {
            return api;
        }
        let tree = RustModules::new(project);
        while let Some(file) = stack.pop() {
            if !api.modules.insert(file) {
                continue;
            }
            for import in project.files[file].imports.iter().filter(|i| i.public) {
                if import.kind == ImportKind::RustModule {
                    stack.extend(
                        tree.children
                            .get(&(file, import.raw.as_str()))
                            .into_iter()
                            .flatten(),
                    );
                    continue;
                }
                if import.kind != ImportKind::RustUse {
                    continue;
                }
                // A glob exposes the public contents of the module it names.
                let raw = import.raw.trim_end_matches('*').trim_end_matches("::");
                let path: Vec<_> = raw.split("::").collect();
                let mut found = HashSet::new();
                tree.follow(file, &path, true, &mut Walk::new(file), &mut found);
                for (target, name) in found {
                    match name {
                        // Items are not tied to the inline module that holds them.
                        Some(name) if !inline_module(&project.files[target], name) => {
                            api.items.insert((target, name));
                        }
                        _ => stack.push(target),
                    }
                }
            }
        }
        for (index, file) in project.files.iter().enumerate() {
            let Some(manifest) = project.owner(index) else {
                continue;
            };
            for symbol in &file.symbols {
                if symbol.kind == crate::model::SymbolKind::Type
                    && symbol.public
                    && api.exposes(index, symbol)
                {
                    api.types.insert((&manifest.path, &symbol.name));
                }
            }
        }
        api
    }

    pub(crate) fn exposes(&self, file: usize, symbol: &crate::model::SymbolDefinition) -> bool {
        self.modules.contains(&file)
            || match &symbol.owner {
                Some(owner) => self
                    .project
                    .owner(file)
                    .is_some_and(|m| self.types.contains(&(m.path.as_path(), owner.as_str()))),
                None => self.items.contains(&(file, symbol.name.as_str())),
            }
    }
}

fn inline_module(file: &crate::model::FileRecord, name: &str) -> bool {
    file.symbols.iter().any(|s| {
        s.name == name
            && s.contract
            && file
                .source
                .lines()
                .nth(s.line.saturating_sub(1) as usize)
                .is_some_and(|line| line.contains(&format!("mod {name}")))
    })
}

fn rust_candidates(
    project: &Project,
    source: usize,
    raw: &str,
    kind: ImportKind,
    dir: &Path,
) -> Vec<PathBuf> {
    let file = &project.files[source];
    let mut candidates = Vec::new();
    if kind == ImportKind::RustModule {
        let parent = file.path.parent().unwrap_or(dir);
        let base = rust_module_dir(project, source, dir);
        candidates.extend([
            base.join(format!("{raw}.rs")),
            base.join(raw).join("mod.rs"),
        ]);
        // #[path] is relative to the declaring source file.
        if let Some(path) = rust_path_attribute(&file.source, raw) {
            candidates.push(parent.join(path));
        }
    } else {
        let raw = raw
            .split("::{")
            .next()
            .unwrap_or(raw)
            .split(" as ")
            .next()
            .unwrap_or(raw);
        let parts: Vec<_> = raw.split("::").collect();
        let mut base = rust_root_dir(project, source, dir);
        let mut start = 0;
        if parts.first() == Some(&"crate") {
            start = 1;
        } else if parts.first() == Some(&"self") {
            base = rust_module_dir(project, source, dir);
            start = 1;
        } else if parts.first() == Some(&"super") {
            base = rust_module_dir(project, source, dir);
            while parts.get(start) == Some(&"super") {
                base = base.parent().unwrap_or(dir).to_path_buf();
                start += 1;
            }
        } else if let Some(manifest) = project.manifests().find(|m| {
            m.kind == crate::model::ManifestKind::Cargo
                && m.package_name.as_deref() == parts.first().copied()
        }) {
            let parent = manifest.path.parent().unwrap_or(dir);
            base = manifest
                .library
                .as_ref()
                .and_then(|lib| parent.join(lib).parent().map(Path::to_path_buf))
                .unwrap_or_else(|| parent.join("src"));
            start = 1;
        }
        for part in parts.iter().skip(start) {
            base = base.join(part);
            candidates.extend([base.with_extension("rs"), base.join("mod.rs")]);
        }
    }
    candidates
}

fn lua_candidates(project: &Project, source: usize, raw: &str, dir: &Path) -> Vec<PathBuf> {
    let file = &project.files[source];
    let mut candidates = Vec::new();
    if raw.ends_with(".lua") || raw.contains('/') {
        candidates.extend([dir.join(raw), file.path.parent().unwrap_or(dir).join(raw)]);
    } else {
        let module = raw.replace('.', "/");
        let mut paths = vec![
            "?.lua".to_string(),
            "?/init.lua".to_string(),
            "lua/?.lua".to_string(),
            "lua/?/init.lua".to_string(),
        ];
        paths.extend(project.config.lua_paths.clone());
        for pattern in paths {
            candidates.push(dir.join(pattern.replace('?', &module)));
        }
        if let Some(path) = project
            .owner(source)
            .and_then(|m| m.provided_modules.get(raw))
            && path.ends_with(".lua")
        {
            candidates.push(dir.join(path));
        }
    }
    candidates
}

fn go_import(project: &Project, raw: &str, dir: &Path) -> Vec<usize> {
    for manifest in project
        .manifests()
        .filter(|m| m.kind == crate::model::ManifestKind::Go)
    {
        let Some(module) = &manifest.package_name else {
            continue;
        };
        let suffix = if raw == module {
            Some("")
        } else {
            raw.strip_prefix(&format!("{module}/"))
        };
        if let Some(suffix) = suffix {
            let base = manifest.path.parent().unwrap_or(dir).join(suffix);
            return project
                .files
                .iter()
                .enumerate()
                .filter(|(_, f)| {
                    f.language == Language::Go
                        && f.path.parent() == Some(base.as_path())
                        && (!f.is_test || project.config.include_tests)
                })
                .map(|(i, _)| i)
                .collect();
        }
    }
    Vec::new()
}

fn go_siblings(project: &Project, source: usize, edges: &mut [Vec<usize>]) {
    let file = &project.files[source];
    for (target, sibling) in project.files.iter().enumerate() {
        if sibling.language == Language::Go
            && sibling.path.parent() == file.path.parent()
            && sibling.package == file.package
            && (!sibling.is_test || project.config.include_tests)
            && target != source
            && !edges[source].contains(&target)
        {
            edges[source].push(target);
        }
    }
}

fn npm_subpath(
    project: &Project,
    manifest: &crate::model::PackageManifest,
    subpath: &str,
) -> Vec<PathBuf> {
    let dir = manifest.path.parent().unwrap_or(&project.root);
    let value: serde_json::Value = serde_json::from_str(&manifest.source).unwrap_or_default();
    let Some(exports) = value.get("exports").and_then(serde_json::Value::as_object) else {
        return file_candidates(&dir.join(subpath), &["ts", "tsx", "js"]);
    };
    let mut candidates = Vec::new();
    for (key, value) in exports {
        let Some(capture) = alias_match(&format!("./{subpath}"), key) else {
            continue;
        };
        let mut targets = Vec::new();
        discover::collect_strings(value, &mut targets, true);
        for target in targets {
            let pattern = discover::map_source_entry(
                &target.replace('*', &capture),
                &manifest.source_dir,
                manifest.output_dir.as_deref(),
            );
            let pattern = Pattern::new(&pattern);
            candidates.extend(
                project
                    .files
                    .iter()
                    .filter(|f| {
                        f.path
                            .strip_prefix(dir)
                            .is_ok_and(|p| pattern.matches(&p.to_string_lossy()))
                    })
                    .map(|f| f.path.clone()),
            );
        }
    }
    candidates
}
fn local_typescript_use(project: &Project, source: usize, raw: &str) -> bool {
    raw.starts_with('#')
        || Path::new(raw).is_absolute()
        || project
            .config
            .paths
            .keys()
            .any(|p| alias_match(raw, p).is_some())
        || project
            .owner(source)
            .is_some_and(|m| m.aliases.keys().any(|p| alias_match(raw, p).is_some()))
        || project
            .workspace(source)
            .is_some_and(|m| m.paths.keys().any(|p| alias_match(raw, p).is_some()))
        || project.manifests().any(|m| {
            m.kind == crate::model::ManifestKind::Npm
                && m.package_name.as_deref() == Some(package_name(raw).as_str())
        })
}

fn rust_module_dir(project: &Project, source: usize, dir: &Path) -> PathBuf {
    let file = &project.files[source];
    let parent = file.path.parent().unwrap_or(dir);
    let name = file.path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    if matches!(name, "lib" | "main" | "mod" | "build")
        || parent == dir.join("tests")
        || project
            .owner(source)
            .is_some_and(|m| m.entries.iter().any(|e| dir.join(e) == file.path))
    {
        parent.into()
    } else {
        parent.join(name)
    }
}
fn rust_root_dir(project: &Project, source: usize, dir: &Path) -> PathBuf {
    project
        .owner(source)
        .into_iter()
        .flat_map(|m| m.entries.iter().chain(&m.library))
        .filter_map(|entry| dir.join(entry).parent().map(Path::to_path_buf))
        .filter(|base| project.files[source].path.starts_with(base))
        .max_by_key(|base| base.components().count())
        .unwrap_or_else(|| dir.join("src"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn package_names_preserve_scopes() {
        assert_eq!(super::package_name("lodash/map"), "lodash");
        assert_eq!(super::package_name("@scope/pkg/subpath"), "@scope/pkg");
    }
}
