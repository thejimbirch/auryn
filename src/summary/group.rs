//! Grouping dimensions for a work summary.
//!
//! A [`GroupBy`] decides what a bucket *is*: a calendar period, a project
//! directory, the enclosing git repository, or the provider that produced the
//! session. Extracting a [`Key`] is pure apart from repository detection, which
//! stats the filesystem to find a `.git` marker.
//!
//! No session is ever dropped for lacking the grouping attribute. A session
//! with no project path, or with no date at all, gets its own explicit bucket,
//! so a report's totals always reconcile with `auryn list`.

use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use chrono::{DateTime, FixedOffset, NaiveDate, Utc};

use crate::models::{ProviderKind, Session};
use crate::summary::period::{self, Unit};

/// How far up the directory tree repository detection will walk. Deep enough
/// for any realistic checkout, shallow enough to bound the filesystem calls.
const MAX_REPO_DEPTH: usize = 64;

/// Label used for sessions whose provider recorded no project directory.
pub const NO_PROJECT: &str = "(no project)";

/// Label used for sessions carrying no usable timestamp.
pub const UNDATED: &str = "(undated)";

/// Label used when grouping is switched off.
pub const ALL_SESSIONS: &str = "All sessions";

/// The dimension sessions are grouped along.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GroupBy {
    #[default]
    Day,
    Week,
    Month,
    Project,
    Repo,
    Provider,
    None,
}

impl GroupBy {
    /// The calendar unit this grouping buckets by, if it is time-based.
    pub fn unit(&self) -> Option<Unit> {
        match self {
            GroupBy::Day => Some(Unit::Day),
            GroupBy::Week => Some(Unit::Week),
            GroupBy::Month => Some(Unit::Month),
            _ => None,
        }
    }

    /// Every grouping, in the order `--help` should list them.
    pub fn all() -> [GroupBy; 7] {
        [
            GroupBy::Day,
            GroupBy::Week,
            GroupBy::Month,
            GroupBy::Project,
            GroupBy::Repo,
            GroupBy::Provider,
            GroupBy::None,
        ]
    }

    /// Stable machine-readable name, as accepted on the command line.
    pub fn as_str(&self) -> &'static str {
        match self {
            GroupBy::Day => "day",
            GroupBy::Week => "week",
            GroupBy::Month => "month",
            GroupBy::Project => "project",
            GroupBy::Repo => "repo",
            GroupBy::Provider => "provider",
            GroupBy::None => "none",
        }
    }
}

impl fmt::Display for GroupBy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for GroupBy {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "day" | "daily" => Ok(GroupBy::Day),
            "week" | "weekly" => Ok(GroupBy::Week),
            "month" | "monthly" => Ok(GroupBy::Month),
            "project" | "folder" => Ok(GroupBy::Project),
            "repo" | "repository" => Ok(GroupBy::Repo),
            "provider" | "agent" | "tool" => Ok(GroupBy::Provider),
            "none" | "all" => Ok(GroupBy::None),
            other => Err(format!("unknown grouping: {other}")),
        }
    }
}

/// Which timestamp places a session in time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DateField {
    /// When the session was last active. The default: it answers "when did I
    /// work on this?" for a session revisited over several days.
    #[default]
    LastUsed,
    /// When the session started.
    Began,
}

impl DateField {
    /// The timestamp that places `session` in time, falling back to the other
    /// end when the preferred one is missing so a dated session is never
    /// treated as undated.
    pub fn of(&self, session: &Session) -> Option<DateTime<Utc>> {
        match self {
            DateField::LastUsed => session.date_last_used.or(session.date_began),
            DateField::Began => session.date_began.or(session.date_last_used),
        }
    }
}

impl FromStr for DateField {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "last-used" | "last_used" | "last" | "used" => Ok(DateField::LastUsed),
            "began" | "begun" | "start" | "started" => Ok(DateField::Began),
            other => Err(format!("unknown date field: {other}")),
        }
    }
}

/// The identity of one bucket. Ordering is applied by the aggregator, not by
/// this type, because it differs per grouping.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Key {
    /// A calendar period, identified by the local date it starts on.
    Period(NaiveDate),
    /// A project directory or repository root.
    Path(PathBuf),
    /// A session that carries no project path.
    NoProject,
    /// One provider.
    Provider(ProviderKind),
    /// A session with no usable timestamp, under a time-based grouping.
    Undated,
    /// The single bucket used when grouping is switched off.
    All,
}

