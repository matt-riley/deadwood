use clap::{Parser, ValueEnum};
use deadwood_cli::{
    baseline::{self, Baseline},
    discover, explain,
    model::{Graph, Project, Report},
    output, report, resolve,
    since::Since,
};
use std::{
    path::{Path, PathBuf},
    process::ExitCode,
    time::Instant,
};

#[derive(Debug, Parser)]
#[command(
    name = "deadwood",
    version,
    about = "Find unused files, dependencies and symbols in TypeScript, Go, Rust and Lua",
    after_help = "Commands, given as the first argument:\n  \
        deadwood init [PATH]            Write a starter deadwood.toml\n  \
        deadwood explain <ID|KIND>      Explain a finding or an issue type\n\n\
        To scan a directory with one of those names, write it as ./init."
)]
struct Cli {
    /// Project directory to scan, or a file in it to scan that file's directory
    #[arg(default_value = ".")]
    path: PathBuf,
    /// Output format
    #[arg(long,value_enum,default_value_t=Format::Json)]
    format: Format,
    /// Limit JSON output to about this many tokens, at four bytes each; 0 means no limit
    #[arg(long, default_value_t = 4000)]
    max_tokens: usize,
    /// Scan tests even if the configuration leaves them out
    #[arg(long, conflicts_with = "exclude_tests")]
    include_tests: bool,
    /// Leave tests out of the scan
    #[arg(long)]
    exclude_tests: bool,
    /// Check every issue type, and the exports of entry files
    #[arg(long)]
    all: bool,
    /// Use this configuration file instead of deadwood.toml in the project root
    #[arg(long)]
    config: Option<PathBuf>,
    /// Leave out findings recorded in this file, and fail only on the others
    #[arg(long, value_name = "FILE")]
    baseline: Option<PathBuf>,
    /// Record the current findings in this file for --baseline
    #[arg(long, value_name = "FILE", conflicts_with_all = ["baseline", "since", "workspace", "fix", "watch"])]
    write_baseline: Option<PathBuf>,
    /// Report only findings in files changed since the merge base with this git ref, and findings
    /// elsewhere that the merge base did not have (this scans the merge base too)
    #[arg(long, value_name = "GIT_REF")]
    since: Option<String>,
    /// Lowest severity that makes the exit status 1; `high` needs an error with high confidence
    #[arg(long,value_enum,default_value_t=FailOn::Error)]
    fail_on: FailOn,
    /// Leave out tests and development dependencies
    #[arg(long)]
    production: bool,
    /// Like --production, and stop workspaces using their parent's dependencies
    #[arg(long)]
    strict: bool,
    /// Report unused exports of entry files and libraries too
    #[arg(long)]
    include_entry_exports: bool,
    /// Check only these issue types, separated by commas
    #[arg(long, value_delimiter = ',')]
    include: Vec<String>,
    /// Skip these issue types, separated by commas
    #[arg(long, value_delimiter = ',')]
    exclude: Vec<String>,
    /// Report only packages with this name or directory; takes globs, and `!` to leave out
    #[arg(long, short = 'W')]
    workspace: Vec<String>,
    /// Scan files that gitignore rules leave out
    #[arg(long)]
    no_gitignore: bool,
    /// Add the references to every file, export and dependency to the report
    #[arg(long)]
    trace: bool,
    /// Add the references to files matching this path or glob
    #[arg(long)]
    trace_file: Option<String>,
    /// Add the references to exports with this name
    #[arg(long)]
    trace_export: Option<String>,
    /// Add the references to this dependency
    #[arg(long)]
    trace_dependency: Option<String>,
    /// Print scan counts and entry points to stderr
    #[arg(long)]
    debug: bool,
    /// Print the time taken by each stage to stderr
    #[arg(long)]
    performance: bool,
    /// Print the total time taken to stderr
    #[arg(long)]
    duration: bool,
    /// Print memory use to stderr
    #[arg(long)]
    memory: bool,
    /// Apply safe fixes to the reported errors, after backing up the files
    #[arg(long, conflicts_with = "watch")]
    fix: bool,
    /// Show what --fix would change without writing anything
    #[arg(long, requires = "fix")]
    dry_run: bool,
    /// Let --fix delete unused files
    #[arg(long, requires = "fix")]
    allow_remove_files: bool,
    /// Run this command after --fix and undo the fixes if it fails; needed to edit Cargo.toml, go.mod and rockspecs
    #[arg(long, requires = "fix")]
    verify_command: Option<String>,
    /// Keep parsed files in .deadwood-cache to speed up later scans
    #[arg(long)]
    cache: bool,
    /// Keep the parse cache in this directory
    #[arg(long)]
    cache_location: Option<PathBuf>,
    /// Scan again whenever a file changes
    #[arg(long)]
    watch: bool,
    /// Stop --watch after this many scans
    #[arg(long, hide = true)]
    watch_count: Option<usize>,
    /// Milliseconds between checks for changes with --watch
    #[arg(long, default_value_t = 200)]
    watch_interval: u64,
    /// Pass the JSON report through this command before output; can be repeated
    #[arg(long)]
    preprocessor: Vec<String>,
    /// Print the output of this command, which gets the JSON report on stdin
    #[arg(long)]
    reporter: Option<String>,
    /// Allow the commands under [compilers] in the configuration to run
    #[arg(long)]
    allow_compilers: bool,
    /// Cargo features to enable, separated by commas
    #[arg(long, value_delimiter = ',')]
    features: Vec<String>,
    /// Enable every Cargo feature
    #[arg(long)]
    all_features: bool,
    /// Leave out default Cargo features
    #[arg(long)]
    no_default_features: bool,
    /// Go build tags to enable, separated by commas
    #[arg(long, value_delimiter = ',')]
    go_tags: Vec<String>,
    /// Use the Go compiler (executes trusted Go tooling; offline by default)
    #[arg(long)]
    semantic_go: bool,
    /// Permit Go dependency downloads, including the bundled adapter dependencies
    #[arg(long, requires = "semantic_go")]
    go_downloads: bool,
    /// Maximum seconds for Go adapter compilation and analysis
    #[arg(long, default_value_t = 120, value_parser = clap::value_parser!(u64).range(1..=3600))]
    go_timeout: u64,
    /// Rust target triple, or Go target such as linux/amd64
    #[arg(long)]
    target: Option<String>,
}
/// Kept apart from `Cli` so that these words are only commands as the first argument.
#[derive(Debug, Parser)]
#[command(name = "deadwood", version)]
enum Command {
    /// Write a starter deadwood.toml with detected settings
    Init {
        /// Directory in the project; the file goes in the project root
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Replace an existing deadwood.toml
        #[arg(long)]
        force: bool,
        /// Output format
        #[arg(long, value_enum, default_value_t = InitFormat::Json)]
        format: InitFormat,
    },
    /// Explain a finding or an issue type: what it means, why it is reported and what to do
    ///
    /// To explain a finding, give the same path and flags as the scan that reported it. Findings
    /// that --baseline or --since would leave out can still be explained.
    Explain {
        /// Finding id, or issue type such as unused_export
        #[arg(value_name = "ID|KIND")]
        subject: String,
        #[command(flatten)]
        scan: Box<Cli>,
    },
}
#[derive(Clone, Copy, Debug, ValueEnum)]
enum InitFormat {
    Json,
    Text,
}
#[derive(Clone, Copy, Debug, ValueEnum)]
enum Format {
    Json,
    Text,
    Compact,
    Markdown,
    Sarif,
    GithubActions,
}
#[derive(Clone, Copy, Debug, ValueEnum)]
enum FailOn {
    None,
    High,
    Error,
    Warn,
}
fn main() -> ExitCode {
    let result = if is_command() {
        match Command::parse() {
            Command::Init {
                path,
                force,
                format,
            } => init(&path, force, format),
            Command::Explain { subject, scan } => explain(&subject, &scan),
        }
    } else {
        run(&Cli::parse())
    };
    match result {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("deadwood: {e}");
            ExitCode::from(2)
        }
    }
}
/// `init` and `explain` are commands only as the first argument. Alone, they still scan a path of
/// that name if there is one, as they did before the commands existed.
fn is_command() -> bool {
    let mut args = std::env::args_os().skip(1);
    let Some(word) = args.next().filter(|w| w == "init" || w == "explain") else {
        return false;
    };
    if args.next().is_none() && Path::new(&word).exists() {
        let word = word.to_string_lossy();
        eprintln!(
            "deadwood: scanning ./{word}; for the command, run `deadwood {word} {}`",
            if word == "init" { "." } else { "<id or kind>" }
        );
        return false;
    }
    true
}
fn init(path: &Path, force: bool, format: InitFormat) -> Result<u8, String> {
    let starter = deadwood_cli::init::write(path, force)?;
    println!(
        "{}",
        match format {
            InitFormat::Json => serde_json::to_string(&starter).map_err(|e| e.to_string())?,
            InitFormat::Text => starter.text(),
        }
    );
    Ok(0)
}
fn explain(target: &str, cli: &Cli) -> Result<u8, String> {
    if !matches!(cli.format, Format::Json | Format::Text) {
        return Err("explain supports --format json and text".into());
    }
    if cli.fix || cli.watch || cli.write_baseline.is_some() {
        return Err("explain cannot be used with --fix, --watch or --write-baseline".into());
    }
    let mut explanation = if let Some(kind) = explain::kind(target) {
        kind
    } else if explain::is_id(target) {
        let project = discover_project(cli)?;
        let graph = resolve::build(&project);
        let mut report = report::build(&project, &graph);
        deadwood_cli::fix::mark_fixable(&project, &mut report);
        report
            .findings
            .iter()
            .find(|f| f.id.eq_ignore_ascii_case(target))
            .and_then(|f| explain::finding(&project, &graph, &report, f))
            .ok_or_else(|| {
                format!(
                    "no finding has the id {target}. It may be fixed or suppressed, or need the \
                     path and flags of the scan that reported it"
                )
            })?
    } else {
        return Err(format!(
            "unknown finding id or issue type: {target}. The issue types are {}",
            report::ISSUE_TYPES.join(", ")
        ));
    };
    println!(
        "{}",
        match cli.format {
            Format::Json => explanation.json(cli.max_tokens)?,
            _ => explanation.text(),
        }
    );
    Ok(0)
}
fn run(cli: &Cli) -> Result<u8, String> {
    // Even the minimal v1 verdict can take 80 bytes with a 64-bit dropped count.
    if matches!(cli.format, Format::Json)
        && cli.reporter.is_none()
        && (1..20).contains(&cli.max_tokens)
    {
        return Err("--max-tokens must be 0 (unlimited) or at least 20 for JSON".into());
    }
    let mut count = 0;
    loop {
        let start = Instant::now();
        let mut project = discover_project(cli)?;
        let discovered = Instant::now();
        let mut graph = resolve::build(&project);
        let resolved = Instant::now();
        let mut filters = Filters::new(cli, &project)?;
        let mut findings =
            scoped_report(cli, &project, &graph, &mut filters, !cli.fix || cli.dry_run)?;
        if cli.fix {
            let plan = deadwood_cli::fix::plan_with(
                &project,
                &findings,
                cli.allow_remove_files,
                cli.verify_command.is_some(),
            )?;
            if !cli.dry_run {
                let backup = deadwood_cli::fix::apply(&plan, cli.verify_command.as_deref())?;
                project = discover_project(cli)?;
                graph = resolve::build(&project);
                findings = scoped_report(cli, &project, &graph, &mut filters, true)?;
                if let Some(backup) = backup {
                    findings
                        .diagnostics
                        .push(deadwood_cli::model::OutputDiagnostic {
                            kind: "fix_backup".into(),
                            message: backup.display().to_string(),
                        });
                }
            }
            findings.fixes = plan.actions;
            findings.skipped_fixes = plan.skipped;
        }
        let code = if !findings.complete {
            2
        } else if findings.findings.iter().any(|f| match cli.fail_on {
            FailOn::None => false,
            FailOn::High => f.confidence == "high" && f.severity == "error",
            FailOn::Error => f.severity == "error",
            FailOn::Warn => true,
        }) {
            1
        } else {
            0
        };
        diagnostics(
            cli, &project, &graph, &findings, start, discovered, resolved,
        );
        let rendered = present(cli, &project, findings)?;
        println!("{rendered}");
        use std::io::Write;
        std::io::stdout().flush().map_err(|e| e.to_string())?;
        count += 1;
        if !cli.watch || cli.watch_count.is_some_and(|limit| count >= limit) {
            return Ok(code);
        }
        loop {
            std::thread::sleep(std::time::Duration::from_millis(cli.watch_interval.max(10)));
            if !project.is_current() {
                break;
            }
        }
    }
}
/// Kept across the rescan after a fix, so that both passes select findings in the same way.
struct Filters {
    baseline: Option<Baseline>,
    since: Option<Since>,
}
impl Filters {
    fn new(cli: &Cli, project: &Project) -> Result<Self, String> {
        Ok(Self {
            baseline: cli.baseline.as_deref().map(baseline::load).transpose()?,
            since: cli
                .since
                .as_ref()
                .map(|git_ref| Since::new(git_ref, project))
                .transpose()?,
        })
    }
    fn apply(&mut self, cli: &Cli, project: &Project, report: &mut Report) -> Result<(), String> {
        if let Some(path) = &cli.write_baseline {
            self.baseline = Some(baseline::write(path, &report.findings)?);
        }
        let stale = self
            .baseline
            .as_ref()
            .map(|b| b.stale(&project.config, report));
        filter_workspaces(project, report, &cli.workspace)?;
        if let Some(since) = &mut self.since {
            since.filter(project, report, &cli.path, |path| {
                let earlier = discover_at(cli, path, false)?;
                let report = report::build(&earlier, &resolve::build(&earlier));
                Ok((earlier, report))
            })?;
        }
        if let (Some(baseline), Some(stale)) = (&self.baseline, stale) {
            baseline.suppress(report, stale);
        }
        report::recount(report);
        Ok(())
    }
}
fn scoped_report(
    cli: &Cli,
    project: &Project,
    graph: &Graph,
    filters: &mut Filters,
    presented: bool,
) -> Result<Report, String> {
    let mut findings = report::build(project, graph);
    if presented
        && (cli.trace
            || cli.trace_file.is_some()
            || cli.trace_export.is_some()
            || cli.trace_dependency.is_some())
    {
        findings.traces = output::traces(
            project,
            graph,
            cli.trace_file.as_deref(),
            cli.trace_export.as_deref(),
            cli.trace_dependency.as_deref(),
        );
    }
    filters.apply(cli, project, &mut findings)?;
    if presented {
        deadwood_cli::fix::mark_fixable(project, &mut findings);
    }
    Ok(findings)
}

