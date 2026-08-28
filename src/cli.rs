//! Command-line interface: argument parsing and non-interactive subcommands.
//!
//! The bare `auryn` command launches the TUI (Phase 2). Every other entry here
//! is a scriptable, non-interactive subcommand. Handlers return a process exit
//! code so `main` stays a thin wrapper. All session output can be rendered as a
//! human table or as JSON via `--json` for machine consumption.

use std::io::Write;
use std::path::PathBuf;
use std::process::Command;

use chrono::{DateTime, Utc};
use clap::{Args, Parser, Subcommand, ValueEnum};

use crate::app::{App, ScanOutcome};
use crate::config::AppConfig;
use crate::errors::{AurynError, Result};
use crate::export;
use crate::format;
use crate::models::{ProviderKind, Session};
use crate::paths;
use crate::search::Filter;
use crate::summary::group::{DateField, GroupBy};
use crate::summary::period::{self, Range};
use crate::summary::render::Format as SummaryRenderFormat;
use crate::summary::{self, Detail};

/// Top-level CLI definition.
#[derive(Debug, Parser)]
#[command(
    name = "auryn",
    version,
    about = "Browse, search, preview, and resume AI coding sessions."
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<CommandKind>,
}

/// All supported subcommands. Absence launches the interactive TUI.
#[derive(Debug, Subcommand)]
pub enum CommandKind {
    /// List all discovered sessions.
    List {
        /// Emit machine-readable JSON instead of a table.
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        selection: SelectionArgs,
    },
    /// Filter sessions by free-text query over metadata and content.
    Filter {
        /// The text to match. Multiple words are matched conjunctively.
        query: String,
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        selection: SelectionArgs,
    },
    /// Search sessions; an alias for `filter`.
    Search {
        query: String,
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        selection: SelectionArgs,
    },
    /// Resume a session using the provider's native CLI. The id must include its
    /// provider prefix, in the form provider:session_id.
    Resume {
        /// Session id in the form provider:session_id, e.g. `codex:abc-123`. The
        /// provider prefix is required; run `auryn list --json` to see full ids.
        session_id: String,
    },
    /// Export a session's full conversation as Markdown or JSON.
    Export {
        /// Session id in the form provider:session_id, e.g. `codex:abc-123`.
        /// Run `auryn list --json` to see full ids.
        session_id: String,
        /// Output format.
        #[arg(long, value_enum, default_value_t = ExportFormat::Md)]
        format: ExportFormat,
        /// Write to this file instead of standard output.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Summarize the work in discovered sessions, grouped by period, project,
    /// repository, or provider.
    Summarize {
        #[command(flatten)]
        selection: SelectionArgs,
        /// What each bucket represents.
        #[arg(long = "group-by", value_enum, default_value_t = GroupByArg::Day)]
        group_by: GroupByArg,
        /// Which timestamp places a session in time.
        #[arg(long, value_enum, default_value_t = DateFieldArg::LastUsed)]
        by: DateFieldArg,
        /// How much per-session detail to include.
        #[arg(long, value_enum, default_value_t = DetailArg::Sessions)]
        detail: DetailArg,
        /// Output format.
        #[arg(long, value_enum, default_value_t = SummaryFormat::Text)]
        format: SummaryFormat,
        /// Write to this file instead of standard output.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Report environment, configuration, and provider discovery status.
    Doctor,
    /// Inspect and manage configuration.
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
}

/// Output format for `auryn export`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ExportFormat {
    /// Human-readable Markdown.
    Md,
    /// Machine-readable JSON.
    Json,
}

impl From<ExportFormat> for export::Format {
    fn from(value: ExportFormat) -> Self {
        match value {
            ExportFormat::Md => export::Format::Markdown,
            ExportFormat::Json => export::Format::Json,
        }
    }
}

/// Flags that select which sessions a command operates on.
///
/// Shared by `list`, `filter`, and `summarize` so the three agree on what a
/// date range or a project restriction means. Parsing the date strings needs
/// the current time and the local offset, so it happens in [`SelectionArgs::resolve`]
/// rather than at parse time.
#[derive(Debug, Clone, Default, Args)]
pub struct SelectionArgs {
    /// Only sessions active on or after this point. Accepts a calendar date
    /// (2026-08-01), an RFC 3339 timestamp, `today`, `yesterday`, or a lookback
    /// like 7d, 2w, or 3m.
    #[arg(long)]
    pub since: Option<String>,
    /// Only sessions active before this point. A named day is inclusive, so
    /// `--until 2026-08-28` covers all of August 28.
    #[arg(long)]
    pub until: Option<String>,
    /// A lookback window (7d, 2w, 3m), counting the current unit. Use `all` for
    /// no window. Ignored when `--since` or `--until` is given.
    #[arg(long)]
    pub last: Option<String>,
    /// Only sessions whose project directory is at or beneath this path.
    #[arg(long)]
    pub project: Option<PathBuf>,
    /// Only sessions from this provider.
    #[arg(long, value_parser = parse_provider)]
    pub provider: Option<ProviderKind>,
}

impl SelectionArgs {
    /// Builds the session filter and the resolved window these flags describe.
    ///
    /// `default_last` supplies a lookback when the user named no window at all.
    /// `summarize` passes one so a bare invocation reports a useful week;
    /// `list` passes `None`, because listing everything is its whole job.
    pub fn resolve(
        &self,
        now: DateTime<Utc>,
        offset: chrono::FixedOffset,
        default_last: Option<&str>,
    ) -> Result<(Filter, Range)> {
        let last = self.last.as_deref().or(default_last);
        let range = period::resolve_range(
            self.since.as_deref(),
            self.until.as_deref(),
            last,
            now,
            offset,
        )?;

        let mut filter = Filter::none();
        if let Some(provider) = self.provider {
            filter = filter.with_provider(provider);
        }
        if let Some(project) = &self.project {
            filter = filter.with_project(project.clone());
        }
        if let Some(since) = range.since {
            filter = filter.with_since(since);
        }
        if let Some(until) = range.until {
            filter = filter.with_until(until);
        }
        Ok((filter, range))
    }
}

/// Parses a `--provider` value, reusing the provider name aliases.
fn parse_provider(raw: &str) -> std::result::Result<ProviderKind, String> {
    raw.parse()
}

/// Grouping dimension for `auryn summarize`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum GroupByArg {
    Day,
    Week,
    Month,
    Project,
    Repo,
    Provider,
    None,
}

