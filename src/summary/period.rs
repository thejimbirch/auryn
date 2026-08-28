//! Time ranges and calendar bucketing for work summaries.
//!
//! Every timestamp Auryn stores is UTC, but a working day is a *local* notion:
//! a session at 7pm Pacific belongs to that evening's work, not to the next
//! UTC day. So all bucketing here happens in local time, expressed as a
//! [`FixedOffset`] the caller resolves once (see [`local_offset`]) and passes
//! down. Following the idiom in [`crate::format`], nothing in this module reads
//! the system clock: `now` and the offset are always parameters, so every
//! calculation is deterministic and unit-testable.
//!
//! Known limit: a fixed offset captured at run time does not re-derive daylight
//! saving for historical dates, so a bucket boundary can be off by an hour for
//! sessions on the far side of a DST change. That is acceptable for a work
//! report and avoids a time-zone database dependency.

use chrono::{
    DateTime, Datelike, Days, FixedOffset, Local, Months, NaiveDate, Offset, TimeZone, Utc,
};

use crate::errors::{AurynError, Result};

/// The calendar unit time buckets are aligned to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Day,
    Week,
    Month,
}

/// A resolved reporting window. Either bound may be absent, leaving that end
/// open. `until` is exclusive, so adjacent windows tile without counting a
/// session twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Range {
    pub since: Option<DateTime<Utc>>,
    pub until: Option<DateTime<Utc>>,
}

/// Which end of a range a value is being parsed for. A bare calendar date names
/// a whole day, so as an end bound it advances to the following midnight; that
/// way `--since 2026-08-01 --until 2026-08-28` covers all of August 28.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bound {
    Start,
    End,
}

/// The machine's current UTC offset. This is the one clock-reading function in
/// the module; callers resolve it once at the entry point and pass it down.
pub fn local_offset() -> FixedOffset {
    Local::now().offset().fix()
}

/// Value of `--last` that asks for no window at all.
pub const UNBOUNDED: &str = "all";

/// Resolves the reporting window from the raw `--since`, `--until`, and
/// `--last` arguments.
///
/// An explicit `--since` or `--until` always wins. `--last` applies only when
/// neither is given, and produces a window that starts at the beginning of the
/// lookback and stays open at the top, so work later today is always included.
/// `--last all` opts out of windowing entirely, which is how a caller that
/// supplies a default lookback still lets the user ask for everything.
pub fn resolve_range(
    since: Option<&str>,
    until: Option<&str>,
    last: Option<&str>,
    now: DateTime<Utc>,
    offset: FixedOffset,
) -> Result<Range> {
    if since.is_some() || until.is_some() {
        return Ok(Range {
            since: since
                .map(|raw| parse_value(raw, Bound::Start, now, offset))
                .transpose()?,
            until: until
                .map(|raw| parse_value(raw, Bound::End, now, offset))
                .transpose()?,
        });
    }
    match last {
        Some(raw) if raw.trim().eq_ignore_ascii_case(UNBOUNDED) => Ok(Range::default()),
        Some(raw) => Ok(Range {
            since: Some(parse_lookback(raw, now, offset)?),
            until: None,
        }),
        None => Ok(Range::default()),
    }
}