/// Extracts the bucket a session belongs to under `group_by`.
pub fn key_of(session: &Session, group_by: GroupBy, field: DateField, offset: FixedOffset) -> Key {
    match group_by {
        GroupBy::Day | GroupBy::Week | GroupBy::Month => {
            let unit = group_by.unit().expect("time-based grouping has a unit");
            match field.of(session) {
                Some(when) => Key::Period(period::bucket_key(when, unit, offset)),
                None => Key::Undated,
            }
        }
        GroupBy::Project => match &session.project_path {
            Some(path) => Key::Path(path.clone()),
            None => Key::NoProject,
        },
        GroupBy::Repo => match session.project_path.as_deref().and_then(repo_root) {
            Some(root) => Key::Path(root),
            // No repository above it, so fall back to the directory itself
            // rather than lumping unrelated work together.
            None => match &session.project_path {
                Some(path) => Key::Path(path.clone()),
                None => Key::NoProject,
            },
        },
        GroupBy::Provider => Key::Provider(session.provider),
        GroupBy::None => Key::All,
    }
}

/// Renders a bucket key for display.
pub fn label_of(key: &Key, group_by: GroupBy) -> String {
    match key {
        Key::Period(date) => match group_by.unit() {
            Some(unit) => period::bucket_label(*date, unit),
            None => date.to_string(),
        },
        Key::Path(path) => path.display().to_string(),
        Key::NoProject => NO_PROJECT.to_string(),
        Key::Provider(provider) => provider.display_name().to_string(),
        Key::Undated => UNDATED.to_string(),
        Key::All => ALL_SESSIONS.to_string(),
    }
}

/// Finds the git repository containing `path`, by walking up to the nearest
/// ancestor holding a `.git` entry.
///
/// A linked worktree records `.git` as a *file* pointing back at the main
/// repository, so a naive walk would stop there and report every worktree as
/// its own repository. For a work summary that is the wrong answer: four ticket
/// branches of one project are still that project. So a `.git` file is followed
/// to the repository it belongs to.
///
/// The walk is bounded, and a path that no longer exists on disk yields `None`;
/// the caller then falls back to the directory as recorded.
pub fn repo_root(path: &Path) -> Option<PathBuf> {
    let marker = path
        .ancestors()
        .take(MAX_REPO_DEPTH)
        .find(|dir| dir.join(".git").exists())?;
    let git = marker.join(".git");
    let root = if git.is_dir() {
        marker.to_path_buf()
    } else {
        // A `.git` file means a worktree or submodule; follow it, and fall back
        // to the directory holding it when the pointer is unreadable.
        main_repo_of(&git).unwrap_or_else(|| marker.to_path_buf())
    };
    // Normalize both branches the same way. A worktree pointer can be relative,
    // so following it yields a path containing `..`; without this a repository
    // and its own worktree could resolve to two spellings of one directory and
    // land in separate buckets, which is the bug this function exists to avoid.
    Some(std::fs::canonicalize(&root).unwrap_or(root))
}