fn filter_workspaces(
    project: &Project,
    report: &mut Report,
    selectors: &[String],
) -> Result<(), String> {
    if selectors.is_empty() {
        return Ok(());
    }
    let selected: std::collections::HashSet<_> = project
        .manifests()
        .filter(|m| {
            let dir = m
                .path
                .parent()
                .unwrap_or(&project.root)
                .strip_prefix(&project.root)
                .unwrap_or(&project.root)
                .to_string_lossy();
            let path = if dir.is_empty() { "." } else { dir.as_ref() };
            let matches = |s: &str| {
                discover::matches_pattern(path, s)
                    || m.package_name
                        .as_ref()
                        .is_some_and(|n| discover::matches_pattern(n, s))
            };
            (selectors.iter().all(|s| s.starts_with('!'))
                || selectors
                    .iter()
                    .filter(|s| !s.starts_with('!'))
                    .any(|s| matches(s)))
                && !selectors
                    .iter()
                    .filter_map(|s| s.strip_prefix('!'))
                    .any(matches)
        })
        .map(|m| &m.path)
        .collect();
    if selected.is_empty() {
        return Err("workspace selector matched no packages".into());
    }
    let matches = |file: &str| {
        project
            .manifests()
            .filter(|m| {
                project
                    .root
                    .join(file)
                    .starts_with(m.path.parent().unwrap_or(&project.root))
            })
            .max_by_key(|m| m.path.components().count())
            .is_some_and(|m| selected.contains(&m.path))
    };
    report.findings.retain(|f| matches(&f.file));
    report.traces.retain(|t| matches(&t.file));
    Ok(())
}
fn discover_project(cli: &Cli) -> Result<Project, String> {
    discover_at(cli, &cli.path, !cli.dry_run)
}
fn discover_at(cli: &Cli, path: &Path, cache: bool) -> Result<Project, String> {
    discover::discover_with(path, cli.config.as_deref(), cli.include_tests, |c| {
        c.include_tests |= cli.include_tests;
        if cli.exclude_tests {
            c.include_tests = false;
        }
        c.production |= cli.production;
        c.strict |= cli.strict;
        c.include_entry_exports |= cli.include_entry_exports || cli.all;
        c.no_gitignore |= cli.no_gitignore;
        c.allow_compilers = cli.allow_compilers;
        c.semantic_go = cli.semantic_go;
        c.go_downloads = cli.go_downloads;
        c.go_timeout = Some(cli.go_timeout);
        if !cli.features.is_empty() {
            c.features = cli.features.clone();
        }
        c.all_features |= cli.all_features;
        c.no_default_features |= cli.no_default_features;
        if !cli.go_tags.is_empty() {
            c.go_tags = cli.go_tags.clone();
        }
        if cli.target.is_some() {
            c.target = cli.target.clone();
        }
        if cache && (cli.cache || cli.cache_location.is_some()) {
            c.cache = Some(
                cli.cache_location
                    .clone()
                    .unwrap_or_else(|| cli.path.join(".deadwood-cache")),
            );
        }
        if !cli.include.is_empty() {
            c.include = cli.include.clone();
        }
        if cli.all {
            c.include = report::ISSUE_TYPES.iter().map(|s| s.to_string()).collect();
        }
        for kind in &cli.exclude {
            c.rules.insert(kind.clone(), deadwood_cli::model::Rule::Off);
        }
    })
}

