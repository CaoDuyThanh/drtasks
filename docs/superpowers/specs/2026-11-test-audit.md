# Test audit: which integration tests are really unit tests (T-80)

Written for: the developers who will convert the rest of the suite (T-77 feature, T-78 story).

## Method

- Counted every `#[test]` and `#[tokio::test]` per file, in `server/tests`, `cli/tests` (integration) and in the `src` folders (unit).
- Classified each file by what it exercises (route and database wiring, a spawned CLI against a real server, plain rules), and read the names of its tests. This is a file-level audit by names, not a line-by-line reading of every test body: a test's own body may still be a pure rule inside a wiring file, so the candidate lists below are a starting point for the conversion, not a final verdict.
- A test counts as "pure logic" when its assertions depend only on values it passes in, not on the state that the database or the clock hold between calls.

## Numbers

| | Integration (`server/tests` + `cli/tests`) | Unit (`src`) |
| --- | --- | --- |
| Before this change (T-80 start) | 655 (472 + 183) | 138 (15 + 123) |
| After this change | 650 (467 + 183) | 168 (45 + 123) |

- This change removed 12 integration tests and added 30 unit tests: 16 for the waiting reasons (`server/src/waiting.rs`), 12 for the review timer and the owner and reviewer-role rules (`rule_tests` in `server/src/db.rs`), and 2 for the settings parsing (`server/src/settings.rs`).
- The integration count fell by 5 in total, not 12: another session added tests to `server/tests` during the same work, so its net change is not mine. The 12 removed names are confirmed gone from the files.
- Every removed integration assertion has a unit test: see the conversion list below.

## Conversions done in T-80

1. **The waiting reason** (why a queued item is not handed out). The decision moved out of the database read into `server/src/waiting.rs` as a function of plain values (sessions, who listens, who is connected, the queued item). `apply_waiting` in `db.rs` now only reads these inputs and adds the pin-drop time. 16 unit tests cover to-do items, reviews, pins, busy, limited and implementer-only cases. Removed from `server/tests/review_reachability.rs`: the busy case, both pinned cases, the implementer-only case and the pin-to-implementer case. Kept as wiring: a review is handed to the reviewer that starts listening, and the list and API payloads carry the reason.
2. **Owner and reviewer-role resolution.** `inherited_owner` (the owner an item inherits from its ancestors) and the new `reviewer_for_new` (the reviewer role a new item gets, and whether it is a default) are plain functions, with unit tests for the own owner, the nearest ancestor, no owner, and a cycle. Removed from `server/tests/default_reviewer.rs`: the inheritance test. Kept as wiring: a new item gets its owner as reviewer role through the database, and the other default-reviewer tests (wait routing, legacy rows, the refusal).
3. **The review notice timer.** The decision (`review_timer_due`) is a plain function of the timer state, the reason, the time, the wait and the reset setting. 12 unit tests cover: the implementer-only case due at once, due after the wait, a pinned reviewer that is not connected, busy/limited/free never starting the timer, the reset and no-reset cases, and a drop that starts again from zero. Removed from `server/tests/review_notice.rs`: five timer and busy cases. Kept as wiring: one note per item naming the item and the reason, a wait of zero switches it off, and a rejected and completed item is announced again.
4. **Settings parsing** (`ReviewSettings::from_env`, `CodexSettings::from_env`). Plain unit tests in `server/src/settings.rs`. Removed from `review_notice.rs` and `codex_presence.rs`.

## Audit by file

Counts are from the source. "Candidates" are tests whose names describe a rule that can become a plain function test. "Keep" means wiring that must stay an integration test.

### `cli/tests` (183)

| File | Tests | What it is | Candidates | Note |
| --- | --- | --- | --- | --- |
| `against_server.rs` | 149 | the real `drtasks` binary against a real server (in-memory database, localhost port) | most argument and output checks: the text of `show`, `list`, errors and their `next:` lines | Two tests hang in an unguarded `wait` (see the T-79 note). The biggest win for speed and stability: move the text checks to `cli/src/render.rs` unit tests, keep one end-to-end test per command path |
| `mcp.rs` | 21 | the MCP tools over the CLI | the tool argument mapping (names, flags, required fields) | the mapping is pure; keep one test that a tool call reaches the CLI |
| `setup.rs` | 13 | writing the Claude settings and the hook files | editing a settings file (add, remove, keep unknown keys) | pure file-content functions: unit tests with strings |

### `server/tests` (467)