/// Parses one `--since` or `--until` value. Accepted forms are a calendar date
/// (`2026-08-01`), an RFC 3339 timestamp, the keywords `today` and `yesterday`,
/// and a lookback window (`7d`, `2w`, `3m`).
///
/// A calendar date and the keywords are read in local time. An RFC 3339
/// timestamp already carries its own offset and is used as given, to the second.
pub fn parse_value(
    raw: &str,
    bound: Bound,
    now: DateTime<Utc>,
    offset: FixedOffset,
) -> Result<DateTime<Utc>> {
    let text = raw.trim();
    if text.is_empty() {
        return Err(invalid(raw));
    }

    // An explicit instant is precise by construction; no bound adjustment.
    if let Ok(exact) = DateTime::parse_from_rfc3339(text) {
        return Ok(exact.with_timezone(&Utc));
    }

    let today = now.with_timezone(&offset).date_naive();
    let date = match text.to_ascii_lowercase().as_str() {
        "today" => today,
        "yesterday" => sub_days(today, 1)?,
        other => match NaiveDate::parse_from_str(other, "%Y-%m-%d") {
            Ok(date) => date,
            // Not a date or keyword, so the only remaining form is a lookback.
            Err(_) => return parse_lookback(text, now, offset),
        },
    };

    let date = match bound {
        Bound::Start => date,
        // A named day is inclusive at the end, so advance past it.
        Bound::End => add_days(date, 1)?,
    };
    Ok(local_midnight(date, offset))
}

/// Parses a lookback window (`7d`, `2w`, `3m`) into the local instant it starts
/// at. The count is inclusive of the current unit: `7d` is the last seven
/// calendar days *including today*, `2w` is this week and the one before it,
/// and `3m` is this month and the two before it.
pub fn parse_lookback(raw: &str, now: DateTime<Utc>, offset: FixedOffset) -> Result<DateTime<Utc>> {
    let text = raw.trim().to_ascii_lowercase();
    // Split off the unit character by char boundary, not byte index: the input
    // is untrusted and a multi-byte tail would panic a byte-wise split.
    let Some(suffix) = text.chars().next_back() else {
        return Err(invalid(raw));
    };
    let digits = &text[..text.len() - suffix.len_utf8()];
    let count: u32 = digits.parse().map_err(|_| invalid(raw))?;
    if count == 0 {
        return Err(invalid(raw));
    }

    let today = now.with_timezone(&offset).date_naive();
    let start = match suffix {
        'd' => sub_days(today, u64::from(count - 1))?,
        'w' => sub_weeks(week_start(today), count - 1)?,
        'm' => sub_months(month_start(today), count - 1)?,
        _ => return Err(invalid(raw)),
    };
    Ok(local_midnight(start, offset))
}

/// The local start of the bucket `when` falls into, as a calendar date. This is
/// the grouping key: it sorts chronologically and renders directly.
pub fn bucket_key(when: DateTime<Utc>, unit: Unit, offset: FixedOffset) -> NaiveDate {
    let date = when.with_timezone(&offset).date_naive();
    match unit {
        Unit::Day => date,
        Unit::Week => week_start(date),
        Unit::Month => month_start(date),
    }
}

/// The instant a bucket begins, for reporting a window's true extent.
pub fn bucket_start(when: DateTime<Utc>, unit: Unit, offset: FixedOffset) -> DateTime<Utc> {
    local_midnight(bucket_key(when, unit, offset), offset)
}

/// Renders a bucket key for display, in a form that reads well in a report.
pub fn bucket_label(key: NaiveDate, unit: Unit) -> String {
    match unit {
        // The weekday earns its place in a daily work log.
        Unit::Day => key.format("%a %b %-d, %Y").to_string(),
        Unit::Week => format!("Week of {}", key.format("%b %-d, %Y")),
        Unit::Month => key.format("%B %Y").to_string(),
    }
}

/// The Monday on or before `date`. Weeks are ISO weeks throughout.
fn week_start(date: NaiveDate) -> NaiveDate {
    let back = u64::from(date.weekday().num_days_from_monday());
    date.checked_sub_days(Days::new(back)).unwrap_or(date)
}

/// The first day of `date`'s month.
fn month_start(date: NaiveDate) -> NaiveDate {
    date.with_day(1).unwrap_or(date)
}

/// Converts a local calendar date's midnight to the equivalent UTC instant. A
/// fixed offset has no ambiguous or skipped local times, so the mapping is
/// always well defined.
fn local_midnight(date: NaiveDate, offset: FixedOffset) -> DateTime<Utc> {
    let naive = date
        .and_hms_opt(0, 0, 0)
        .expect("midnight is a valid time on every date");
    offset
        .from_local_datetime(&naive)
        .single()
        .expect("a fixed offset never yields an ambiguous local time")
        .with_timezone(&Utc)
}

