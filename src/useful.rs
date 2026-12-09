//! Which findings help: the log of the reviewer's marks (`+` useful, `-`
//! not useful) and the numbers `teer useful` prints from it.
//!
//! A review is replaced when its change is, so the marks are also kept
//! here: one JSON line per mark in `useful.jsonl` in the data dir, with
//! what kind of finding it was (never its words: a hash of them). The
//! last line about a finding is its mark; one that clears it takes the
//! finding out of the numbers.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::review::attention::{Level, assess};
use crate::review::comments::{Comment, Source};
use crate::review::model::{Review, Risk, Unit};

/// One mark, as a line of the log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub at: chrono::DateTime<chrono::Utc>,
    /// The repository's folder, or `host/owner/repo` of a pull request.
    pub repo: String,
    /// The unit's id: its file and symbol.
    pub unit: String,
    /// `function`, `method`, `class`, `module`, `file`.
    pub unit_kind: String,
    /// The level the unit was listed at: `same`, `routine`, `look`,
    /// `attention`.
    pub level: String,
    /// Security facts teer found in the unit's code.
    #[serde(default)]
    pub security_facts: usize,
    /// Who said the finding: `model` (the agent). No finding comes from a
    /// rule of teer's own yet.
    pub origin: String,
    /// What kind of finding: `statement`, `expensive to undo`, `not
    /// mentioned`.
    pub source: String,
    /// A statement's `added`, `changed` or `removed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marker: Option<String>,
    /// `low`, `medium`, `high`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk: Option<String>,
    /// The mark; `null` clears it.
    pub useful: Option<bool>,
    /// A hash of the finding's source and words.
    pub finding: String,
}

impl Entry {
    /// The line for marking finding `c` of `u` as `useful`, now.
    pub fn of(review: &Review, u: &Unit, c: &Comment, useful: Option<bool>) -> Entry {
        let repo = match &review.pr {
            Some(pr) => format!("{}/{}/{}", pr.host, pr.owner, pr.repo),
            None => review.repo_root.display().to_string(),
        };
        let lower = |v: serde_json::Result<serde_json::Value>| {
            v.ok()
                .and_then(|v| v.as_str().map(str::to_ascii_lowercase))
                .unwrap_or_default()
        };
        Entry {
            at: chrono::Utc::now(),
            repo,
            unit: u.id.clone(),
            unit_kind: lower(serde_json::to_value(u.kind)),
            level: level_word(assess(review, u).level).to_string(),
            security_facts: u.security.len(),
            origin: "model".to_string(),
            source: c.source.word().to_string(),
            marker: c.marker.map(|m| lower(serde_json::to_value(m))),
            risk: c.risk.map(|r| r.word().to_string()),
            useful,
            finding: c.key.clone(),
        }
    }
}

fn level_word(l: Level) -> &'static str {
    match l {
        Level::Same => "same",
        Level::Routine => "routine",
        Level::Look => "look",
        Level::Attention => "attention",
    }
}

/// `useful.jsonl` in the data dir (`$TEER_DATA_DIR`).
pub fn path() -> PathBuf {
    crate::review::store::data_dir().join("useful.jsonl")
}

/// Add `entry` to the log. A log that can't be written loses the line,
/// not the mark: the review has it.
pub fn append(entry: &Entry) {
    let p = path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let Ok(mut line) = serde_json::to_string(entry) else {
        return;
    };
    line.push('\n');
    // One write per line, so lines from parallel writers don't interleave.
    let written = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&p)
        .and_then(|mut f| f.write_all(line.as_bytes()));
    if let Err(e) = written {
        crate::log::write(&format!("useful.jsonl not written: {e}"));
    }
}

/// Every line of the log that reads, oldest first.
pub fn read() -> Vec<Entry> {
    let text = std::fs::read_to_string(path()).unwrap_or_default();
    text.lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// How many findings of one kind are marked, and how.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Count {
    pub marked: usize,
    pub useful: usize,
    pub not_useful: usize,
}

impl Count {
    /// Useful of marked, in percent, rounded; `None` with nothing marked.
    pub fn percent(&self) -> Option<u32> {
        (self.marked > 0).then(|| ((self.useful * 100) as f64 / self.marked as f64).round() as u32)
    }

    fn add(&mut self, useful: bool) {
        self.marked += 1;
        if useful {
            self.useful += 1;
        } else {
            self.not_useful += 1;
        }
    }
}

/// The findings of one source and risk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Group {
    pub source: String,
    /// Empty for a finding logged with no risk.
    pub risk: String,
    #[serde(flatten)]
    pub count: Count,
    pub percent_useful: Option<u32>,
}

/// The numbers `teer useful` prints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Stats {
    /// By source (statements first), then risk, high first.
    pub groups: Vec<Group>,
    pub total: Count,
    pub percent_useful: Option<u32>,
}

/// The numbers of `entries` (oldest first): each finding counts once,
/// with its last mark; one cleared since doesn't count.
pub fn stats(entries: &[Entry]) -> Stats {
    let mut last: BTreeMap<(&str, &str, &str), &Entry> = BTreeMap::new();
    for e in entries {
        last.insert((&e.repo, &e.unit, &e.finding), e);
    }
    let mut by: BTreeMap<(usize, usize, &str, &str), Count> = BTreeMap::new();
    let mut total = Count::default();
    for e in last.values() {
        let Some(useful) = e.useful else { continue };
        // Sources in the order they are drawn, ones this teer doesn't
        // know last; risks high first.
        let source = Source::ALL
            .iter()
            .position(|s| s.word() == e.source)
            .unwrap_or(Source::ALL.len());
        let risk = e.risk.as_deref().unwrap_or("");
        let weight = [Risk::High, Risk::Medium, Risk::Low]
            .iter()
            .position(|r| r.word() == risk)
            .unwrap_or(3);
        by.entry((source, weight, &e.source, risk))
            .or_default()
            .add(useful);
        total.add(useful);
    }
    Stats {
        groups: by
            .into_iter()
            .map(|((_, _, source, risk), count)| Group {
                source: source.to_string(),
                risk: risk.to_string(),
                count,
                percent_useful: count.percent(),
            })
            .collect(),
        total,
        percent_useful: total.percent(),
    }
}