/// Resolves a `.git` file to the root of the repository that owns it.
///
/// The file holds a single `gitdir: <path>` line. For a linked worktree that
/// path has the shape `<repo>/.git/worktrees/<name>`, so the repository root is
/// the grandparent of the `.git` directory in it. Everything here is treated as
/// untrusted input read from disk: a missing line, an unexpected shape, or a
/// target that no longer exists returns `None` rather than guessing.
fn main_repo_of(git_file: &Path) -> Option<PathBuf> {
    // Bounded read: this file is a single short line in every real repository.
    let raw = std::fs::read_to_string(git_file).ok()?;
    let pointer = raw
        .lines()
        .find_map(|line| line.trim().strip_prefix("gitdir:"))?
        .trim();
    if pointer.is_empty() {
        return None;
    }

    // The pointer may be relative to the directory holding the `.git` file.
    let target = match Path::new(pointer).is_absolute() {
        true => PathBuf::from(pointer),
        false => git_file.parent()?.join(pointer),
    };

    // Walk up to the `.git` directory the pointer lives inside; its parent is
    // the repository root. A submodule's pointer resolves the same way.
    let git_dir = target
        .ancestors()
        .take(MAX_REPO_DEPTH)
        .find(|dir| dir.file_name() == Some(std::ffi::OsStr::new(".git")))?;
    let root = git_dir.parent()?;
    match root.is_dir() {
        true => Some(root.to_path_buf()),
        false => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Session;
    use chrono::TimeZone;

    fn pacific() -> FixedOffset {
        FixedOffset::east_opt(-8 * 3600).unwrap()
    }

    fn utc(y: i32, m: u32, d: u32, h: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, h, 0, 0).unwrap()
    }

    fn session(provider: ProviderKind, project: Option<&str>) -> Session {
        Session {
            id: Session::make_id(provider, "x"),
            provider,
            provider_session_id: "x".to_string(),
            session_name: "X".to_string(),
            project_path: project.map(PathBuf::from),
            date_began: None,
            date_last_used: None,
            message_count: 0,
            preview_messages: Vec::new(),
            source_path: PathBuf::from("/tmp/x"),
        }
    }

    #[test]
    fn group_by_parses_names_and_aliases() {
        assert_eq!("day".parse::<GroupBy>().unwrap(), GroupBy::Day);
        assert_eq!("Daily".parse::<GroupBy>().unwrap(), GroupBy::Day);
        assert_eq!("agent".parse::<GroupBy>().unwrap(), GroupBy::Provider);
        assert_eq!("repository".parse::<GroupBy>().unwrap(), GroupBy::Repo);
        assert_eq!("  folder ".parse::<GroupBy>().unwrap(), GroupBy::Project);
        assert!("sideways".parse::<GroupBy>().is_err());
    }

    #[test]
    fn group_by_round_trips_through_str() {
        for group in GroupBy::all() {
            assert_eq!(group.as_str().parse::<GroupBy>().unwrap(), group);
        }
    }

    #[test]
    fn date_field_parses_and_falls_back_to_the_other_end() {
        assert_eq!("began".parse::<DateField>().unwrap(), DateField::Began);
        assert_eq!(
            "last-used".parse::<DateField>().unwrap(),
            DateField::LastUsed
        );
        assert!("whenever".parse::<DateField>().is_err());

        let mut s = session(ProviderKind::Claude, None);
        s.date_began = Some(utc(2026, 8, 25, 12));
        // No last-used date, so a last-used grouping still places the session.
        assert_eq!(DateField::LastUsed.of(&s), Some(utc(2026, 8, 25, 12)));
        assert_eq!(DateField::Began.of(&s), Some(utc(2026, 8, 25, 12)));
    }

    #[test]
    fn time_grouping_uses_the_local_day() {
        let mut s = session(ProviderKind::Claude, None);
        // 23:58 local on Aug 25 is 07:58 UTC on Aug 26.
        s.date_last_used = Some(utc(2026, 8, 26, 7));
        let key = key_of(&s, GroupBy::Day, DateField::LastUsed, pacific());
        assert_eq!(
            key,
            Key::Period(NaiveDate::from_ymd_opt(2026, 8, 25).unwrap())
        );
    }

    #[test]
    fn undated_sessions_get_their_own_bucket_under_time_grouping() {
        let s = session(ProviderKind::Claude, None);
        let key = key_of(&s, GroupBy::Day, DateField::LastUsed, pacific());
        assert_eq!(key, Key::Undated);
        assert_eq!(label_of(&key, GroupBy::Day), UNDATED);
    }

    #[test]
    fn project_grouping_uses_the_recorded_path() {
        let s = session(ProviderKind::Claude, Some("/home/dev/alpha"));
        let key = key_of(&s, GroupBy::Project, DateField::LastUsed, pacific());
        assert_eq!(key, Key::Path(PathBuf::from("/home/dev/alpha")));
    }

    #[test]
    fn sessions_without_a_project_get_their_own_bucket() {
        let s = session(ProviderKind::Claude, None);
        for group in [GroupBy::Project, GroupBy::Repo] {
            let key = key_of(&s, group, DateField::LastUsed, pacific());
            assert_eq!(key, Key::NoProject);
            assert_eq!(label_of(&key, group), NO_PROJECT);
        }
    }

    #[test]
    fn provider_grouping_buckets_by_tool() {
        let s = session(ProviderKind::Codex, None);
        let key = key_of(&s, GroupBy::Provider, DateField::LastUsed, pacific());
        assert_eq!(key, Key::Provider(ProviderKind::Codex));
        assert_eq!(label_of(&key, GroupBy::Provider), "Codex");
    }

    #[test]
    fn no_grouping_puts_everything_in_one_bucket() {
        let a = session(ProviderKind::Claude, Some("/home/dev/alpha"));
        let b = session(ProviderKind::Codex, Some("/home/dev/beta"));
        let key_a = key_of(&a, GroupBy::None, DateField::LastUsed, pacific());
        let key_b = key_of(&b, GroupBy::None, DateField::LastUsed, pacific());
        assert_eq!(key_a, key_b);
        assert_eq!(label_of(&key_a, GroupBy::None), ALL_SESSIONS);
    }

    #[test]
    fn repo_detection_finds_the_enclosing_checkout() {
        // This crate is itself a git repository, so a path inside it resolves
        // to the repository root rather than to the subdirectory.
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let inside = manifest.join("src/summary");
        assert_eq!(repo_root(&inside).as_ref(), Some(&manifest));
    }

    /// Builds a throwaway directory tree under `target/`, so worktree
    /// resolution can be tested against real files rather than a mock.
    fn scratch(name: &str) -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target/test-repo-roots")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Lays out a repository with one linked worktree, the way `git worktree
    /// add` does: the repo has a `.git` directory, the worktree has a `.git`
    /// file pointing into `<repo>/.git/worktrees/<name>`.
    fn repo_with_worktree(name: &str) -> (PathBuf, PathBuf) {
        let base = scratch(name);
        let repo = base.join("project");
        let worktree = repo.join(".claude/worktrees/feature-branch");
        std::fs::create_dir_all(repo.join(".git/worktrees/feature-branch")).unwrap();
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(
            worktree.join(".git"),
            format!(
                "gitdir: {}\n",
                repo.join(".git/worktrees/feature-branch").display()
            ),
        )
        .unwrap();
        (repo, worktree)
    }

    #[test]
    fn a_worktree_resolves_to_its_main_repository() {
        // Found on real data: Claude Code worktrees live inside the repo, each
        // with its own `.git` file, and were each becoming their own bucket.
        let (repo, worktree) = repo_with_worktree("worktree-basic");
        assert_eq!(repo_root(&worktree).as_ref(), Some(&repo));
        // A file deeper inside the worktree resolves the same way.
        let nested = worktree.join("src/module");
        std::fs::create_dir_all(&nested).unwrap();
        assert_eq!(repo_root(&nested).as_ref(), Some(&repo));
    }

    #[test]
    fn a_worktree_and_its_repo_share_one_bucket() {
        let (repo, worktree) = repo_with_worktree("worktree-bucket");
        let a = session(ProviderKind::Claude, repo.to_str());
        let b = session(ProviderKind::Claude, worktree.to_str());
        let key_a = key_of(&a, GroupBy::Repo, DateField::LastUsed, pacific());
        let key_b = key_of(&b, GroupBy::Repo, DateField::LastUsed, pacific());
        assert_eq!(key_a, key_b);
        assert_eq!(key_a, Key::Path(repo));
    }

    #[test]
    fn a_relative_gitdir_pointer_resolves() {
        // Git writes a relative pointer in some configurations.
        let base = scratch("worktree-relative");
        let repo = base.join("project");
        let worktree = repo.join("wt");
        std::fs::create_dir_all(repo.join(".git/worktrees/wt")).unwrap();
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(worktree.join(".git"), "gitdir: ../.git/worktrees/wt\n").unwrap();
        assert_eq!(repo_root(&worktree).as_ref(), Some(&repo));
    }

    #[test]
    fn a_malformed_git_file_falls_back_to_the_directory_holding_it() {
        // The `.git` file is untrusted input read from disk. Each bad shape
        // must degrade to the recorded directory, never panic.
        for (name, contents) in [
            ("worktree-empty", ""),
            ("worktree-nopointer", "this is not a git file\n"),
            ("worktree-blank", "gitdir:   \n"),
            (
                "worktree-missing",
                "gitdir: /nonexistent-auryn/elsewhere/.git/worktrees/x\n",
            ),
            ("worktree-noshape", "gitdir: /tmp\n"),
        ] {
            let base = scratch(name);
            let dir = base.join("checkout");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(".git"), contents).unwrap();
            assert_eq!(
                repo_root(&dir).as_ref(),
                Some(&dir),
                "{name} should fall back to the directory itself"
            );
        }
    }

    #[test]
    fn a_plain_checkout_is_unaffected() {
        // A `.git` directory is the ordinary case and needs no pointer read.
        let base = scratch("plain-checkout");
        let repo = base.join("project");
        let nested = repo.join("src/deep");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(&nested).unwrap();
        assert_eq!(repo_root(&nested).as_ref(), Some(&repo));
    }

    #[test]
    fn repo_grouping_falls_back_to_the_directory_when_there_is_no_repo() {
        // The path does not exist, so no `.git` marker is found anywhere above
        // it and the session keeps its own directory rather than disappearing.
        let s = session(ProviderKind::Claude, Some("/nonexistent-auryn/alpha"));
        let key = key_of(&s, GroupBy::Repo, DateField::LastUsed, pacific());
        assert_eq!(key, Key::Path(PathBuf::from("/nonexistent-auryn/alpha")));
    }

    #[test]
    fn repo_grouping_collapses_subdirectories_of_one_checkout() {
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let a = session(ProviderKind::Claude, manifest.join("src").to_str());
        let b = session(ProviderKind::Codex, manifest.join("tests").to_str());
        let key_a = key_of(&a, GroupBy::Repo, DateField::LastUsed, pacific());
        let key_b = key_of(&b, GroupBy::Repo, DateField::LastUsed, pacific());
        assert_eq!(key_a, key_b);
        assert_eq!(key_a, Key::Path(manifest));
    }
}
