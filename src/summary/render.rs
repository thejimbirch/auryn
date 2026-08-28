//! Rendering a [`Report`] as text, Markdown, or JSON.
//!
//! The three renderings carry the same facts and differ only in presentation:
//! text for reading in a terminal, Markdown for pasting into a work log or a
//! standup note, JSON for scripting. Following [`crate::export`], JSON is built
//! through a dedicated document type rather than by deriving the domain types,
//! so the wire shape stays stable when internals move, and absent optional
//! fields are omitted rather than emitted as null.
//!
//! Dates are rendered in the caller's local time, since the buckets were
//! computed there and a report that grouped by local day must not print UTC
//! stamps beside those buckets.

use chrono::{DateTime, FixedOffset, TimeDelta, Utc};
use serde::Serialize;

use crate::errors::{AurynError, Result};
use crate::summary::group::{GroupBy, Key};
use crate::summary::period::Range;
use crate::summary::{Bucket, Detail, Report, SessionRef, Totals};

/// The format a report is rendered in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Format {
    /// Aligned plain text for a terminal.
    #[default]
    Text,
    /// Markdown, for a work log or a pasted update.
    Markdown,
    /// JSON, for scripting.
    Json,
}

impl Format {
    /// Stable machine-readable name, as accepted on the command line.
    pub fn as_str(&self) -> &'static str {
        match self {
            Format::Text => "text",
            Format::Markdown => "md",
            Format::Json => "json",
        }
    }

    /// Every format, in the order `--help` should list them.
    pub fn all() -> [Format; 3] {
        [Format::Text, Format::Markdown, Format::Json]
    }
}

impl std::fmt::Display for Format {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for Format {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "text" | "txt" | "plain" => Ok(Format::Text),
            "md" | "markdown" => Ok(Format::Markdown),
            "json" => Ok(Format::Json),
            other => Err(format!("unknown format: {other}")),
        }
    }
}

impl Report {
    /// Renders this report in the requested format.
    pub fn render(&self, format: Format, offset: FixedOffset) -> Result<String> {
        match format {
            Format::Text => Ok(self.to_text(offset)),
            Format::Markdown => Ok(self.to_markdown(offset)),
            Format::Json => self.to_json(offset),
        }
    }

    /// Renders aligned plain text: a header, then one block per bucket.
    fn to_text(&self, offset: FixedOffset) -> String {
        let mut out = String::new();
        out.push_str("Work summary\n");
        out.push_str(&format!(
            "Range:   {}\n",
            describe_range(&self.range, offset)
        ));
        out.push_str(&format!("Grouped: by {}\n", self.group_by));

        // Warnings sit above the numbers: a partial result should be known
        // before the totals are read, not after.
        for warning in &self.warnings {
            out.push_str(&format!("Warning: {warning}\n"));
        }

        if self.is_empty() {
            out.push_str("\nNo sessions found in this range.\n");
            return out;
        }

        out.push_str(&format!("Totals:  {}\n", describe_totals(&self.totals)));

        for bucket in &self.buckets {
            out.push_str(&format!(
                "\n{}  ({})\n",
                bucket.label,
                describe_bucket(bucket)
            ));
            if self.detail == Detail::Counts {
                continue;
            }
            for line in roster_lines(&bucket.sessions, self.group_by) {
                out.push_str(&format!("  {line}\n"));
            }
        }
        out
    }