impl From<GroupByArg> for GroupBy {
    fn from(value: GroupByArg) -> Self {
        match value {
            GroupByArg::Day => GroupBy::Day,
            GroupByArg::Week => GroupBy::Week,
            GroupByArg::Month => GroupBy::Month,
            GroupByArg::Project => GroupBy::Project,
            GroupByArg::Repo => GroupBy::Repo,
            GroupByArg::Provider => GroupBy::Provider,
            GroupByArg::None => GroupBy::None,
        }
    }
}

/// Which timestamp places a session in time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum DateFieldArg {
    /// When the session was last active.
    LastUsed,
    /// When the session started.
    Began,
}

impl From<DateFieldArg> for DateField {
    fn from(value: DateFieldArg) -> Self {
        match value {
            DateFieldArg::LastUsed => DateField::LastUsed,
            DateFieldArg::Began => DateField::Began,
        }
    }
}

/// How much per-session detail a summary carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum DetailArg {
    /// Bucket totals only.
    Counts,
    /// Bucket totals plus the sessions in each.
    Sessions,
    /// As `sessions`, plus a one-line gist per session.
    Full,
}

impl From<DetailArg> for Detail {
    fn from(value: DetailArg) -> Self {
        match value {
            DetailArg::Counts => Detail::Counts,
            DetailArg::Sessions => Detail::Sessions,
            DetailArg::Full => Detail::Full,
        }
    }
}

/// Output format for `auryn summarize`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum SummaryFormat {
    /// Aligned plain text.
    Text,
    /// Markdown.
    Md,
    /// Machine-readable JSON.
    Json,
}

impl From<SummaryFormat> for SummaryRenderFormat {
    fn from(value: SummaryFormat) -> Self {
        match value {
            SummaryFormat::Text => SummaryRenderFormat::Text,
            SummaryFormat::Md => SummaryRenderFormat::Markdown,
            SummaryFormat::Json => SummaryRenderFormat::Json,
        }
    }
}

