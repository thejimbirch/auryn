//! Work summaries over discovered sessions.
//!
//! A summary answers "what did I work on?" by grouping the sessions Auryn has
//! already discovered into buckets: by calendar period, by project, by
//! repository, or by the provider that produced them.
//!
//! Everything here is local and deterministic. Nothing reads the network, and
//! nothing re-reads a session file: aggregation works entirely from the
//! normalized [`Session`] metadata that scanning already produced, so a summary
//! costs no more I/O than the listing it is built from.
//!
//! [`period`] owns time ranges and calendar bucketing, including the local-time
//! handling a work report needs. [`group`] owns what a bucket *is*.
//!
//! # What a summary cannot tell you
//!
//! The normalized model carries no token counts, no cost, and no record of
//! attention. A session's *span* (first to last activity) is the widest claim
//! the data supports, and a span is not time worked: a session left open over
//! lunch spans an hour it did not consume. Nothing here reports "time spent",
//! and callers should not present a span as though it were.

pub mod group;
pub mod period;
pub mod render;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use chrono::{DateTime, FixedOffset, Utc};
use serde::Serialize;

use crate::models::{ProviderKind, Role, Session};
use crate::summary::group::{DateField, GroupBy, Key};
use crate::summary::period::Range;

/// Longest gist retained per session, in characters.
const GIST_CHARS: usize = 120;

/// How much per-session detail a report carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Detail {
    /// Bucket totals only.
    Counts,
    /// Bucket totals plus the sessions in each.
    #[default]
    Sessions,
    /// As `Sessions`, plus a one-line gist per session.
    Full,
}

impl Detail {
    pub fn as_str(&self) -> &'static str {
        match self {
            Detail::Counts => "counts",
            Detail::Sessions => "sessions",
            Detail::Full => "full",
        }
    }
}

impl std::str::FromStr for Detail {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "counts" | "count" => Ok(Detail::Counts),
            "sessions" | "session" => Ok(Detail::Sessions),
            "full" => Ok(Detail::Full),
            other => Err(format!("unknown detail level: {other}")),
        }
    }
}

/// Everything the aggregator needs that is not the session list itself.
#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub group_by: GroupBy,
    pub by: DateField,
    pub detail: Detail,
    /// The window the sessions were selected with, carried so the report can
    /// state its own extent. Filtering happens before aggregation.
    pub range: Range,
    /// Local UTC offset, resolved once by the caller.
    pub offset: FixedOffset,
}

/// A session as it appears in a report: enough to identify and resume it,
/// without the preview turns the listing carries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SessionRef {
    pub id: String,
    pub provider: ProviderKind,
    pub session_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_path: Option<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date_began: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date_last_used: Option<DateTime<Utc>>,
    pub message_count: usize,
    /// A one-line excerpt of a user turn, present only at [`Detail::Full`].
    ///
    /// It comes from the bounded preview the scan already holds, which is the
    /// *tail* of the conversation. So this reflects where the session got to,
    /// not the request that opened it, and it never costs a file read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gist: Option<String>,
}

/// One group of sessions and its rollups.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bucket {
    pub key: Key,
    pub label: String,
    pub sessions: Vec<SessionRef>,
    pub session_count: usize,
    pub message_count: usize,
    /// Providers appearing in this bucket, most sessions first.
    pub providers: Vec<(ProviderKind, usize)>,
    /// Projects appearing in this bucket, most sessions first.
    pub projects: Vec<(PathBuf, usize)>,
    pub first_activity: Option<DateTime<Utc>>,
    pub last_activity: Option<DateTime<Utc>>,
}

/// Rollups across every bucket.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
pub struct Totals {
    pub session_count: usize,
    pub message_count: usize,
    /// Distinct local calendar days on which any session was active.
    pub active_days: usize,
    pub project_count: usize,
    pub provider_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_activity: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_activity: Option<DateTime<Utc>>,
}

/// A finished summary, ready to render.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub range: Range,
    pub group_by: GroupBy,
    pub detail: Detail,
    pub buckets: Vec<Bucket>,
    pub totals: Totals,
    /// Non-fatal problems encountered upstream, such as a provider that failed
    /// to scan. Surfaced so a partial result is visibly partial rather than a
    /// quietly smaller set of numbers.
    pub warnings: Vec<String>,
}

impl Report {
    /// True when nothing matched.
    pub fn is_empty(&self) -> bool {
        self.buckets.is_empty()
    }
}

