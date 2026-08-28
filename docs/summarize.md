# Summarize

`auryn summarize` answers "what did I work on?" from the sessions Auryn already
discovers, grouped by calendar period, by project, by repository, or by the tool
that produced them.

It is entirely local and offline. The report is built from the session metadata
scanning already collected, so it reads no session files, sends nothing
anywhere, and costs no more than listing the same sessions. See
`docs/adr/0009-work-summaries.md`.

## Usage

```bash
auryn summarize                                   # the last 7 days, by day
auryn summarize --last 30d --group-by week
auryn summarize --since 2026-08-01 --until 2026-08-28
auryn summarize --last 90d --group-by project
auryn summarize --last 7d --group-by provider
auryn summarize --project ~/Projects/auryn
auryn summarize --provider claude --group-by week
auryn summarize --format md --out weekly-report.md
auryn summarize --format json | jq '.totals'
```

In the TUI, `S` summarizes the sessions currently on screen, and `/summarize
[dimension]` does the same with an explicit grouping. Because it summarizes what
is visible, filtering first and then summarizing works as you would expect:
`/provider claude` then `S` reports on Claude sessions only.

## Options

| Flag | Values | Default |
| --- | --- | --- |
| `--since` | `2026-08-01`, an RFC 3339 timestamp, `today`, `yesterday`, or a lookback | none |
| `--until` | the same forms as `--since` | none |
| `--last` | `7d`, `2w`, `3m`, or `all` | `7d` |
| `--group-by` | `day`, `week`, `month`, `project`, `repo`, `provider`, `none` | `day` |
| `--by` | `last-used`, `began` | `last-used` |
| `--project` | a directory | none |
| `--provider` | `claude`, `codex`, `gemini`, `copilot` | none |
| `--detail` | `counts`, `sessions`, `full` | `sessions` |
| `--format` | `text`, `md`, `json` | `text` |
| `--out` | a file path | standard output |

`--since`, `--until`, `--last`, `--project`, and `--provider` also work on
`auryn list` and `auryn filter`. Those two have no default window, because
listing everything is what they are for; only `summarize` defaults to a week.

### Ranges

A lookback counts the current unit. `7d` is the last seven calendar days
*including today*, so it produces exactly seven daily buckets. `2w` is this week
and the one before it, and `3m` is this month and the two before it. Use
`--last all` for no window at all.

A named end day is inclusive. `--until 2026-08-28` covers all of August 28, even
though the bound is exclusive internally. An RFC 3339 timestamp is precise and
is used exactly as given.

`--since` and `--until` win over `--last` when both are supplied.

### Grouping

`day`, `week`, and `month` bucket by calendar period; weeks are ISO weeks
starting Monday, so a Sunday session belongs to the week that began the previous
Monday. `project` groups on the session's project directory. `repo` walks up
from that directory to the nearest ancestor containing `.git`, so work spread
across a checkout collapses into one bucket. `provider` groups by the tool.
`none` puts everything in a single bucket.

**Worktrees count with their main repository.** A linked worktree records its
`.git` as a file pointing back at the repository it belongs to, and `repo`
follows that pointer. Four ticket branches of one project are still that
project, so they share a bucket with it.

A directory with no repository above it keeps its own bucket. That includes a
project that has since been deleted: there is nothing left on disk to resolve,
so the path is reported as the session recorded it.

Time-based groupings read newest first, matching the session list, with undated
work after the timeline. Every other grouping leads with the busiest bucket.

## How sessions are placed

**A session lands in exactly one time bucket.** Work that spans midnight or a
week boundary is counted once, under the day it was last active, not split
across both and not counted twice. Use `--by began` to place sessions by when
they started instead.

**Bucketing uses local time.** An evening session on the US west coast is
already the next day in UTC; bucketing it there would file Monday's work under
Tuesday. Auryn resolves the machine's UTC offset once per run and buckets
against that. One consequence: the offset is not re-derived for historical
dates, so a bucket edge can be off by an hour for sessions on the far side of a
daylight saving change.

**Nothing is silently dropped.** A session with no project directory is
reported under `(no project)`, and one with no usable timestamp under
`(undated)`, so the bucket counts always add up to the number of sessions in
range.

**A date range excludes undated sessions.** A session with no timestamp cannot
be shown to fall inside a window, so any active `--since` or `--until` leaves it
out. Since `summarize` defaults to a seven-day window, undated sessions do not
appear unless you pass `--last all`.

**A provider that fails to scan becomes a warning** in the report, printed above
the totals, so a partial result is visibly partial rather than a quietly smaller
set of numbers.

## Detail levels

`--detail counts` reports bucket totals only. `--detail sessions`, the default,
adds the sessions in each bucket. `--detail full` adds a one-line gist per
session, taken from the preview turns the scan already holds. Because the
preview is the *tail* of a conversation, that gist reflects where a session got
to, not the request that opened it. It never costs a file read.

## What a summary does not measure

The normalized session model carries no token counts, no costs, and no record of
attention, so a summary cannot report any of them. It counts sessions, messages,
projects, providers, and active days, and it reports the *span* between a
session's first and last activity. A span is not time worked: a session left
open over lunch spans an hour it did not consume. Nothing in the output is
labeled "time spent," and it should not be read that way.

For the full conversation content of a single session, use `auryn export`.

## JSON output

`--format json` emits a stable document: a `range` (with RFC 3339 bounds and a
human description), the `group_by` and `detail` settings, `totals`, a `buckets`
array, and any `warnings`. Each bucket carries a machine-readable `key` (an ISO
date, a path, or a provider slug) alongside the human `label`, its counts, its
provider and project rollups, its activity span, and its sessions. Absent
optional fields are omitted rather than emitted as null, matching
`auryn export`.

```bash
auryn summarize --last 30d --format json | jq '.buckets[] | {label, session_count}'
```