    /// Renders Markdown: a metadata list, then a section per bucket.
    fn to_markdown(&self, offset: FixedOffset) -> String {
        let mut out = String::new();
        out.push_str("# Work summary\n\n");
        out.push_str(&format!(
            "- Range: {}\n",
            describe_range(&self.range, offset)
        ));
        out.push_str(&format!("- Grouped: by {}\n", self.group_by));

        if self.is_empty() {
            for warning in &self.warnings {
                out.push_str(&format!("- Warning: {warning}\n"));
            }
            out.push_str("\nNo sessions found in this range.\n");
            return out;
        }

        out.push_str(&format!("- Sessions: {}\n", self.totals.session_count));
        out.push_str(&format!("- Messages: {}\n", self.totals.message_count));
        out.push_str(&format!("- Projects: {}\n", self.totals.project_count));
        out.push_str(&format!("- Providers: {}\n", self.totals.provider_count));
        out.push_str(&format!("- Active days: {}\n", self.totals.active_days));
        for warning in &self.warnings {
            out.push_str(&format!("- Warning: {warning}\n"));
        }

        for bucket in &self.buckets {
            out.push_str(&format!("\n## {}\n\n", bucket.label));
            out.push_str(&format!("{}.\n", describe_bucket(bucket)));
            if self.detail == Detail::Counts {
                continue;
            }
            out.push('\n');
            for session in &bucket.sessions {
                out.push_str(&markdown_session(session));
            }
        }
        out
    }

    /// Renders JSON through a dedicated document type.
    fn to_json(&self, offset: FixedOffset) -> Result<String> {
        let doc = JsonDocument {
            range: JsonRange {
                since: self.range.since.map(stamp_rfc3339),
                until: self.range.until.map(stamp_rfc3339),
                description: describe_range(&self.range, offset),
            },
            group_by: self.group_by.as_str(),
            detail: self.detail.as_str(),
            totals: &self.totals,
            buckets: self.buckets.iter().map(JsonBucket::from).collect(),
            warnings: &self.warnings,
        };
        serde_json::to_string_pretty(&doc).map_err(AurynError::from)
    }
}

/// Builds the aligned roster lines for one bucket's sessions.
///
/// Columns are sized to their content so a bucket reads as a small table
/// without the roster ever wrapping the terminal on a long project path, which
/// is why the path comes last. Under a project or repository grouping the path
/// is dropped entirely: the bucket heading already names it, and repeating it
/// on every row is noise.
fn roster_lines(sessions: &[SessionRef], group_by: GroupBy) -> Vec<String> {
    let show_project = !matches!(group_by, GroupBy::Project | GroupBy::Repo);
    let rows: Vec<[String; 4]> = sessions
        .iter()
        .map(|s| {
            [
                s.provider.display_name().to_string(),
                s.session_name.clone(),
                plural(s.message_count, "message"),
                match (show_project, &s.project_path) {
                    (true, Some(path)) => path.display().to_string(),
                    _ => String::new(),
                },
            ]
        })
        .collect();

    let mut widths = [0usize; 4];
    for row in &rows {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(cell.chars().count());
        }
    }

    let mut lines = Vec::new();
    for (row, session) in rows.iter().zip(sessions) {
        let mut line = String::new();
        for (i, cell) in row.iter().enumerate() {
            if i > 0 {
                line.push_str("  ");
            }
            line.push_str(cell);
            for _ in 0..widths[i].saturating_sub(cell.chars().count()) {
                line.push(' ');
            }
        }
        lines.push(line.trim_end().to_string());
        // A gist is its own indented line so it never disturbs the columns.
        if let Some(gist) = &session.gist {
            lines.push(format!("    {gist}"));
        }
    }
    lines
}

/// Renders one session as a Markdown bullet, with an optional gist beneath it.
fn markdown_session(session: &SessionRef) -> String {
    let mut out = format!(
        "- **{}** ({}, {})",
        session.session_name,
        session.provider.display_name(),
        plural(session.message_count, "message")
    );
    if let Some(path) = &session.project_path {
        out.push_str(&format!(" `{}`", path.display()));
    }
    out.push('\n');
    if let Some(gist) = &session.gist {
        out.push_str(&format!("  - {gist}\n"));
    }
    out
}

/// Describes a reporting window in local time.
///
/// `until` is exclusive internally, but it is described by the last day it
/// actually includes, which is the day the user named on the command line.
fn describe_range(range: &Range, offset: FixedOffset) -> String {
    let since = range.since.map(|w| local_date(w, offset));
    let until = range.until.map(|w| local_date(last_instant(w), offset));
    match (since, until) {
        (Some(from), Some(to)) => format!("{from} to {to}"),
        (Some(from), None) => format!("since {from}"),
        (None, Some(to)) => format!("through {to}"),
        (None, None) => "all time".to_string(),
    }
}

