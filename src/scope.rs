//! Limits incomplete analysis to the packages it could affect. A package is a directory with
//! one or more manifests. Anything that cannot be bounded blocks every fix.
use crate::{
    discover, lang,
    model::{Config, Finding, Graph, Language, ManifestKind, PackageManifest, Project},
    resolve,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    path::{Component, Path, PathBuf},
};

/// Code that can import modules but is not always scanned. Vue, Svelte and Astro components are
/// scanned, so they only matter here when they are excluded.
const COMPONENTS: &[&str] = &["vue", "svelte", "astro", "mdx", "marko", "coffee"];

/// The packages where hidden code could contradict findings, and why.
#[derive(Clone, Debug, Default)]
pub struct Scope {
    packages: Vec<PathBuf>,
    blocked: BTreeMap<usize, BTreeSet<String>>,
    /// Computed references, which could name any file in the project.
    anywhere: BTreeSet<String>,
}

struct Problem {
    file: usize,
    reason: String,
    /// Other packages this problem names or points into.
    targets: BTreeSet<usize>,
    /// Whether it could load any file, including one named by its callers.
    computed: bool,
}

impl Scope {
    /// `None` when the effect of a problem cannot be bounded.
    pub fn new(project: &Project, graph: &Graph, diagnostics: usize) -> Option<Self> {
        let mut packages: Vec<_> = project
            .manifests()
            .filter_map(|m| m.path.parent().map(Path::to_path_buf))
            .collect();
        packages.sort();
        packages.dedup();
        let mut scope = Self {
            packages,
            ..Self::default()
        };
        let problems = scope.problems(project, graph, diagnostics)?;
        let uses = scope.uses(project, graph);
        for problem in &problems {
            project.owner(problem.file)?;
            let own = scope.owners(project, problem.file);
            let mut reached = own.clone();
            reached.extend(&problem.targets);
            scope.close(&uses, &mut reached, true);
            if problem.computed {
                // Callers can pass in the names of their own files and dependencies, and
                // those of the packages they contain.
                let mut callers = own;
                scope.close(&uses, &mut callers, false);
                reached.extend(
                    callers
                        .iter()
                        .flat_map(|caller| scope.at(&scope.packages[*caller])),
                );
                scope.anywhere.insert(problem.reason.clone());
            }
            // Packages can also use what the directories above them declare.
            let above: Vec<_> = (0..scope.packages.len())
                .filter(|p| {
                    reached
                        .iter()
                        .any(|r| scope.packages[*r].starts_with(&scope.packages[*p]))
                })
                .collect();
            for package in reached.into_iter().chain(above) {
                scope.block(package, [problem.reason.clone()]);
            }
        }
        if !scope.anywhere.is_empty() {
            for package in 0..scope.packages.len() {
                if !scope.blocked.contains_key(&package)
                    && !settled(project, graph, &scope.packages[package])
                {
                    scope.block(package, scope.anywhere.clone());
                }
            }
        }
        Some(scope)
    }

