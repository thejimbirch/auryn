//! Composable session filtering and ranking.
//!
//! A [`Filter`] combines an optional free-text query with three hard gates: a
//! provider restriction, a date range, and a project path. The gates are
//! applied before scoring, so they narrow the candidate set without disturbing
//! how matches rank. Text matching is case-insensitive and term-wise
//! conjunctive: each term must match either the session metadata (name,
//! provider, project path) *fuzzily* or the conversation content as a
//! *substring* (see
//! [`crate::search::score`]). Matches are ranked best-first by summed score, so
//! title hits surface above content-only hits. With no text query, results keep
//! their incoming order (recency).

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use fuzzy_matcher::skim::SkimMatcherV2;

use crate::models::{ProviderKind, Session};
use crate::search::score;

/// A reusable, composable session filter.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter {
    /// Free-text query; `None` or empty matches everything.
    pub text: Option<String>,
    /// Restrict to a single provider; `None` matches all providers.
    pub provider: Option<ProviderKind>,
    /// Inclusive lower bound on when a session was last active.
    pub since: Option<DateTime<Utc>>,
    /// Exclusive upper bound on when a session was last active, so adjacent
    /// ranges (a day, a week) tile without double-counting a session.
    pub until: Option<DateTime<Utc>>,
    /// Restrict to sessions whose project path lies at or beneath this
    /// directory; `None` matches every project.
    pub project: Option<PathBuf>,
}

impl Filter {
    /// A filter that matches every session.
    pub fn none() -> Self {
        Filter::default()
    }

    /// Returns a filter with the given text query.
    pub fn with_text(mut self, text: impl Into<String>) -> Self {
        let text = text.into();
        self.text = if text.trim().is_empty() {
            None
        } else {
            Some(text)
        };
        self
    }

    /// Returns a filter restricted to a single provider.
    pub fn with_provider(mut self, provider: ProviderKind) -> Self {
        self.provider = Some(provider);
        self
    }

    /// Returns a filter that excludes sessions last active before `since`.
    pub fn with_since(mut self, since: DateTime<Utc>) -> Self {
        self.since = Some(since);
        self
    }

    /// Returns a filter that excludes sessions last active at or after `until`.
    pub fn with_until(mut self, until: DateTime<Utc>) -> Self {
        self.until = Some(until);
        self
    }

    /// Returns a filter restricted to one project directory and its children.
    pub fn with_project(mut self, project: impl Into<PathBuf>) -> Self {
        self.project = Some(project.into());
        self
    }

    /// True when no constraints are active.
    pub fn is_empty(&self) -> bool {
        self.text.is_none()
            && self.provider.is_none()
            && self.since.is_none()
            && self.until.is_none()
            && self.project.is_none()
    }

    /// Tests a single session against this filter.
    pub fn matches(&self, session: &Session) -> bool {
        self.score(session, &score::matcher()).is_some()
    }

    /// Scores a session against this filter, or `None` if it does not match.
    /// The provider, date, and project restrictions are hard gates; only the
    /// text query contributes the fuzzy score used for ranking.
    fn score(&self, session: &Session, matcher: &SkimMatcherV2) -> Option<i64> {
        if let Some(provider) = self.provider
            && session.provider != provider
        {
            return None;
        }
        if !self.matches_dates(session) || !self.matches_project(session) {
            return None;
        }
        match &self.text {
            None => Some(0),
            Some(query) => score::score(
                &metadata_text(session),
                &content_text(session),
                query,
                matcher,
            ),
        }
    }

    /// Tests a session against the date range. A session is placed in time by
    /// when it was last used, falling back to when it began. One with neither
    /// date cannot be placed at all, so it fails an active range rather than
    /// being silently swept into it; with no range set, it passes.
    fn matches_dates(&self, session: &Session) -> bool {
        if self.since.is_none() && self.until.is_none() {
            return true;
        }
        let Some(when) = session.date_last_used.or(session.date_began) else {
            return false;
        };
        if let Some(since) = self.since
            && when < since
        {
            return false;
        }
        if let Some(until) = self.until
            && when >= until
        {
            return false;
        }
        true
    }