| File | Tests | What it is | Candidates | Note |
| --- | --- | --- | --- | --- |
| `prompt_files.rs` | 18 | the role prompts' text | checks of the prompt text (placeholders, required sections) | string checks: unit tests on the prompt text, no server |
| `issue.rs` | 16 | the outside link of an item | link validation, the label computed from the URL, refusal messages | `issue::validate` and `issue::label` are pure |
| `tags.rs` | 12 | tags on an item | normalisation (trim, lowercase, sort, dedupe), limits (length, count) | pure normalisation and limit functions |
| `deps.rs` | 14 | dependencies between items | cycle detection, the blocked rule (any open dependency blocks) | the cycle and blocked checks are pure over an edge list |
| `rollup.rs` | 7 | the computed status of containers | roll-up arithmetic and the status of a container from its children | pure over the child statuses |
| `hierarchy.rs` | 13 | kinds and parents | the kind and parent-kind rules; the migration tests stay integration | the kind table is pure |
| `search.rs` | 31 | full-text search | query parsing and escaping (phrases, prefixes, special characters) | the query builder is pure; keep one search through the database |
| `edit.rs` | 35 | editing an item | the "changes nothing" check, the change list for old and new values | pure change calculation |
| `cancel.rs` | 25 | cancelling | which statuses can be cancelled, the message for a refusal | pure state check |
| `backlog.rs` | 11 | backlog and `ready` | who may ready an item, which statuses allow it | pure permission and state check |
| `segments.rs` | 30 | work and review segments and token counts | the update rules (only up per kind, total = last minus start) | pure arithmetic |
| `timeline.rs` | 9 | timestamps of an item | first pick, finish, review rounds, wait seconds | pure functions of the event list |
| `limits.rs` | 25 | usage limits and pins | the reset and pin-drop rules (timers) | pure timer rules, like `review_timer_due` |
| `ping.rs` | 27 | pings and stalled items | the ping timer rule | pure timer rule |
| `review.rs` | 19 | review routing | the routing choice; the reason is now in `waiting.rs` | mostly converted |
| `review_notice.rs` | 3 | the review notice | wiring only (kept) | converted in T-80 |
| `review_reachability.rs` | 3 | reviewer reachability | wiring only (kept) | converted in T-80 |
| `default_reviewer.rs` | 5 | the owner default for reviewers | wiring only (kept) | converted in T-80 |
| `codex_presence.rs` | 6 | Codex sessions and the heartbeat | the reachability window is wiring; the settings are unit (converted) | keep the heartbeat route test |
| `notes.rs` | 19 | notes to sessions | delivery order and the queued rule | pure queue rule |
| `routing.rs` | 18 | who gets which item | the choice rule | pure choice rule over a candidate list |
| `api.rs` | 31 | the HTTP API | mostly wiring (keep); the payload shape checks could be serde unit tests | keep most |
| `attachments.rs` | 24 | file attachments | the size and name checks are pure; the storage is wiring | split |
| `owner.rs` | 11 | owner roles | inheritance (unit already in `db.rs`) | the rest is wiring |
| `override.rs` | 11 | the owner override | the override rule (pure) | pure decision |
| `live_changes.rs` | 8 | the live stream of changes | wiring (keep) | keep |
| `liveness.rs` | 5 | connections | wiring (keep) | keep |
| `wait_window.rs` | 3 | the wait window | wiring (keep) | keep |
| `ui.rs` | 13 | the web UI routes | wiring (keep) | keep |
| `identity.rs` | 6 | session identity | the takeover rule is pure | split |
| `legacy_review.rs` | 2 | reviews from before the reviewer role | wiring (keep) | keep |
| `rollup.rs` | 7 | see above | | |
| migration tests (in `hierarchy`, `issue`, `limits`, `notes`, `search`, `segments`, `attachments`, `identity`, `owner`, `ping`, `review`, `routing`, `deps`, `tags`) | about 40 in total | the database opens an old version and checks the upgrade | none: these are wiring by nature | keep; the rollback fixtures are repeated and could share one helper |

## Proposed order (biggest wins first)

1. **`against_server.rs` (149) and `mcp.rs` (21).** Largest share, and the source of the hangs. Move text checks to unit tests, keep one end-to-end test per command. Every blocking call gets a timeout first (T-79).
2. **`prompt_files.rs` (18), `issue.rs` (16), `tags.rs` (12), `deps.rs` (14), `rollup.rs` (7).** Pure rules over strings, links, tags and graphs. Quick, no server.
3. **`search.rs` (31), `edit.rs` (35), `cancel.rs` (25), `segments.rs` (30), `backlog.rs` (11), `timeline.rs` (9).** Mixed: extract the rule, keep one database test per path.
4. **`limits.rs` (25), `ping.rs` (27), `override.rs` (11).** Timer and decision rules, the same pattern as the review timer converted in T-80.
5. **`setup.rs` (13), `api.rs` (31), `attachments.rs` (24).** Setup file editing is pure; the HTTP and storage parts stay as wiring.

Every step keeps the full suite green: no test is skipped or deleted without a unit test that covers the same assertion.