    /// The package holding a finding and why it must not be fixed, if it must not.
    pub fn skip(&self, project: &Project, finding: &Finding) -> Option<(String, Vec<String>)> {
        let path = project.root.join(&finding.file);
        let file = project.files.iter().position(|f| f.path == path);
        let mut owners: BTreeSet<_> = self.nearest(&path).into_iter().collect();
        owners.extend(file.into_iter().flat_map(|f| self.owners(project, f)));
        let mut reasons: BTreeSet<_> = owners
            .iter()
            .filter_map(|p| self.blocked.get(p))
            .flatten()
            .cloned()
            .collect();
        if file.is_some() {
            reasons.extend(self.anywhere.iter().cloned());
        }
        if owners.is_empty() {
            reasons.extend(self.blocked.values().flatten().cloned());
        }
        if reasons.is_empty() {
            return None;
        }
        let package = self
            .nearest(&path)
            .and_then(|p| self.packages[p].strip_prefix(&project.root).ok())
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| ".".into());
        Some((package, reasons.into_iter().collect()))
    }

    fn block(&mut self, package: usize, reasons: impl IntoIterator<Item = String>) {
        self.blocked.entry(package).or_default().extend(reasons);
    }

    fn problems(
        &self,
        project: &Project,
        graph: &Graph,
        diagnostics: usize,
    ) -> Option<Vec<Problem>> {
        let mut problems = Vec::new();
        for (index, file) in project.files.iter().enumerate() {
            if file.language == Language::Go && project.config.semantic_go {
                continue;
            }
            for message in &file.dynamic_references {
                problems.push(Problem {
                    file: index,
                    reason: format!("{}: {message}", file.display_path),
                    targets: BTreeSet::new(),
                    computed: true,
                });
            }
            if file.parse_error {
                problems.push(Problem {
                    file: index,
                    reason: format!("{} contains syntax errors", file.display_path),
                    targets: self.named(project, index),
                    // Compiled output can differ from the source text.
                    computed: file.compiled
                        || file.language == Language::Lua
                        || file.source.contains(&*project.root.to_string_lossy())
                        || computed_reference(&file.source),
                });
            }
        }
        // A file dropped after parsing has a diagnostic but no known owner.
        if problems.len() != diagnostics {
            return None;
        }
        for unresolved in &graph.unresolved {
            let file = &project.files[unresolved.file];
            let candidates = resolve::unresolved_candidates(project, unresolved);
            let mut targets: BTreeSet<_> = candidates.iter().flat_map(|p| self.at(p)).collect();
            let name = resolve::package_name(&unresolved.raw);
            targets.extend(project.manifests().filter_map(|m| {
                (m.package_name.as_ref() == Some(&name))
                    .then(|| self.position(m))
                    .flatten()
            }));
            problems.push(Problem {
                file: unresolved.file,
                reason: format!(
                    "{}:{} could not resolve {}",
                    file.display_path, unresolved.line, unresolved.raw
                ),
                targets,
                computed: file.language == Language::Lua
                    || candidates.is_empty()
                    || candidates.iter().any(|p| unscanned(project, p)),
            });
        }
        Some(problems)
    }

    /// Packages that the text of an unparsable file names or gives a relative path to.
    fn named(&self, project: &Project, file: usize) -> BTreeSet<usize> {
        let record = &project.files[file];
        let mut found = self.relative(&record.source, &record.path);
        for manifest in project.manifests() {
            let named = names(project, manifest).iter().any(|name| {
                if record.language == Language::Rust {
                    manifest.kind == ManifestKind::Cargo && words(&record.source, name).count() > 0
                } else {
                    ['\'', '"', '`'].iter().any(|quote| {
                        record
                            .source
                            .match_indices(&format!("{quote}{name}"))
                            .any(|(at, text)| {
                                record.source[at + text.len()..].starts_with([*quote, '/'])
                            })
                    })
                }
            });
            if named {
                found.extend(self.position(manifest));
            }
        }
        found
    }

    /// Packages at the relative paths in `text` that climb out of a directory.
    fn relative(&self, text: &str, file: &Path) -> BTreeSet<usize> {
        let path_char = |c: char| c.is_alphanumeric() || "_./@-$+~".contains(c);
        let mut found = BTreeSet::new();
        let mut offset = 0;
        for token in text.split(|c| !path_char(c)) {
            let end = offset + token.len();
            let next = text[end..].chars().next();
            let quoted = text[..offset].ends_with(['\'', '"', '`']);
            offset = end + next.map_or(0, char::len_utf8);
            if !token.split('/').any(|part| part == "..") || !token.contains('/') && !quoted {
                continue;
            }
            // A path cut short by an unusual character still names its directory.
            let whole = next.is_none_or(|c| c.is_whitespace() || "'\"`),;".contains(c));
            let path = if whole {
                token
            } else {
                token.rsplit_once('/').map_or("..", |(dir, _)| dir)
            };
            found.extend(self.at(&file.with_file_name("").join(path)));
        }
        found
    }

    /// The packages each package could use: those it contains, declares, aliases or imports.
    fn uses(&self, project: &Project, graph: &Graph) -> Vec<BTreeSet<usize>> {
        let mut uses = vec![BTreeSet::new(); self.packages.len()];
        let shared = project
            .config
            .paths
            .values()
            .flatten()
            .flat_map(|p| self.at(&alias_dir(&project.root, p)))
            .collect::<BTreeSet<_>>();
        for manifest in project.manifests() {
            let Some(from) = self.position(manifest) else {
                continue;
            };
            let dir = &self.packages[from];
            let found = &mut uses[from];
            if manifest.kind == ManifestKind::Npm {
                found.extend(&shared);
            }
            let workspace = project.workspace_for(manifest);
            for alias in manifest
                .aliases
                .values()
                .chain(workspace.into_iter().flat_map(|w| w.paths.values()))
                .flatten()
            {
                found.extend(self.at(&alias_dir(dir, alias)));
            }
            found.extend(self.relative(&manifest.source, &manifest.path));
            let versions = npm_versions(manifest);
            for other in project.manifests() {
                let declared = names(project, other).iter().any(|name| {
                    manifest.dependencies.iter().any(|d| d.name == *name)
                        || versions.iter().any(|v| v.contains(name.as_str()))
                });
                if declared {
                    found.extend(self.position(other));
                }
            }
        }
        for (source, targets) in graph.edges.iter().enumerate() {
            for from in self.owners(project, source) {
                uses[from].extend(targets.iter().flat_map(|t| self.owners(project, *t)));
            }
        }
        uses
    }

    /// Adds everything the packages use, or everything that uses them, transitively.
    fn close(&self, uses: &[BTreeSet<usize>], found: &mut BTreeSet<usize>, forward: bool) {
        let mut queue: Vec<_> = found.iter().copied().collect();
        while let Some(package) = queue.pop() {
            for other in 0..self.packages.len() {
                let linked = if forward {
                    uses[package].contains(&other)
                        || self.packages[other].starts_with(&self.packages[package])
                } else {
                    uses[other].contains(&package)
                };
                if linked && found.insert(other) {
                    queue.push(other);
                }
            }
        }
    }

    fn position(&self, manifest: &PackageManifest) -> Option<usize> {
        let dir = manifest.path.parent()?;
        self.packages.iter().position(|p| p == dir)
    }

    fn nearest(&self, path: &Path) -> Option<usize> {
        (0..self.packages.len())
            .filter(|p| path.starts_with(&self.packages[*p]))
            .max_by_key(|p| self.packages[*p].components().count())
    }

    /// The package for the file's language and the closest one of any language.
    fn owners(&self, project: &Project, file: usize) -> BTreeSet<usize> {
        let owner = project.owner(file).and_then(|m| self.position(m));
        owner
            .into_iter()
            .chain(self.nearest(&project.files[file].path))
            .collect()
    }

    /// The package holding `path` and any inside it.
    fn at(&self, path: &Path) -> BTreeSet<usize> {
        let path = normalized(path);
        (0..self.packages.len())
            .filter(|p| self.packages[*p].starts_with(&path))
            .chain(self.nearest(&path))
            .collect()
    }
}

