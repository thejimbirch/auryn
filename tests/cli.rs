//! End-to-end tests that invoke the compiled `auryn` binary.
//!
//! Each invocation isolates the config directory via `XDG_CONFIG_HOME` and
//! points the Claude provider at a non-existent root via `AURYN_CLAUDE_DIR`, so
//! output never depends on the developer's real `~/.claude` or environment.
//! Assertions target stable substrings and parsed JSON rather than
//! relative-time strings, which vary with the clock.

use std::path::PathBuf;
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_auryn");

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake")
}

/// Sessions spaced a week apart at midday UTC, so that bucket counts come out
/// the same in every plausible local offset (see `auryn_summary`).
fn summary_fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/summary")
}

fn claude_fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/claude")
}

fn codex_fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/codex")
}

fn gemini_fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/gemini")
}

fn copilot_fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/copilot")
}

/// Builds a command with an isolated config dir. `fake` controls whether the
/// fake provider is enabled and pointed at the fixtures. Real providers are
/// isolated to non-existent roots by `base_command`.
fn auryn(args: &[&str], fake: bool) -> std::process::Output {
    let mut cmd = base_command(args);
    if fake {
        cmd.env("AURYN_FAKE", "1");
        cmd.env("AURYN_FAKE_DIR", fixtures_dir());
    } else {
        cmd.env_remove("AURYN_FAKE");
        cmd.env_remove("AURYN_FAKE_DIR");
    }
    cmd.output().expect("failed to run auryn binary")
}

/// Runs the binary with the Claude provider pointed at the Claude fixtures and
/// the fake provider disabled.
fn auryn_claude(args: &[&str]) -> std::process::Output {
    let mut cmd = base_command(args);
    cmd.env("AURYN_CLAUDE_DIR", claude_fixtures_dir());
    cmd.output().expect("failed to run auryn binary")
}

/// Runs the binary with the Codex provider pointed at the Codex fixtures and
/// the fake provider disabled.
fn auryn_codex(args: &[&str]) -> std::process::Output {
    let mut cmd = base_command(args);
    cmd.env("AURYN_CODEX_DIR", codex_fixtures_dir());
    cmd.output().expect("failed to run auryn binary")
}

/// Runs the binary with the Gemini provider pointed at the Gemini fixtures and
/// the fake provider disabled.
fn auryn_gemini(args: &[&str]) -> std::process::Output {
    let mut cmd = base_command(args);
    cmd.env("AURYN_GEMINI_DIR", gemini_fixtures_dir());
    cmd.output().expect("failed to run auryn binary")
}

/// Runs the binary with the Copilot provider pointed at the Copilot fixtures and
/// the fake provider disabled.
fn auryn_copilot(args: &[&str]) -> std::process::Output {
    let mut cmd = base_command(args);
    cmd.env("AURYN_COPILOT_DIR", copilot_fixtures_dir());
    cmd.output().expect("failed to run auryn binary")
}

/// Runs the binary against the dated summary fixtures.
///
/// Bucketing happens in local time, and these tests must pass on a developer's
/// machine as well as on UTC CI runners. Two things keep them stable: `TZ=UTC`
/// pins the offset where the platform honors it, and the fixtures sit a week
/// apart at midday UTC, so no plausible offset merges two of them or splits
/// one. For the same reason the assertions below count buckets and check
/// totals rather than matching a rendered date label.
fn auryn_summary(args: &[&str]) -> std::process::Output {
    let mut cmd = base_command(args);
    cmd.env("AURYN_FAKE", "1");
    cmd.env("AURYN_FAKE_DIR", summary_fixtures_dir());
    cmd.output().expect("failed to run auryn binary")
}

/// Builds a base command that isolates config and points every real provider at
/// a non-existent root, so no test ever reads the developer's real session
/// storage. Individual helpers override a single provider's root as needed.
fn base_command(args: &[&str]) -> Command {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut cmd = Command::new(BIN);
    cmd.args(args);
    cmd.env("XDG_CONFIG_HOME", manifest.join("target/test-config-home"));
    // Pin the local offset so date bucketing is reproducible across machines.
    cmd.env("TZ", "UTC");
    cmd.env("AURYN_CLAUDE_DIR", manifest.join("target/test-no-claude"));
    cmd.env("AURYN_CODEX_DIR", manifest.join("target/test-no-codex"));
    cmd.env("AURYN_GEMINI_DIR", manifest.join("target/test-no-gemini"));
    cmd.env("AURYN_COPILOT_DIR", manifest.join("target/test-no-copilot"));
    // Default to the fake provider being off; `auryn` turns it on explicitly.
    cmd.env_remove("AURYN_FAKE");
    cmd.env_remove("AURYN_FAKE_DIR");
    cmd
}