/// Summarizes the cross-bucket rollups in one line.
fn describe_totals(totals: &Totals) -> String {
    format!(
        "{}, {}, {}, {}, {}",
        plural(totals.session_count, "session"),
        plural(totals.message_count, "message"),
        plural(totals.project_count, "project"),
        plural(totals.provider_count, "provider"),
        plural(totals.active_days, "active day"),
    )
}

/// Summarizes one bucket's own counts.
fn describe_bucket(bucket: &Bucket) -> String {
    format!(
        "{}, {}",
        plural(bucket.session_count, "session"),
        plural(bucket.message_count, "message")
    )
}

/// The last instant an exclusive upper bound includes.
fn last_instant(until: DateTime<Utc>) -> DateTime<Utc> {
    until - TimeDelta::seconds(1)
}

/// Formats an instant as a local calendar date.
fn local_date(when: DateTime<Utc>, offset: FixedOffset) -> String {
    when.with_timezone(&offset).format("%b %-d, %Y").to_string()
}

fn stamp_rfc3339(when: DateTime<Utc>) -> String {
    when.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn plural(n: usize, unit: &str) -> String {
    if n == 1 {
        format!("1 {unit}")
    } else {
        format!("{n} {unit}s")
    }
}

/// The JSON shape a rendered report produces.
#[derive(Serialize)]
struct JsonDocument<'a> {
    range: JsonRange,
    group_by: &'a str,
    detail: &'a str,
    totals: &'a Totals,
    buckets: Vec<JsonBucket<'a>>,
    warnings: &'a [String],
}

#[derive(Serialize)]
struct JsonRange {
    #[serde(skip_serializing_if = "Option::is_none")]
    since: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    until: Option<String>,
    description: String,
}

#[derive(Serialize)]
struct JsonBucket<'a> {
    key: String,
    label: &'a str,
    session_count: usize,
    message_count: usize,
    providers: Vec<JsonCount>,
    projects: Vec<JsonCount>,
    #[serde(skip_serializing_if = "Option::is_none")]
    first_activity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_activity: Option<String>,
    sessions: &'a [SessionRef],
}

impl<'a> From<&'a Bucket> for JsonBucket<'a> {
    fn from(bucket: &'a Bucket) -> Self {
        JsonBucket {
            key: json_key(&bucket.key),
            label: &bucket.label,
            session_count: bucket.session_count,
            message_count: bucket.message_count,
            providers: bucket
                .providers
                .iter()
                .map(|(provider, count)| JsonCount {
                    name: provider.as_str().to_string(),
                    session_count: *count,
                })
                .collect(),
            projects: bucket
                .projects
                .iter()
                .map(|(path, count)| JsonCount {
                    name: path.display().to_string(),
                    session_count: *count,
                })
                .collect(),
            first_activity: bucket.first_activity.map(stamp_rfc3339),
            last_activity: bucket.last_activity.map(stamp_rfc3339),
            sessions: &bucket.sessions,
        }
    }
}

#[derive(Serialize)]
struct JsonCount {
    name: String,
    session_count: usize,
}