/// `auryn config` actions.
#[derive(Debug, Subcommand)]
pub enum ConfigAction {
    /// Print the path to the configuration file.
    Path,
    /// Print the effective configuration as TOML.
    Print,
    /// Write a default configuration file if none exists.
    Init,
    /// Open the configuration file in `$EDITOR`.
    Edit,
}

/// Parses arguments and dispatches to the matching handler, returning the
/// process exit code.
pub fn run() -> Result<i32> {
    let cli = Cli::parse();
    match cli.command {
        None => run_tui(),
        Some(CommandKind::List { json, selection }) => cmd_list(json, &selection),
        Some(CommandKind::Filter {
            query,
            json,
            selection,
        }) => cmd_filter(&query, json, &selection),
        Some(CommandKind::Search {
            query,
            json,
            selection,
        }) => cmd_filter(&query, json, &selection),
        Some(CommandKind::Resume { session_id }) => cmd_resume(&session_id),
        Some(CommandKind::Export {
            session_id,
            format,
            out,
        }) => cmd_export(&session_id, format, out.as_deref()),
        Some(CommandKind::Summarize {
            selection,
            group_by,
            by,
            detail,
            format,
            out,
        }) => cmd_summarize(&selection, group_by, by, detail, format, out.as_deref()),
        Some(CommandKind::Doctor) => cmd_doctor(),
        Some(CommandKind::Config { action }) => cmd_config(action),
    }
}

/// Launches the interactive TUI. The TUI restores the terminal before
/// returning, so on a resume request we hand off directly to the provider's CLI
/// and return its exit code; otherwise we just exit.
fn run_tui() -> Result<i32> {
    let app = App::load()?;
    match crate::tui::run(&app)? {
        Some(command) => crate::launcher::run(command),
        None => Ok(0),
    }
}

fn cmd_list(json: bool, selection: &SelectionArgs) -> Result<i32> {
    let app = App::load()?;
    // No default window: listing everything is what `list` is for.
    let (filter, _) = selection.resolve(Utc::now(), period::local_offset(), None)?;
    let outcome = app.scan_filtered(&filter);
    emit_sessions(&outcome, json)
}

fn cmd_filter(query: &str, json: bool, selection: &SelectionArgs) -> Result<i32> {
    let app = App::load()?;
    let (filter, _) = selection.resolve(Utc::now(), period::local_offset(), None)?;
    let outcome = app.scan_filtered(&filter.with_text(query));
    emit_sessions(&outcome, json)
}

fn cmd_resume(session_id: &str) -> Result<i32> {
    let app = App::load()?;
    let command = app.resume_command(session_id)?;
    // Hand off the terminal to the provider's CLI and return its exit code.
    crate::launcher::run(command)
}

/// Reads a session's full conversation and renders it to stdout or a file.
/// Writing to stdout treats a closed downstream pipe as a clean exit, matching
/// the other read-only subcommands.
fn cmd_export(
    session_id: &str,
    format: ExportFormat,
    out: Option<&std::path::Path>,
) -> Result<i32> {
    let app = App::load()?;
    let transcript = app.transcript(session_id)?;
    let rendered = transcript.render(format.into())?;

    emit_document(&rendered, out, &format!("Exported {session_id}"))
}

/// Default reporting window when `auryn summarize` is given no range at all.
const DEFAULT_SUMMARY_WINDOW: &str = "7d";

/// Groups the selected sessions into a work summary and renders it.
///
/// The local UTC offset is resolved once here and threaded down, so every
/// bucket boundary and every rendered date agree on the same local day.
fn cmd_summarize(
    selection: &SelectionArgs,
    group_by: GroupByArg,
    by: DateFieldArg,
    detail: DetailArg,
    format: SummaryFormat,
    out: Option<&std::path::Path>,
) -> Result<i32> {
    let app = App::load()?;
    let offset = period::local_offset();
    let (filter, range) = selection.resolve(Utc::now(), offset, Some(DEFAULT_SUMMARY_WINDOW))?;
    let outcome = app.scan_filtered(&filter);

    // A provider that failed to scan becomes a warning inside the report, so a
    // partial result is visibly partial rather than a quietly smaller number.
    let warnings = outcome
        .errors
        .iter()
        .map(|(provider, err)| format!("provider {provider} failed to scan: {err}"))
        .collect();

    let options = summary::Options {
        group_by: group_by.into(),
        by: by.into(),
        detail: detail.into(),
        range,
        offset,
    };
    let report = summary::build(&outcome.sessions, warnings, &options);
    let rendered = report.render(format.into(), offset)?;
    emit_document(&rendered, out, "Wrote summary")
}