    /// Tests a session against the project gate. Both paths are canonicalized
    /// so that `.`, a relative path, or a symlinked home all resolve to the
    /// same directory. Canonicalization reads the filesystem and fails for a
    /// project that has since been moved or deleted; rather than drop such a
    /// session, the comparison falls back to the paths as written.
    fn matches_project(&self, session: &Session) -> bool {
        let Some(root) = &self.project else {
            return true;
        };
        let Some(path) = &session.project_path else {
            return false;
        };
        match (std::fs::canonicalize(root), std::fs::canonicalize(path)) {
            (Ok(root), Ok(path)) => is_within(&root, &path),
            _ => is_within(root, path),
        }
    }

    /// Returns the indices of matching sessions, ranked best-match-first. Ties
    /// (including the no-text case, where every score is equal) preserve the
    /// input order via a stable sort.
    pub fn rank_indices(&self, sessions: &[Session]) -> Vec<usize> {
        let matcher = score::matcher();
        let mut scored: Vec<(usize, i64)> = sessions
            .iter()
            .enumerate()
            .filter_map(|(i, s)| self.score(s, &matcher).map(|sc| (i, sc)))
            .collect();
        scored.sort_by_key(|&(_, score)| std::cmp::Reverse(score));
        scored.into_iter().map(|(i, _)| i).collect()
    }

    /// Returns the matching sessions, ranked best-match-first.
    pub fn apply(&self, sessions: Vec<Session>) -> Vec<Session> {
        let order = self.rank_indices(&sessions);
        let mut slots: Vec<Option<Session>> = sessions.into_iter().map(Some).collect();
        order
            .into_iter()
            .map(|i| slots[i].take().expect("each index taken once"))
            .collect()
    }
}

/// True when `path` is `root` itself or lies beneath it. Comparison is by whole
/// path component, so `/p/auryn` does not match a sibling `/p/auryn-old`.
fn is_within(root: &Path, path: &Path) -> bool {
    path.starts_with(root)
}

/// Builds the metadata blob (name, provider, project path) matched fuzzily.
fn metadata_text(session: &Session) -> String {
    let mut parts: Vec<String> = vec![
        session.session_name.clone(),
        session.provider.display_name().to_string(),
        session.provider.as_str().to_string(),
    ];
    if let Some(path) = &session.project_path {
        parts.push(path.to_string_lossy().into_owned());
    }
    parts.join("\n")
}