fn stdout(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).to_string()
}

#[test]
fn list_renders_fixture_sessions() {
    let out = auryn(&["list"], true);
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(text.contains("Session Name"));
    assert!(text.contains("Task Review"));
    assert!(text.contains("Minimal Session"));
}

#[test]
fn list_reports_no_sessions_when_nothing_discovered() {
    // Claude is registered but its root finds nothing, and the fake provider is
    // disabled, so no sessions are discovered.
    let out = auryn(&["list"], false);
    assert!(out.status.success());
    assert!(stdout(&out).contains("No sessions found."));
}

#[test]
fn list_renders_claude_fixture_sessions() {
    let out = auryn_claude(&["list"]);
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(text.contains("Open Tasks Review"));
    assert!(text.contains("Claude"));
}

#[test]
fn filter_matches_claude_conversation_content() {
    let out = auryn_claude(&["filter", "environments"]);
    assert!(out.status.success());
    let text = stdout(&out);
    // The term appears only in the widget session's conversation, so the blog
    // session (whose name contains "outline") is excluded.
    assert!(text.contains("Open Tasks Review"));
    assert!(!text.contains("outline"));
}

#[test]
fn list_renders_codex_fixture_sessions() {
    let out = auryn_codex(&["list"]);
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(text.contains("Codex"));
    assert!(text.contains("How should the service handle configuration?"));
}

#[test]
fn list_renders_gemini_fixture_sessions() {
    let out = auryn_gemini(&["list"]);
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(text.contains("Gemini"));
    assert!(text.contains("How do I run the tests?"));
    // The injected session-context turn must not surface as a name.
    assert!(!text.contains("session_context"));
}

#[test]
fn list_renders_copilot_fixture_sessions() {
    let out = auryn_copilot(&["list"]);
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(text.contains("Copilot"));
    assert!(text.contains("Review Rust CLI Code"));
}

#[test]
fn list_json_emits_parseable_array() {
    let out = auryn(&["list", "--json"], true);
    assert!(out.status.success());
    let value: serde_json::Value = serde_json::from_str(&stdout(&out)).expect("valid JSON");
    let array = value.as_array().expect("top-level array");
    assert_eq!(array.len(), 2);
    assert!(array.iter().all(|s| s["provider"] == "fake"));
}

#[test]
fn filter_narrows_to_matching_sessions() {
    let out = auryn(&["filter", "task review"], true);
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(text.contains("Task Review"));
    assert!(!text.contains("Minimal Session"));
}

#[test]
fn search_is_an_alias_for_filter() {
    let filter = stdout(&auryn(&["filter", "task"], true));
    let search = stdout(&auryn(&["search", "task"], true));
    assert_eq!(filter, search);
}

#[test]
fn doctor_reports_session_count() {
    let out = auryn(&["doctor"], true);
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(text.contains("Auryn doctor"));
    assert!(text.contains("sessions found: 2"));
}

#[test]
fn config_print_shows_defaults() {
    let out = auryn(&["config", "print"], false);
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(text.contains("preview_turns"));
    assert!(text.contains("[providers.claude]"));
}

// The fake provider's resume command is `echo`, which is a real binary on
// Unix but a shell builtin on Windows, so this hand-off check is Unix-only.
#[cfg(unix)]
#[test]
fn resume_executes_provider_command_and_returns_its_code() {
    // The fake provider's resume command is `echo resume <id>`, so a successful
    // hand-off prints that line and exits 0.
    let out = auryn(&["resume", "fake:fixture-valid-001"], true);
    assert!(out.status.success());
    assert!(stdout(&out).contains("resume fake:fixture-valid-001"));
}

#[test]
fn resume_unknown_session_fails() {
    let out = auryn(&["resume", "fake:does-not-exist"], true);
    assert!(!out.status.success());
}

#[test]
fn export_markdown_includes_metadata_and_turns() {
    let out = auryn(
        &["export", "fake:fixture-valid-001", "--format", "md"],
        true,
    );
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(text.contains("# Task Review"));
    assert!(text.contains("- Provider: Fake"));
    assert!(text.contains("- Session: fake:fixture-valid-001"));
    assert!(text.contains("## User"));
    assert!(text.contains("Can you review the open tasks?"));
    assert!(text.contains("## Assistant"));
    assert!(text.contains("Both staging and production"));
}

