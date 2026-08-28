# ADR-009: Work Summaries

* Status: proposed
* Date: 2026-08-28
* Deciders: Kevin Quillen (pending)

## Context and Problem Statement

Developers want to answer "what did I work on?" from the sessions Auryn already
discovers: yesterday, this week, in one repository, or with one tool. The
session list normalizes every provider onto a common model and already carries
what such a report needs (provider, project path, begin and last-used dates,
message count), but it presents one row per session with no rollups, so
answering the question means reading and counting by eye.

The word "summarize" invites a second reading: have a model write prose about
the work. That reading collides directly with the product's stated non-goals.
Auryn manages no credentials, transmits no traffic, and routes no models. The
question is which of the two summaries Auryn should produce, and whether the
second is reachable without becoming a credential holder and a network client.

## Decision Drivers

* Stay local-first and offline; hold no credential and open no socket.
* Keep the provider abstraction intact: a summary should need no provider code.
* Report only what the data honestly supports.
* Compose with the shell, as `export` does.
* Group by the axes people actually think in: time, place, and tool.

## Considered Options

* Local deterministic aggregation: group and count the already-scanned sessions.
* Built-in model summarization: send conversations to an API and render prose.
* Delegation to a locally installed agent CLI: render a prompt-ready brief and
  hand it to a tool the user already runs.

## Decision Outcome

Proposed option: "local deterministic aggregation," with delegation held open as
a later, opt-in addition and built-in model summarization rejected outright.

The implementation in this change follows this proposal. If the decision goes
the other way, what would change is the direction of any future phase, not the
aggregation itself, which stands on its own.

A `summary` module groups sessions into buckets by calendar period (day, week,
month), by project directory, by enclosing git repository, or by provider, and
renders the result as text, Markdown, or JSON. It reads no session files: the
aggregation works entirely from the normalized `Session` metadata that scanning
already produced, so a summary costs no more I/O than the listing it is built
from, and no provider code changed to add it. A shared `SelectionArgs` gives
`list`, `filter`, and `summarize` one definition of a date range and a project
restriction, backed by new gates on `Filter`.

Three details are load-bearing rather than incidental.

*Bucketing happens in local time.* Every stored timestamp is UTC, but a working
day is a local notion: an evening session on the US west coast is the next UTC
day, and bucketing it there would file Monday's work under Tuesday. The local
offset is resolved once at the entry point and threaded down as a parameter, so
nothing deep in the module reads the clock and every calculation stays
deterministic and testable. A fixed offset does not re-derive daylight saving
for historical dates, so a bucket edge can be off by an hour across a DST
change; that is accepted in exchange for not carrying a time-zone database.

*A session is attributed to exactly one bucket.* Work that spans midnight is
counted once, under the date it was last active, rather than split across both
days or counted in each. Splitting by per-message timestamps would be more
faithful, but it would require reading every session file in range, turning a
cheap report into a full re-parse. The rule is documented rather than hidden,
and the reconciliation it guarantees (bucket counts always sum to the session
count) is enforced by a test across every grouping.

*The report claims only what the data supports.* There are no token counts, no
costs, and no record of attention in the normalized model. A session's span is
the widest honest claim, and a span is not time worked, so nothing reports
"time spent." Providers that failed to scan are carried into the report as
warnings, printed above the totals, so a partial result is visibly partial
rather than a quietly smaller set of numbers.

Built-in model summarization is rejected here. It would require Auryn to hold an
API key, open a network connection, and choose a model, which is precisely the
set of responsibilities `README.md` and ADR-007 promise it does not take on. It
would also make the feature unavailable offline and unpredictable in cost, for a
tool whose value is that it is a fast local index. That reasoning is the part of
this proposal most worth challenging, since it forecloses a direction some users
will ask for.

Delegation would stay open as a later, opt-in phase: render the deterministic
report plus the in-range conversations as a prompt-ready document on standard
output, which the user pipes into whatever tool they already run. Optionally, a
config key may name a locally installed command to receive it on standard input,
built argument-by-argument and spawned without a shell, exactly as `resume`
hands off today. That keeps every credential in the tool that already owns it.

### Consequences

* Good: summaries work offline, instantly, with no credential and no network.
* Good: no provider code changed, and new providers get summaries for free.
* Good: `list` and `filter` gained date and project filtering from this work.
* Good: the numbers are verifiable, because the aggregation is deterministic.
* Bad: a session spanning a bucket boundary is reported in one bucket, which is
  an approximation the user must know about; it is documented in
  `docs/summarize.md`.
* Bad: bucket edges can be an hour off across a daylight saving change.
* Bad: the report cannot say anything about effort or cost, which is what some
  users will actually want; it says so plainly rather than inventing a proxy.

## Pros and Cons of the Options

### Local deterministic aggregation

* Good, because it is offline, instant, and free of credentials.
* Good, because the output is reproducible and can be tested exactly.
* Good, because it reuses the normalized model and needs no provider changes.
* Bad, because it counts and groups rather than explaining, so a reader still
  has to interpret the result.

### Built-in model summarization

* Good, because prose is what some users mean by "summarize."
* Bad, because it would make Auryn a credential manager and a network client,
  contradicting its stated non-goals and ADR-007.
* Bad, because it would not work offline, and would carry unpredictable cost.

### Delegation to a locally installed agent CLI

* Good, because it produces prose without Auryn holding a credential.
* Good, because it matches the existing hand-off model used by `resume`.
* Neutral, because it depends on the user having such a tool installed.
* Bad, because bounding the size of a multi-week brief is a real problem that
  needs its own design; deferred rather than rushed.