/// Writes a rendered document to a file or to standard output.
///
/// Writing to stdout treats a closed downstream pipe as a clean exit, so these
/// read-only subcommands compose with `head` and friends.
fn emit_document(rendered: &str, out: Option<&std::path::Path>, label: &str) -> Result<i32> {
    match out {
        Some(path) => {
            std::fs::write(path, rendered)?;
            eprintln!("{label} to {}", path.display());
        }
        None => {
            let stdout = std::io::stdout();
            let mut handle = stdout.lock();
            if let Err(err) = handle.write_all(rendered.as_bytes()) {
                if err.kind() == std::io::ErrorKind::BrokenPipe {
                    return Ok(0);
                }
                return Err(err.into());
            }
        }
    }
    Ok(0)
}

fn cmd_doctor() -> Result<i32> {
    let app = App::load()?;
    let config_path = paths::config_file()?;
    let config_exists = config_path.exists();

    println!("Auryn doctor");
    println!("  config file:   {}", config_path.display());
    println!(
        "  config status: {}",
        if config_exists {
            "present"
        } else {
            "using defaults (no file)"
        }
    );
    println!("  preview turns: {}", app.config().preview_turns);
    println!("  max file size: {} bytes", app.config().max_file_bytes);

    println!("  providers:");
    if app.providers().is_empty() {
        println!("    (none registered)");
    }
    for provider in app.providers() {
        let root = provider
            .default_root()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "<built-in>".to_string());
        println!("    - {:<8} root: {}", provider.display_name(), root);
    }

    let outcome = app.scan_all();
    println!("  sessions found: {}", outcome.sessions.len());

    // A recent-activity count, which also surfaces that `summarize` exists.
    let offset = period::local_offset();
    if let Ok(range) = period::resolve_range(None, None, Some("7d"), Utc::now(), offset) {
        let mut recent = Filter::none();
        if let Some(since) = range.since {
            recent = recent.with_since(since);
        }
        let count = outcome
            .sessions
            .iter()
            .filter(|s| recent.matches(s))
            .count();
        println!("  active last 7 days: {count} (see 'auryn summarize')");
    }

    for (provider, err) in &outcome.errors {
        println!("  scan error [{provider}]: {err}");
    }

    Ok(0)
}

fn cmd_config(action: ConfigAction) -> Result<i32> {
    match action {
        ConfigAction::Path => {
            println!("{}", paths::config_file()?.display());
            Ok(0)
        }
        ConfigAction::Print => {
            let config = AppConfig::load()?;
            print!("{}", config.to_toml()?);
            Ok(0)
        }
        ConfigAction::Init => {
            let path = paths::config_file()?;
            if path.exists() {
                println!("Configuration already exists at {}", path.display());
                return Ok(0);
            }
            let written = AppConfig::default().save()?;
            println!("Wrote default configuration to {}", written.display());
            Ok(0)
        }
        ConfigAction::Edit => {
            let path = paths::config_file()?;
            if !path.exists() {
                AppConfig::default().save()?;
            }
            let editor = std::env::var("EDITOR").or_else(|_| std::env::var("VISUAL"));
            match editor {
                Ok(editor) => {
                    // Shell-free: spawn the editor binary directly with the path.
                    let status = Command::new(editor).arg(&path).status()?;
                    Ok(status.code().unwrap_or(0))
                }
                Err(_) => {
                    eprintln!("No $EDITOR set. Edit the file directly: {}", path.display());
                    Ok(1)
                }
            }
        }
    }
}

/// Renders a scan outcome as either JSON or a human table, and reports any
/// per-provider scan errors on stderr. A downstream reader closing the pipe
/// (e.g. `auryn list | head`) is treated as a clean exit rather than an error.
fn emit_sessions(outcome: &ScanOutcome, json: bool) -> Result<i32> {
    let stdout = std::io::stdout();
    let mut handle = stdout.lock();
    let result = if json {
        serde_json::to_writer_pretty(&mut handle, &outcome.sessions)
            .map_err(AurynError::from)
            .and_then(|_| writeln!(handle).map_err(AurynError::from))
    } else {
        write!(handle, "{}", render_table(&outcome.sessions)).map_err(AurynError::from)
    };
    if let Err(err) = result {
        if is_broken_pipe(&err) {
            return Ok(0);
        }
        return Err(err);
    }
    for (provider, err) in &outcome.errors {
        eprintln!("warning: provider {provider} failed to scan: {err}");
    }
    Ok(0)
}

