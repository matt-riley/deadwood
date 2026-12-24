use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Language {
    TypeScript,
    Tsx,
    Go,
    Rust,
    Lua,
}

impl Language {
    pub fn is_typescript(self) -> bool {
        matches!(self, Self::TypeScript | Self::Tsx)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImportKind {
    Module,
    Package,
    RustModule,
    Resource,
    RustUse,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Import {
    #[serde(default)]
    pub public: bool,
    #[serde(default)]
    pub type_only: bool,
    /// Read from an unexpanded token tree: proves a use, never a missing declaration.
    #[serde(default)]
    pub inferred: bool,
    /// A Rust use inside an inline module or body, so not in scope at the file's root.
    #[serde(default)]
    pub nested: bool,
    pub raw: String,
    pub alias: Option<String>,
    pub line: u32,
    pub kind: ImportKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SymbolKind {
    Value,
    Type,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExportSymbol {
    pub name: String,
    pub line: u32,
    pub kind: SymbolKind,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExportAlias {
    pub source: String,
    pub alias: String,
    pub line: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SymbolDefinition {
    #[serde(default)]
    pub contract: bool,
    /// The type or trait whose Rust `impl` or `trait` block directly holds this item.
    #[serde(default)]
    pub owner: Option<String>,
    pub name: String,
    pub public: bool,
    pub line: u32,
    pub kind: SymbolKind,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SymbolBinding {
    pub imported: String,
    pub local: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SymbolImport {
    pub raw: String,
    pub reexport: bool,
    pub bindings: Vec<SymbolBinding>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MemberReference {
    /// Empty for a Rust method call, whose receiver type is not known.
    pub namespace: String,
    pub member: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EnumMember {
    pub namespace: String,
    pub name: String,
    pub line: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NamespaceMember {
    pub namespace: String,
    pub name: String,
    pub line: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileRecord {
    #[serde(default)]
    pub suppressions: Vec<(u32, Option<String>)>,
    #[serde(default)]
    pub class_members: Vec<NamespaceMember>,
    #[serde(default)]
    pub dynamic_references: Vec<String>,
    #[serde(default)]
    pub compiled: bool,
    pub path: PathBuf,
    pub source: String,
    pub display_path: String,
    pub language: Language,
    pub imports: Vec<Import>,
    pub exports: Vec<ExportSymbol>,
    pub export_aliases: Vec<ExportAlias>,
    pub symbols: Vec<SymbolDefinition>,
    pub symbol_references: Vec<String>,
    pub symbol_imports: Vec<SymbolImport>,
    pub member_references: Vec<MemberReference>,
    pub enum_members: Vec<EnumMember>,
    pub namespace_members: Vec<NamespaceMember>,
    pub package: Option<String>,
    pub has_main: bool,
    pub parse_error: bool,
    pub is_test: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ManifestKind {
    #[default]
    Npm,
    Cargo,
    Go,
    Lua,
}

#[derive(Clone, Debug)]
pub struct Dependency {
    pub name: String,
    pub kind: &'static str,
    pub line: u32,
}

#[derive(Clone, Debug, Default)]
pub struct CatalogEntry {
    pub namespace: String,
    pub name: String,
    pub line: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CatalogReference {
    pub namespace: String,
    pub name: String,
    pub line: u32,
}

#[derive(Clone, Debug, Default)]
pub struct PackageManifest {
    pub library: Option<String>,
    /// The name Rust code uses for this package's library.
    pub crate_name: Option<String>,
    /// Cargo dependencies declared under another name, by the name Rust code uses.
    pub renamed: BTreeMap<String, String>,
    pub source: String,
    pub private: bool,
    pub aliases: BTreeMap<String, Vec<String>>,
    pub source_dir: String,
    pub output_dir: Option<String>,
    pub provided_modules: BTreeMap<String, String>,
    pub development_entries: Vec<String>,
    pub kind: ManifestKind,
    pub path: PathBuf,
    pub package_name: Option<String>,
    pub entries: Vec<String>,
    pub dependencies: Vec<Dependency>,
    pub optional_peers: Vec<String>,
    pub binaries: Vec<String>,
    /// The script line that first invokes each of `binaries`.
    pub binary_lines: BTreeMap<String, u32>,
    /// Files a deployment platform runs, relative to the project root.
    pub platform_entries: Vec<String>,
    /// Packages that configuration files name or imply.
    pub configured_packages: Vec<String>,
    /// Whether tsconfig leaves out the DOM, so that Node supplies globals such as `console`.
    pub no_dom: bool,
    pub catalog_path: Option<PathBuf>,
    pub catalog_entries: Vec<CatalogEntry>,
    pub catalog_references: Vec<CatalogReference>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Rule {
    #[default]
    Error,
    Warn,
    Off,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct WorkspaceConfig {
    pub entries: Vec<String>,
    pub project: Vec<String>,
    pub exclude: Vec<String>,
    pub paths: BTreeMap<String, Vec<String>>,
    pub ignore_dependencies: Vec<String>,
    pub ignore_unresolved: Vec<String>,
    pub include_entry_exports: Option<bool>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub entries: Vec<String>,
    pub project: Vec<String>,
    pub exclude: Vec<String>,
    pub include_tests: bool,
    pub production: bool,
    pub strict: bool,
    pub include_entry_exports: bool,
    pub ignore_exports_used_in_file: bool,
    pub include: Vec<String>,
    pub ignore_dependencies: Vec<String>,
    pub ignore_binaries: Vec<String>,
    pub ignore_unresolved: Vec<String>,
    pub ignore_members: Vec<String>,
    pub ignore_issues: BTreeMap<String, Vec<String>>,
    pub rules: BTreeMap<String, Rule>,
    pub tags: Vec<String>,
    pub paths: BTreeMap<String, Vec<String>>,
    pub workspaces: BTreeMap<String, WorkspaceConfig>,
    pub ignore_workspaces: Vec<String>,
    pub lua_paths: Vec<String>,
    pub lua_modules: BTreeMap<String, String>,
    pub features: Vec<String>,
    pub all_features: bool,
    pub no_default_features: bool,
    pub go_tags: Vec<String>,
    pub target: Option<String>,
    pub plugins: Vec<String>,
    pub no_gitignore: bool,
    pub compilers: BTreeMap<String, String>,
    #[serde(skip)]
    pub allow_compilers: bool,
    #[serde(skip)]
    pub semantic_go: bool,
    #[serde(skip)]
    pub go_downloads: bool,
    #[serde(skip)]
    pub go_timeout: Option<u64>,
    #[serde(skip)]
    pub cache: Option<PathBuf>,
}

#[derive(Clone, Debug)]
pub struct Project {
    pub stamp: u64,
    pub config_input: Option<(PathBuf, u64)>,
    pub root: PathBuf,
    pub files: Vec<FileRecord>,
    pub manifest: Option<PackageManifest>,
    pub additional_manifests: Vec<PackageManifest>,
    pub config: Config,
    pub diagnostics: Vec<Diagnostic>,
    pub(crate) lookup: OnceLock<Arc<Lookup>>,
}

/// Answers about `Project::files`, worked out on first use once discovery has settled them.
#[derive(Debug)]
pub(crate) struct Lookup {
    paths: HashMap<PathBuf, usize>,
    /// Other spellings of paths, which imports ask about repeatedly.
    aliases: Mutex<HashMap<PathBuf, Option<usize>>>,
    /// The position in `Project::manifests` of the package that owns each file.
    owners: Vec<Option<usize>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PackageUse {
    pub file: usize,
    pub line: u32,
    pub name: String,
    pub raw: String,
    pub resolved: bool,
    /// Keeps a dependency alive without being evidence that it is undeclared.
    pub inferred: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Graph {
    pub semantic: Vec<crate::semantic::SemanticGraph>,
    pub edges: Vec<Vec<usize>>,
    pub cycles: Vec<Vec<usize>>,
    pub unresolved: Vec<Unresolved>,
    pub used_packages: Vec<String>,
    pub package_uses: Vec<PackageUse>,
    pub used_modules: Vec<String>,
    pub used_symbols: Vec<(usize, String)>,
    pub used_enum_members: Vec<(usize, String, String)>,
    pub used_namespace_members: Vec<(usize, String, String)>,
    pub roots: Vec<Root>,
    pub reachable: Vec<bool>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Root {
    pub file: usize,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Unresolved {
    pub file: usize,
    pub line: u32,
    pub raw: String,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Diagnostic {
    pub kind: String,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Report {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub analysis: Vec<crate::semantic::AnalysisSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fixes: Vec<FixAction>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_fixes: Vec<SkippedFixes>,
    /// What incomplete analysis could affect, or `None` if that is not known.
    #[serde(skip)]
    pub scope: Option<crate::scope::Scope>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub traces: Vec<Trace>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<BaselineSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<SinceSummary>,
    pub v: u8,
    pub complete: bool,
    pub ok: bool,
    pub summary: Summary,
    pub findings: Vec<Finding>,
    pub diagnostics: Vec<OutputDiagnostic>,
    pub dropped: Dropped,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Summary {
    pub files: usize,
    pub roots: usize,
    pub reachable_files: usize,
    pub unused_files: usize,
    pub unused_dependencies: usize,
    pub unresolved: usize,
    pub parse_errors: usize,
    /// Every selected finding, including any withheld by the token budget.
    #[serde(default)]
    pub by_kind: BTreeMap<String, usize>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Finding {
    /// Derived from the kind, file and name, so it survives edits elsewhere in the file.
    #[serde(default)]
    pub id: String,
    pub kind: String,
    pub severity: String,
    pub file: String,
    pub line: u32,
    pub name: String,
    pub confidence: String,
    pub message: String,
    pub evidence: Vec<String>,
    /// Whether `--fix` can change it, given any flags in `fix_requires`.
    #[serde(default)]
    pub fixable: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fix_requires: Vec<String>,
}

/// A finding recorded in a baseline file. Only the id is matched; the rest is for readers.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BaselineEntry {
    pub id: String,
    pub kind: String,
    pub file: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BaselineSummary {
    pub suppressed: usize,
    pub stale: usize,
    /// May be cut short by the token budget, unlike `stale`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stale_entries: Vec<BaselineEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SinceSummary {
    #[serde(rename = "ref")]
    pub git_ref: String,
    pub merge_base: String,
    pub changed_files: usize,
    /// Findings left out because the changes did not cause them.
    pub hidden: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OutputDiagnostic {
    pub kind: String,
    pub message: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Dropped {
    pub not_shown: usize,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub by_kind: BTreeMap<String, usize>,
}

impl Project {
    pub fn is_current(&self) -> bool {
        crate::cache::is_current(
            &self.root,
            self.config.cache.as_deref(),
            self.stamp,
            self.config_input.as_ref(),
        )
    }

    pub fn manifests(&self) -> impl Iterator<Item = &PackageManifest> {
        self.manifest.iter().chain(self.additional_manifests.iter())
    }

    pub fn owner(&self, file: usize) -> Option<&PackageManifest> {
        self.manifests().nth(self.lookup().owners[file]?)
    }

    /// The scanned file that `path` leads to, following symlinks and `..`.
    pub(crate) fn file_at(&self, path: &Path) -> Option<usize> {
        let lookup = self.lookup();
        // Scanned paths are canonical, so an exact match needs no look at the disk.
        if let Some(index) = lookup.paths.get(path) {
            return Some(*index);
        }
        let mut aliases = lookup.aliases.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(index) = aliases.get(path) {
            return *index;
        }
        let index = std::fs::canonicalize(path)
            .ok()
            .and_then(|canonical| lookup.paths.get(&canonical).copied());
        aliases.insert(path.to_path_buf(), index);
        index
    }

    fn lookup(&self) -> &Lookup {
        self.lookup.get_or_init(|| {
            Arc::new(Lookup {
                aliases: Mutex::default(),
                paths: self
                    .files
                    .iter()
                    .enumerate()
                    .map(|(index, file)| (file.path.clone(), index))
                    .collect(),
                owners: self.files.iter().map(|f| self.owner_index(f)).collect(),
            })
        })
    }

    pub(crate) fn owner_for(&self, record: &FileRecord) -> Option<&PackageManifest> {
        self.manifests().nth(self.owner_index(record)?)
    }

    fn owner_index(&self, record: &FileRecord) -> Option<usize> {
        self.manifests()
            .enumerate()
            .filter(|(_, m)| {
                m.matches(record.language)
                    && record.path.starts_with(&self.root)
                    && m.path
                        .parent()
                        .is_some_and(|dir| record.path.starts_with(dir))
            })
            .max_by_key(|(_, m)| m.path.components().count())
            .map(|(index, _)| index)
    }

    pub fn workspace(&self, file: usize) -> Option<&WorkspaceConfig> {
        self.workspace_for(self.owner(file)?)
    }

    pub(crate) fn workspace_for(&self, manifest: &PackageManifest) -> Option<&WorkspaceConfig> {
        let dir = manifest.path.parent()?.strip_prefix(&self.root).ok()?;
        let name = if dir.as_os_str().is_empty() {
            ".".to_string()
        } else {
            dir.to_string_lossy().replace('\\', "/")
        };
        self.config
            .workspaces
            .iter()
            .filter(|(pattern, _)| crate::discover::matches_pattern(&name, pattern))
            .max_by_key(|(pattern, _)| pattern.len())
            .map(|(_, config)| config)
    }
}
impl PackageManifest {
    pub fn matches(&self, language: Language) -> bool {
        matches!(
            (self.kind, language),
            (ManifestKind::Npm, Language::TypeScript | Language::Tsx)
                | (ManifestKind::Go, Language::Go)
                | (ManifestKind::Cargo, Language::Rust)
                | (ManifestKind::Lua, Language::Lua)
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Trace {
    pub kind: String,
    pub file: String,
    pub name: String,
    pub references: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FixAction {
    pub file: String,
    pub action: String,
    pub names: Vec<String>,
}

/// Findings in one package left alone because incomplete analysis could contradict them.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SkippedFixes {
    pub package: String,
    pub findings: usize,
    pub reasons: Vec<String>,
}
