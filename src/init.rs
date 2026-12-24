//! Writes a starter `deadwood.toml` with settings detected from the project.
use crate::{
    discover,
    go::Temporary,
    model::{Graph, Language, Project},
    resolve,
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Debug, Serialize)]
pub struct Starter {
    pub v: u8,
    pub path: PathBuf,
    pub replaced: bool,
    pub languages: BTreeMap<&'static str, usize>,
    pub packages: usize,
    /// Entry points found without configuration. None means that `entries` must be filled in.
    pub entries: Vec<String>,
    pub exclude: Vec<String>,
    pub plugins: Vec<String>,
}

pub fn write(input: &Path, force: bool) -> Result<Starter, String> {
    let input =
        fs::canonicalize(input).map_err(|e| format!("cannot read {}: {e}", input.display()))?;
    if !input.is_dir() {
        return Err(format!("{} is not a directory", input.display()));
    }
    let path = discover::project_root(&input).join("deadwood.toml");
    let replaced = fs::symlink_metadata(&path).is_ok();
    if replaced && !force {
        return Err(format!(
            "{} already exists; use --force to replace it",
            path.display()
        ));
    }
    // Detection starts from the defaults, not from a file that is about to be replaced.
    let temporary = Temporary::new()?;
    let defaults = temporary.0.join("deadwood.toml");
    fs::write(&defaults, "").map_err(|e| e.to_string())?;
    let project = discover::discover(&input, Some(&defaults), true)?;
    let graph = resolve::build(&project);
    let (text, starter) = starter(&project, &graph, path, replaced);
    let failed = |e: std::io::Error| format!("cannot write {}: {e}", starter.path.display());
    let mut options = fs::OpenOptions::new();
    if force {
        options.write(true).create(true).truncate(true);
    } else {
        options.write(true).create_new(true);
    }
    let mut file = options.open(&starter.path).map_err(failed)?;
    file.write_all(text.as_bytes()).map_err(failed)?;
    Ok(starter)
}

fn starter(project: &Project, graph: &Graph, path: PathBuf, replaced: bool) -> (String, Starter) {
    let mut languages = BTreeMap::new();
    for file in &project.files {
        *languages.entry(language(file.language)).or_default() += 1;
    }
    let packages = project.manifests().count();
    let entries: Vec<_> = graph
        .roots
        .iter()
        .filter(|r| r.reason != "test entry" && !r.reason.starts_with("fallback"))
        .map(|r| (project.files[r.file].display_path.clone(), &r.reason))
        .collect();
    let exclude = fixtures(project, graph);
    let plugins = plugins(project);

    let counts: Vec<_> = languages.iter().map(|(k, n)| format!("{k}: {n}")).collect();
    let mut text = format!(
        "# Deadwood settings. Every key is optional; the README describes them all.\n\
         # Detected {packages} package(s) and these source files: {}.\n\n",
        if counts.is_empty() {
            "none".into()
        } else {
            counts.join(", ")
        }
    );
    if entries.is_empty() {
        text.push_str(
            "# No entry points were found. List the files where execution starts, or every\n\
             # result will be incomplete.\n# entries = [\"src/main.ts\"]\n",
        );
    } else {
        text.push_str("# Entry points found without any settings:\n");
        for (file, reason) in entries.iter().take(10) {
            text.push_str(&format!("#   {} ({reason})\n", quoted(file)));
        }
        if entries.len() > 10 {
            text.push_str(&format!("#   and {} more\n", entries.len() - 10));
        }
        text.push_str(
            "# Adding any here stops conventional TypeScript and Lua names such as src/index.ts\n\
             # from counting by themselves, so list those too.\n# entries = [\"scripts/*.ts\"]\n",
        );
    }
    text.push_str("\n# Paths to leave out of the scan.\n");
    if exclude.is_empty() {
        text.push_str("# exclude = [\"generated\"]\n");
    } else {
        text.push_str(&format!("exclude = {}\n", list(&exclude)));
    }
    if !plugins.is_empty() {
        text.push_str(&format!(
            "\n# Conventions to follow for entry points.\nplugins = {}\n",
            list(&plugins)
        ));
    }
    text.push_str(
        "\n# Set to false to leave tests out.\ninclude_tests = true\n\
         \n# Dependencies that are used in ways the source does not show.\n\
         # ignore_dependencies = [\"@types/**\"]\n\
         \n# Severity by issue type: error, warn or off.\n\
         # [rules]\n# unused_export = \"warn\"\n",
    );
    let starter = Starter {
        v: 1,
        path,
        replaced,
        languages,
        packages,
        entries: entries.into_iter().map(|(file, _)| file).collect(),
        exclude,
        plugins,
    };
    (text, starter)
}

fn language(language: Language) -> &'static str {
    match language {
        Language::TypeScript | Language::Tsx => "TypeScript/JavaScript",
        Language::Go => "Go",
        Language::Rust => "Rust",
        Language::Lua => "Lua",
    }
}

/// Fixture directories, which often hold dead code on purpose, unless other code imports them.
fn fixtures(project: &Project, graph: &Graph) -> Vec<String> {
    let directory = |path: &str| {
        let parts: Vec<_> = path.split('/').collect();
        let end = parts[..parts.len() - 1]
            .iter()
            .position(|part| matches!(*part, "fixtures" | "__fixtures__" | "testdata"))?;
        Some(parts[..=end].join("/"))
    };
    let owners: Vec<_> = project
        .files
        .iter()
        .map(|f| directory(&f.display_path))
        .collect();
    let mut found: BTreeSet<_> = owners.iter().flatten().cloned().collect();
    for (source, targets) in graph.edges.iter().enumerate() {
        for target in targets {
            if owners[source] != owners[*target]
                && let Some(directory) = &owners[*target]
            {
                found.remove(directory);
            }
        }
    }
    // `exclude` takes globs, so a name with special characters would need care to match.
    found.retain(|directory| !directory.contains(['*', '?', '[', '{', '!']));
    found.into_iter().collect()
}

fn plugins(project: &Project) -> Vec<String> {
    let lua = || project.files.iter().filter(|f| f.language == Language::Lua);
    let love = lua().any(|f| {
        matches!(f.display_path.as_str(), "main.lua" | "conf.lua") && f.source.contains("love.")
    });
    let neovim = lua().any(|f| {
        ["plugin/", "after/"]
            .iter()
            .any(|directory| f.display_path.starts_with(directory))
    });
    [("love", love), ("neovim", neovim)]
        .into_iter()
        .filter(|(_, found)| *found)
        .map(|(name, _)| name.into())
        .collect()
}

fn quoted(text: &str) -> String {
    toml::Value::from(text).to_string().replace('\n', "\\n")
}
fn list(items: &[String]) -> String {
    toml::Value::from(items.to_vec()).to_string()
}

impl Starter {
    pub fn text(&self) -> String {
        let mut lines = vec![format!(
            "{} {}",
            if self.replaced { "replaced" } else { "wrote" },
            self.path.display()
        )];
        for (language, files) in &self.languages {
            lines.push(format!("{language}: {files} files"));
        }
        if self.entries.is_empty() {
            lines.push("no entry points found: add `entries` before relying on a scan".into());
        } else {
            lines.push(format!("{} entry points found", self.entries.len()));
        }
        for (key, values) in [("exclude", &self.exclude), ("plugins", &self.plugins)] {
            if !values.is_empty() {
                lines.push(format!("{key}: {}", values.join(", ")));
            }
        }
        lines.join("\n")
    }
}