/// True when an error stems from a downstream reader closing the pipe.
fn is_broken_pipe(err: &AurynError) -> bool {
    match err {
        AurynError::Io(io) => io.kind() == std::io::ErrorKind::BrokenPipe,
        AurynError::Json(json) => json.io_error_kind() == Some(std::io::ErrorKind::BrokenPipe),
        _ => false,
    }
}

/// Renders sessions as an aligned, terminal-native text table.
fn render_table(sessions: &[Session]) -> String {
    if sessions.is_empty() {
        return "No sessions found.\n".to_string();
    }

    let now = Utc::now();
    let headers = [
        "Tool",
        "Date Began",
        "Date Last Used",
        "Messages",
        "Session Name",
    ];

    let rows: Vec<[String; 5]> = sessions
        .iter()
        .map(|s| {
            [
                s.provider.display_name().to_string(),
                format::absolute_date_opt(s.date_began),
                format::relative_time_opt(s.date_last_used, now),
                s.message_count.to_string(),
                s.session_name.clone(),
            ]
        })
        .collect();

    let mut widths = headers.map(|h| h.len());
    for row in &rows {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(cell.chars().count());
        }
    }

    let mut out = String::new();
    push_row(&mut out, &headers.map(|h| h.to_string()), &widths);
    for row in &rows {
        push_row(&mut out, row, &widths);
    }
    out
}