/// The names other packages use for this one.
fn names(project: &Project, manifest: &PackageManifest) -> BTreeSet<String> {
    let mut names: BTreeSet<_> = manifest
        .package_name
        .iter()
        .chain(&manifest.crate_name)
        .cloned()
        .collect();
    if manifest.kind == ManifestKind::Cargo {
        let renamed = project.manifests().flat_map(|m| &m.renamed);
        names.extend(
            renamed
                .filter(|(_, package)| manifest.package_name.as_ref() == Some(package))
                .map(|(name, _)| name.clone()),
        );
    }
    names.remove("");
    names
}

/// Version specifiers, where `npm:` and `workspace:` can name another package.
fn npm_versions(manifest: &PackageManifest) -> Vec<String> {
    if manifest.kind != ManifestKind::Npm {
        return Vec::new();
    }
    let value: serde_json::Value = serde_json::from_str(&manifest.source).unwrap_or_default();
    [
        "dependencies",
        "devDependencies",
        "peerDependencies",
        "optionalDependencies",
    ]
    .iter()
    .filter_map(|key| value.get(key)?.as_object())
    .flat_map(|m| m.values())
    .filter_map(|v| v.as_str())
    .filter(|v| v.contains(':'))
    .map(str::to_string)
    .collect()
}

fn alias_dir(dir: &Path, alias: &str) -> PathBuf {
    dir.join(match alias.split_once('*') {
        Some((prefix, _)) => prefix.rsplit_once('/').map_or("", |(dir, _)| dir),
        None => alias,
    })
}

fn normalized(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                result.pop();
            }
            other => result.push(other),
        }
    }
    result
}