fn add_days(date: NaiveDate, days: u64) -> Result<NaiveDate> {
    date.checked_add_days(Days::new(days))
        .ok_or_else(|| out_of_range(date))
}

fn sub_days(date: NaiveDate, days: u64) -> Result<NaiveDate> {
    date.checked_sub_days(Days::new(days))
        .ok_or_else(|| out_of_range(date))
}

fn sub_weeks(date: NaiveDate, weeks: u32) -> Result<NaiveDate> {
    sub_days(date, u64::from(weeks) * 7)
}

fn sub_months(date: NaiveDate, months: u32) -> Result<NaiveDate> {
    date.checked_sub_months(Months::new(months))
        .ok_or_else(|| out_of_range(date))
}

fn invalid(raw: &str) -> AurynError {
    AurynError::InvalidDate {
        value: raw.to_string(),
    }
}

fn out_of_range(date: NaiveDate) -> AurynError {
    AurynError::InvalidDate {
        value: format!("{date} is outside the supported calendar range"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// UTC-8, a stand-in for a developer working on the US west coast. Every
    /// test passes an explicit offset, so none of them read the system clock.
    fn pacific() -> FixedOffset {
        FixedOffset::east_opt(-8 * 3600).expect("valid offset")
    }

    fn utc(y: i32, m: u32, d: u32, h: u32, min: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, h, min, 0).unwrap()
    }

    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    // --- Local-time bucketing ----------------------------------------------

    #[test]
    fn late_evening_session_buckets_to_the_local_day_not_the_utc_day() {
        // 23:58 on Aug 25 in Pacific time is 07:58 on Aug 26 in UTC. The work
        // happened on the evening of the 25th and must be reported there.
        let when = utc(2026, 8, 26, 7, 58);
        assert_eq!(bucket_key(when, Unit::Day, pacific()), date(2026, 8, 25));
        // Bucketed in UTC it would land on the 26th, which is the bug this
        // whole offset-passing arrangement exists to avoid.
        let utc_offset = FixedOffset::east_opt(0).unwrap();
        assert_eq!(bucket_key(when, Unit::Day, utc_offset), date(2026, 8, 26));
    }

    #[test]
    fn early_morning_session_buckets_to_the_local_day() {
        // 00:30 local on Aug 25 is 08:30 UTC the same day.
        let when = utc(2026, 8, 25, 8, 30);
        assert_eq!(bucket_key(when, Unit::Day, pacific()), date(2026, 8, 25));
    }

    #[test]
    fn weeks_start_on_monday() {
        // Aug 26, 2026 is a Wednesday; its week starts Monday Aug 24.
        let wednesday = utc(2026, 8, 26, 18, 0);
        assert_eq!(
            bucket_key(wednesday, Unit::Week, pacific()),
            date(2026, 8, 24)
        );
    }

    #[test]
    fn sunday_belongs_to_the_week_that_began_the_previous_monday() {
        // Aug 30, 2026 is a Sunday. Under ISO weeks it closes the week that
        // started Monday Aug 24, rather than opening a new one.
        let sunday = utc(2026, 8, 30, 18, 0);
        assert_eq!(bucket_key(sunday, Unit::Week, pacific()), date(2026, 8, 24));
        // The following Monday does open a new week.
        let monday = utc(2026, 8, 31, 18, 0);
        assert_eq!(bucket_key(monday, Unit::Week, pacific()), date(2026, 8, 31));
    }

    #[test]
    fn months_bucket_to_the_first_of_the_month() {
        let when = utc(2026, 8, 26, 18, 0);
        assert_eq!(bucket_key(when, Unit::Month, pacific()), date(2026, 8, 1));
    }

    #[test]
    fn bucket_start_is_local_midnight_expressed_in_utc() {
        // Local midnight on Aug 25 in Pacific time is 08:00 UTC that day.
        let when = utc(2026, 8, 26, 7, 58);
        assert_eq!(
            bucket_start(when, Unit::Day, pacific()),
            utc(2026, 8, 25, 8, 0)
        );
    }

    #[test]
    fn bucket_labels_read_as_a_work_report() {
        assert_eq!(
            bucket_label(date(2026, 8, 25), Unit::Day),
            "Tue Aug 25, 2026"
        );
        assert_eq!(
            bucket_label(date(2026, 8, 24), Unit::Week),
            "Week of Aug 24, 2026"
        );
        assert_eq!(bucket_label(date(2026, 8, 1), Unit::Month), "August 2026");
    }

    // --- Parsing single values ---------------------------------------------

    #[test]
    fn calendar_date_is_read_in_local_time() {
        let now = utc(2026, 8, 26, 18, 0);
        let parsed = parse_value("2026-08-25", Bound::Start, now, pacific()).unwrap();
        assert_eq!(parsed, utc(2026, 8, 25, 8, 0));
    }

    #[test]
    fn a_named_end_day_is_inclusive() {
        // `--until 2026-08-28` must cover all of the 28th, so it resolves to
        // the following local midnight; `until` itself is exclusive.
        let now = utc(2026, 8, 30, 18, 0);
        let parsed = parse_value("2026-08-28", Bound::End, now, pacific()).unwrap();
        assert_eq!(parsed, utc(2026, 8, 29, 8, 0));
    }

    #[test]
    fn rfc3339_timestamps_are_used_exactly() {
        let now = utc(2026, 8, 26, 18, 0);
        let parsed = parse_value("2026-08-25T12:30:00Z", Bound::Start, now, pacific()).unwrap();
        assert_eq!(parsed, utc(2026, 8, 25, 12, 30));
        // Precise instants are not widened at the end bound.
        let end = parse_value("2026-08-25T12:30:00Z", Bound::End, now, pacific()).unwrap();
        assert_eq!(end, utc(2026, 8, 25, 12, 30));
    }

    #[test]
    fn today_and_yesterday_resolve_against_the_local_date() {
        // 01:00 UTC on Aug 27 is still the evening of Aug 26 in Pacific time,
        // so "today" is the 26th, not the 27th.
        let now = utc(2026, 8, 27, 1, 0);
        assert_eq!(
            parse_value("today", Bound::Start, now, pacific()).unwrap(),
            utc(2026, 8, 26, 8, 0)
        );
        assert_eq!(
            parse_value("yesterday", Bound::Start, now, pacific()).unwrap(),
            utc(2026, 8, 25, 8, 0)
        );
    }

    #[test]
    fn parsing_is_case_and_whitespace_insensitive() {
        let now = utc(2026, 8, 26, 18, 0);
        let a = parse_value("  Today ", Bound::Start, now, pacific()).unwrap();
        let b = parse_value("today", Bound::Start, now, pacific()).unwrap();
        assert_eq!(a, b);
    }

    // --- Lookback windows ---------------------------------------------------

    #[test]
    fn day_lookback_includes_today() {
        // "7d" is the last seven calendar days counting today, so it starts six
        // days back, giving exactly seven daily buckets.
        let now = utc(2026, 8, 26, 18, 0);
        let start = parse_lookback("7d", now, pacific()).unwrap();
        assert_eq!(start, utc(2026, 8, 20, 8, 0));
        // A single day is today alone.
        assert_eq!(
            parse_lookback("1d", now, pacific()).unwrap(),
            utc(2026, 8, 26, 8, 0)
        );
    }

    #[test]
    fn week_lookback_aligns_to_monday() {
        // Aug 26 is a Wednesday, so "2w" starts on Monday of the prior week.
        let now = utc(2026, 8, 26, 18, 0);
        assert_eq!(
            parse_lookback("2w", now, pacific()).unwrap(),
            utc(2026, 8, 17, 8, 0)
        );
    }

    #[test]
    fn month_lookback_aligns_to_the_first() {
        // June resolves at the same -8 offset as August. A fixed offset does
        // not re-derive daylight saving for past dates; this is the documented
        // trade-off, and it costs at most an hour at a bucket edge.
        let now = utc(2026, 8, 26, 18, 0);
        assert_eq!(
            parse_lookback("3m", now, pacific()).unwrap(),
            utc(2026, 6, 1, 8, 0)
        );
    }

    #[test]
    fn invalid_values_are_rejected_rather_than_defaulted() {
        let now = utc(2026, 8, 26, 18, 0);
        for bad in [
            "",
            "   ",
            "tomorrow",
            "7",
            "d",
            "0d",
            "-1d",
            "7y",
            "7 d",
            "2026-13-01",
            "next tuesday",
        ] {
            assert!(
                parse_value(bad, Bound::Start, now, pacific()).is_err(),
                "expected {bad:?} to be rejected"
            );
        }
    }

    #[test]
    fn multibyte_input_is_rejected_without_panicking() {
        // A byte-wise split of the unit suffix would panic here.
        let now = utc(2026, 8, 26, 18, 0);
        for bad in ["7é", "é", "7日", "７d"] {
            assert!(parse_value(bad, Bound::Start, now, pacific()).is_err());
        }
    }

    // --- Range resolution ---------------------------------------------------

    #[test]
    fn explicit_bounds_win_over_lookback() {
        let now = utc(2026, 8, 26, 18, 0);
        let range = resolve_range(
            Some("2026-08-01"),
            Some("2026-08-28"),
            Some("7d"),
            now,
            pacific(),
        )
        .unwrap();
        assert_eq!(range.since, Some(utc(2026, 8, 1, 8, 0)));
        assert_eq!(range.until, Some(utc(2026, 8, 29, 8, 0)));
    }

    #[test]
    fn lookback_applies_only_when_no_explicit_bound_is_given() {
        let now = utc(2026, 8, 26, 18, 0);
        let range = resolve_range(None, None, Some("7d"), now, pacific()).unwrap();
        assert_eq!(range.since, Some(utc(2026, 8, 20, 8, 0)));
        // The top stays open so work later today is still counted.
        assert_eq!(range.until, None);
    }

    #[test]
    fn one_sided_ranges_leave_the_other_end_open() {
        let now = utc(2026, 8, 26, 18, 0);
        let range = resolve_range(Some("2026-08-01"), None, None, now, pacific()).unwrap();
        assert_eq!(range.since, Some(utc(2026, 8, 1, 8, 0)));
        assert_eq!(range.until, None);
    }

    #[test]
    fn last_all_opts_out_of_windowing() {
        // A caller that supplies a default lookback still needs a way for the
        // user to ask for everything.
        let now = utc(2026, 8, 26, 18, 0);
        assert_eq!(
            resolve_range(None, None, Some("all"), now, pacific()).unwrap(),
            Range::default()
        );
        assert_eq!(
            resolve_range(None, None, Some(" ALL "), now, pacific()).unwrap(),
            Range::default()
        );
    }

    #[test]
    fn no_arguments_yields_an_unbounded_range() {
        let now = utc(2026, 8, 26, 18, 0);
        assert_eq!(
            resolve_range(None, None, None, now, pacific()).unwrap(),
            Range::default()
        );
    }

    #[test]
    fn an_invalid_bound_fails_the_whole_range() {
        let now = utc(2026, 8, 26, 18, 0);
        assert!(resolve_range(Some("nonsense"), None, None, now, pacific()).is_err());
        assert!(resolve_range(None, Some("nonsense"), None, now, pacific()).is_err());
        assert!(resolve_range(None, None, Some("nonsense"), now, pacific()).is_err());
    }
}