/// `stats` as the table `teer useful` prints: a row per source and risk,
/// then the total.
pub fn table(stats: &Stats) -> String {
    if stats.total.marked == 0 {
        return "No finding is marked yet. In a review, + marks the finding in the code as useful, - as not useful.\n".to_string();
    }
    let percent = |p: Option<u32>| p.map_or(String::new(), |p| format!("{p}%"));
    let mut rows: Vec<[String; 6]> = vec![[
        "source".into(),
        "risk".into(),
        "marked".into(),
        "useful".into(),
        "not useful".into(),
        "% useful".into(),
    ]];
    let row = |source: &str, risk: &str, c: &Count| {
        [
            source.to_string(),
            risk.to_string(),
            c.marked.to_string(),
            c.useful.to_string(),
            c.not_useful.to_string(),
            percent(c.percent()),
        ]
    };
    rows.extend(
        stats
            .groups
            .iter()
            .map(|g| row(&g.source, &g.risk, &g.count)),
    );
    rows.push(row("total", "", &stats.total));
    let width = |k: usize| rows.iter().map(|r| r[k].len()).max().unwrap_or(0);
    let widths: Vec<usize> = (0..6).map(width).collect();
    let mut out = String::new();
    for r in &rows {
        // Words to the left, numbers to the right.
        let line = format!(
            "{:<w0$}  {:<w1$}  {:>w2$}  {:>w3$}  {:>w4$}  {:>w5$}",
            r[0],
            r[1],
            r[2],
            r[3],
            r[4],
            r[5],
            w0 = widths[0],
            w1 = widths[1],
            w2 = widths[2],
            w3 = widths[3],
            w4 = widths[4],
            w5 = widths[5],
        );
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

/// What `teer useful` prints: the table, or with `json` the numbers.
pub fn report(json: bool) -> String {
    let stats = stats(&read());
    if json {
        let mut out = serde_json::to_string_pretty(&stats).unwrap_or_default();
        out.push('\n');
        out
    } else {
        table(&stats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(unit: &str, finding: &str, source: &str, risk: &str, useful: Option<bool>) -> Entry {
        Entry {
            at: chrono::Utc::now(),
            repo: "/r".into(),
            unit: unit.into(),
            unit_kind: "function".into(),
            level: "look".into(),
            security_facts: 0,
            origin: "model".into(),
            source: source.into(),
            marker: None,
            risk: (!risk.is_empty()).then(|| risk.to_string()),
            useful,
            finding: finding.into(),
        }
    }

    #[test]
    fn a_finding_counts_once_with_its_last_mark_and_not_when_cleared() {
        let log = [
            entry("a", "1", "statement", "high", Some(true)),
            entry("a", "1", "statement", "high", Some(false)),
            entry("a", "2", "statement", "high", Some(true)),
            entry("b", "3", "statement", "low", Some(true)),
            entry("b", "3", "statement", "low", None),
            entry("b", "4", "not mentioned", "medium", Some(true)),
            entry("b", "5", "expensive to undo", "high", Some(false)),
        ];
        let s = stats(&log);
        let rows: Vec<String> = s
            .groups
            .iter()
            .map(|g| {
                let c = g.count;
                format!(
                    "{} {} {} {} {} {:?}",
                    g.source, g.risk, c.marked, c.useful, c.not_useful, g.percent_useful
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                "statement high 2 1 1 Some(50)",
                "expensive to undo high 1 0 1 Some(0)",
                "not mentioned medium 1 1 0 Some(100)",
            ]
        );
        assert_eq!(
            s.total,
            Count {
                marked: 4,
                useful: 2,
                not_useful: 2
            }
        );
        assert_eq!(s.percent_useful, Some(50));
    }

    #[test]
    fn the_table_has_a_row_per_source_and_risk_and_a_total() {
        let log = [
            entry("a", "1", "statement", "high", Some(true)),
            entry("a", "2", "statement", "high", Some(true)),
            entry("a", "3", "statement", "high", Some(false)),
            entry("a", "4", "statement", "low", Some(false)),
            entry("b", "5", "not mentioned", "medium", Some(true)),
        ];
        assert_eq!(
            table(&stats(&log)),
            "\
source         risk    marked  useful  not useful  % useful
statement      high         3       2           1       67%
statement      low          1       0           1        0%
not mentioned  medium       1       1           0      100%
total                       5       3           2       60%
"
        );
        assert!(table(&stats(&[])).starts_with("No finding is marked yet."));
    }

    #[test]
    fn the_numbers_as_json() {
        let s = stats(&[entry("a", "1", "statement", "high", Some(true))]);
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(
            v,
            serde_json::json!({
                "groups": [{
                    "source": "statement", "risk": "high",
                    "marked": 1, "useful": 1, "not_useful": 0, "percent_useful": 100
                }],
                "total": {"marked": 1, "useful": 1, "not_useful": 0},
                "percent_useful": 100
            })
        );
    }
}