#[test]
fn export_json_is_parseable_with_full_messages() {
    let out = auryn(
        &["export", "fake:fixture-valid-001", "--format", "json"],
        true,
    );
    assert!(out.status.success());
    let value: serde_json::Value = serde_json::from_str(&stdout(&out)).expect("valid JSON");
    assert_eq!(value["id"], "fake:fixture-valid-001");
    assert_eq!(value["provider"], "fake");
    let messages = value["messages"].as_array().expect("messages array");
    // The fixture has four turns; the full export emits all of them.
    assert_eq!(messages.len(), 4);
    assert_eq!(value["message_count"], 4);
}

#[test]
fn export_defaults_to_markdown() {
    let out = auryn(&["export", "fake:fixture-valid-001"], true);
    assert!(out.status.success());
    assert!(stdout(&out).contains("# Task Review"));
}

#[test]
fn export_without_provider_prefix_is_rejected_with_guidance() {
    let out = auryn(&["export", "abc-123"], true);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("provider:session_id"));
}

#[test]
fn export_unknown_session_fails() {
    let out = auryn(&["export", "fake:does-not-exist"], true);
    assert!(!out.status.success());
}

#[test]
fn resume_without_provider_prefix_is_rejected_with_guidance() {
    // A bare native id (what a provider CLI prints) lacks the provider prefix
    // resume needs, so it must fail with a message that states the form.
    let out = auryn(&["resume", "abc-123"], true);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("provider:session_id"));
}

// --- summarize ------------------------------------------------------------

#[test]
fn summarize_groups_by_day_with_a_bucket_per_session() {
    // The fixtures sit a week apart, so each falls on its own local day.
    let out = auryn_summary(&["summarize", "--last", "all"]);
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(text.contains("Work summary"), "{text}");
    assert!(text.contains("Grouped: by day"), "{text}");
    assert!(text.contains("Parser Refactor"), "{text}");
    assert!(text.contains("Cache Warmup"), "{text}");
    assert!(text.contains("Theme Build"), "{text}");
}

