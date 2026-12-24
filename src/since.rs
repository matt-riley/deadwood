//! Limits a report to what changed since a git ref.
use crate::{
    go::Temporary,
    model::{OutputDiagnostic, Project, Report, SinceSummary},
};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

/// The changed files are read once, so files that `--fix` edits later do not count as changed.
pub struct Since {
    git_ref: String,
    merge_base: String,
    repository: PathBuf,
    changed: HashSet<PathBuf>,
    earlier: Option<Result<HashSet<String>, String>>,
}

impl Since {
    pub fn new(git_ref: &str, project: &Project) -> Result<Self, String> {
        if git_ref.is_empty() || git_ref.starts_with('-') {
            return Err(format!("invalid git ref for --since: {git_ref:?}"));
        }
        let top = git(&project.root, &["rev-parse", "--show-toplevel"], &[]).map_err(|e| {
            format!(
                "--since needs a git repository at {}: {e}",
                project.root.display()
            )
        })?;
        let repository = fs::canonicalize(line(&top)).map_err(|e| e.to_string())?;
        let commit = git(
            &repository,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{git_ref}^{{commit}}"),
            ],
            &[],
        )
        .map_err(|_| format!("unknown git ref for --since: {git_ref}"))?;
        let base = git(&repository, &["merge-base", "HEAD", &line(&commit)], &[]).map_err(|_| {
            format!(
                "HEAD and {git_ref} have no common commit; a shallow clone needs its full history for --since"
            )
        })?;
        let merge_base = line(&base);
        let mut changed = HashSet::new();
        for args in [
            &[
                "diff",
                "--name-only",
                "--no-renames",
                "--no-ext-diff",
                "-z",
                &merge_base,
                "--",
            ][..],
            &["ls-files", "--others", "--exclude-standard", "-z"],
        ] {
            let output = git(&repository, args, &[])?;
            changed.extend(
                output
                    .split(|byte| *byte == 0)
                    .filter(|path| !path.is_empty())
                    .map(|path| repository.join(String::from_utf8_lossy(path).as_ref())),
            );
        }
        Ok(Self {
            git_ref: git_ref.into(),
            merge_base,
            repository,
            changed,
            earlier: None,
        })
    }

    /// Keeps findings in changed files, and those elsewhere that the merge base did not have.
    /// `scan` analyses a directory that holds the merge base; it runs at most once.
    pub fn filter(
        &mut self,
        project: &Project,
        report: &mut Report,
        input: &Path,
        scan: impl FnOnce(&Path) -> Result<(Project, Report), String>,
    ) -> Result<(), String> {
        let in_changed = |file: &str| self.changed.contains(&project.root.join(file));
        if self.earlier.is_none()
            && !self.changed.is_empty()
            && report.findings.iter().any(|f| !in_changed(&f.file))
        {
            self.earlier = Some(self.earlier_ids(project, report.complete, input, scan)?);
        }
        let before = report.findings.len();
        report.findings.retain(|f| {
            in_changed(&f.file) || matches!(&self.earlier, Some(Ok(ids)) if !ids.contains(&f.id))
        });
        if let Some(Err(reason)) = &self.earlier {
            report.diagnostics.push(OutputDiagnostic {
                kind: "since_comparison".into(),
                message: format!(
                    "only changed files are reported, because {} could not be compared: {reason}",
                    self.git_ref
                ),
            });
        }
        report.since = Some(SinceSummary {
            git_ref: self.git_ref.clone(),
            merge_base: self.merge_base.clone(),
            changed_files: self.changed.len(),
            hidden: before - report.findings.len(),
        });
        Ok(())
    }

    /// The outer error is a failure to run; the inner one says why the comparison is unusable.
    fn earlier_ids(
        &self,
        project: &Project,
        complete: bool,
        input: &Path,
        scan: impl FnOnce(&Path) -> Result<(Project, Report), String>,
    ) -> Result<Result<HashSet<String>, String>, String> {
        let temporary = Temporary::new()?;
        let directory = fs::canonicalize(&temporary.0).map_err(|e| e.to_string())?;
        let tree = directory.join("tree");
        // An index of its own leaves the user's index and working tree alone.
        let index = directory.join("index");
        let environment = [("GIT_INDEX_FILE", index.as_path())];
        git(
            &self.repository,
            &["read-tree", &self.merge_base],
            &environment,
        )?;
        fs::create_dir(&tree).map_err(|e| e.to_string())?;
        git(
            &self.repository,
            &[
                "checkout-index",
                "--all",
                &format!("--prefix={}/", tree.display()),
            ],
            &environment,
        )?;
        let input = fs::canonicalize(input).map_err(|e| e.to_string())?;
        let moved = |path: &Path| path.strip_prefix(&self.repository).map(|p| tree.join(p));
        let (Ok(input), Ok(root)) = (moved(&input), moved(&project.root)) else {
            return Ok(Err("the scanned path is outside the repository".into()));
        };
        if !input.exists() {
            return Ok(Ok(HashSet::new()));
        }
        // Gitignore rules only apply inside something that looks like a repository.
        fs::create_dir(tree.join(".git")).map_err(|e| e.to_string())?;
        // Use today's settings, so that only code changes make a difference.
        let config = project.root.join("deadwood.toml");
        let earlier_config = root.join("deadwood.toml");
        if fs::symlink_metadata(&earlier_config).is_ok() {
            fs::remove_file(&earlier_config).map_err(|e| e.to_string())?;
        }
        if config.exists() && root.is_dir() {
            fs::copy(&config, &earlier_config).map_err(|e| e.to_string())?;
        }
        #[cfg(unix)]
        for directory in project
            .manifests()
            .filter_map(|m| m.path.parent())
            .chain(std::iter::once(self.repository.as_path()))
        {
            // Installed packages hold inherited tsconfig files and binary names.
            let installed = directory.join("node_modules");
            if let Ok(link) = moved(&installed)
                && installed.is_dir()
                && link.parent().is_some_and(Path::is_dir)
                && fs::symlink_metadata(&link).is_err()
            {
                std::os::unix::fs::symlink(&installed, &link).map_err(|e| e.to_string())?;
            }
        }
        Ok(scan(&input).and_then(|(earlier, report)| {
            if earlier.root != root {
                return Err("the project root has moved".into());
            }
            if complete && !report.complete {
                return Err("its analysis is incomplete".into());
            }
            Ok(report.findings.into_iter().map(|f| f.id).collect())
        }))
    }
}

fn line(output: &[u8]) -> String {
    String::from_utf8_lossy(output)
        .trim_end_matches(['\r', '\n'])
        .into()
}

fn git(directory: &Path, args: &[&str], environment: &[(&str, &Path)]) -> Result<Vec<u8>, String> {
    let mut command = Command::new("git");
    command.arg("-C").arg(directory).args(args);
    // Hooks set these for their own repository.
    for name in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_PREFIX"] {
        command.env_remove(name);
    }
    let output = command
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_LFS_SKIP_SMUDGE", "1")
        .envs(environment.iter().copied())
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        return Err(format!("git {}: {}", args[0], error.trim()));
    }
    Ok(output.stdout)
}
