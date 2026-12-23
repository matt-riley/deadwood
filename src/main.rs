use clap::{Parser, ValueEnum};
use deadwood_cli::{
    baseline::{self, Baseline},
    discover,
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
    about = "Find unused files, dependencies and symbols in TypeScript, Go, Rust and Lua"
)]
struct Cli {
    #[arg(default_value = ".")]
    path: PathBuf,
    #[arg(long,value_enum,default_value_t=Format::Json)]
    format: Format,
    #[arg(long, default_value_t = 4000)]
    max_tokens: usize,
    #[arg(long, conflicts_with = "exclude_tests")]
    include_tests: bool,
    #[arg(long)]
    exclude_tests: bool,
    #[arg(long)]
    all: bool,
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
    #[arg(long,value_enum,default_value_t=FailOn::Error)]
    fail_on: FailOn,
    #[arg(long)]
    production: bool,
    #[arg(long)]
    strict: bool,
    #[arg(long)]
    include_entry_exports: bool,
    #[arg(long, value_delimiter = ',')]
    include: Vec<String>,
    #[arg(long, value_delimiter = ',')]
    exclude: Vec<String>,
    #[arg(long, short = 'W')]
    workspace: Vec<String>,
    #[arg(long)]
    no_gitignore: bool,
    #[arg(long)]
    trace: bool,
    #[arg(long)]
    trace_file: Option<String>,
    #[arg(long)]
    trace_export: Option<String>,
    #[arg(long)]
    trace_dependency: Option<String>,
    #[arg(long)]
    debug: bool,
    #[arg(long)]
    performance: bool,
    #[arg(long)]
    duration: bool,
    #[arg(long)]
    memory: bool,
    #[arg(long, conflicts_with = "watch")]
    fix: bool,
    #[arg(long, requires = "fix")]
    dry_run: bool,
    #[arg(long, requires = "fix")]
    allow_remove_files: bool,
    #[arg(long, requires = "fix")]
    verify_command: Option<String>,
    #[arg(long)]
    cache: bool,
    #[arg(long)]
    cache_location: Option<PathBuf>,
    #[arg(long)]
    watch: bool,
    #[arg(long, hide = true)]
    watch_count: Option<usize>,
    #[arg(long, default_value_t = 200)]
    watch_interval: u64,
    #[arg(long)]
    preprocessor: Vec<String>,
    #[arg(long)]
    reporter: Option<String>,
    #[arg(long)]
    allow_compilers: bool,
    #[arg(long, value_delimiter = ',')]
    features: Vec<String>,
    #[arg(long)]
    all_features: bool,
    #[arg(long)]
    no_default_features: bool,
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
    #[arg(long)]
    target: Option<String>,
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
    let cli = Cli::parse();
    match run(&cli) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("deadwood: {e}");
            ExitCode::from(2)
        }
    }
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