/// Whether an import that matched nothing scanned leads to code that exists.
fn unscanned(project: &Project, path: &Path) -> bool {
    let path = normalized(path);
    let (Some(parent), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str()))
    else {
        return true;
    };
    let Ok(entries) = std::fs::read_dir(parent) else {
        return parent.exists();
    };
    entries.filter_map(Result::ok).any(|entry| {
        let entry = entry.path();
        let found = entry.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let matches = found
            .strip_prefix(name)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'));
        matches && (entry.is_dir() || is_code(&entry) && project.file_at(&entry).is_none())
    })
}

fn is_code(path: &Path) -> bool {
    lang::from_path(path).is_some()
        || path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| COMPONENTS.contains(&e))
}

/// Whether all code in a package is already in use, so that loading more of its files could
/// not reveal another use of a dependency.
fn settled(project: &Project, graph: &Graph, package: &Path) -> bool {
    let used: HashSet<_> = project
        .files
        .iter()
        .enumerate()
        .filter(|(i, _)| graph.reachable[*i])
        .map(|(_, f)| &f.path)
        .collect();
    let mut config = Config {
        no_gitignore: project.config.no_gitignore,
        compilers: project.config.compilers.clone(),
        ..Config::default()
    };
    for extension in COMPONENTS {
        config.compilers.entry((*extension).into()).or_default();
    }
    discover::collect_candidates(package, &project.root, &config).is_ok_and(|(files, _)| {
        files.iter().all(|f| {
            // Markdown that no framework renders is not code.
            let prose = f.extension().is_some_and(|e| e == "md");
            used.contains(f) || prose && project.file_at(f).is_none()
        })
    })
}

/// Uses of `name` in `text` as a whole identifier: the text after each.
fn words<'a>(text: &'a str, name: &'a str) -> impl Iterator<Item = &'a str> {
    let part = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    text.match_indices(name).filter_map(move |(at, _)| {
        let rest = &text[at + name.len()..];
        (!text[..at].ends_with(part) && !rest.starts_with(part)).then_some(rest)
    })
}

/// Whether text that did not parse may load a module without a literal name.
fn computed_reference(text: &str) -> bool {
    let calls = |name, mark: &str| {
        words(text, name).any(|rest| {
            let rest = skip_trivia(rest);
            let Some(arguments) = rest
                .strip_prefix(mark)
                .and_then(|r| skip_trivia(r).strip_prefix('('))
            else {
                // `require` can be passed on or renamed; static imports take no parentheses.
                return name == "require" || name == "import" && rest.starts_with('.');
            };
            !literal_argument(skip_trivia(arguments))
        })
    };
    words(text, "createRequire").next().is_some()
        || ["require", "import", "Worker", "SharedWorker"]
            .iter()
            .any(|name| calls(name, ""))
        || ["include", "include_str", "include_bytes"]
            .iter()
            .any(|name| calls(name, "!"))
}

fn literal_argument(text: &str) -> bool {
    let Some(quote) = text.chars().next().filter(|c| matches!(c, '\'' | '"')) else {
        return false;
    };
    text[1..].split_once(quote).is_some_and(|(value, rest)| {
        !value.contains(['\\', '\n']) && skip_trivia(rest).starts_with([')', ','])
    })
}

fn skip_trivia(mut text: &str) -> &str {
    loop {
        text = text.trim_start();
        let end = if text.starts_with("/*") {
            text.find("*/").map(|at| at + 2)
        } else if text.starts_with("//") {
            text.find('\n')
        } else {
            return text;
        };
        text = end.map_or("", |at| &text[at..]);
    }
}

#[cfg(test)]
mod tests {
    use super::computed_reference;

    #[test]
    fn computed_references_are_found_without_a_syntax_tree() {
        for text in [
            "import(name)",
            "import /* x */ (`./${name}`)",
            "require('./a' + name)",
            "const load = require;",
            "createRequire(url)(name)",
            "import.meta.glob(patterns)",
            "new Worker(url)",
            "include!(concat!(env!(\"OUT_DIR\"), \"/x.rs\"))",
        ] {
            assert!(computed_reference(text), "{text}");
        }
        for text in [
            "import x from './a'",
            "import('./a')",
            "require( './a' )",
            "<input required />",
            "include_str!(\"a.txt\")",
        ] {
            assert!(!computed_reference(text), "{text}");
        }
    }
}