/// Builds the lowercased conversation-content blob matched as a substring.
fn content_text(session: &Session) -> String {
    session
        .preview_messages
        .iter()
        .map(|m| m.content.to_lowercase())
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{MessagePreview, Role};
    use std::path::PathBuf;

    /// Builds a session with an explicit last-used timestamp, for date tests.
    fn dated(
        name: &str,
        last_used: Option<DateTime<Utc>>,
        began: Option<DateTime<Utc>>,
    ) -> Session {
        let mut s = session(name, ProviderKind::Claude, None, &[]);
        s.date_last_used = last_used;
        s.date_began = began;
        s
    }

    /// A UTC timestamp, for readable date-gate tests.
    fn utc(y: i32, m: u32, d: u32, h: u32) -> DateTime<Utc> {
        use chrono::TimeZone;
        Utc.with_ymd_and_hms(y, m, d, h, 0, 0).unwrap()
    }

    fn session(
        name: &str,
        provider: ProviderKind,
        project: Option<&str>,
        content: &[&str],
    ) -> Session {
        Session {
            id: Session::make_id(provider, name),
            provider,
            provider_session_id: name.to_string(),
            session_name: name.to_string(),
            project_path: project.map(PathBuf::from),
            date_began: None,
            date_last_used: None,
            message_count: content.len(),
            preview_messages: content
                .iter()
                .map(|c| MessagePreview {
                    role: Role::User,
                    content: c.to_string(),
                    timestamp: None,
                })
                .collect(),
            source_path: PathBuf::from("/tmp/x"),
        }
    }

    #[test]
    fn empty_filter_matches_everything() {
        let s = session("Anything", ProviderKind::Claude, None, &[]);
        assert!(Filter::none().matches(&s));
    }

    #[test]
    fn matches_session_name_case_insensitively() {
        let s = session("Alpha Notes", ProviderKind::Claude, None, &[]);
        assert!(Filter::none().with_text("alpha").matches(&s));
        assert!(Filter::none().with_text("ALPHA").matches(&s));
    }

    #[test]
    fn matches_project_path() {
        let s = session(
            "X",
            ProviderKind::Claude,
            Some("/home/dev/projects/widgets"),
            &[],
        );
        assert!(Filter::none().with_text("widgets").matches(&s));
    }

    #[test]
    fn matches_conversation_content() {
        let s = session(
            "X",
            ProviderKind::Claude,
            None,
            &["Please review the staging environment."],
        );
        assert!(Filter::none().with_text("staging environment").matches(&s));
    }

    #[test]
    fn all_terms_must_match() {
        let s = session(
            "Alpha Notes",
            ProviderKind::Claude,
            None,
            &["review the staging environment"],
        );
        // "alpha" is in the name and "staging" in content: both present.
        assert!(Filter::none().with_text("alpha staging").matches(&s));
        // "kubernetes" appears nowhere.
        assert!(!Filter::none().with_text("alpha kubernetes").matches(&s));
    }

    #[test]
    fn provider_restriction_excludes_other_providers() {
        let claude = session("A", ProviderKind::Claude, None, &[]);
        let codex = session("B", ProviderKind::Codex, None, &[]);
        let filter = Filter::none().with_provider(ProviderKind::Claude);
        assert!(filter.matches(&claude));
        assert!(!filter.matches(&codex));
    }

    #[test]
    fn apply_filters_to_matching_sessions() {
        let sessions = vec![
            session("Alpha", ProviderKind::Claude, None, &[]),
            session("Other", ProviderKind::Claude, None, &[]),
            session("Alpha Two", ProviderKind::Claude, None, &[]),
        ];
        let result = Filter::none().with_text("alpha").apply(sessions);
        assert_eq!(result.len(), 2);
        let names: Vec<_> = result.iter().map(|s| s.session_name.as_str()).collect();
        assert!(names.contains(&"Alpha"));
        assert!(names.contains(&"Alpha Two"));
        assert!(!names.contains(&"Other"));
    }

    #[test]
    fn no_text_filter_preserves_input_order() {
        let sessions = vec![
            session("First", ProviderKind::Claude, None, &[]),
            session("Second", ProviderKind::Claude, None, &[]),
            session("Third", ProviderKind::Claude, None, &[]),
        ];
        let result = Filter::none().apply(sessions);
        let names: Vec<_> = result.iter().map(|s| s.session_name.as_str()).collect();
        assert_eq!(names, ["First", "Second", "Third"]);
    }

    #[test]
    fn ranks_better_matches_first_regardless_of_input_order() {
        // The stronger (exact, contiguous) match should rank ahead of the
        // weaker (scattered subsequence) one, even though it is listed last.
        let sessions = vec![
            session(
                "rich electric cursive notes",
                ProviderKind::Claude,
                None,
                &[],
            ),
            session("recursive plan", ProviderKind::Claude, None, &[]),
        ];
        let result = Filter::none().with_text("recursive").apply(sessions);
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].session_name, "recursive plan");
    }

    #[test]
    fn fuzzy_subsequence_matches() {
        let s = session("Drupal Graph", ProviderKind::Claude, None, &[]);
        // "drpl" is a subsequence of "drupal".
        assert!(Filter::none().with_text("drpl").matches(&s));
    }

    // --- Date gate ----------------------------------------------------------

    #[test]
    fn since_is_inclusive_and_until_is_exclusive() {
        let boundary = utc(2026, 8, 10, 12);
        let s = dated("X", Some(boundary), None);
        // A session exactly at `since` is inside the range.
        assert!(Filter::none().with_since(boundary).matches(&s));
        // A session exactly at `until` is outside it, so adjacent ranges tile
        // without counting the same session twice.
        assert!(!Filter::none().with_until(boundary).matches(&s));
    }

    #[test]
    fn date_gate_excludes_sessions_outside_the_range() {
        let s = dated("X", Some(utc(2026, 8, 10, 12)), None);
        let inside = Filter::none()
            .with_since(utc(2026, 8, 1, 0))
            .with_until(utc(2026, 8, 15, 0));
        let before = Filter::none().with_since(utc(2026, 8, 11, 0));
        let after = Filter::none().with_until(utc(2026, 8, 10, 0));
        assert!(inside.matches(&s));
        assert!(!before.matches(&s));
        assert!(!after.matches(&s));
    }

    #[test]
    fn date_gate_falls_back_to_date_began() {
        // No last-used date, so the session is placed by when it began.
        let s = dated("X", None, Some(utc(2026, 8, 10, 12)));
        assert!(Filter::none().with_since(utc(2026, 8, 1, 0)).matches(&s));
        assert!(!Filter::none().with_since(utc(2026, 8, 11, 0)).matches(&s));
    }

    #[test]
    fn undated_sessions_fail_an_active_range_but_pass_without_one() {
        let s = dated("X", None, None);
        // It cannot be placed in time, so it is not swept into a range.
        assert!(!Filter::none().with_since(utc(2026, 8, 1, 0)).matches(&s));
        assert!(!Filter::none().with_until(utc(2026, 8, 1, 0)).matches(&s));
        // With no range set it is unaffected.
        assert!(Filter::none().matches(&s));
    }

    // --- Project gate -------------------------------------------------------

    #[test]
    fn project_gate_matches_the_directory_and_its_children() {
        let exact = session("A", ProviderKind::Claude, Some("/home/dev/alpha"), &[]);
        let child = session(
            "B",
            ProviderKind::Claude,
            Some("/home/dev/alpha/crates/core"),
            &[],
        );
        let filter = Filter::none().with_project("/home/dev/alpha");
        assert!(filter.matches(&exact));
        assert!(filter.matches(&child));
    }

    #[test]
    fn project_gate_compares_whole_components_not_string_prefixes() {
        // A sibling whose name merely starts with the root's name must not
        // match; `/home/dev/alpha` is not a prefix of `/home/dev/alpha-old`.
        let sibling = session("X", ProviderKind::Claude, Some("/home/dev/alpha-old"), &[]);
        assert!(
            !Filter::none()
                .with_project("/home/dev/alpha")
                .matches(&sibling)
        );
    }

    #[test]
    fn project_gate_excludes_sessions_with_no_project_path() {
        let s = session("X", ProviderKind::Claude, None, &[]);
        assert!(!Filter::none().with_project("/home/dev/alpha").matches(&s));
    }

    #[test]
    fn project_gate_falls_back_to_lexical_compare_for_missing_directories() {
        // Neither path exists on disk, so canonicalization fails and the
        // comparison uses the paths as written rather than dropping the session.
        let s = session(
            "X",
            ProviderKind::Claude,
            Some("/nonexistent-auryn-test/alpha/sub"),
            &[],
        );
        let filter = Filter::none().with_project("/nonexistent-auryn-test/alpha");
        assert!(filter.matches(&s));
    }

    #[test]
    fn project_gate_resolves_relative_paths_through_canonicalization() {
        // `.` and the absolute cwd name the same directory.
        let cwd = std::env::current_dir().unwrap();
        let s = session("X", ProviderKind::Claude, Some(cwd.to_str().unwrap()), &[]);
        assert!(Filter::none().with_project(".").matches(&s));
    }

    // --- Composition --------------------------------------------------------

    #[test]
    fn is_empty_accounts_for_every_gate() {
        assert!(Filter::none().is_empty());
        assert!(!Filter::none().with_since(utc(2026, 8, 1, 0)).is_empty());
        assert!(!Filter::none().with_until(utc(2026, 8, 1, 0)).is_empty());
        assert!(!Filter::none().with_project("/home/dev").is_empty());
    }

    #[test]
    fn gates_narrow_without_disturbing_text_ranking() {
        // Both sessions match the query, but only one is in range; the ranking
        // among survivors is unchanged.
        let mut strong = session("recursive plan", ProviderKind::Claude, None, &[]);
        strong.date_last_used = Some(utc(2026, 8, 10, 12));
        let mut weak = session("rich electric cursive", ProviderKind::Claude, None, &[]);
        weak.date_last_used = Some(utc(2026, 8, 10, 12));
        let mut stale = session("recursive notes", ProviderKind::Claude, None, &[]);
        stale.date_last_used = Some(utc(2026, 1, 1, 12));

        let result = Filter::none()
            .with_text("recursive")
            .with_since(utc(2026, 8, 1, 0))
            .apply(vec![weak, stale, strong]);

        let names: Vec<_> = result.iter().map(|s| s.session_name.as_str()).collect();
        assert_eq!(names, ["recursive plan", "rich electric cursive"]);
    }
}