fn diagnostics(
    cli: &Cli,
    project: &Project,
    graph: &Graph,
    findings: &Report,
    start: Instant,
    discovered: Instant,
    resolved: Instant,
) {
    if cli.debug {
        eprintln!(
            "packages={} files={} roots={} reachable={}",
            project.manifests().count(),
            project.files.len(),
            graph.roots.len(),
            findings.summary.reachable_files
        );
        for root in &graph.roots {
            eprintln!(
                "entry {}: {}",
                project.files[root.file].display_path, root.reason
            );
        }
    }
    if cli.performance {
        eprintln!(
            "discover={:?} resolve={:?} report={:?}",
            discovered - start,
            resolved - discovered,
            resolved.elapsed()
        );
    }
    if cli.duration {
        eprintln!("duration={:?}", start.elapsed());
    }
    if cli.memory
        && let Ok(result) = std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &std::process::id().to_string()])
            .output()
    {
        eprintln!("rss_kib={}", String::from_utf8_lossy(&result.stdout).trim());
    }
}

fn present(cli: &Cli, project: &Project, findings: Report) -> Result<String, String> {
    let presented = output::preprocess(findings, &cli.preprocessor, &project.root)?;
    Ok(if let Some(command) = &cli.reporter {
        output::command(
            command,
            &serde_json::to_string(&presented).map_err(|e| e.to_string())?,
            &project.root,
        )?
    } else {
        match cli.format {
            Format::Json => report::render_json(presented, cli.max_tokens),
            Format::Text | Format::Compact => report::render_text(&presented),
            Format::Markdown => output::markdown(&presented),
            Format::Sarif => output::sarif(&presented),
            Format::GithubActions => output::github(&presented),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn every_argument_has_a_description() {
        let commands = Command::command();
        for command in commands.get_subcommands().chain([&Cli::command()]) {
            for argument in command.get_arguments() {
                assert!(
                    argument.get_help().is_some(),
                    "{} {}",
                    command.get_name(),
                    argument.get_id()
                );
            }
        }
    }
}