/// Groups `sessions` into a report.
///
/// The sessions are taken as given: any date or project filtering has already
/// happened, so every session passed in is counted exactly once. A session is
/// attributed to a single bucket, chosen by [`Options::by`], even when its
/// activity spans a bucket boundary.
pub fn build(sessions: &[Session], warnings: Vec<String>, options: &Options) -> Report {
    let mut grouped: BTreeMap<Key, Vec<&Session>> = BTreeMap::new();
    for session in sessions {
        let key = group::key_of(session, options.group_by, options.by, options.offset);
        grouped.entry(key).or_default().push(session);
    }

    let mut buckets: Vec<Bucket> = grouped
        .into_iter()
        .map(|(key, members)| build_bucket(key, &members, options))
        .collect();
    sort_buckets(&mut buckets, options.group_by);

    let totals = build_totals(sessions, options);
    Report {
        range: options.range,
        group_by: options.group_by,
        detail: options.detail,
        buckets,
        totals,
        warnings,
    }
}

/// Builds one bucket from the sessions that fell into it.
fn build_bucket(key: Key, members: &[&Session], options: &Options) -> Bucket {
    let label = group::label_of(&key, options.group_by);

    let mut providers: BTreeMap<ProviderKind, usize> = BTreeMap::new();
    let mut projects: BTreeMap<PathBuf, usize> = BTreeMap::new();
    let mut message_count = 0usize;
    let mut first: Option<DateTime<Utc>> = None;
    let mut last: Option<DateTime<Utc>> = None;

    for session in members {
        message_count = message_count.saturating_add(session.message_count);
        *providers.entry(session.provider).or_default() += 1;
        if let Some(path) = &session.project_path {
            *projects.entry(path.clone()).or_default() += 1;
        }
        first = earliest(first, session.date_began.or(session.date_last_used));
        last = latest(last, session.date_last_used.or(session.date_began));
    }

    let sessions = match options.detail {
        Detail::Counts => Vec::new(),
        _ => members
            .iter()
            .map(|s| session_ref(s, options.detail))
            .collect(),
    };

    Bucket {
        key,
        label,
        session_count: members.len(),
        message_count,
        providers: rank_counts(providers),
        projects: rank_counts(projects),
        first_activity: first,
        last_activity: last,
        sessions,
    }
}

/// Computes the cross-bucket rollups directly from the session list, so the
/// totals stay correct no matter how the sessions were grouped.
fn build_totals(sessions: &[Session], options: &Options) -> Totals {
    let mut days = BTreeSet::new();
    let mut projects = BTreeSet::new();
    let mut providers = BTreeSet::new();
    let mut message_count = 0usize;
    let mut first: Option<DateTime<Utc>> = None;
    let mut last: Option<DateTime<Utc>> = None;

    for session in sessions {
        message_count = message_count.saturating_add(session.message_count);
        providers.insert(session.provider);
        if let Some(path) = &session.project_path {
            projects.insert(path.clone());
        }
        if let Some(when) = options.by.of(session) {
            days.insert(when.with_timezone(&options.offset).date_naive());
        }
        first = earliest(first, session.date_began.or(session.date_last_used));
        last = latest(last, session.date_last_used.or(session.date_began));
    }

    Totals {
        session_count: sessions.len(),
        message_count,
        active_days: days.len(),
        project_count: projects.len(),
        provider_count: providers.len(),
        first_activity: first,
        last_activity: last,
    }
}

/// Projects a session into its report form.
fn session_ref(session: &Session, detail: Detail) -> SessionRef {
    SessionRef {
        id: session.id.clone(),
        provider: session.provider,
        session_name: session.session_name.clone(),
        project_path: session.project_path.clone(),
        date_began: session.date_began,
        date_last_used: session.date_last_used,
        message_count: session.message_count,
        gist: match detail {
            Detail::Full => gist_of(session),
            _ => None,
        },
    }
}

/// Takes a one-line excerpt from the earliest user turn in the bounded preview.
/// Falls back to any turn when the preview holds no user message, and to
/// nothing when it is empty.
fn gist_of(session: &Session) -> Option<String> {
    let message = session
        .preview_messages
        .iter()
        .find(|m| m.role == Role::User)
        .or_else(|| session.preview_messages.first())?;
    let text = message
        .content
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if text.is_empty() {
        return None;
    }
    Some(truncate(&text, GIST_CHARS))
}

/// Truncates to at most `max` characters, marking the cut.
fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('\u{2026}');
    out
}

