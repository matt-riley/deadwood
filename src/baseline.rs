//! Recorded findings that should not fail a run.
use crate::model::{BaselineEntry, BaselineSummary, Config, Finding, Report, Rule};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, fs, path::Path};

#[derive(Debug, Serialize, Deserialize)]
pub struct Baseline {
    v: u8,
    findings: Vec<BaselineEntry>,
}

pub fn load(path: &Path) -> Result<Baseline, String> {
    let text = fs::read_to_string(path)
        .map_err(|e| format!("cannot read baseline {}: {e}", path.display()))?;
    let baseline: Baseline = serde_json::from_str(&text)
        .map_err(|e| format!("invalid baseline {}: {e}", path.display()))?;
    if baseline.v != 1 {
        return Err(format!(
            "invalid baseline {}: unsupported version {}",
            path.display(),
            baseline.v
        ));
    }
    if baseline.findings.iter().any(|entry| entry.id.is_empty()) {
        return Err(format!(
            "invalid baseline {}: an entry has an empty id",
            path.display()
        ));
    }
    Ok(baseline)
}

/// Records the findings one per line, in an order that keeps later diffs small.
pub fn write(path: &Path, findings: &[Finding]) -> Result<Baseline, String> {
    if path.exists() {
        load(path)
            .map_err(|e| format!("refusing to overwrite a file that is not a baseline: {e}"))?;
    }
    let mut entries: Vec<_> = findings
        .iter()
        .map(|f| BaselineEntry {
            id: f.id.clone(),
            kind: f.kind.clone(),
            file: f.file.clone(),
            name: f.name.clone(),
        })
        .collect();
    entries.sort_by(|a, b| {
        (&a.file, &a.kind, &a.name, &a.id).cmp(&(&b.file, &b.kind, &b.name, &b.id))
    });
    let lines: Vec<_> = entries
        .iter()
        .map(|entry| serde_json::to_string(entry).map(|text| format!("\n    {text}")))
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    let text = format!(
        "{{\n  \"v\": 1,\n  \"findings\": [{}\n  ]\n}}\n",
        lines.join(",")
    );
    fs::write(path, text).map_err(|e| format!("cannot write baseline {}: {e}", path.display()))?;
    Ok(Baseline {
        v: 1,
        findings: entries,
    })
}

impl Baseline {
    /// Entries that no finding in the whole project matches any more. Incomplete analysis and
    /// issue types that are switched off can hide a finding, so they prove nothing.
    pub fn stale(&self, config: &Config, report: &Report) -> Vec<BaselineEntry> {
        if !report.complete {
            return Vec::new();
        }
        let current: HashSet<_> = report.findings.iter().map(|f| &f.id).collect();
        self.findings
            .iter()
            .filter(|entry| !current.contains(&entry.id) && checked(config, &entry.kind))
            .cloned()
            .collect()
    }

    /// Takes recorded findings out of the report.
    pub fn suppress(&self, report: &mut Report, stale: Vec<BaselineEntry>) {
        let recorded: HashSet<_> = self.findings.iter().map(|entry| &entry.id).collect();
        let before = report.findings.len();
        report.findings.retain(|f| !recorded.contains(&f.id));
        report.baseline = Some(BaselineSummary {
            suppressed: before - report.findings.len(),
            stale: stale.len(),
            stale_entries: stale,
        });
    }
}

fn checked(config: &Config, kind: &str) -> bool {
    let included = config.include.iter().any(|k| k == kind);
    let rule = config.rules.get(kind);
    (config.include.is_empty() || included)
        && rule != Some(&Rule::Off)
        && (kind != "cycle" || included || rule.is_some())
}