fn push_row(out: &mut String, cells: &[String; 5], widths: &[usize; 5]) {
    let mut line = String::new();
    for (i, cell) in cells.iter().enumerate() {
        if i > 0 {
            line.push_str("  ");
        }
        let pad = widths[i].saturating_sub(cell.chars().count());
        line.push_str(cell);
        for _ in 0..pad {
            line.push(' ');
        }
    }
    // Trim trailing padding on the final column for clean output.
    out.push_str(line.trim_end());
    out.push('\n');
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ProviderKind, Session};
    use std::path::PathBuf;

    fn session(name: &str, provider: ProviderKind, count: usize) -> Session {
        Session {
            id: Session::make_id(provider, name),
            provider,
            provider_session_id: name.to_string(),
            session_name: name.to_string(),
            project_path: None,
            date_began: None,
            date_last_used: None,
            message_count: count,
            preview_messages: Vec::new(),
            source_path: PathBuf::from("/tmp/x"),
        }
    }

    #[test]
    fn empty_table_has_friendly_message() {
        assert_eq!(render_table(&[]), "No sessions found.\n");
    }

    #[test]
    fn table_includes_headers_and_rows() {
        let sessions = vec![session("Alpha Notes", ProviderKind::Claude, 87)];
        let table = render_table(&sessions);
        assert!(table.contains("Session Name"));
        assert!(table.contains("Alpha Notes"));
        assert!(table.contains("Claude"));
        assert!(table.contains("87"));
    }

    #[test]
    fn cli_parses_list_json_flag() {
        let cli = Cli::try_parse_from(["auryn", "list", "--json"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(CommandKind::List { json: true, .. })
        ));
    }

    #[test]
    fn cli_parses_filter_query() {
        let cli = Cli::try_parse_from(["auryn", "filter", "open tasks"]).unwrap();
        match cli.command {
            Some(CommandKind::Filter { query, json, .. }) => {
                assert_eq!(query, "open tasks");
                assert!(!json);
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn cli_parses_summarize_defaults() {
        let cli = Cli::try_parse_from(["auryn", "summarize"]).unwrap();
        match cli.command {
            Some(CommandKind::Summarize {
                selection,
                group_by,
                by,
                detail,
                format,
                out,
            }) => {
                assert_eq!(group_by, GroupByArg::Day);
                assert_eq!(by, DateFieldArg::LastUsed);
                assert_eq!(detail, DetailArg::Sessions);
                assert_eq!(format, SummaryFormat::Text);
                assert!(out.is_none());
                // No window is named; the handler supplies the default.
                assert!(selection.since.is_none());
                assert!(selection.last.is_none());
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn cli_parses_every_summarize_flag() {
        let cli = Cli::try_parse_from([
            "auryn",
            "summarize",
            "--since",
            "2026-08-01",
            "--until",
            "2026-08-28",
            "--group-by",
            "week",
            "--by",
            "began",
            "--detail",
            "full",
            "--format",
            "json",
            "--project",
            "/home/dev/alpha",
            "--provider",
            "claude",
            "--out",
            "report.json",
        ])
        .unwrap();
        match cli.command {
            Some(CommandKind::Summarize {
                selection,
                group_by,
                by,
                detail,
                format,
                out,
            }) => {
                assert_eq!(selection.since.as_deref(), Some("2026-08-01"));
                assert_eq!(selection.until.as_deref(), Some("2026-08-28"));
                assert_eq!(selection.project, Some(PathBuf::from("/home/dev/alpha")));
                assert_eq!(selection.provider, Some(ProviderKind::Claude));
                assert_eq!(group_by, GroupByArg::Week);
                assert_eq!(by, DateFieldArg::Began);
                assert_eq!(detail, DetailArg::Full);
                assert_eq!(format, SummaryFormat::Json);
                assert_eq!(out, Some(PathBuf::from("report.json")));
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn summarize_rejects_unknown_enum_values() {
        assert!(Cli::try_parse_from(["auryn", "summarize", "--group-by", "sideways"]).is_err());
        assert!(Cli::try_parse_from(["auryn", "summarize", "--format", "pdf"]).is_err());
        assert!(Cli::try_parse_from(["auryn", "summarize", "--provider", "aider"]).is_err());
    }

    #[test]
    fn selection_flags_are_shared_with_list_and_filter() {
        let cli = Cli::try_parse_from(["auryn", "list", "--last", "7d"]).unwrap();
        match cli.command {
            Some(CommandKind::List { selection, .. }) => {
                assert_eq!(selection.last.as_deref(), Some("7d"));
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn selection_resolves_into_a_filter_and_range() {
        use chrono::{FixedOffset, TimeZone};
        let offset = FixedOffset::east_opt(-8 * 3600).unwrap();
        let now = Utc.with_ymd_and_hms(2026, 8, 26, 18, 0, 0).unwrap();
        let selection = SelectionArgs {
            since: Some("2026-08-01".to_string()),
            provider: Some(ProviderKind::Claude),
            ..SelectionArgs::default()
        };
        let (filter, range) = selection.resolve(now, offset, None).unwrap();
        assert_eq!(range.since, filter.since);
        assert!(range.since.is_some());
        assert_eq!(filter.provider, Some(ProviderKind::Claude));
    }

    #[test]
    fn a_default_window_applies_only_when_no_range_is_named() {
        use chrono::{FixedOffset, TimeZone};
        let offset = FixedOffset::east_opt(-8 * 3600).unwrap();
        let now = Utc.with_ymd_and_hms(2026, 8, 26, 18, 0, 0).unwrap();

        // Nothing named: the default window applies.
        let (_, defaulted) = SelectionArgs::default()
            .resolve(now, offset, Some("7d"))
            .unwrap();
        assert!(defaulted.since.is_some());

        // `list` passes no default, so it still sees everything.
        let (_, unbounded) = SelectionArgs::default().resolve(now, offset, None).unwrap();
        assert_eq!(unbounded, Range::default());
    }

    #[test]
    fn an_invalid_date_is_an_error_not_a_silent_default() {
        use chrono::{FixedOffset, TimeZone};
        let offset = FixedOffset::east_opt(-8 * 3600).unwrap();
        let now = Utc.with_ymd_and_hms(2026, 8, 26, 18, 0, 0).unwrap();
        let selection = SelectionArgs {
            since: Some("not-a-date".to_string()),
            ..SelectionArgs::default()
        };
        assert!(selection.resolve(now, offset, None).is_err());
    }

    #[test]
    fn bare_invocation_has_no_subcommand() {
        let cli = Cli::try_parse_from(["auryn"]).unwrap();
        assert!(cli.command.is_none());
    }
}