/// Orders a count map most-frequent-first, breaking ties by key so output is
/// deterministic run to run.
fn rank_counts<K: Ord + Clone>(counts: BTreeMap<K, usize>) -> Vec<(K, usize)> {
    let mut ranked: Vec<(K, usize)> = counts.into_iter().collect();
    ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    ranked
}

/// Orders buckets for display. Time-based groupings read newest first, matching
/// the recency ordering used everywhere else in Auryn, with undated work last.
/// Every other grouping leads with the bucket holding the most sessions.
fn sort_buckets(buckets: &mut [Bucket], group_by: GroupBy) {
    match group_by.unit() {
        Some(_) => buckets.sort_by(|a, b| match (&a.key, &b.key) {
            (Key::Period(x), Key::Period(y)) => y.cmp(x),
            // Undated work cannot be placed on the timeline, so it trails it.
            (Key::Undated, Key::Period(_)) => std::cmp::Ordering::Greater,
            (Key::Period(_), Key::Undated) => std::cmp::Ordering::Less,
            _ => std::cmp::Ordering::Equal,
        }),
        None => buckets.sort_by(|a, b| {
            b.session_count
                .cmp(&a.session_count)
                .then_with(|| a.label.cmp(&b.label))
        }),
    }
}

fn earliest(
    current: Option<DateTime<Utc>>,
    candidate: Option<DateTime<Utc>>,
) -> Option<DateTime<Utc>> {
    match (current, candidate) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

fn latest(
    current: Option<DateTime<Utc>>,
    candidate: Option<DateTime<Utc>>,
) -> Option<DateTime<Utc>> {
    match (current, candidate) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{MessagePreview, ProviderKind, Session};
    use chrono::TimeZone;
    use std::path::Path;

    fn pacific() -> FixedOffset {
        FixedOffset::east_opt(-8 * 3600).unwrap()
    }

    fn utc(y: i32, m: u32, d: u32, h: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, h, 0, 0).unwrap()
    }

    fn options(group_by: GroupBy) -> Options {
        Options {
            group_by,
            by: DateField::LastUsed,
            detail: Detail::Sessions,
            range: Range::default(),
            offset: pacific(),
        }
    }

    fn session(
        name: &str,
        provider: ProviderKind,
        project: Option<&str>,
        last_used: Option<DateTime<Utc>>,
        messages: usize,
    ) -> Session {
        Session {
            id: Session::make_id(provider, name),
            provider,
            provider_session_id: name.to_string(),
            session_name: name.to_string(),
            project_path: project.map(PathBuf::from),
            date_began: last_used,
            date_last_used: last_used,
            message_count: messages,
            preview_messages: Vec::new(),
            source_path: PathBuf::from("/tmp/x"),
        }
    }

    /// Three sessions over two local days, two projects, and two providers.
    fn fixture() -> Vec<Session> {
        vec![
            session(
                "alpha",
                ProviderKind::Claude,
                Some("/home/dev/alpha"),
                Some(utc(2026, 8, 25, 20)),
                10,
            ),
            session(
                "beta",
                ProviderKind::Codex,
                Some("/home/dev/beta"),
                Some(utc(2026, 8, 26, 20)),
                5,
            ),
            session(
                "gamma",
                ProviderKind::Claude,
                Some("/home/dev/alpha"),
                Some(utc(2026, 8, 26, 22)),
                7,
            ),
        ]
    }

    // --- The reconciliation guarantee ---------------------------------------

    #[test]
    fn every_grouping_counts_every_session_exactly_once() {
        // Includes a session with no project and one with no date, the two
        // cases most likely to be silently dropped.
        let mut sessions = fixture();
        sessions.push(session("orphan", ProviderKind::Gemini, None, None, 3));
        sessions.push(session(
            "no-project",
            ProviderKind::Copilot,
            None,
            Some(utc(2026, 8, 26, 20)),
            2,
        ));

        for group_by in GroupBy::all() {
            let report = build(&sessions, Vec::new(), &options(group_by));
            let bucketed: usize = report.buckets.iter().map(|b| b.session_count).sum();
            assert_eq!(
                bucketed,
                sessions.len(),
                "grouping by {group_by} lost or duplicated a session"
            );
            assert_eq!(report.totals.session_count, sessions.len());
            let messages: usize = report.buckets.iter().map(|b| b.message_count).sum();
            assert_eq!(messages, report.totals.message_count);
        }
    }

    #[test]
    fn a_session_lands_in_exactly_one_time_bucket() {
        // Began on one local day and last used on the next; it is attributed
        // once, by last-used, rather than counted in both.
        let mut s = session("spanning", ProviderKind::Claude, None, None, 4);
        s.date_began = Some(utc(2026, 8, 25, 20));
        s.date_last_used = Some(utc(2026, 8, 26, 20));

        let report = build(&[s], Vec::new(), &options(GroupBy::Day));
        assert_eq!(report.buckets.len(), 1);
        assert_eq!(report.buckets[0].label, "Wed Aug 26, 2026");
    }

    #[test]
    fn the_date_field_chooses_which_bucket_a_session_lands_in() {
        let mut s = session("spanning", ProviderKind::Claude, None, None, 4);
        s.date_began = Some(utc(2026, 8, 25, 20));
        s.date_last_used = Some(utc(2026, 8, 26, 20));

        let mut opts = options(GroupBy::Day);
        opts.by = DateField::Began;
        let report = build(&[s], Vec::new(), &opts);
        assert_eq!(report.buckets[0].label, "Tue Aug 25, 2026");
    }

    // --- Bucketing and ordering ---------------------------------------------

    #[test]
    fn daily_buckets_read_newest_first() {
        let report = build(&fixture(), Vec::new(), &options(GroupBy::Day));
        let labels: Vec<_> = report.buckets.iter().map(|b| b.label.as_str()).collect();
        assert_eq!(labels, ["Wed Aug 26, 2026", "Tue Aug 25, 2026"]);
        assert_eq!(report.buckets[0].session_count, 2);
        assert_eq!(report.buckets[0].message_count, 12);
    }

    #[test]
    fn undated_work_trails_the_timeline() {
        let mut sessions = fixture();
        sessions.push(session("orphan", ProviderKind::Gemini, None, None, 3));
        let report = build(&sessions, Vec::new(), &options(GroupBy::Day));
        assert_eq!(report.buckets.last().unwrap().label, group::UNDATED);
    }

    #[test]
    fn project_buckets_lead_with_the_busiest() {
        let report = build(&fixture(), Vec::new(), &options(GroupBy::Project));
        let labels: Vec<_> = report.buckets.iter().map(|b| b.label.as_str()).collect();
        assert_eq!(labels, ["/home/dev/alpha", "/home/dev/beta"]);
        assert_eq!(report.buckets[0].session_count, 2);
    }

    #[test]
    fn provider_buckets_lead_with_the_busiest() {
        let report = build(&fixture(), Vec::new(), &options(GroupBy::Provider));
        assert_eq!(report.buckets[0].label, "Claude");
        assert_eq!(report.buckets[0].session_count, 2);
        assert_eq!(report.buckets[1].label, "Codex");
    }

    #[test]
    fn bucket_rollups_rank_providers_and_projects_by_count() {
        let report = build(&fixture(), Vec::new(), &options(GroupBy::None));
        let bucket = &report.buckets[0];
        assert_eq!(bucket.label, group::ALL_SESSIONS);
        assert_eq!(bucket.providers[0], (ProviderKind::Claude, 2));
        assert_eq!(bucket.projects[0], (PathBuf::from("/home/dev/alpha"), 2));
    }

    #[test]
    fn bucket_activity_spans_its_sessions() {
        let report = build(&fixture(), Vec::new(), &options(GroupBy::None));
        let bucket = &report.buckets[0];
        assert_eq!(bucket.first_activity, Some(utc(2026, 8, 25, 20)));
        assert_eq!(bucket.last_activity, Some(utc(2026, 8, 26, 22)));
    }

    // --- Totals --------------------------------------------------------------

    #[test]
    fn totals_count_distinct_local_days_projects_and_providers() {
        let report = build(&fixture(), Vec::new(), &options(GroupBy::Provider));
        assert_eq!(report.totals.session_count, 3);
        assert_eq!(report.totals.message_count, 22);
        // Two local days, even though the grouping was by provider.
        assert_eq!(report.totals.active_days, 2);
        assert_eq!(report.totals.project_count, 2);
        assert_eq!(report.totals.provider_count, 2);
    }

    #[test]
    fn active_days_are_counted_in_local_time() {
        // Both are 20:00 UTC, one day apart in UTC; in Pacific time they are
        // noon on Aug 25 and noon on Aug 26, still two distinct local days.
        let sessions = vec![
            session(
                "a",
                ProviderKind::Claude,
                None,
                Some(utc(2026, 8, 25, 20)),
                1,
            ),
            session(
                "b",
                ProviderKind::Claude,
                None,
                Some(utc(2026, 8, 26, 4)),
                1,
            ),
        ];
        // 04:00 UTC on Aug 26 is 20:00 local on Aug 25, so this is one day.
        let report = build(&sessions, Vec::new(), &options(GroupBy::Day));
        assert_eq!(report.totals.active_days, 1);
        assert_eq!(report.buckets.len(), 1);
    }

    #[test]
    fn an_empty_session_list_yields_an_empty_report() {
        let report = build(&[], Vec::new(), &options(GroupBy::Day));
        assert!(report.is_empty());
        assert_eq!(report.totals, Totals::default());
    }

    // --- Detail levels -------------------------------------------------------

    #[test]
    fn counts_detail_omits_the_session_roster() {
        let mut opts = options(GroupBy::Day);
        opts.detail = Detail::Counts;
        let report = build(&fixture(), Vec::new(), &opts);
        assert!(report.buckets.iter().all(|b| b.sessions.is_empty()));
        // The counts themselves survive.
        assert_eq!(report.buckets[0].session_count, 2);
    }

    #[test]
    fn sessions_detail_includes_the_roster_without_a_gist() {
        let report = build(&fixture(), Vec::new(), &options(GroupBy::Day));
        assert_eq!(report.buckets[0].sessions.len(), 2);
        assert!(report.buckets[0].sessions.iter().all(|s| s.gist.is_none()));
    }

    #[test]
    fn full_detail_takes_a_one_line_gist_from_the_preview() {
        let mut s = session(
            "alpha",
            ProviderKind::Claude,
            None,
            Some(utc(2026, 8, 26, 20)),
            2,
        );
        s.preview_messages = vec![
            MessagePreview {
                role: Role::Assistant,
                content: "Here is the plan.".to_string(),
                timestamp: None,
            },
            MessagePreview {
                role: Role::User,
                content: "Please  refactor\nthe  parser".to_string(),
                timestamp: None,
            },
        ];
        let mut opts = options(GroupBy::Day);
        opts.detail = Detail::Full;
        let report = build(&[s], Vec::new(), &opts);
        // The user turn wins over the earlier assistant turn, and whitespace is
        // collapsed so it fits one line.
        assert_eq!(
            report.buckets[0].sessions[0].gist.as_deref(),
            Some("Please refactor the parser")
        );
    }

    #[test]
    fn a_gist_is_truncated_and_marked() {
        let mut s = session(
            "alpha",
            ProviderKind::Claude,
            None,
            Some(utc(2026, 8, 26, 20)),
            1,
        );
        s.preview_messages = vec![MessagePreview {
            role: Role::User,
            content: "x".repeat(400),
            timestamp: None,
        }];
        let mut opts = options(GroupBy::Day);
        opts.detail = Detail::Full;
        let report = build(&[s], Vec::new(), &opts);
        let gist = report.buckets[0].sessions[0].gist.as_deref().unwrap();
        assert_eq!(gist.chars().count(), GIST_CHARS + 1);
        assert!(gist.ends_with('\u{2026}'));
    }

    #[test]
    fn a_session_with_no_preview_has_no_gist() {
        let mut opts = options(GroupBy::Day);
        opts.detail = Detail::Full;
        let report = build(&fixture(), Vec::new(), &opts);
        assert!(report.buckets[0].sessions.iter().all(|s| s.gist.is_none()));
    }

    // --- Warnings ------------------------------------------------------------

    #[test]
    fn warnings_survive_into_the_report() {
        let warnings = vec!["provider Gemini failed to scan".to_string()];
        let report = build(&fixture(), warnings.clone(), &options(GroupBy::Day));
        assert_eq!(report.warnings, warnings);
    }

    #[test]
    fn repo_grouping_collapses_a_checkout_into_one_bucket() {
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let sessions = vec![
            session(
                "a",
                ProviderKind::Claude,
                manifest.join("src").to_str(),
                Some(utc(2026, 8, 26, 20)),
                1,
            ),
            session(
                "b",
                ProviderKind::Codex,
                manifest.join("tests").to_str(),
                Some(utc(2026, 8, 26, 20)),
                1,
            ),
        ];
        let report = build(&sessions, Vec::new(), &options(GroupBy::Repo));
        assert_eq!(report.buckets.len(), 1);
        assert_eq!(
            report.buckets[0].label,
            Path::new(&manifest).display().to_string()
        );
        assert_eq!(report.buckets[0].session_count, 2);
    }
}