#[test]
fn summarize_totals_reconcile_with_the_session_list() {
    let listed = auryn_summary(&["list", "--json"]);
    let sessions: serde_json::Value = serde_json::from_str(&stdout(&listed)).unwrap();
    let session_count = sessions.as_array().unwrap().len();

    let out = auryn_summary(&["summarize", "--last", "all", "--format", "json"]);
    assert!(out.status.success());
    let report: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();

    // Every discovered session is accounted for, including the undated one.
    assert_eq!(report["totals"]["session_count"], session_count);
    assert_eq!(report["totals"]["message_count"], 60);
    assert_eq!(report["totals"]["project_count"], 2);

    let bucketed: u64 = report["buckets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["session_count"].as_u64().unwrap())
        .sum();
    assert_eq!(bucketed as usize, session_count);
}

#[test]
fn summarize_json_has_the_documented_shape() {
    let out = auryn_summary(&[
        "summarize",
        "--since",
        "2026-08-01",
        "--until",
        "2026-08-31",
        "--group-by",
        "project",
        "--format",
        "json",
    ]);
    assert!(out.status.success());
    let report: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();

    assert_eq!(report["group_by"], "project");
    assert_eq!(report["detail"], "sessions");
    assert_eq!(report["range"]["since"], "2026-08-01T00:00:00Z");
    // A named end day is inclusive, so the window runs to the start of Sep 1.
    assert_eq!(report["range"]["until"], "2026-09-01T00:00:00Z");

    let buckets = report["buckets"].as_array().unwrap();
    assert_eq!(buckets.len(), 2);
    // Busiest project leads: alpha has two sessions, beta has one.
    assert_eq!(buckets[0]["key"], "/home/dev/projects/alpha");
    assert_eq!(buckets[0]["session_count"], 2);
    assert_eq!(buckets[1]["key"], "/home/dev/projects/beta");
    assert_eq!(buckets[0]["sessions"][0]["provider"], "fake");
}

#[test]
fn summarize_groups_by_project_and_provider() {
    let by_project = stdout(&auryn_summary(&[
        "summarize",
        "--last",
        "all",
        "--group-by",
        "project",
    ]));
    assert!(by_project.contains("Grouped: by project"), "{by_project}");
    assert!(
        by_project.contains("/home/dev/projects/alpha"),
        "{by_project}"
    );

    let by_provider = stdout(&auryn_summary(&[
        "summarize",
        "--last",
        "all",
        "--group-by",
        "provider",
    ]));
    assert!(
        by_provider.contains("Grouped: by provider"),
        "{by_provider}"
    );
    assert!(by_provider.contains("Fake"), "{by_provider}");
}

#[test]
fn summarize_honors_a_date_range() {
    // Only the Aug 17 and Aug 24 sessions are on or after Aug 15.
    let out = auryn_summary(&["summarize", "--since", "2026-08-15", "--format", "json"]);
    assert!(out.status.success());
    let report: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(report["totals"]["session_count"], 2);
    assert_eq!(report["totals"]["message_count"], 50);
}

#[test]
fn summarize_honors_a_project_filter() {
    let out = auryn_summary(&[
        "summarize",
        "--last",
        "all",
        "--project",
        "/home/dev/projects/beta",
        "--format",
        "json",
    ]);
    assert!(out.status.success());
    let report: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(report["totals"]["session_count"], 1);
    assert_eq!(report["totals"]["message_count"], 30);
}

#[test]
fn summarize_detail_levels_change_the_roster() {
    let counts = stdout(&auryn_summary(&[
        "summarize",
        "--last",
        "all",
        "--detail",
        "counts",
    ]));
    assert!(!counts.contains("Parser Refactor"), "{counts}");

    let full = stdout(&auryn_summary(&[
        "summarize",
        "--last",
        "all",
        "--detail",
        "full",
    ]));
    assert!(full.contains("Parser Refactor"), "{full}");
    // A gist is drawn from the preview turns.
    assert!(full.contains("Refactor the parser"), "{full}");
}

#[test]
fn summarize_renders_markdown() {
    let out = auryn_summary(&["summarize", "--last", "all", "--format", "md"]);
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(text.starts_with("# Work summary"), "{text}");
    assert!(text.contains("- Sessions: 4"), "{text}");
    assert!(text.contains("**Parser Refactor**"), "{text}");
}

#[test]
fn summarize_writes_to_a_file_with_out() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/test-summary-out.md");
    let _ = std::fs::remove_file(&path);
    let out = auryn_summary(&[
        "summarize",
        "--last",
        "all",
        "--format",
        "md",
        "--out",
        path.to_str().unwrap(),
    ]);
    assert!(out.status.success());
    // Nothing on stdout; the path is reported on stderr.
    assert!(stdout(&out).is_empty());
    let written = std::fs::read_to_string(&path).unwrap();
    assert!(written.starts_with("# Work summary"), "{written}");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn summarize_reports_an_empty_range_without_failing() {
    let out = auryn_summary(&[
        "summarize",
        "--since",
        "2020-01-01",
        "--until",
        "2020-01-31",
    ]);
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(text.contains("No sessions found in this range."), "{text}");
    // An empty result prints no totals line rather than a row of zeros.
    assert!(!text.contains("Totals:"), "{text}");
}

#[test]
fn summarize_rejects_an_invalid_date() {
    let out = auryn_summary(&["summarize", "--since", "not-a-date"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("invalid date value"), "{err}");
    // The message names the forms that would have worked.
    assert!(err.contains("yesterday"), "{err}");
}

#[test]
fn summarize_rejects_an_unknown_grouping() {
    let out = auryn_summary(&["summarize", "--group-by", "sideways"]);
    assert!(!out.status.success());
}

#[test]
fn last_all_includes_undated_sessions_that_a_range_excludes() {
    // A date gate cannot place an undated session, so it is excluded whenever
    // one is active; `--last all` is how it becomes visible again.
    let unbounded = stdout(&auryn_summary(&["summarize", "--last", "all"]));
    assert!(unbounded.contains("(undated)"), "{unbounded}");

    let ranged = stdout(&auryn_summary(&["summarize", "--since", "2026-08-01"]));
    assert!(!ranged.contains("(undated)"), "{ranged}");
}

#[test]
fn list_accepts_the_shared_selection_flags() {
    let out = auryn_summary(&["list", "--since", "2026-08-15", "--json"]);
    assert!(out.status.success());
    let sessions: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(sessions.as_array().unwrap().len(), 2);
}

#[test]
fn doctor_reports_recent_activity() {
    let out = auryn_summary(&["doctor"]);
    assert!(out.status.success());
    assert!(stdout(&out).contains("active last 7 days"));
}