/// A stable machine-readable form of a bucket key.
fn json_key(key: &Key) -> String {
    match key {
        Key::Period(date) => date.to_string(),
        Key::Path(path) => path.display().to_string(),
        Key::NoProject => "(no project)".to_string(),
        Key::Provider(provider) => provider.as_str().to_string(),
        Key::Undated => "(undated)".to_string(),
        Key::All => "all".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{MessagePreview, ProviderKind, Role, Session};
    use crate::summary::group::{DateField, GroupBy};
    use crate::summary::{Detail, Options, build};
    use chrono::TimeZone;
    use std::path::PathBuf;

    fn pacific() -> FixedOffset {
        FixedOffset::east_opt(-8 * 3600).unwrap()
    }

    fn utc(y: i32, m: u32, d: u32, h: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, h, 0, 0).unwrap()
    }

    fn options(group_by: GroupBy, detail: Detail) -> Options {
        Options {
            group_by,
            by: DateField::LastUsed,
            detail,
            range: Range {
                since: Some(utc(2026, 8, 20, 8)),
                until: Some(utc(2026, 8, 27, 8)),
            },
            offset: pacific(),
        }
    }

    fn session(
        name: &str,
        provider: ProviderKind,
        project: Option<&str>,
        last_used: DateTime<Utc>,
        messages: usize,
    ) -> Session {
        Session {
            id: Session::make_id(provider, name),
            provider,
            provider_session_id: name.to_string(),
            session_name: name.to_string(),
            project_path: project.map(PathBuf::from),
            date_began: Some(last_used),
            date_last_used: Some(last_used),
            message_count: messages,
            preview_messages: Vec::new(),
            source_path: PathBuf::from("/tmp/x"),
        }
    }

    fn fixture() -> Vec<Session> {
        vec![
            session(
                "gamma",
                ProviderKind::Claude,
                Some("/home/dev/alpha"),
                utc(2026, 8, 26, 22),
                7,
            ),
            session(
                "beta",
                ProviderKind::Codex,
                Some("/home/dev/beta"),
                utc(2026, 8, 26, 20),
                5,
            ),
            session(
                "alpha",
                ProviderKind::Claude,
                Some("/home/dev/alpha"),
                utc(2026, 8, 25, 20),
                10,
            ),
        ]
    }

    fn report(group_by: GroupBy, detail: Detail) -> Report {
        build(&fixture(), Vec::new(), &options(group_by, detail))
    }

    fn text(group_by: GroupBy, detail: Detail) -> String {
        report(group_by, detail)
            .render(Format::Text, pacific())
            .unwrap()
    }

    // --- Format parsing ------------------------------------------------------

    #[test]
    fn formats_parse_and_round_trip() {
        for format in Format::all() {
            assert_eq!(format.as_str().parse::<Format>().unwrap(), format);
        }
        assert_eq!("markdown".parse::<Format>().unwrap(), Format::Markdown);
        assert_eq!("TXT".parse::<Format>().unwrap(), Format::Text);
        assert!("pdf".parse::<Format>().is_err());
    }

    // --- Text ----------------------------------------------------------------

    #[test]
    fn text_reports_range_grouping_and_totals() {
        let out = text(GroupBy::Day, Detail::Sessions);
        assert!(out.starts_with("Work summary\n"));
        // The exclusive upper bound is described by the last day it includes.
        assert!(
            out.contains("Range:   Aug 20, 2026 to Aug 26, 2026"),
            "{out}"
        );
        assert!(out.contains("Grouped: by day"), "{out}");
        assert!(
            out.contains("3 sessions, 22 messages, 2 projects, 2 providers, 2 active days"),
            "{out}"
        );
    }

    #[test]
    fn text_lists_buckets_newest_first_with_their_roster() {
        let out = text(GroupBy::Day, Detail::Sessions);
        let newest = out.find("Wed Aug 26, 2026").unwrap();
        let older = out.find("Tue Aug 25, 2026").unwrap();
        assert!(newest < older, "{out}");
        assert!(
            out.contains("Wed Aug 26, 2026  (2 sessions, 12 messages)"),
            "{out}"
        );
        assert!(
            out.contains("Tue Aug 25, 2026  (1 session, 10 messages)"),
            "{out}"
        );
        // Roster entries carry provider, name, message count, and project.
        assert!(out.contains("Claude"), "{out}");
        assert!(out.contains("gamma"), "{out}");
        assert!(out.contains("7 messages"), "{out}");
        assert!(out.contains("/home/dev/alpha"), "{out}");
    }

    #[test]
    fn text_roster_columns_are_aligned() {
        let out = text(GroupBy::Day, Detail::Sessions);
        // "Claude" and "Codex" differ in width, so the shorter one is padded
        // and both session names start at the same column.
        let lines: Vec<&str> = out
            .lines()
            .filter(|l| l.starts_with("  ") && (l.contains("gamma") || l.contains("beta")))
            .collect();
        assert_eq!(lines.len(), 2, "{out}");
        let name_columns: Vec<usize> = lines
            .iter()
            .map(|l| l.find("gamma").or_else(|| l.find("beta")).unwrap())
            .collect();
        assert_eq!(name_columns[0], name_columns[1], "{out}");
    }

    #[test]
    fn counts_detail_omits_the_roster_from_text() {
        let out = text(GroupBy::Day, Detail::Counts);
        assert!(out.contains("Wed Aug 26, 2026  (2 sessions, 12 messages)"));
        assert!(!out.contains("gamma"), "{out}");
    }

    #[test]
    fn singular_counts_are_not_pluralized() {
        let out = text(GroupBy::Day, Detail::Sessions);
        assert!(out.contains("(1 session, 10 messages)"), "{out}");
        assert!(!out.contains("1 sessions"), "{out}");
    }

    #[test]
    fn an_empty_report_says_so_instead_of_printing_totals() {
        let options = options(GroupBy::Day, Detail::Sessions);
        let empty = build(&[], Vec::new(), &options);
        let out = empty.render(Format::Text, pacific()).unwrap();
        assert!(out.contains("No sessions found in this range."), "{out}");
        assert!(!out.contains("Totals:"), "{out}");
    }

    #[test]
    fn warnings_are_printed_above_the_numbers() {
        let options = options(GroupBy::Day, Detail::Sessions);
        let report = build(
            &fixture(),
            vec!["provider Gemini failed to scan".to_string()],
            &options,
        );
        let out = report.render(Format::Text, pacific()).unwrap();
        let warning = out.find("Warning: provider Gemini failed to scan").unwrap();
        let totals = out.find("Totals:").unwrap();
        assert!(warning < totals, "{out}");
    }

    #[test]
    fn a_gist_sits_on_its_own_line_below_the_roster_entry() {
        let mut sessions = fixture();
        sessions[0].preview_messages = vec![MessagePreview {
            role: Role::User,
            content: "Refactor the parser".to_string(),
            timestamp: None,
        }];
        let report = build(&sessions, Vec::new(), &options(GroupBy::Day, Detail::Full));
        let out = report.render(Format::Text, pacific()).unwrap();
        assert!(out.contains("    Refactor the parser"), "{out}");
    }

    // --- Markdown ------------------------------------------------------------

    #[test]
    fn markdown_has_a_title_metadata_list_and_a_section_per_bucket() {
        let out = report(GroupBy::Day, Detail::Sessions)
            .render(Format::Markdown, pacific())
            .unwrap();
        assert!(out.starts_with("# Work summary\n"));
        assert!(
            out.contains("- Range: Aug 20, 2026 to Aug 26, 2026"),
            "{out}"
        );
        assert!(out.contains("- Sessions: 3"), "{out}");
        assert!(out.contains("- Active days: 2"), "{out}");
        assert!(out.contains("## Wed Aug 26, 2026"), "{out}");
        assert!(out.contains("2 sessions, 12 messages."), "{out}");
        assert!(
            out.contains("- **gamma** (Claude, 7 messages) `/home/dev/alpha`"),
            "{out}"
        );
    }

    #[test]
    fn markdown_nests_a_gist_under_its_session() {
        let mut sessions = fixture();
        sessions[0].preview_messages = vec![MessagePreview {
            role: Role::User,
            content: "Refactor the parser".to_string(),
            timestamp: None,
        }];
        let report = build(&sessions, Vec::new(), &options(GroupBy::Day, Detail::Full));
        let out = report.render(Format::Markdown, pacific()).unwrap();
        assert!(out.contains("  - Refactor the parser"), "{out}");
    }

    // --- JSON ----------------------------------------------------------------

    #[test]
    fn json_carries_range_totals_and_buckets() {
        let out = report(GroupBy::Day, Detail::Sessions)
            .render(Format::Json, pacific())
            .unwrap();
        let value: serde_json::Value = serde_json::from_str(&out).unwrap();

        assert_eq!(value["group_by"], "day");
        assert_eq!(value["detail"], "sessions");
        assert_eq!(value["range"]["since"], "2026-08-20T08:00:00Z");
        assert_eq!(
            value["range"]["description"],
            "Aug 20, 2026 to Aug 26, 2026"
        );
        assert_eq!(value["totals"]["session_count"], 3);
        assert_eq!(value["totals"]["message_count"], 22);
        assert_eq!(value["totals"]["active_days"], 2);

        let buckets = value["buckets"].as_array().unwrap();
        assert_eq!(buckets.len(), 2);
        // The key is machine-readable; the label is for people.
        assert_eq!(buckets[0]["key"], "2026-08-26");
        assert_eq!(buckets[0]["label"], "Wed Aug 26, 2026");
        assert_eq!(buckets[0]["session_count"], 2);
        assert_eq!(buckets[0]["providers"][0]["name"], "claude");
        assert_eq!(buckets[0]["providers"][0]["session_count"], 1);
        assert_eq!(buckets[0]["sessions"][0]["id"], "claude:gamma");
        assert_eq!(buckets[0]["sessions"][0]["provider"], "claude");
    }

    #[test]
    fn json_omits_absent_optional_fields() {
        let mut options = options(GroupBy::Day, Detail::Sessions);
        options.range = Range::default();
        let report = build(&[], Vec::new(), &options);
        let out = report.render(Format::Json, pacific()).unwrap();
        assert!(!out.contains("\"since\""), "{out}");
        assert!(!out.contains("\"until\""), "{out}");
        assert!(!out.contains("\"gist\""), "{out}");
        let value: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(value["range"]["description"], "all time");
    }

    #[test]
    fn json_bucket_keys_are_stable_across_groupings() {
        let cases = [
            (GroupBy::Provider, "claude"),
            (GroupBy::Project, "/home/dev/alpha"),
            (GroupBy::None, "all"),
        ];
        for (group_by, expected) in cases {
            let out = report(group_by, Detail::Sessions)
                .render(Format::Json, pacific())
                .unwrap();
            let value: serde_json::Value = serde_json::from_str(&out).unwrap();
            assert_eq!(value["buckets"][0]["key"], expected, "grouping {group_by}");
        }
    }

    // --- Range description ---------------------------------------------------

    #[test]
    fn project_grouping_drops_the_redundant_path_column() {
        // The bucket heading already names the project, so repeating it on
        // every roster row is noise.
        let out = text(GroupBy::Project, Detail::Sessions);
        let heading = out
            .lines()
            .filter(|l| l.starts_with("/home/dev/alpha"))
            .count();
        assert_eq!(heading, 1, "path should appear only as a heading:\n{out}");
        assert!(out.contains("gamma"), "{out}");
    }

    #[test]
    fn time_grouping_keeps_the_path_column() {
        let out = text(GroupBy::Day, Detail::Sessions);
        // Under a daily grouping the project is the useful extra column.
        assert!(out.contains("7 messages  /home/dev/alpha"), "{out}");
    }

    #[test]
    fn range_descriptions_cover_every_shape() {
        let since = utc(2026, 8, 20, 8);
        let until = utc(2026, 8, 27, 8);
        assert_eq!(
            describe_range(
                &Range {
                    since: Some(since),
                    until: Some(until)
                },
                pacific()
            ),
            "Aug 20, 2026 to Aug 26, 2026"
        );
        assert_eq!(
            describe_range(
                &Range {
                    since: Some(since),
                    until: None
                },
                pacific()
            ),
            "since Aug 20, 2026"
        );
        assert_eq!(
            describe_range(
                &Range {
                    since: None,
                    until: Some(until)
                },
                pacific()
            ),
            "through Aug 26, 2026"
        );
        assert_eq!(describe_range(&Range::default(), pacific()), "all time");
    }
}
