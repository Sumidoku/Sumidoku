<!-- reviewed-through: f4f4a3d (2026-10-30) -->
# Lessons from merged work

**An empty or absent chapter list from a source is not evidence that every
chapter vanished.** Remote reconciliation ran in delete mode and treated
`Some([])` or `None` as "all chapters gone", so one bad upstream response
hard-deleted every chapter without a download row; the foreign-key cascade
took `chapter_user` with it, and the next successful refresh recreated the
same keys with new ids and no progress. Reject absent/empty chapter lists
while untrashed chapters exist, leave the transaction untouched, and only
reconcile deletions from a non-empty `Some` list; local trash mode keeps its
own empty-root guard.
- Evidence: 2026-12-31, a scheduled remote update returned no chapters for 6
  manga and deleted 518 chapters plus 512 progress rows; the following
  refresh restored the chapters unread. The regression test asserts the 502
  guard keeps chapters, progress and `sync_change` unchanged for both
  `Some([])` and `None`.

**`PRAGMA data_version` does not see a same-value rewrite, so it cannot
prove a write was skipped.** SQLite skips writing pages whose contents
did not change, so a redundant `UPDATE` or upsert that stores the same
values leaves another connection's `data_version` untouched. To assert
that a code path performs no writes, count row writes with a test-local
trigger into a counter table (and always run the break-and-restore: a
write-skipping assertion that was never seen red may be measuring the
wrong thing).
- Evidence: 2026-12-28, #672's startup cache reconcile: the first version
  of `startup_reconcile_writes_nothing_when_accounting_already_matches`
  compared `PRAGMA data_version` before and after a second pass. Removing
  the skip-unchanged check still passed; a two-connection check confirmed
  `UPDATE t SET v=10` left `data_version` at 2 while `SET v=11` moved it
  to 3. Switching the test to `AFTER INSERT`/`AFTER UPDATE` triggers made
  the break fail with `left: 4, right: 2`.

**Screenshot retakes keep their seed and capture scripts in the repo, and
capture light and dark in one pass.** #668's six README WebPs came from
four ad-hoc scripts (cover and page generators, API seeder, headless
Chrome capture) left only in a scratch directory that was later cleaned.
Adding matching dark-mode twins the same day could not reproduce the
artwork from the PR description alone: the scripts had to be recovered
from session logs, together with two unrecorded post-seed fix-ups
(refreshing Ch. 013's page list after generating its four pages, and
re-touching each title's latest read chapter so History showed it instead
of Ch. 001 after a same-second batch mark-read). Commit the generator,
seeder and capture scripts (or a runnable recipe) with any screenshot
retake, and capture both themes from the same seeded instance.
- Evidence: 2026-12-19, Sumidoku/Sumidoku.github.io#1 and #670: #668's
  scratch directory was gone; its scripts and fix-ups were reconstructed
  from the session transcript to produce dark twins with identical covers,
  Ch. 013 `P.2`, reader spread `2/4` and History chapters.

**A test that uploads a generated payload must derive its expected values from
the bytes it sends, not from a second request.** Each
`GET /api/v1/backups/document` stamps `createdAt` from `unix_now()`, so
fetching once for `expected` and again for the gzip upload compares two
different backups; whenever the clock crosses a second between them, an exact
`createdAt` assertion fails by 1 even though both responses are correct. Have
the export helper return the raw bytes and the parsed document from one call,
and assert the field's type so two missing values cannot compare equal.
- Evidence: 2026-12-19, `main` CI run 50452542293 (`acb26c0`) failed
  `gzip_backup_streams_round_trip_and_dry_run_preview` with
  `left: Number(1797660922), right: Number(1797660921)`. Inserting a 1.1s sleep
  between the two exports reproduced the same 1-second mismatch locally;
  switching the test to one `export_gzip` call returning `(bytes, doc)` passes
  with a 1.1s delay between the export and the dry run.

**When a parser upgrade accepts more input, an all-`#[serde(default)]` struct
turns a format error into a silent 200 OK.** `plist` 1.10.5 ended unquoted
ASCII strings at `}`, so `{"version":1}` parsed as the ASCII plist
`{"version": ":1"}`; because every `AibBackup` field defaults, deserializing
produced an empty backup and the Aidoku import returned 200 instead of 400.
Gate a single-format upload on its magic bytes (`bplist00` for Aidoku `.aib`)
before calling a multi-format decoder, and test empty ASCII (`{}`) and XML
plists alongside garbage bytes.
- Evidence: 2026-12-01, #665 (`plist` 1.10.3 → 1.10.5) failed
  `import_aidoku_rejects_invalid_input` with `json is not plist: {"dryRun":false,
  "imported":{"categories":0,"library":0,"progress":0,"trackers":0},...}`
  (`left: 200, right: 400`). Requiring `bplist00` in `import_aidoku_doc` and
  extending the test to `{}`, an XML `<dict/>` and a truncated `bplist00`
  turned it green; reverting `aidoku_backup.rs` reproduced the FAIL.

**Path-based `std::fs::set_times` sets directory mtimes on Windows too; prefer
it over `filetime::set_file_mtime`.** The earlier rule against
`std::fs::File::set_modified` was about opening a `File` handle first:
`File::open` on a directory fails on Windows, whereas `std::fs::set_times(path,
FileTimes::new().set_modified(t))` opens with `FILE_FLAG_BACKUP_SEMANTICS`
itself. `filetime` 0.2.30 deprecated its path helpers under `-D warnings`, so
new tests should call `std::fs::set_times` directly instead of adding `filetime`.
- Evidence: 2026-12-01, #665 (`filetime` 0.2.29 → 0.2.30) failed clippy with
  `use of deprecated function filetime::set_file_mtime` in `source/cover.rs`,
  `local_source.rs`, `local_home.rs` and `local_scan.rs`. Switching all four to
  `std::fs::set_times` (which uses `FILE_FLAG_BACKUP_SEMANTICS` in std's Windows
  backend) and dropping the `filetime` dev-dependency passed clippy `-D warnings`
  and the full nextest suite.

**Running bare `cargo fmt` in this repo rewrites the whole tree from tabs to
spaces.** There is no `rustfmt.toml` and CI runs clippy, not `cargo fmt --check`,
so rustfmt's default 4-space style reformats every crate including
`vendor/aidoku`. Match the surrounding tab indentation by hand and check
`git diff --stat` before committing; if `cargo fmt` runs, restore everything
outside the intended diff.
- Evidence: 2026-12-01, during #665 review `cargo fmt` touched 185 files across
  `crates/` and `vendor/aidoku`; `git restore .` and re-applying the nine-file
  diff with tabs kept the change scoped.

**Sniffing magic bytes with `BufReader::fill_buf` and then calling `into_inner`
drops the buffered prefix.** `fill_buf` reads a whole buffer (8 KiB) from the
underlying file or socket; `into_inner` discards whatever has not been consumed
yet while the inner reader's cursor stays past it. Handing `into_inner()` to a
gzip or JSON decoder therefore skips the header and the first kilobytes of
payload. Pass the `BufReader` itself to the decoder so the sniffed bytes are
replayed. When the wire format depends on field order or query spelling, pin
those too: `serde_json::json!` sorts keys alphabetically (use a raw JSON string
for out-of-order fixtures), and a query struct without
`#[serde(rename_all = "camelCase")]` silently ignores `?dryRun=true`.
- Evidence: 2026-11-29, the streaming `.json.gz` backup import sniffed `[0x1f,
  0x8b]` with `fill_buf` and passed `into_inner()` to `GzDecoder`; every gzip
  restore failed with `invalid gzip header` or `unexpected end of file`, while
  the `?dryRun=true` preview ran a real import (`dryRun: false`) until
  `ImportQuery` gained `camelCase`. `gzip_backup_streams_round_trip_and_dry_run_preview`,
  `gzip_backup_rejects_corrupt_version_and_out_of_order_streams`, and
  `restore_from_listed_backup` failed before the fixes and pass after them.

**Dropping a `viewTransition` prop does not stop history-back cross-fades,
and a CSS "fallback" entrance still runs inside a view transition.** React
Router records every `viewTransition` navigation in `sessionStorage` and
starts a UA view transition when a later `POP` returns between those paths,
even after the props are gone. Meanwhile a `.page` mount animation meant
only for browsers without the API animates inside the live
`::view-transition-new(root)` snapshot, stacking a second fade and rise on
every navigation. Render routes and loaded covers in place, and when
retiring view transitions, neutralize the `::view-transition-*` pseudo tree
(`animation: none`, `mix-blend-mode: normal`, `old` `display: none`) so
restored `POP` transitions are inert too.
- Evidence: 2026-11-28, a 390x844 CDP `Animation` probe on a cached tab
  switch to `/library` counted 44 concurrent animations (view transition +
  `.page` rise + 12 cover opacity and 600ms `scale(1.04)` transitions), and
  30 on returning from manga detail. Removing the props alone still left 5
  UA view-transition animations on back navigation from the stored
  `sessionStorage` paths; neutralizing the pseudo tree cut the return to the
  2 active-tab color transitions. `page-motion.test.ts` pins the contract.

**Background cache invalidation must not restart explicit remote work, and
cancellation must reach both the async queue and the actor queue.** A broad
`invalidateQueries` on a task event refetches every active observer, including
remote searches that the user did not resubmit. Scope task refreshes to the
local data the task can change. On the server, stop unresolved request tasks
when the stream closes and check the reply channel before running each queued
actor job; aborting only the HTTP future leaves already queued source calls
executing.
- Evidence: 2026-11-20, repeated task events and SSE reconnects produced 3,428
  aggregate searches in about six minutes, leaving hours of queued source
  calls after the short client streams had closed. A controlled 12-event
  fixture reproduced the same 3:1:1 tasks/sources/search request ratio.
  `task-events.test.ts`, `disconnect_aborts_sources_still_queued_behind_the_call_limit`,
  and `a_cancelled_call_is_skipped_when_the_actor_reaches_it` failed before
  the scoped-invalidation and two-layer cancellation fixes and pass after them.

Sumidoku's code is written, reviewed and released by agent sessions. What
went wrong is kept here as a rule, then why, then the evidence. Read this
before changing code. A lesson seen again on a later day moves into
[docs/code-standards.md](docs/code-standards.md).

**A crossfade keeps its target fully opaque; only the outgoing layer fades.**
Fading the target in underneath the outgoing layer does not sum the two
opacities: the outgoing layer masks the target, so the canvas shows through
in the middle of the turn. Paint the decoded target at opacity 1 from the
first frame and animate only the outgoing layer's opacity.
- Evidence: 2026-11-14, a reader fade turn sampled at 80ms had the outgoing
  page at 0.59 and the target underneath at 0.46, leaving the target's
  effective opacity near 0.27 and visibly flashing the black canvas. Keeping
  the target at 1 throughout removed the dip in desktop and 390x844 browser
  checks; `reader-page-turn.test.ts` pins the CSS rule.

**A pull threshold is a raw distance fed into the rubber-band curve, so
lowering it shortens the commit trigger and the visible travel at the same
time.** Recompute the mapped offset when tuning `PULL_THRESHOLD`; a test or
comment that pins the visible reveal at commit ("the hint is exactly
revealed") encodes that coupling and has to be re-derived, not adjusted
until green.
- Evidence: 2026-11-13, #653: dropping `PULL_THRESHOLD` from 160 to 96 left
  `rubber()` untouched, so the commit travel fell from about 100px to about
  70.6px and the slope at the threshold rose from about 0.39 to about 0.54;
  the old "hint ≈100px exactly revealed" assert became false, and
  `reader-pull-next.test.ts` now pins `rubber(96)` in 70.4-70.8.

**A green Windows build on a compile cache says nothing about the compiler
spawn.** A compiler-cache wrapper (sccache/kache) starts the compiler itself,
so the build tool's own guard against an oversized command line never runs: on
Windows the argument list dies at `CreateProcess`' 32 767-character limit with
`os error 206` the first time a crate's cache entry is cold. A job that has
never compiled a crate from scratch is unproven, whether or not it is green;
where the line can get that long, run the build without the wrapper and let the
build tool put the arguments in a response file.
- Evidence: 2026-11-13, #650's 1.23.2 version bump invalidated
  `sumidoku-server`'s cache entry. Its rustc line carried 412 `-L dependency=`
  entries (~41 KB, 41 559 characters) and the Windows job failed three times,
  always on that crate (0 hits/495 misses, then 441/53 once the cache was
  readable again). Main's 1.23.1 bump had passed the same job with 419 hits/78
  misses — on cache, not by compiling. #651 drops `RUSTC_WRAPPER` from the
  Windows ci and release builds and compiled the whole workspace cold in
  10m 53s; the Rust toolchain reads `@argfile` since 1.61, but only the process
  that spawns rustc writes one.

**A velocity projection on top of a flick gate counts the same signal twice.**
The flick gate already answers the quick release from the last ~100ms of
movement with a minimum travel. Extending the drag by a projection of that
velocity then makes a slow release with a little leftover speed cross the
distance on paper while the page never followed the finger, and the two gates
stop being separable when one of them is wrong. Decide the distance on its own
and keep speed as a separate, independent gate.
- Evidence: 2026-11-12, the paged swipe projected `offset + velocity x 150ms`
  onto a quarter-viewport distance (96px max) while also turning on a
  0.2px/ms flick. The effective distance fell to zero at 0.64px/ms, so a drag
  that barely moved could turn a page when the release happened to be moving,
  and the fixed 96px asked a phone thumb for about 25% of the screen. #648
  drops the projection, measures the distance as 8% of the viewport width
  (32-56px) at the lift, and leaves the flick gate unchanged.

**Check a page transition on the uncached first open, where a skeleton
mounts before the content.** A cached navigation renders the final tree in
the first frame, so an entrance animation or a view transition that only
misbehaves when the real content replaces a loading state never shows
there. Record the uncached open frame by frame before calling motion done,
and keep `view-transition-name` off elements inside a page: a named element
inside a backdrop-filtered hero changes how the browser paints its
neighbours for the whole transition.
- Evidence: 2026-11-11, #645's first cut had two glitches that only an
  uncached manga-detail open showed. The hero backdrop scaled in from 112%
  whenever the hero mounted after the skeleton, and a shared-element cover
  morph made Chrome paint the hero backdrop unclipped over the card.
  Clipping, isolating or unfiltering the backdrop did not stop the second;
  dropping the transition name did. A frame capture of a first open
  reproduced both and confirmed the plain cross-fade that shipped.

**Normalise a bound value only as far as the SQL that compares it.**
SQLite's `LOWER` and `LIKE` fold ASCII letters only, so lowercasing a search
term with Rust's Unicode `to_lowercase` before binding it makes the two sides
disagree: the needle loses its non-ASCII capitals while the column keeps them,
and a title typed exactly stops matching. Bind the value as typed (or fold
both sides in one place), and test with a stored value that carries a
non-ASCII capital.
- Evidence: 2026-11-08, #637 moved local-source search into SQL with
  `LOWER(title) LIKE ?` and bound `needle.to_lowercase()`; `Берсерк` and
  `École` typed exactly returned nothing, which the in-memory filter it
  replaced had matched. #641 binds the term as typed, and
  `search_matches_a_title_typed_exactly_with_non_ascii_capitals` failed with
  an empty list before the fix.

**Removing a mechanism breaks the tests that pin its behavior, not the
tests that name it.** A grep for the mechanism's identifiers comes back
clean while a test that never mentions them still asserts the behavior the
mechanism produced. Before deleting machinery, search the suite for the
*outcome* it guarantees (a mid-flight write being observed, a rerun, a
retry) and rewrite those pins to the new contract in the same change.
- Evidence: 2026-11-08, PR #638 removed the local scan's inputs
  checkpoints; every `inputs_changed`/`inputs_stale` reference was gone and
  check + clippy were green, but CI failed
  `scan_checks_inputs_after_the_last_upsert`, which pinned the convergence
  through a database trigger without naming the mechanism. The rewritten
  `a_mid_scan_settings_write_applies_from_the_next_scan` pins the new
  contract instead.


**A `source_setting` test row must be serialized from the `DefaultValue`
enum, not hand-shaped JSON.** The server reads the value column as
`aidoku_wasm::DefaultValue`, an externally-tagged enum — `StringArray`
only parses from `{"StringArray": [...]}`. A bare `["a", "b"]` fails
silently: the reader falls back to the config layer, and the test
exercises a different setup than it claims while its `.expect()` on the
INSERT still passes. Serialize `DefaultValue::StringArray(...)` (or the
matching variant) with `serde_json::to_string`.
- Evidence: 2026-11-08, PR #636's multi-root scan test inserted a bare
  JSON array as the instance's `paths`; `local_dirs` discarded it and
  used the single-root config fallback, so the "empty second root" the
  test created was never consulted and the scan succeeded instead of
  failing (CI caught it; the setup looked plausible because the fallback
  is silent by design).

**An effect that attaches listeners to a ref container must depend on the
state that mounts that container, not only on the flags that gate it.** The
effect's single run happens while the ref is still null whenever the gated
flags settle before the data arrives, and with nothing left in the dependency
array to change, the listeners never attach. Include the data that renders
the container (or re-key the container) and pin the dependency array with a
source test.
- Evidence: 2026-11-07, the paged reader's pointer-gesture effect keyed on
  `[mode, navReady]` ran before the pages query rendered `.reader__paged`,
  returned on the null ref, and swipes stayed dead on first chapter entry
  until the user toggled the reading mode — which changed `mode` and forced
  a re-run with the container mounted. The effect now depends on
  `[mode, pages, navReady]`; `reader-swipe-turn.test.ts` pins the array.

**Gesture release velocity is a trailing-window measurement, not an average
of the drag.** A finger slows before it lifts, so an exponential moving
average of every pointer delta under-reads the release: flicks that should
turn the page spring back. Keep the last ~100ms of (position, time) samples
and derive velocity from the window's endpoints.
- Evidence: 2026-11-07, the paged swipe used `0.7 * velocity + 0.3 * (dx/dt)`
  per move event, so a natural flick's deceleration phase dragged the release
  velocity below the flick threshold; combined with an AND-ed minimum travel
  and a half-viewport turn distance, only deliberate full-width drags turned
  pages. Velocity is now the trailing 100ms window and the release is decided
  on the drag's projected landing (offset + velocity x 150ms) against a
  quarter-viewport distance capped at 96px.
- Seen again: 2026-11-08, #634 measured that trailing window only on
  `pointermove`. A finger that pauses before lifting sends no moves, so a
  60px flick held still for 400ms still read about 0.6px/ms at release and
  turned the page. `swipeTurn.ts:releaseVelocity` now slides the window to
  the lift time and counts the still time as no travel; the window ends at
  release, not at the last sample.

**Navigation turns are not the only path that puts content on screen; the
opening state is one too.** A progress model wired only into turn handlers
never reports anything for a resume or deep link that lands directly on the
final unit, so damage from a reporting bug cannot heal on reopen. When a
fix changes what a navigation unit reports, audit the init path in the same
PR's follow-up: derive the opening unit's last visible item with the same
helper the turn uses.
- Evidence: 2026-11-07, #629 follow-up: chapters stranded one page short by
  the paired-final-spread bug reopened straight onto the last spread, no
  turn ever fired, and the chapter stayed unread. The init effect now
  reports the end through `initialEndProgress` (spread's last real page in
  spread mode, last page minus the split-first-half case in single mode;
  text and continuous modes excluded). `reader-spreads.test.ts` pins the
  shapes and the wiring.

**Progress that follows a navigation's landing item misses whatever else the
navigation unit already shows.** When one turn displays several pages (a
double-page spread), reporting only the page the turn landed on leaves the
rest of the visible unit unreported; a paired final unit then never reaches
the end-of-content mark, and the boundary affordance fires a page early.
Derive progress and end marks from the last item the unit makes visible,
and pin the wiring with a test on the exact layout that pairs the final
unit.
- Evidence: 2026-11-07, #629: with doubleNoCover and an even page count the
  final spread is a pair, so the turn landed on the second-to-last page,
  `atEnd` stayed false and the chapter was never marked read while the
  next-chapter transition already showed. The forward spread turn now
  reports `spreadLastPage(target)`; `reader-spreads.test.ts` pins the
  paired-final-spread shape and the wiring.

**A gesture offset folded into an existing transform through a CSS
variable must be sign-checked against both the drag delta and the
layout's own offset convention — the type system and the
direction-agnostic controller tests cannot see a flipped sign.** Work
one concrete case (LTR, drag 10px forward) through the whole chain by
hand — pointer delta → controller distance → CSS variable → computed
transform — before calling the wiring done; a wrong sign compiles,
passes every controller test, and only shows up as content moving
against the finger.
- Evidence: 2026-11-07, the pull-to-next-chapter paged wiring wrote
  `--paged-pull` as `-forwardSign * offset`, moving the track opposite
  the finger (`forwardSign` already encodes "LTR forward = negative X"
  to match `trackOffsetPercent`); caught by re-deriving the geometry,
  invisible to `tsc` and the controller's unit tests, which are
  direction-agnostic by design.

**Run the full suite before calling a webui change green, not just the
files you touched.** A deleted or re-signed export keeps consumers alive
behind `vite.ssrLoadModule` and behind test files that import it for a
different feature; a targeted `node --test <changed files>` cannot see
those failures. `npm test` is the gate, targeted runs are only the fast
loop while editing.
- Evidence: 2026-11-05, #619: removing `menuPosition` from
  `MenuButton.tsx` passed the three menu test files and broke
  `chapter-cache-ui.test.ts`, which loaded it by name through
  `ssrLoadModule`; only the full run caught it.

**Restore a working file with `git show` through cmd redirection, never
through PowerShell.** When `git restore -- <file>` is blocked by the
sandbox, `git show HEAD:<path> | Set-Content -NoNewline` collapses the
whole file into one line (the pipe delivers lines, `-NoNewline` strips the
separators) and `Out-File` rewrites line endings. Redirect through
`cmd.exe /c "git show HEAD:<path> > <path>"` to keep the blob bytes
verbatim, then prove the restore with `git hash-object <path>` against
`git rev-parse HEAD:<path>` — a lingering "M" with matching hashes is
stale stat cache that a no-op `git add` clears.
- Evidence: 2026-11-05, #619 break-and-restore: Set-Content turned
  `components.css` into a single line (diff showed 1170 deletions); the cmd
  redirection matched the HEAD blob hash exactly.

**A blend overlay paints everything under it, not the content it was meant
to tint.** A fixed viewport overlay with `mix-blend-mode` also tints the
canvas letterbox, page margins and transparent image areas, and then needs
z-index choreography and per-page-type gates to stay off the chrome and
text. Scope a colour tint to the content's own pixels instead: an inline
SVG filter (`feFlood` clipped by `feComposite operator="in"` against
`SourceAlpha`, then `feBlend`) referenced from the element's `filter` chain
tints exactly the image and retires the overlay, the stacking problem and
the gate in one move.
- Evidence: 2026-11-05, kmrs #360 scoped their reader tint this way after
  their overlay showed the same letterbox tinting our #611 had ported from
  Suwayomi; adopting it deleted `.reader__tint`, the `!textOnly` gate and
  `buildTintStyle` with no loss of function.

**Source-reading tests must normalise CRLF before matching multi-line
needles.** A needle containing `\n` never matches a CRLF checkout, so a test
that passes on CI (LF) fails on a Windows clone with `core.autocrlf`. Read
with `.replace(/\r\n/g, '\n')` before matching — the convention
`reader-settings.test.ts` and `trackers.test.ts` already follow.
- Evidence: 2026-11-05, #611: `reader-zone-focus.test.ts` (an 8-tab needle)
  and `reader-continuous.test.ts` (a reader.css needle) failed locally while
  CI stayed green; both now normalise.

**A new option breaks every rule written for the value it replaces.** Code built
while a setting had one fixed value often bakes that value in, and a comment saying
so is the only trace. Making it configurable leaves those rules quietly wrong for the
new values. When a fixed value becomes a choice, grep for the old value and for
comments that state it, then render each place under every new choice.
- Evidence: 2026-11-03, the paged text column painted light text straight on the
  canvas, under a comment saying the reader is fixed on a black background. #522 had
  added a light reader background on 2026-10-30, so text pages there showed white on
  white until #609 switched the colour on `.reader--bg-light`.

**With `box-sizing: border-box`, `aspect-ratio` sizes the padding too, so a gap
put in padding comes out of the content.** The ratio applies to the box that
`box-sizing` names, so a slot reserving an image's ratio with a top padding keeps
its total height and shrinks the content by the gap; the `height: auto` image then
overflows into the space the gap was meant to show. Put spacing between such boxes
in margin, give the ratio to the element whose shape it is, and measure the
distance between rendered neighbours: a test of the style object passes either way.
- Evidence: 2026-11-02, #593 applied the continuous page gap as `paddingTop` on a
  border-box slot that also carried the page's aspect ratio. Its style-object tests
  passed, and #603 reported that spacing did nothing in continuous and webtoon modes
  on 1.20.0. #605 moved the gap to `marginTop` and the ratio onto the image, and a
  browser fixture measured exactly 24px between loaded pages in both modes.

**A preview's sampling cost and its coordinate system are part of its UI
contract.** Multiply a sampled SVG grid by the requested aspect ratio and a
small settings panel can pay for tens of thousands of DOM nodes at once;
changing only the SVG's aspect ratio without scaling every rectangle also leaves
part of the preview unpainted. Check the reference implementation's sampling
density before tuning, and test full coverage through the real resolver, with
browser timing and a rendered bottom edge.
- Evidence: 2026-11-02, changing the reader tap preview from 20×8 to 99×140 made
  settings render about 69,300 rectangles and visibly delayed it. Replacing the
  grid with bands using height 1 in a 1.414-high viewBox then cut off the bottom
  29%. The 20×28 resolver-sampled grid renders 2,800 cells and opened in about
  30ms; `reader-preview.test.ts` checks every cell and its bottom-right corner.

**zsh does not split an unquoted variable, so a loop over a file list can run once
on one bad name.** `for f in $files` passes the whole list as one word, the tool
reports a missing file, and the script carries on. Read `git diff --stat` against
the count you expect before writing a commit message, and use a script or an
array for batch edits.
- Evidence: 2026-11-01, a replacement across the German catalog changed nothing,
  yet the commit message said ten strings while its diff held one line. A later
  scan exposed it before the push, and the amended #598 fixed all 86.

**An editable control is a promise about its whole write path.** A generic input
loop gives every field a box, but one field can be written elsewhere or refused
by the server, and then the edit vanishes without an error. Trace the value from
`onChange` through the payload to the server's validation before shipping an
input, and read that validation before calling a removed input a regression.
- Evidence: 2026-11-01, #591 made match fields editable. A title with no
  alternatives got an input, but `apply` skips `title` in its values loop, and the
  server answers 400 for any title it did not offer, so edits were dropped. #597
  replaced it with a select. Its review first read that as a lost feature, until
  `api/metadata.rs` showed the select was the correct contract.

**An error's `Display` is not a message for a reader.** reqwest prints `error
sending request for url (...)`, the address with no reason, because the cause sits
in the source chain. A route that returns such text verbatim shows it to the user,
and a `silent` request has no toast to soften it. Walk the chain with `without_url`,
keep the status, and give any failure a person can act on, like a rate limit, its
own error code.
- Evidence: 2026-11-01, a tracker 429 reached the page as a 502 with the raw body,
  OAuth failures lost their status, and a failed request showed only its URL. #599
  adds `tracker_rate_limited` and `tracker/mod.rs:request_failure`.

**A catalog test checks keys, not words.** Coverage and interpolation checks pass
on text a reader would stumble over, so a generated translation needs a scan of
the words themselves: mid-word capitals and a known pronoun followed by a letter
find a dropped space in seconds. When one typo turns up, search for its shape
before fixing it alone.
- Evidence: 2026-11-01, #595's German catalog passed 260 tests and a sweep for
  unchanged English. One visible `für Siegesperrt` led to 86 joined words across
  16 files, such as `Siesie` and `klickenSie`; the other catalogs had none.

**Two APIs of one provider are two contracts: check the URL the code calls
before judging a field name.** A sample from the provider's better-known API
proves nothing about another one, and both can answer the same subject with
different keys. Read the client's origin and fetch through that exact path, or
a working fix gets reported as a regression.
- Evidence: 2026-11-01, #586 renamed Bangumi's infobox field to `values`. A patrol
  fetched `/v0/subjects/9912`, saw `value`, and suspected every infobox had gone
  empty. The client calls `next.bgm.tv/p1`, whose same subject returns `values`,
  so #586 was right. The same fetch then found the real defect: aliases split
  into pieces.

**A migration that needs a second write belongs to the store that owns the
table, not to a trigger.** Re-creating or widening a trigger to keep a derived
row in step with a new column is the tempting shape, but triggers make the
second write invisible to the code that made the first one, and the rule
against them is enforced, not stylistic. Find the store function that performs
the primary write and put the companion write in its transaction.
- Evidence: 2026-10-31, a metadata-lock migration re-created
  `manga_sync_update` and widened `sync_manga_state` so a lock change was
  journaled; by the time it was rebased, #561 and #564 had moved every manga
  write into `store/manga.rs` and dropped all journal triggers, and
  `db.rs:migrated_schema_has_no_triggers_or_views` rejected the migration
  outright. The resolved change adds only the column; the snapshot field now
  lives in `sync/journal.rs`, and `store/manga.rs:set_metadata` writes the
  journal row in the same transaction.
**`npm test` rewrites the dependency cache a running Vite dev server uses.**
The render tests start their own `configFile: false` Vite server, which shares
`node_modules/.vite` with the dev server but hashes a different config, so the
dev server's next page gets 504 `Outdated Optimize Dep` and renders blank, and a
reload does not cure it. Don't run the suite beside a smoke, and restart with
`vite --force` before reading a blank page as an app bug.
- Evidence: 2026-11-01, a reader-menu smoke opened a blank `/browse/1` with every
  optimized dep at 504 after a full `npm test`, and a reload changed nothing.
  Clearing the cache and restarting with `--force` rendered the page.

**A box with no size still intersects.** An `IntersectionObserver` reports a
zero-height element inside the viewport as intersecting, so a list of unloaded
items all count as seen at once. Reserve each item's box before treating
intersection as "the user reached this", and test with responses held open: a
fast local image loads before the bug can show.
- Evidence: 2026-11-01, #574: opening an unread chapter with unmeasured pages
  and images delayed 4s put all 30 pages in view at 0 height. Progress jumped to
  page 29 and marked the chapter read, and no later scroll could report anything.
  A viewport-tall placeholder put only page 0 in view, in continuous and webtoon.

**A hidden browser page does not run frames, so a stuck reader there proves
nothing.** `requestAnimationFrame` and `IntersectionObserver` stop while the page
is not rendered, and scroll handlers built on them look dead with every listener
attached. Race a `requestAnimationFrame` against a timeout before trusting a
result that depends on either.
- Evidence: 2026-11-01, the #574 smoke showed a page number and progress frozen
  after reload and looked like a reproduction. Logging showed the listeners
  attached and the update never ran. The rAF probe returned false in the hidden
  pane, and everything moved once the pane was visible. The real bug was elsewhere.

**A name a user can edit is not an identity.** Matching a synced entity by its
name works until the name changes, and then the event that carries the change
matches nothing and creates a duplicate, without an error. An event also has to
carry what its receiver can resolve: an alias recorded on the other side does
not help the instance that sent the entity first. Test the edit on the receiving
side, then send it back.
- Evidence: 2026-10-31, a category sent from one instance to another and renamed
  there came back as a new category, so the two stopped converging. Two old
  binaries gave the same result, so the journal refactor had not caused it. #565
  adds `categoryAliases`; without the apply change its regression returned
  `["Category shared", "Renamed on B"]`.

**A failed `cd` does not stop the commands after it.** With `;` or a newline the
rest of a script runs in the previous directory, so a step meant for a worktree
lands in the shared checkout. Write `cd <dir> || exit 1`, and read `pwd` or
`git status` first when a worktree may have been removed.
- Evidence: 2026-10-31, a worktree was gone after #565 merged, so the next script's
  `cd` failed and the version bump branch was created in the main checkout. #566
  still carried the right two files, and the checkout was switched back. The same
  worktree loss followed #568's merge; its cause is unconfirmed.

**A z-index claim must survive a hit test, not just a stylesheet read.** A
positive z-index lifts an element above a sibling overlay only while no
ancestor creates a stacking context in between; a later `transform` on a
shared ancestor silently traps it, and the code comment keeps asserting the
lift works. Before claiming clickability, probe the button's center with
`elementFromPoint` (or click it) in the real layout, with the transform
present.
- Evidence: 2026-10-31, the reader's failed-page placeholder carried
  `z-index: 1` and a comment saying it lifted the retry above the paged tap
  zones (#539), but the spread track's transform (#530, landed earlier)
  already trapped it: hit-testing the button returned the zone, so the retry
  was unclickable in paged mode, while in continuous mode its click bubbled
  and also toggled the toolbar. The fix moved the paged retry to an overlay
  above the zones and stopped propagation on the continuous one
  (fix/reader-failed-page-retry); a headless-Chromium `elementFromPoint`
  probe reproduced both halves before any code changed.

**`offsetTop` counts from the offset parent, not from the element you measure
inside.** Heights derived from a child's `offsetTop` are only right when the
container is the offset parent; otherwise they include the container's own
position. Measure relative to the first child, and check the rendered result,
because a source-text test passes either way.
- Evidence: 2026-10-31, #554's two-row tag clamp sat inside the positioned
  `.manga-hero__body`, so a third row at 209 gave a 203px clamp and showed five
  rows; its source assertions were green. Subtracting the first row's top gave
  78px and exactly two rows on desktop and phone.

**A back button wired to a fixed destination breaks every later deep-link
entry into that page.** "Back = go to the parent list" is only true while the
list is the page's sole entry point; once other pages start pushing onto it
(author/tag searches, deep links), the hard-coded destination silently
discards the caller. Wire back buttons to pop history
(`navigate(-1)` gated on `window.history.state?.idx > 0`) and keep the fixed
path only as the direct-entry fallback, via the shared
`webui/src/lib/navigation.ts:hasHistoryBack`.
- Evidence: 2026-10-31, the source browse page's back was
  `navigate('/browse')` since the i18n commit, correct when the source list
  was the only entry. The manga detail's author/tag search later reused the
  browse page's `?filters=` deep link, and pressing back after such a search
  left the source instead of returning to the detail page. The fix shares the
  detail/reader history-pop convention; `navigation-back.test.ts` pins it.
  The sweep also caught the reverse hazard: the source home's back pushed its
  parent `/browse/:sourceId`, which against a pop-back browse page ping-pongs
  between the two forever — a back button must never push, only pop or fall
  back.

**Consecutive schema changes in a test belong on one connection.** A pooled
query can land on a connection whose cached schema predates the previous
statement, and SQLite parses against that cache, so a DROP followed by a CREATE
can fail with "already exists" on some runs. Wrap schema edits in a transaction
so they share a connection, and repeat a new migration test before trusting one
green run.
- Evidence: 2026-10-31, #549's `migration_19_removes_non_admin_state_and_preserves_admin`
  passed 4 local workspace runs, then failed in CI with "trigger
  sync_change_origin_insert already exists". Running the undo in one transaction
  passed 25 repeated runs.

**An inline `aspect-ratio` does not give an unloaded `<img>` a box.** With
auto width and height there is no intrinsic size to resolve the ratio against,
so anything painted on the element is invisible until it loads. Check a loading
state with the request actually held open, in the default mode, and read the
element's size rather than trusting the layout rules.
- Evidence: 2026-10-31, #544 painted its spinner on the img and described a
  definite box in every paged scale mode. With page requests delayed 4s, the
  box measured 0x0 in fit-screen, fit-width-shrink and original, even with
  stored dimensions, and SSR tests could only see the class. A 64px paged
  minimum made the spinner visible and centered.

**A fixed element's `right` is measured from inside a classic scrollbar;
`window.innerWidth` is not.** Subtracting an anchor's rect from `innerWidth`
overstates `right` by the scrollbar's width, and clamping against it leaves
the menu that far past the left edge. Use
`document.documentElement.clientWidth`, and check a portaled menu at a width
with a real scrollbar: phone emulation has overlay scrollbars, so the two
widths agree there and the error cannot show.
- Evidence: 2026-10-31, the manga More actions menu clamp passed at 375px
  emulation with its left edge at 8, then sat at -2 at a pane width with a
  10px scrollbar; its right edge was 595 against a 605 anchor on desktop.
  Measuring from `clientWidth` put both on target.

**Replacing a native control means re-homing what the app keyed to it.**
Code outside the component can depend on the native element: a tag-name check,
a browser-managed popup that never joined the React tree, or an open list that
sat above every modal without touching Escape handling. A portaled custom menu
keeps React's bubbling, so a pick can reach ancestor click handlers, and a focused
button stops being an editable target. Grep for the element's tag and walk each
ancestor's key and pointer handlers before swapping it.
- Evidence: 2026-10-31, the custom `Select` left `hotkeys.ts:isEditableTarget`
  checking `SELECT`, so a focused dropdown would have handed its arrow keys to
  page turns; the check now keys on `role="combobox"` with a regression. A reader
  smoke then confirmed a pick leaves the page and panel alone, and a modal probe
  confirmed Escape closes the list first and the modal only on the second press.

**A text check for write statements must also reject interpolated table
names.** A boundary test that searches for `UPDATE manga` cannot see
`format!("UPDATE {table} ...")`, and that write is exactly the kind that loses
its side effect when the logic moves out of a trigger. Fail on any write verb
followed by an interpolated name, and route the write through the owner.
- Evidence: 2026-10-31, `source/rekey.rs:apply_rekeys` built `UPDATE {table}`
  for `manga` and `chapter`, so the owning-store test passed while rekeys would
  have skipped the journal once the triggers were gone. It now calls
  `manga::try_rekey` and `chapter::try_set_key`, and the test rejects the form.

**A nullable prop that anticipates a state does not deliver it; the
caller's early return is the real contract.** `TransitionPage` took
`target: ChapterWithDownload | null` from the start, but
`ReaderPage.tsx:boundaryNav` returned before ever parking on the page
when no chapter remained in that direction, so a boundary turn at the
last chapter was a silent no-op while the component looked prepared for
it. When a component is built to render an empty or end state, trace the
producer path that can actually reach it and test the null render.
- Evidence: 2026-10-31, `reader-transition.test.ts`'s null-target cases
  rendered "Continue to next chapter" with an empty target block; the
  fix parks on the page once the chapter list is fetched and its primary
  action leaves the reader for the manga page.

**A cache-clearing test must re-point fixture URLs before refetching.**
Clearing the chapter cache deletes the page rows, so the next read re-analyzes
pages from the real source — and CI runners have network access, so the
"unreachable" example URLs answer with real bytes. Rewrite the page rows to
the local upstream after any clear, the way the global clear test does.
- Evidence: 2026-10-31, PR #542's `source_scoped_clear_only_evicts_that_source`
  refetched after a scoped clear without rewriting URLs and received a real
  1024x1024 EXIF PNG from the example source instead of the 640x640 fixture
  payload; the fix re-runs `rewrite_urls` before the refetch.

**A new migration ships only with its checksum pin appended.** `db.rs`'s
`shipped_migrations_are_immutable` asserts the discovered migration count
equals the pinned list length, so landing `NNNN_*.sql` without a
`(version, sha384)` entry fails CI while clippy and every other check stay
green. Compute the pin as uppercase hex SHA-384 of the file bytes and append
it in the same change.
- Evidence: 2026-10-31, PR #542's first test leg failed
  `db::tests::shipped_migrations_are_immutable` ("left: 31, right: 30") after
  `0031_chapter_cache_breakdown.sql` landed without a pin; the follow-up
  commit appended it.

**A runtime SQL string needs a test on the migrated schema, above all when its
failure only logs and skips.** `sqlx::query` strings are not checked at compile
time, and a warn-and-return path turns a wrong column into a feature that quietly
stops working while every request still succeeds. A pure-function test that
hands the result in cannot see it; run the query against a migrated database.
- Evidence: 2026-10-30, #524's cover eviction selected `manga.in_library`, which
  lives on `manga_user`, so every cover write logged a warning and skipped
  eviction through 1.16.1 while `evict_over_cap` stayed green with an injected
  set. `eviction_reads_library_membership_from_the_real_schema` failed with the
  old query and passed with the fix.
- Seen again: 2026-11-01, #581's `tracked` library filter selected from
  `manga_tracker_link`, but the table is `tracker_link`, so the filter returned
  500 while CI stayed green with no test on it. Correcting the name alone still
  returned `[]`: the caller binds one user id per filter token and the clause had
  no `?`, so the page window shifted. Hand-counted binds need the same test.

**A temporary database does not isolate a test's other writable paths.**
A fixture built from `Config::default()` must also pin every artifact directory
it writes into its `TempDir`; setting only `config_dir` leaves independent
relative defaults, including `downloads_dir`, pointing outside the fixture.
Assert the artifact path is beneath the temporary root before writing it.
- Evidence: 2026-10-30, the zero-budget LRU regression created an untracked
  `crates/server/downloads/kept.cbz` because the shared cache fixture only
  overrode the database and configuration directory. The fixture now assigns
  its download directory beneath `TempDir` and asserts that boundary; the
  unintended product was removed.

**Artifact cleanup must coordinate with in-flight path claims as well as database references.**
A producer can claim a destination before its finished row commits, so an empty
database reference query does not prove that a path is unused. Hold the shared
claim coordination through the reference check and unlink, and preserve paths
claimed by another chapter.
- Evidence: 2026-10-30, an active cancellation left an orphaned prior path while
  another chapter held that destination in `claimed_paths` but had not committed
  its row yet. `cancelled_artifact_cleanup_preserves_another_chapters_claim`
  verifies the cleanup leaves the in-flight producer's file intact.

**Active-download cancellation must not wait for a chapter lease held across source I/O.**
Remove a nonfinished download row and signal cancellation in a short transaction;
the worker performs attempt cleanup after the in-flight source call returns.
Reserve the exclusive chapter lease for finished-product removal, and never hold
a database transaction while waiting for that lease. Recheck row state inside the
transaction so a queued-to-downloading transition follows the active path. Remove
queue and progress state before committing the row deletion: commit makes the id
available to a concurrent enqueue, whose new queue entry must not be removed by
the older delete.
- Evidence: 2026-10-30, the OPDS feed in
  `download_delete_while_worker_finishes_cleans_artifact_and_allows_requeue`
  was gated while the worker held a chapter read lease. Deletion waited forever
  for the write lease, even though it had only set a cancellation flag. The
  bounded 10-second delete assertion now passes, and the test confirms active
  cancellation preserves source page variants until the worker drains. Review of
  the follow-up found that moving queue removal after commit could erase a new
  enqueue's queue entry; `c0d387d` restores the pre-commit ordering. Existing
  gated-delete/requeue regressions pass, but do not deterministically schedule
  that specific queue race. The completed workspace run passed 1,154 tests, with
  two manual real-site probes skipped.

**Cache acceptance tests must request the actual image bytes, not count page
metadata.** A page list can be cached while every reader request still fetches
the upstream image; verify byte-for-byte responses, upstream hit counts and
disk usage across repeat reads, clear and restart.
- Evidence: 2026-10-30, a chapter with one 300 KiB remote page reported only
  7.4 KiB of cache use because the page row was persistent but the image was
  fetched on every read. The revised regression checks the image response,
  upstream request count and exact cache accounting.

**Repairing a cache entry must reconcile the actual damaged size before
applying a replacement delta.** A delta from the bytes currently on disk is
wrong when storage changed after the prior total was charged; serialize cache
writers and reconcile corrupted entries against page rows and disk contents.
- Evidence: 2026-10-30, `corrupt_original_is_a_miss_and_write_failure_still_serves_fetched_bytes`
  replaced an 8-byte entry after it had been truncated to 7 bytes. Adding the
  apparent 1-byte delta to the old 8-byte charge overstated usage; a locked
  reconciliation now matches the page JSON plus the actual cache tree.

**Clearing a download list must not delete the downloaded product.** A
"clear" action that only dismisses completed entries should update their
visibility state while retaining the download row, artifact path and chapter
download flag. Those records back offline reading and export, and explicit
deletion remains a separate action.
- Evidence: 2026-10-29, review of the chapter cache and download management
  work found `/downloads/clear` calling the product deletion routine, which
  removed the file and offline flag along with the list entry. The fix uses a
  transactional dismissal state and tests that the hidden artifact still
  serves offline pages and CBZ export and can still be explicitly removed.

**Every issue a PR closes needs its own closing keyword; check the linked
list before merging.** GitHub binds `Closes` only to the reference right
after it, so `Closes #495 and #496` links #495 and leaves #496 open after
the merge while the PR body reads as if both were handled. Write
`Closes #495, closes #496` and confirm `closingIssuesReferences` names
every issue in the pre-merge re-read.
- Evidence: 2026-10-29, #516's body said "Closes #495 and #496";
  `closingIssuesReferences` listed only 495, and #496 stayed open after
  the merge `ee9a673` until it was closed by hand.

**`webui/src/api/types.ts` is generated; hand edits to it are silently
overwritten by `npm run generate:api`.** The script runs as part of
`npm run build`, so a hand-edited type survives a local `npm run check` but
vanishes in the next build, and any later `tsc` (CI's, for one) fails on the
regenerated file. Change the source of truth
(`crates/server/assets/api-docs/openapi.json`) and regenerate instead; after
touching webui types, diff `types.ts` against the regenerated output.
- Evidence: 2026-10-28, PR #490 widened `FilterRule.value` to
  `number | string | null` by hand for the author/tag group rules. Local
  `npm run check` passed, the following `npm run build` regenerated `types.ts`
  from openapi.json and reverted it, and CI's check failed with TS2322 in
  SettingsPage.tsx. Fixed by widening `FilterRule.value` in openapi.json
  (oneOf integer/string, nullable) and regenerating.

**A component modifier must out-specify the shared class it overrides;
stylesheet bundle order is not a contract.** Two single-class selectors
tie on specificity, so whichever file the bundler emits later wins, and a
page stylesheet that loads before the components stylesheet silently
loses every override. Compound the override with the shared class (or
raise its specificity otherwise) and test the selector, not the bundle
order.
- Evidence: 2026-10-27, #476: `manga.css` is bundled before
  `components.css`, so `.manga-hero__back` tied `.icon-btn` and lost; the
  round back button rendered as a small square with a dim icon. Compounding
  every back-button rule with `.icon-btn` fixed it, and the new
  manga-mobile-navigation test failed on the old selectors.
- Seen again: 2026-10-30, `.manga-hero__actions .btn:hover:not(:disabled)`
  out-specified `.btn--primary:hover`, so the light-theme hover painted white
  text on a white fill and hid the Continue reading label. Compound hover rules
  for the primary modifier now restore its fill in both themes.

**Translate server-sent labels by a stable id, never by their display text.**
A label the server sends is copy that can be reworded at any time; a UI
that maps it back to a translation by matching that text (or by expecting
the server to send catalog keys) loses the translation silently whenever
the two sides drift. Key the translation table by the entity's id, keep
the server text only as the fallback, and test with a reworded label.
- Evidence: 2026-10-26, #446 emitted `localHome.*` keys the UI catalog did
  not carry, so raw keys rendered until #456 renamed them.
- Seen again: 2026-10-28, #481 switched local home titles to plain English
  and translated them with `case 'Latest updates'` matches, so any server
  rewording would fall back to English. #482 keys home titles and browse
  labels by listing id through one table; its regression feeds the
  reworded `Recently added` on `latest-added` and expects the Chinese
  label, failed when the text match was restored, and passed again after.

**A repository's commit rules override an agent tool's default attribution,
on every commit a PR carries.** The `Co-Authored-By` ban in
docs/code-standards.md names the squash message, but a branch commit is
also part of what is reviewed, and a harness that appends a trailer by
default will add one to each commit unless the message is written without
it. Write branch commit messages without the trailer and read the commit
body back (`git log -1 --format=%B`) before pushing.
- Evidence: 2026-10-27, release PR #473's branch commit `ec0512a` carried a
  `Co-Authored-By` trailer hours after #472 recorded the rule. It was flagged
  in review, amended to `b56c9b3` with `--force-with-lease`, and the squash
  merge `18dd265` landed with no trailer; every other commit merged to `main`
  that day carried none.
- Seen again: 2026-12-30, #688's squash merge `1460fd3` landed on `main`
  with `Co-authored-by: dyphire <qimoge@gmail.com>` and no verification
  body, and #686 (`b1939a0`) and #689 (`7b239ee`) landed with empty squash
  bodies. Passing `--body-file` is not enough on its own: read the squash
  message back for both the verification record and any trailer before
  running `gh pr merge --squash`.

**Directory mtimes in tests must be set through a cross-platform crate, not
`std::fs::File::set_modified`.** Opening a directory as a `File` and calling
`set_modified` works on Unix but returns `PermissionDenied` on Windows, so a
passing Linux CI hides a local-only failure. Use `filetime::set_file_mtime`
for paths that may be directories.
- Evidence: 2026-10-27, local-source home work added tests that needed
  directory mtimes on Windows. `refresh_rescans_added_and_removed_chapters`
  failed with `PermissionDenied` because it used `File::open(path).set_modified(at)`;
  switching to `filetime` made the test pass on Windows and kept Linux CI green.

**Heavy CI must be scoped to inputs that can change the shipped artifact.**
Documentation-only changes should not pay for Rust tests, platform builds or
Docker. Exclude Markdown while keeping every other non-Web UI path opted in so
new build inputs cannot silently bypass checks, and gate Docker on server or
web inputs. Verify a docs-only PR's expanded checks rather than relying on the
final green `ci`.
- Evidence: 2026-10-26, docs-only PRs #452, #457 and #458 each ran Rust
  tests, three platform builds and Docker because the Rust filter accepted
  every non-Web UI file and Docker was ungated. #459 excluded `**/*.md` and
  gated Docker on `rust || web`; its full matrix passed, and a docs-only
  follow-up is the acceptance check for the expanded check list.

**Numeric normalization must be applied at every serialization boundary.**
Reusing a canonical f32 JSON helper only in sibling endpoints leaves other
routes free to expose widened values. Exercise the public response with values
that are inexact in binary, not just the storage conversion.
- Evidence: 2026-10-26, #461's downloads route returned
  `3.0999999046325684` for `3.1`. Mapping chapter and volume through
  `f32_json` fixed it; `download_numbers_serialize_cleanly` failed before the
  change and passed after it.

**Shared query code must not erase endpoint-specific response contracts.**
Home components and listing APIs may read the same rows, but their entry
shapes, i18n namespaces and pagination are separate contracts. Verify rendered
labels, unwrapped entries, every query path's page window and tab transitions;
a correct home response cannot prove the listing endpoints are correct.
- Evidence: 2026-10-26, #446 emitted `localHome.*` keys the UI did not
  translate, returned nested home wrappers from listing endpoints, and left
  `local_search` unpaginated, causing duplicate or stale entries on tab
  switches. #456 renamed the keys to `sourceHome.*`, unwrapped the entries,
  paginated both search paths and keyed the entry memo by mode.

**OAuth acceptance must enable authentication and cross the real site boundary.**
A callback flow tested only with authentication disabled cannot reveal that
SameSite policy or route guards reject the returning browser. Test the cookie
contract and the authenticated start/callback, and exercise a real cross-site
navigation for redirect-based login flows.
- Evidence: 2026-10-26, #454's auth-disabled tracker flow passed while an
  authenticated deployment returned 401 because its Strict cookie was absent
  on the cross-site return. The authenticated regression failed on Strict and
  passed on Lax; a real cross-site click returned 401 with Strict and reached
  nonce handling with Lax. Restoring Strict made the regression fail again.

**Acceptance criteria need a requirement source, not just a plan reference.**
An agent's own staging note is a proposal, not proof that follow-up work is
required. Before treating an optional idea as a release blocker, trace it to
the issue's accepted scope or an explicit new request; otherwise drop it.
- Evidence: 2026-10-26, #35's original tracker scope did not request a
  configurable OAuth relay root. A later agent-written plan mentioned one, and
  follow-up work mistook it for a required gap and began implementation. The
  51 inserted lines were reverted before commit, and the issue was corrected
  to leave only release-artifact credential verification.

**Canonical identity must be derived after canonical normalization.** When
names are meant to identify the same entity, normalize before lowercasing and
separator stripping so equivalent spellings collide by design rather than
receive separate identities.
- Evidence: 2026-10-26, #414's registration treated NFC `Café` and NFD
  `Cafe\u0301` as different slugs, returning `local.cafe` instead of the
  collision key `local.café-2`. Applying NFC before the existing slug loop made
  the registration and counter regression pass without changing CJK behavior.

**Refreshing remote state must not turn unchanged form values into edits.**
Keep only explicit user overrides and derive visible values from the latest
remote state plus those overrides; remove an override when the user restores
the remote value. Diffing the whole form against a moving response makes old
values look like new edits and can regress the remote entry on a binding-only
save.
- Evidence: 2026-10-26, #35's review found the form initialized from one
  response while a background refresh replaced the diff baseline. A save with
  no remote edits could then POST stale progress. The fresh-response merge
  regression passes only explicit edits and leaves a binding-only update empty.

**Read a React event's values before creating a deferred state updater.** A
functional updater may run after the event's `currentTarget` has been cleared;
capture the value in the handler and pass that value into the updater.
- Evidence: 2026-10-26, #35's tracker edit form read `event.currentTarget`
  inside four `setValues` updaters. Changing a remote field crashed the page
  with `Cannot read properties of null (reading 'value')`. The regression
  reported all four old handlers, then passed after they became immediate
  arguments; saving all four fields sent only the edited values.

**Build the Web UI before Rust tests and builds, never concurrently.**
`rust-embed` and `embedded_webui` both read `webui/build`; Vite replacing
hashed assets can make the embedded HTML and the on-disk index disagree.
- Evidence: 2026-10-26, #35 validation ran `npm run build` and `cargo nextest`
  together. `embedded_webui` failed at `library_reader.rs:1282` because the
  served HTML and disk index named different hashed JS bundles. The ordered
  Web UI build → workspace suite → clippy → release build pipeline then passed
  1060 tests with 2 skipped, clippy with `-D warnings`, and the release build.
- Seen again: 2026-10-30, #527 follow-up validation overlapped a final Vite
  rebuild with the workspace run. `embedded_webui` again found different served
  and on-disk index bytes; it passed after the Web UI build finished and the
  Rust target rebuilt. Keep the complete validation pipeline ordered.

**A version bump is incomplete without the lockfile.** `Cargo.lock` records
every workspace member's version, so bumping only `Cargo.toml` leaves the
tree inconsistent and CI's `cargo clippy --locked` rejects it. Sync the
lockfile in the same commit — `cargo metadata` is enough, no build needed.
- Evidence: 2026-10-26, the 1.11.0 version PR (#440) changed only
  `Cargo.toml` and lint failed in 22s with `error: cannot update the lock
  file ... because --locked was passed to prevent this`. Amending with the
  synced `Cargo.lock` (the two workspace version fields) fixed it; the
  1.10.0 (#435) and 1.9.0 (#409) bumps both already carried the lock.

**Filesystem-time fixtures must set the exact mtimes they depend on.** A scan
keyed by directory mtime can pass alone and miss a change under load when
creation and mutation land in the same timestamp tick. Advance the exact file
or directory mtime to known values; do not rely on wall-clock progression or
sleeps.
- Evidence: 2026-10-25, #433's workspace run failed
  `refresh_rescans_added_and_removed_chapters` with `Bool(false)` because the
  refresh could not see the chapter removal. Setting the manga directory to
  successive +2/+4/+6-second mtimes made add, remove and reappear
  deterministic, and all 59 local-source tests passed.

**A dynamic SQL identifier list is an input-size contract; chunk it below the
bound-variable cap.** A batch endpoint cannot let the caller's selection size
become a 500 through one `IN (...)` statement, and the cap depends on the
SQLite build plus every other bind in the statement. Chunk the ids with room
to spare and test above the actual cap with ids that need no fixture rows.
- Evidence: 2026-10-25, #433's manga expansion used one dynamic `IN` list.
  A 40,000-id selection returned 500 with `too many SQL variables`; 500-id
  chunks made progress, download enqueue and download deletion answer their
  documented zero results, and restoring the oversized chunk made all three
  regressions fail with 500 again.

**An authorizing read and the write it authorizes are one atomic transition.**
A row can be revoked between a SELECT that permits an action and the write
that performs it. Fold the predicate into the guarded write (for example
`UPDATE ... WHERE ... RETURNING`) and take the caller's identity from the
returned row; test the revocation exactly in the check/write window.
- Evidence: 2026-10-25, #394's cancel flow had the same read-then-write race
  that #416's regressions now pin. #407 repeated the shape in API-key
  authentication: a revoked key could authenticate before #408 changed the
  lookup to an atomic `UPDATE ... RETURNING`. Restoring the old lookup made
  the deleted key authenticate again, while the fixed identity check returned
  `owner` rather than the stale `admin`.

**State guards belong before optimized content paths.** A cache, download
artifact or other fast path must not return content before the endpoint checks
the entity's current state. Otherwise list and detail routes can disagree, and
the optimized read becomes a bypass around trash, permission or progress
rules. Seed the fast-path artifact in the forbidden state and prove it returns
the guarded error.
- Evidence: 2026-10-25, #424's downloaded-product page read was combined with
  #406's trashed-chapter guard. The single-page route returned 200 from a
  finished product before the guard while the page list returned 404; moving
  the guard first made the regression return the expected `not_found`, and
  restoring the old order made it 200 again.

**Capture the response model before triggering work that may change it.**
When an endpoint's contract is to return the pre-trigger state and then start
background backfill, read the response rows before enqueueing. A fast worker
can commit between enqueue and the response query, making the first response
depend on scheduling rather than the contract; test with the worker forced
through that window.
- Evidence: 2026-10-25, #406 review found first browse enqueueing a local
  scan before selecting the response. A probe restored that order and returned
  the newly indexed `Alpha` in the first response; capturing the snapshot
  first returned it to the accepted empty response, and the regression passed
  again.

**A deduplication key is not an execution identity; carry a generation through
completion and publication.** When a finished task can requeue under the same
id, old and new executions overlap during cleanup even if their handlers never
overlap. Make finish and cancellation cleanup conditional on that execution,
and publish the exact transition instead of re-reading the mutable row;
otherwise old cleanup can disable cancellation for new work and events can
skip or regress states. Test dispatch-versus-cancel, cross-group requeue, and
terminal-versus-requeue interleavings.
- Evidence: 2026-10-24, #394 review forced those interleavings. Pending
  cancellation returned `running` instead of `cancelled`; cross-group requeue
  let old cleanup remove the new execution's flag, producing `task_finishing`;
  terminal requeue emitted `pending → running → pending → pending`, dropping
  `done`. The probes were removed after reproduction.

**A concurrency test must preserve its precondition with explicit gates, not a
guessed duration.** A fixed sleep lets setup latency consume the state the
assertion expects to inspect. Hold the blocking execution with a notification,
release it only after the required competing transition completes, and await
its cleanup.
- Evidence: 2026-10-25, `a_blocked_group_never_starves_runnable_work` failed
  with `left: "done"`, `right: "running"` after the 64 enqueues outlasted its
  300ms blocker. An explicit gate kept the blocker running until the other
  group finished; the regression then passed 20 consecutive runs and the full
  workspace suite passed 916 tests with 2 skipped.
- Seen again: 2026-10-30, the full workspace run found global peak 1 rather
  than 2 in `same_source_serializes_and_sources_run_in_parallel`: its 100 ms
  handlers could finish before the other source was ready. Enqueueing before
  dispatch and holding each wave at a two-worker barrier passed 20 consecutive
  runs without a duration-based overlap assumption.

**Commit before anything can move the working tree; a shared checkout is
not a safe place for uncommitted work.** Another session switching the
branch under you — or any rebase/checkout/stash you didn't run — can drop
or strand uncommitted hunks silently, and the damage surfaces far from the
cause (a struct definition gone while its uses remain). Commit completed
units as soon as they compile, and after any unexpected branch state,
inventory `git status` against what you think is uncommitted before
continuing.
- Evidence: 2026-10-25, the working tree moved from `task-system` to
  `feat/local-source` mid-session (the branch was rebased and pushed by a
  concurrent session); the uncommitted `ChapterMeta` struct and a
  `comic_info` helper vanished while their call sites stayed, caught only
  by a targeted re-check of recent edits before the next compile. The same
  day's `reset HEAD~` churn on `feat/local-source` then dropped this very
  lesson's commit (59948ef), and it had to be re-applied from the session
  transcript.

**Migration files must be byte-stable across platforms: force LF in
.gitattributes.** sqlx embeds each migration's bytes at compile time and
validates them against `_sqlx_migrations` at boot, so a CRLF checkout
(Windows autocrlf) embeds different checksums than an LF-built release
binary — a Windows-local build refuses a Linux-created database, and the
checksum pin test fails on CRLF hosts while CI stays green.
`crates/server/migrations/*.sql text eol=lf` settles both.
- Evidence: 2026-10-25, `db::tests::shipped_migrations_are_immutable`
  failed on a WSL/Linux run over the Windows checkout: migration 1 hashed
  F9D6E6… (CRLF) against pin 0A32F7… (LF); the dev database's stored
  checksum matched CRLF because it was applied by a Windows-compiled
  binary.
 (docs: record shared-checkout and migration-eol lessons)

**A missing state row is meaningful: default semantics must be shared by
every read path.** When absence means unread, counts, sorting and
include/exclude filters must all apply that rule. Joining only explicit rows
makes never-opened entries disappear from inclusion and survive exclusion.
Test both no-row and fully-read states against the same API.
- Evidence: 2026-10-24, ad-hoc unread filters required `is_read = 0` while the
  badge counted missing rows as unread. A fresh manga vanished from
  `filter=unread` and survived `filterExclude=unread`; the regression failed
  with `left: []`, `right: [1]`. The shared left-join rule fixed the real API,
  and removing only that fix reproduced the failure.

**Live values need a fixed slot in reading order, not an auto-aligned
position.** Changing counts and percentages must not push related metadata or
jump to the opposite edge. Put progress next to the date or label it describes,
with space reserved for the final value; tri-state labels also need a stable
icon slot rather than a text prefix that changes their width.
- Evidence: 2026-10-24, chapter download progress pushed metadata and then sat
  detached at the far right. The fixed slot now renders
  `2023-08-18 1 / 2 · 50%` in that order, while include/exclude cycles keep the
  same label position in chapter, library and source controls. Desktop and
  mobile browser checks covered live SSE updates and the collapsed sidebar.

**A cached browser session needs a distinct lost-session outcome and a bounded
recovery path.** A generic transport failure cannot distinguish an expired or
replaced session from a failed request, so the caller keeps reusing the dead
id. Preserve that distinction, recreate the session once, and replay the
original method, headers and body.
- Evidence: 2026-10-24, basic login cached a trawl session id and a 404 became
  a generic request error on every later attempt. The regression failed with
  `recreate the expired session: Request` before the lost-session outcome was
  separated and one recreate-and-replay was added. A real wenku8 package then
  logged in again after forced session deletion with a real trawl browser;
  removing the recovery path made the regression fail again.

**Fallback-bearing settings need three states: absent, explicit blank, and a
value.** An empty field is not interchangeable with null when absence inherits
a fallback but blank disables the feature. Preserve that distinction in both
registration and editors, and test with a non-empty fallback so inheritance and
off cannot accidentally pass as the same result.
- Evidence: 2026-10-24, local-source registration discarded blank oneshots and
  the editor cleared them to null; with config set to `oneshots`, both paths
  re-enabled the rule instead of turning it off. The regression failed with the
  fallback string before the fix and passed afterwards; null and reset still
  restore the fallback.
- Seen again: 2026-10-24, the Local settings help described blank as falling
  back to server config even though it disables the rule. Saving blank read
  back `null`, while reset restored `oneshots`; both translations now
  distinguish the two operations.

**Query-string navigation needs query-aware current-page state.** React
Router's `NavLink` derives `isActive` from the pathname, so destinations that
differ only in their query all become active and receive `aria-current`.
Compare the parameters that select the content when deriving both, and test a
non-default section.
- Evidence: 2026-10-24, the settings sidebar marked all five section links
  active at `?section=downloads`. The regression returned all five hrefs before
  the fix and only the downloads href after matching `section`; browser
  acceptance then showed one highlighted item.

**SSR render tests inherit the machine locale; force the language in the
test.** The web UI's i18n falls back to `navigator.language` when no stored
preference exists, so a render-to-static-markup test asserting English aria
labels fails on a zh-CN host while CI (English) stays green — the suite is
only red where a contributor's machine disagrees with CI. Call
`i18n.changeLanguage('en')` right after loading the module, or keep the
assertions language-independent.
- Evidence: 2026-10-24, internal-source work (#257): source-card-mobile and
  sidebar-layout tests failed on a zh-CN workstation with Chinese labels
  while CI was green; both now force English.
- Seen again: 2026-11-05, #611: `i18n.test.ts`'s ten-locales test asserted
  `lng === 'en'`, but `detectLanguage()` resolved `zh-CN` from Node's
  `navigator.language` on a zh-CN host; the test now pins the language with
  `Object.defineProperty` around the module load.

**Dynamic fallbacks must treat an empty string as absent, not only null or
undefined.** Content APIs can legitimately return `""`, and `??` preserves it,
suppressing the fallback just as a real title would. Normalize empty values
before applying overrides and include a blank-content case in browser
acceptance.
- Evidence: 2026-10-24, #359's document-title override used `title ?? null`;
  the example manga detail returned `"title":""`, so the route fallback was
  suppressed and the tab became plain `Sumidoku`. Normalizing with `title ||
  null` restored `漫画 · Sumidoku`; sabotaging it failed `blank content titles
  keep the route fallback`, and the test passed again after restoration.

**Derived state must be invalidated when its producer or input changes;
fresh fixtures cannot prove an upgrade.** When a parser changes, rows
written by the old parser need an explicit migration or versioned rebuild,
and caches holding open files need an identity/version check before every
hit. Recomputing only new requests leaves old rows and old inode handles
serving stale data indefinitely. Start regressions with seeded old rows and
with atomic rename/truncate, not only a clean database or initial open.
- Evidence: 2026-10-23/24, #349 review found old EPUB page rows bypassing
  the new detection until migration 0021 invalidated them; its upgrade test
  failed with two stale rows before the fix. #352 review found ZipCache
  returning old bytes after atomic rename and a stale central directory
  after truncation. File-version checks now reopen changed files, and both
  regressions fail again when invalidation is disabled.
- Seen again: 2026-10-25, #403 downsampled local covers only on a cache miss,
  so original-size artifacts written before the transform stayed eligible
  forever. #411 requires a derivative-variant marker on every local cache hit.
  Disabling that check made the seeded-cache regression return `image/png`
  instead of `image/jpeg`; restoring it rebuilt the artifact at 450×600.

**Type-specific state must come from the entity's actual shape, not its
filename suffix.** A directory named `.epub` is still an image-directory
chapter, so deriving `epub_divina_compatible` from `ends_with` marks it true
on first read even though no EPUB analysis happened. Compute and return the
flag from the same code path that reads the chapter, and include
directory-with-suffix fixtures.
- Evidence: 2026-10-24, #352 review caught `load_pages` turning
  `chapter.epub/1.png` into `Some(true)`. `chapter_pages` now returns
  `(pages, Option<bool>)`, with NULL for directories/CBZ and the actual
  result for EPUB files, and the regression holds NULL after page rebuild.
- Seen again: 2026-10-25, #406 review found restore accepting a regular
  `Alpha.cbz` file after the same-named directory was trashed, recreating a
  pseudo-oneshot because the suffix stood in for the original shape. Persisting
  the scanned kind and rejecting unknown history fixed both shape reversals;
  removing only the original-kind predicate made the regression return 200
  instead of 409.

**Mojibake can enter as valid UTF-8 when a middlebox answers with the
browser's serialized DOM instead of the wire bytes — capture the upstream
response before blaming the decoder.** trawl's MITM proxy is byte-faithful on
its direct tier, but its browser tiers answer HTML requests with
`page.content()`: the headless browser decodes the original bytes by HTML5
rules, so a `text/html` fragment with no charset declaration (18mh's
`/manga/get` chapter list) is read as windows-1252 and every CJK title
becomes `ç¬¬1è©±`-style mojibake, then re-encoded as clean UTF-8 that no
host-side `decode_body` heuristic can flag. Full pages survive because their
`<meta charset>` decodes correctly in the browser, so the signature is
"only fragment-sourced fields garble" (chapter titles garbled, manga title
fine, chapter numbers lost because the `第` prefix never survives). The
decoder was exonerated by fetching the real response with the site's own
`cf_clearance` + matching UA and finding zero invalid UTF-8 bytes; the
garble was introduced by the proxy tier in between. The durable fix belongs
upstream (browser tier should return the navigation body bytes or honor the
original charset); Sumidoku's own mitigation is to stop feeding hosts to the
proxy: a challenged host is now solved once through the trawl scrape API and
the (cf_clearance, solver-UA) pair is replayed direct — byte-faithful and at
direct-request speed, with the proxy kept only as the solve-failure fallback.
- Evidence: 2026-10-23, zh.18mh chapter titles on docker 1.2.0 with trawl
  configured: live `/manga/get?mid=5994&mode=all` verified valid UTF-8 with
  `Content-Type: text/html` (no charset); trawl `browserCapture.ts` returns
  `page.content()` and `server.ts:serveViaScrape` documents browser tiers as
  "the rendered solved DOM"; the host stuck on trawl per
  `routed.rs:challenged_host_sticks_to_trawl`; trawl's own `/v1` endpoint
  returned `data-ct="ç¬¬1è©±"` for wire bytes carrying `第1話`. A speculative
  decode-side fix (sparse-UTF-8 outranking single-byte labels) was validated
  and then reverted once the real mechanism was found upstream of the decoder.

**Full-object settings writes need presence and ownership rules.** A required
nullable field must distinguish a missing field (reject) from an explicit null
(clear). A server-managed field must not be written from a cached full-object
save, or an old snapshot can erase newer state. Legacy partial writes can keep
their own clear semantics, but structured full writes must not replay
scheduler-owned timestamps. Test missing fields, explicit null, and a stale
cached timestamp.
- Evidence: 2026-10-22, #315's structured settings accepted a missing
  `backup.dir` as `None` and could delete the existing override; writing
  `backup.last_run` from the settings cache could clear a newer backup
  timestamp. #317 required nullable fields, ignored `lastRun` on structured
  writes, and added API regressions for missing fields, explicit clears, and
  preservation. Sabotaging each behavior failed its target assertion before
  restoration.
- Seen again: 2026-10-24, `library.last_scheduled_run_at` traveled in the
  structured `extra` map, so saving a stale snapshot could move the scheduler
  clock. `scheduled_library_clock_is_server_owned` exposed the key before the
  guard, and removing only the guard let both write forms replace `456` with
  `123`. The same key also leaked into backup documents and could be restored;
  backup export now omits it and import ignores it.

**Changing sync ownership is a versioned migration, not an origin rewrite.**
Preserve latest tombstones before deleting old origins, then append current
rows and tombstones as local events with versions strictly above every prior
event. Update live row and snapshot versions together, preserve sequence
history, and clear the retry marker in the same transaction. Verify equal-time
conflicts and old-live/new-tombstone replay, not only that a full pull exists.
- Evidence: 2026-10-22, #306's review caught reader-originated shared updates
  and owner-state tombstones being removed by the single-owner migration.
  Removing the version bump failed `shared.modified_at > 5000`; excluding
  owner-state tombstones failed `owner_tombstone.deleted`. Both passed after
  restoration, as did the existing compaction and sync-protocol suites.

**Removing a tenant filter changes reference semantics; it is not a mechanical
cleanup.** When a query distinguishes the current row from other rows, replace
tenant exclusion with the actual entity exclusion needed by the operation.
Deleting a user predicate can make the row being deleted count as its own
reference, or hide references that still need protection. Exercise the actual
delete path, not only the shared-artifact happy path.
- Evidence: 2026-10-22, #306's download cleanup counted the current download
  row as a reference after its user filter was removed, leaving artifacts on
  disk. Four download tests failed until the orphan check excluded the current
  chapter while preserving references from other chapters.

**Bundling a UI library does not make it offline or license-complete.** Check
runtime defaults for outbound requests and every upstream notice, not only the
package's top-level license. Disable remote validation, pin the assets, serve
the notices with the page, and assert those paths in tests.
- Evidence: 2026-10-22, #301's review found that Swagger UI's default validator
  would send the spec URL to validator.swagger.io, and two JavaScript notices
  were missing. `validatorUrl: null` and both notices were added after the new
  assertions failed with a missing setting and a 404; the release browser then
  rendered using local assets only.

**Rekeying an entity is a versioned merge, not a row move.** Aliases locate an
entity but do not decide which state wins. When a stub or target merge changes a
composite key, compare live and tombstone versions on both sides before applying
the winning state. If the winning physical row is newer than its latest event,
write a local event at that same version; otherwise a later intermediate
tombstone can delete the row while the log says it is older. Keep tombstones at
their original keys and include them in alias-linked comparisons. Tests must
continue beyond the rekey with updates on both sides and row-only versions.
- Evidence: 2026-10-22, #298's review found a v600 stub row resurrected over a
  v1000 target tombstone, and a v1000 row with only a v600 event later deleted
  by a v800 tombstone. The regressions failed with `1 != 0` and
  `None != Some(1000)` before per-relation version merging and derived events;
  both passed afterward.

**Moving work to the background changes the consumer contract, not just the
runtime cost.** If the API and UI neither await the result nor subscribe for
it, the first response can stay empty or stale forever. Eventual persistence
in the database does not repair that first render, and polling the database in
tests proves nothing about the API-to-reader path. Background work also needs a
generation guard for refreshes; otherwise keep the producer synchronous.
- Evidence: 2026-10-22, #293's background measurement returned no dimensions
  on the first pages response while the reader had no refetch, and an old task
  could write into refreshed rows. Restoring synchronous measurement and API
  assertions made the contract and retry test deterministic again.

**Tenant-isolation claims start with the schema's key scope, not with an
assumed per-user id.** A row can belong to a user while its id is globally
unique, making the same id impossible to collide across users. Check the
primary key before constructing a failure case, then test the actual isolation
boundary instead of an impossible collision.
- Evidence: 2026-10-22, #287's earlier review used a shared category id across
  two users as the collision example. `category.id INTEGER PRIMARY KEY` rules
  that case out; the corrected coverage verifies independent per-user settings.

**Replacing a persisted flag needs live-database and portable-backup migration
in the same change.** A new setting can work on fresh installs and still drop
existing users' state. Convert old flags in an append-only migration, keep
instance-local ids out of backup payloads, and restore through natural keys.
Tests must replay an older migration state and restore onto a target whose ids
differ, not only an empty instance with matching ids.
- Evidence: 2026-10-22, #287's follow-up found no live migration for legacy
  exclusions and raw category ids in backups. Breaking the migration returned
  `[]` instead of `[1, 2]`; breaking the backup marker returned `1` instead of
  `2`. The fixed round-trip restores the target id when a placeholder already
  occupies the source id.

**A checked marker belongs to the bytes that were checked, not to the logical
page.** A fresh download is a new artifact version and must refresh derived
metadata even when the page row was previously checked. Lazy backfill can stay
unchecked-only, but the download write path must overwrite stale values;
otherwise same-URL image replacements keep the old dimensions forever.
- Evidence: 2026-10-21, #20's review seeded a checked 99x99 value before
  re-download. The unchecked-only path kept it and the regression test failed
  with left=99/right=1; the download-specific overwrite path then restored the
  actual 1x1 dimensions.

**A status and the flags that make it visible are one public transition:
commit them together and fault-inject the later write.** Separate queries
let readers observe the status before its dependent flag, and a test that
waits only for the status becomes flaky. A transaction fixes the production
race; forcing the flag write to fail proves that no partial status commits,
without relying on timing or adding retries to the original test.
- Evidence: 2026-10-21, #281's CI failure read `finished` followed by
  `isDownloaded = false`. Trigger-injected flag failures left a finished row
  before the fix; afterwards the update path stayed `downloading` and the
  shared-artifact upsert left no row.

**An echoed value is not a new value: every upsert path must preserve its
provenance when the value is unchanged.** A derived timestamp and a
source-owned timestamp can have identical values but different scheduling
semantics. Resetting the provenance on every detail upsert lets an ordinary
echo turn a derived deadline into a source deadline, and later interval
changes stop affecting it. Preserve the flag on an exact (including NULL)
echo and reset it only when the value changes; cover both the scheduler's
write path and ordinary detail refreshes.
- Evidence: 2026-10-21, #45's review caught the ordinary-refresh path after
  the scheduler path was fixed. `upsert_echoed_details_preserve_fallback_provenance`
  failed with `(Some(111), 0)` instead of `(Some(111), 1)` before the shared
  upsert preserved the flag.

**`DefaultBodyLimit` does not reject an over-limit multipart body at the
extractor — the limit error bubbles up inside the handler's field reads,
and a blanket `bad_request` mapping silently turns the 413 into a 400.**
axum 0.8's `Multipart` calls `req.with_limited_body()`, so the route's
`DefaultBodyLimit::max` wraps the body stream; the `LengthLimitError`
only surfaces as a `multer::Error::StreamReadFailed` when the handler
drives `next_field()`/`field.bytes()`, and axum maps it to
`StatusCode::PAYLOAD_TOO_LARGE` on the `MultipartError`. A handler that
converts every multipart error with `ApiError::bad_request(...)` answers
400 to an oversized upload. Map by `e.status()` (413 keeps 413, the rest
become 400) on any upload route, and pin it with an over-limit test.
- Evidence: 2026-10-21, #250's `.aix` import (the first multipart
  surface): verified in axum-0.8.9's `extract/multipart.rs`
  (`status_code_from_multer_error`); sabotaging `multipart_err` to always
  `bad_request` turned `import_body_over_limit_is_413` red with
  left=400/right=413.

**The raw chapter API returns newest-first (source_order ASC of a
newest-first source list); never index the raw array as if chapter 1 came
first, and take selection/navigation semantics from Aidoku's source, not
from the array's head or tail.** `GET /manga/{id}/chapters` orders by
`source_order ASC`, and sources (Aidoku wasm and OPDS feeds alike) list
newest chapters first, so the first element is the latest chapter and
the last element is chapter 1. The manga detail read button used
`chapters.find(c => !c.isRead)`, which always returned the newest
unreadable-adjacent chapter: a fresh manga opened its last chapter, and
each re-entry after reading it walked one chapter down from the newest
end. The fix mirrors Aidoku's `MangaManager.getNextChapter` on the
prefs-sorted+filtered list (resume the most recent unfinished chapter,
else scan from the reading-order end, which stays the sort-key minimum
under either display direction), and the 'source' sort branch's
asc/desc semantics were themselves inverted relative to Aidoku — the
"newest on top" comment described the opposite of the code. When a
feature is declared to match Aidoku, open Aidoku's source and transcribe
the algorithm; do not infer it from local array order.
- Evidence: 2026-10-21, continue-reading fix (d9395e8): the button's
  target was wrong for every read state except "exactly one chapter
  unread" and "all read"; the inverted 'source' asc/desc branch had the
  detail page defaulting to oldest-first against its own comment.

**Reimplementing an Aidoku host import means matching the reference behavior
on the exact inputs sources produce, not just the common path — entity
coverage and charset detection both bite.** Sumidoku's `html.unescape`
decoded only `&amp;`/`&lt;`/`&gt;` while sources expect SwiftSoup's full
HTML5 table (`&quot;`, `&#39;`, `&nbsp;` came through as literal text), and
the net host's body decoding trusted the Content-Type charset ahead of
UTF-8, so a UTF-8 page served under a lying `iso-8859-1` label decoded as
windows-1252 — chapter lists showed `ç¬¬1è©±` where Aidoku showed `第1話`.
The HTML `text()`/`attr()` extraction path was already equivalent
(html5ever decodes entities at tokenize time), which hid the gap: it only
surfaces for sources calling `unescape` explicitly or for servers that lie
about the charset. When a host import reimplements an Aidoku/SwiftSoup
behavior, compare against the reference on adversarial inputs (full entity
table, lying or missing charset declarations) before merging.
- Evidence: 2026-10-21, chapter-title garble report: `ç¬¬1è©±` byte-decodes
  to `第1話`; `unescape_str` matched 3 entities; the decode-order fix was
  validated against a lying-header page, a GBK page with its meta past the
  1024-byte sniff window, and BOM-less declared UTF-16.

**`cargo test` cannot link any test binary that pulls the vendored aidoku
rlib on the windows-gnu toolchain (pre-existing, unrelated to local
changes): its `#[link(wasm_import_module)]` externs (`html.text`,
`std.current_date`, `defaults.get`, …) stay unresolved natively — only
`std.destroy` has a host stub, and it hits `aidoku-wasm` as well as
`sumidoku-server` lib tests. `cargo check --all-targets` and clippy still
type-check everything, release binaries build fine (binaries never
reference those symbols), and CI's nextest runs on Linux where the link
succeeds; on Windows, verify behavior-sensitive changes with a scratch
crate against the same dependency versions, or run the tests under WSL.**
- Evidence: 2026-10-21, chapter-title fixes: `cargo test -p aidoku-wasm
  --lib` and `-p sumidoku-server` both failed at link with undefined
  `text`/`get`/`current_date` on a clean tree (git-stash confirmed); the
  new `decode_body`/`unescape_str` logic was validated in a scratch crate
  copied verbatim, and the same sources compiled clean under `cargo
  check`/`clippy`.

**When research shows an issue diverges from upstream, take the
divergence back to the issue before implementing — the issue text can
be wrong.** An implementation merged exactly per the issue text, with
the deviations from upstream flagged in the PR as deliberate
(case-insensitive vs exact, union vs single marker, gates dropped
entirely); the issue author then corrected the issue text itself and
re-fixed the code. The divergence was known before implementation —
one comment on the issue would have let the author correct the spec
before code existed. When the issue author is an active collaborator,
"the issue says X but upstream does Y" goes on the issue and waits,
not in a PR footnote after the fact.
- Evidence: 2026-10-19/20, #183's tap-to-search: research flagged three
  divergences from AidokuRunner (exact case-sensitive match, `is_genre`
  only, declared-flag-wins); #187 merged per the issue text, the author
  corrected the issue description, and #193 reverted all three to the
  upstream semantics.

**Never edit UTF-8 source files through a legacy Windows shell — it
re-encodes them as ANSI and silently corrupts every non-ASCII byte, and
shell mojibake is not proof of damage.** PowerShell 5.1's
`Set-Content`/redirection writes with the system ANSI codepage, so a bulk
regex edit across a few Rust sources turned Chinese comments into garbage
and even joined lines (18 lines changed in a file that needed 1); the
recovery was `git checkout` of the touched files and redoing the edits
with a UTF-8-safe editor. Conversely, a non-UTF-8 console displaying a
healthy UTF-8 file prints the same kind of mojibake, so before reverting
anything on "corruption" evidence, verify bytewise (dump `git show
HEAD:file` through a byte-preserving redirect and read the dump with a
UTF-8-aware reader). Prefer the dedicated edit tool for file edits; if a
shell loop is unavoidable, inspect `git diff` immediately for
unrelated-line churn.
- Evidence: 2026-10-19, source-filter persistence work: one
  `Get-Content -Raw | Set-Content` batch edit corrupted three Rust files;
  a later mojibake scare on committed files was cleared by dumping the
  committed bytes and finding valid UTF-8 — display-only artifact.

**Dropdown menus inside a horizontally scrolling chip bar get clipped and
over-painted — portal them to body, and never leave a second copy of the
pattern unfixed.** An `overflow-x: auto` container computes `overflow-y`
to `auto` too, so an absolutely positioned menu inside it is clipped at
the bar's bounds and painted under later grid items with their own
stacking contexts. Rendering the menu through a portal with `fixed`
positioning computed from the anchor's bounding rect (clamped to the
viewport, closing on Escape and on any scroll) fixes it for good. The
corollary that cost a second bug: fixing the original instance does not
fix the copy — the global-search page had duplicated the pre-fix dropdown
and shipped the same occlusion until both pages pointed at one shared
component.
- Evidence: 2026-10-19/20, Aidoku-style filter chips: the source-browse
  chip dropdown rendered under the cover grid; after the portal fix the
  global-search `TriDropdown` (same copied code) still had the bug and
  was repaired by extracting `ChipDropdown` into `components/`.

**A leftover smoke Chrome owns the debug port, and a string-prefix URL
match hands you its tabs.** When a second headless Chrome launches with
the same `--remote-debugging-port`, the port stays with the first
instance, so `/json/list` answers with the old instance's targets; and
matching them with `url.startsWith('http://127.0.0.1:4567')` also
matches `127.0.0.1:45672` — the driver then "passes" against a previous
session's page. Before launching, kill any Chrome bound to the port
(`lsof -nP -iTCP:<port> -sTCP:LISTEN`), and match targets by parsed
`new URL(t.url).host`.
- Evidence: 2026-10-20, PR #181's library-filter smoke: the previous
  session's Chrome (pid from an older run) still held 127.0.0.1:9222, and
  the prefix match picked its `127.0.0.1:45672/browse/3` tab; the driver
  failed on a missing chip until both were fixed, then ran 30/30 green.

**Before writing a file, confirm it does not exist — truncated listings
lie.** A `find | head -20` that cuts off before the target makes an
existing file look absent; writing then silently replaces work that was
never read. Check the exact path (`test -e` / `ls <path>`) before Write,
and when a write does replace something, the diff self-review is the
backstop that catches it.
- Evidence: 2026-10-19, trawl upstream PR germondai/trawl#236 (Sumidoku
  #144): a truncated `find | head` hid an existing 411-line integration
  test file; the agent overwrote it, caught the loss only in the diff
  self-review, restored from git and appended the new tests instead.

**On a machine with an active user, drive smoke UIs by AX action, not
coordinates — and bring your own browser profile.** A synthetic coordinate
click is aborted ("user intervened") whenever the physical cursor moves
mid-action; `AXPress` on the snapshot index lands regardless. The desktop
browser tool is also unavailable from subagent runs ("requires a running
turn"), so a subagent smoke launches a throwaway Chrome with
`--user-data-dir=/tmp/...` against the local server — fully drivable,
nothing in the user's real tabs, killed whole afterwards.
- Evidence: 2026-10-19, PR #150's partial-stream smoke: two coordinate
  clicks on the ⋯ menu were swallowed by real-cursor movement while the
  AX index press opened it first try; the smoke ran in an isolated-profile
  Chrome on 127.0.0.1:3100 and caught the 2-chapter placeholder state
  mid-stream.

**Lazy `<img>` loads never fire in the embedded smoke browser until a
scroll nudge — bisect the environment before suspecting the component.**
The Kimi Code desktop browser's lazy-load intersection observer does not
trigger on its own: `loading="lazy"` images sit silent (no
`onLoad`/`onError`) while eager ones load fine, so a page full of lazy
covers looks broken even when the app is right. Bisect with a static
probe page (plain / lazy / referrerPolicy / container-type), nudge a
scroll to flush lazy loads, and when a failure does survive that,
instrument the component (`document.title` from `onError`) instead of
theorizing. A sibling rule from the same smoke: appending query params
must pick `?`/`&` from whether the base already has a query —
`withToken`'s conditional means the base is bare exactly when auth is
off, so a `&v=` append 404s only in no-auth setups and passes every type
check.
- Evidence: 2026-10-19, issue #135's picker smoke: bisect probes showed
  only the lazy imgs silent; after a scroll the title probe printed
  `COVER ERR /api/v1/manga/1/cover&v=…` — `coverUrl` built an invalid
  URL whenever no token made `withToken` return the bare path, while
  logged-in setups were accidentally correct. The same smoke caught the
  Cover component's `failed` latch (fixed in a0c9722).

**A "black page" in a reader smoke can be occlusion by fixed chrome, not
a missing render — rule that out before suspecting the pipeline.** In
paged mode the first text line starts 32px from the top, directly under
the ~45px translucent (92% + backdrop-blur) fixed toolbar, so a one-line
text or description page looks entirely black while its DOM, layout and
computed styles are all correct. Before treating "nothing visible" as a
render bug, hide the overlay (mid-zone tap) or swap in long content, and
compare against `main` the same way; a DOM text snapshot plus a static
same-CSS probe page bisects CSS-vs-app-state faster than reading styles.
- Evidence: 2026-10-19, issue #134's reader smoke: one-line fixture pages
  looked black in paged mode on the branch AND with main's ReaderPage
  (swapped in via vite HMR); hiding the toolbar revealed the text and a
  200-line probe rendered fully — occlusion, not a regression. Headless
  Chrome showed computed styles all-visible while painting black, which
  only the long-text swap explained.


**`window.open` must fire synchronously inside the click handler; after an
`await` it is popup-blocked.** Browsers grant `window.open` only during
transient user activation — Safari denies it outright once the gesture's
synchronous run ends, so `onClick={() => void fetch().then(d =>
window.open(d.url))}` silently loses the tab in exactly the flow that
fetches a URL before opening it. Open the tab in the handler
(`const tab = window.open('', '_blank')`) and navigate it when the fetch
resolves (`tab.location.href = url`), with a plain `window.open(url)`
fallback when the synchronous open itself was blocked. Only an exercised
browser catches this: type checking passes, and the failure mode is
environment-dependent (one embedded browser mapped the blocked open to a
same-tab navigation, which looked almost correct).
- Evidence: 2026-10-19, PR #132's OAuth login smoke: the 登录 button's
  async `window.open` navigated the SPA tab itself to the authorization
  URL instead of opening a new tab; the sync-open-then-navigate pattern
  is the fix, and the same smoke verified it end-to-end.

**A CDP connection is bound to the runtime that first polled it; drive the
connect on the host runtime.** tokio I/O handles register with the reactor
active at creation/poll time, so a `Browser::connect` driven inside a
client-owned `current_thread` runtime cannot be driven from anywhere
else — when the handler and screencast pump were moved to the server
runtime (needed because a login session is idle between calls, and a
current_thread runtime is only polled during `block_on`), frames arrived
exactly once inside a `block_on` window and every later command hung with
no error. When a connection must outlive `block_on` windows, spawn the
connect itself on the host runtime. Two neighbours of the same bug: a
client that owns a `Runtime` panics in tokio's shutdown assertion if
dropped in async context, so every exit path must release it inside
`spawn_blocking`; and headless Chromium only emits screencast frames on
damage, so starting a screencast does not guarantee an initial frame —
nudge one screenshot.
- Evidence: 2026-10-19, issue #115's real-browser smoke: the pump logged
  one frame (produced by a command inside a `block_on` window), then
  `screencastFrameAck` and every later command hung; moving the connect
  onto the app runtime delivered frames end-to-end. The runtime-drop panic
  surfaced in the same probe (tokio shutdown.rs:51).

**`tokio::time::pause` breaks sqlx pool acquisition — age test data
directly instead of freezing the clock.** With `start_paused`,
`SqlitePool::connect` fails with `Db(PoolTimedOut)` before the first
query, so a paused-clock test cannot even build its database. When a
test needs an aged in-memory timestamp, set it through the struct
(same-module tests can reach private fields) and keep loop-level tests
on a short real tick.
- Evidence: 2026-10-19, PR #128's idle-evict tests: all five
  `start_paused` state tests died at `db::create_pool` with
  `Db(PoolTimedOut)`; rewinding `SourceEntry.last_used` via a
  `make_idle` helper made them deterministic with no clock control.

**Expected values come from running the reference engine, not from
reasoning about it.** When the contract is "match engine X" (for
html_dom: jsoup/SwiftSoup), an expected value produced from docs or
memory can be wrong in either direction — here an issue's carefully
researched expectation still didn't survive contact with the real
engines. Before asserting against the Aidoku contract, run the actual
jsoup/SwiftSoup on the fragment and pin what they print; when the two
engines disagree, Aidoku's engine (SwiftSoup) wins and the divergence
gets a pin test naming the choice.
- Evidence: 2026-10-18, issue #83's B2 quoted `"xy"` for
  `x<script>…</script>y`; jsoup 1.15.3 and SwiftSoup 2.13.7 both produce
  `"x y"` (the script element is a block separator; its content is what
  is dropped), and `"xy"` is that fragment's `ownText()`. PR #95 asserts
  the measured value.

**A workaround names its cause and gets retested when the toolchain moves.**
`strip` was disabled for every release build with no reason on record. The
real cause was rust-lang/rust#157750 (mis-aligned LINKEDIT crashing macOS
binaries, rust 1.95–1.97), fixed upstream in 1.98. The workaround outlived
the bug by two toolchain releases, and only a session asking why the
binaries were unstripped found it. A workaround without its issue number is
invisible to the person who could remove it.
- Evidence: PR #2 restored `strip = true` after the toolchain moved to
  1.99.1; the release binary runs and proc-macro dlopen works.

**A runner label is a dependency; track its retirement.**
The first v0.1.0 release run queued its Intel macOS leg on `macos-13` for
over 30 minutes until GitHub cancelled it — the image was already retired —
taking the docker and release jobs with it. The fix (cross-compile
x86_64-apple-darwin on macos-latest) landed in the same window, and the
next push's run carried the release. When GitHub announces a retirement on
actions/runner-images, grep the workflows for the label that day.
- Evidence: run 39078788016 cancelled on the queued macos-13 leg; PR #2's
  comment in release.yml now names macos-13 as deprecated.

**A rustup directory override silently pins the toolchain.**
`rustup update` reported stable current, but a directory override kept this
checkout on 1.97.1 — the release profile change was being verified against
a compiler two releases old. `rustc -vV` in the project directory is the
only reading that counts; `rustup default` says nothing when an override
exists.
- Evidence: 2026-10-18 session, `rustup show` listed the override; removing
  it moved the build to 1.99.1.

**A cancelled release run leaves no partial state — check before redoing
anything by hand.**
The version job skips only when the release already exists, so a later
green run picks the release up on its own. `git ls-remote --tags` and
`gh release list` give the real state; a cancelled run has created neither
tag nor release.
- Evidence: run 39078788016 cancelled with zero tags and zero releases
  created; run 39080251858 then ran the full pipeline for the same version.

**Write every GitHub body to a file; never inline it.**
Backticks inside a double-quoted `--body`/`--comment` string are command
substitution to the shell: the text between them ran as a command and the
posted comment had holes where `` `IN (...)` `` used to be. Same class as
the long-standing body-file rule for merge requests, and it bites on plain
issue comments too.
- Evidence: 2026-10-18, the claim comment on issue #33 went out mangled;
  fixed via comment PATCH with `--body-file`.

**A 200 on a config write proves nothing; read the parsed value back.**
A settings PUT stored the whole `{"values": …}` envelope as the values
map, so the consumer's top-level key never existed and the knob silently
stayed at its default — every "progressive" screenshot then showed the
final state. The read-back (`values.values.partial_delay`) was the only
place the bug was visible. Write, then parse what the consumer will parse.
- Evidence: 2026-10-18, the #50 stream measured 0ms until the flat re-PUT;
  after it the same request took the expected 16s.

**Write contract docs from the pipeline file, not from memory of the last
run.** *(recurrence of the standing "copy facts from the authoritative
source" rule — noted here so the daily review can count it.)*
The release docs said the floating image tag was `X.Y` because that is how
the previous verification was summarized; the workflow has always
published `<major>.x`. Three documents and the patrol cron's check
inherited the wrong tag, and it survived a whole release cycle.
- Evidence: PR #51 (2026-10-18) corrected all three after the v0.2.0
  manifest query showed `0.x`, not `0.2`.

**A smoke server started from the wrong directory serves stale assets.**
`webui_dir` resolves `./webui/build` against the process's cwd; starting a
PR worktree's binary from the main checkout's directory serves the main
checkout's old UI, and the page looks plausibly "done". Before trusting a
smoke page, curl the served asset hash and compare it with the build you
mean to test.
- Evidence: 2026-10-18, the #38 smoke served `index-BWzzabJ3.js` while the
  worktree build was `index-BnNwpN81.js`; restarting with the worktree cwd
  served the right one.

**Count sqlx statements from the event's `summary` field, and filter
PRAGMA.** sqlx emits one `sqlx::query` event per statement with the
summary in the `summary` field (not `message`), and connection setup emits
PRAGMA events that fall into the measurement window on slow machines. A
counter reading `message` and keeping PRAGMA was green locally and flaky
red in CI.
- Evidence: PR #39's first CI run red while local was green; the fixed
  counter ran 60/60 locally and green in CI (2026-10-18).

**The build matrix is CI's job; never rehearse it locally.**
A dispatch prompt asked the subagent to prove the four release targets
locally, so it burned ~50 minutes on a `cross` + docker compile that the
CI legs already cover — on a machine with a history of memory-pressure
OOM kills. Before writing a verification requirement into a prompt, ask
whose job it is: anything the build/docker/release legs already answer
belongs to CI; local work is tests plus the host build. And when a
dependency choice carries build risk, prefer the zero-risk option (pure
Rust) so cross uncertainty never materializes at all.
- Evidence: 2026-10-18, the #21 dispatch's local cross build was killed
  on the maintainer's ask; the instruction was corrected to CI-owned
  verification and pure-Rust-first selection.

**Decide an issue only after reading the whole thread, not just the
body.** `gh issue view --json body` returns no comments, and a decision
made from the body alone can contradict what the maintainer already said
in the thread. Here a references comment (two headless-browser options)
sat unread for five hours while the issue was decided and merged the
other way; a collaborator had to reopen the issue to get it re-examined.
Read `gh issue view --comments` before deciding or closing anything, and
treat a reopen as new input, not noise.
- Evidence: 2026-10-18, issue #26 was decided "sandbox + explicitly
  unsupported" and merged while everpcpc's chromiumoxide/moli references
  sat unread in the thread; dyphire reopened it the same day.

**A target dir shared between worktrees can run test binaries from a deleted
one.** `env!("CARGO_MANIFEST_DIR")` is compiled in, so a test binary reused from
another worktree reads its fixtures through that worktree's path, and removing
the worktree fails those tests with "No such file". A surprise failure like that
means rebuild before investigating code, and a command that opens a PR must not
run after the tests regardless of their result.
- Evidence: 2026-10-31, after `sumidoku-task` was removed, 30 `aidoku-wasm` tests
  failed reading `main.wasm` under that path while `cargo nextest -p aidoku-wasm`
  passed. Touching the sources and rebuilding passed all 1175. The same chained
  command had already opened #557 and #558 before the failure was read.

**A rewritten branch gets its test count re-checked, not just its CI.**
A collaborator consolidated their branch into one commit before merge;
the rewrite kept the code fixes but silently dropped two tests added
during review. CI went green because the suite got smaller, and
`--match-head-commit` matched the new head while the content had
changed. After any force-push that rewrites history, diff the test list
(`cargo nextest list` or the suite count) against the reviewed state
before merging — the commit-sha pin proves where the head points, never
what it contains.
- Evidence: 2026-10-18, PR #61's rewrite into `24971ab5` dropped the two
  jar sink tests from the review fix; re-added in PR #64.

**A probe on the app's own port answers the dev server, not your
container.** The main checkout's dev server listens on :3000, so a test
sidecar published with `docker run -p 127.0.0.1:3000:3000` looks healthy
(docker prints a container id) while every probe to 127.0.0.1:3000 lands
on the dev server. Verify a probe against what the sidecar should
actually say — a CDP websocket upgrade answers 101, not the webui's
HTML — and pick a host port that is really free before blaming the
client library.
- Evidence: 2026-10-18, PR #62's e2e setup: browserless on :3000
  answered every handshake with the Sumidoku webui ("HTTP error: 200
  OK" from tungstenite); republishing on 127.0.0.1:3300 made the CDP
  handshake succeed on the first try.

**`&Request` held across `.await` fails the `FromFn: Service` bound without
naming `Send`.** axum's `Body` wraps `UnsyncBoxBody` — it is `Send` but
not `Sync` — so a `&Request` captured by an `async` middleware's future
makes that future non-`Send`, and rustc reports the whole
`FromFn<…>: Service<_>` bound as unsatisfied with no pointer to the real
cause. Extract owned data from the request (headers, tokens, query)
*before* the first `.await`; borrows of `HeaderMap` are fine because it is
`Sync`. When a middleware that "looks just like the working one" fails
this bound, strip the body to `next.run(req).await` and re-add pieces —
that bisect lands on the non-`Send` capture in minutes.
- Evidence: 2026-10-18, the auth middleware kept `&req` alive across
  `bearer_granted(...).await`; two identical-looking signatures (working
  `basic_auth` vs failing `require_auth`) differed only in that borrow,
  and the fix was passing an owned `Option<String>` token instead.

**A new field on a public struct breaks every out-of-crate struct literal;
list them before pushing.**
`SourceConfig.accept_language` compiled inside the crate and broke all
seven `crates/wasm/tests/*.rs` integration tests that build
`SourceConfig { … }` by hand. A parse-only check scoped to the files you
edited cannot see that, and no local compile was possible
(wasmer-compiler-cranelift is a `compile_error!` on Windows), so the red
landed in CI instead of the session. Before pushing a struct change, grep
the whole workspace — `crates/*/tests/` included — for `Name {` literals
and update every one.
- Evidence: 2026-10-18, branch `net`, the "send the source language's
  Accept-Language" commit: CI's `cargo test --workspace` reported `E0063:
  missing field accept_language` in rekey_host, js_host, webview_host,
  canvas_host, html_mutation, partial_result and smoke; the follow-up
  commit adds the field to each.

**Never run `cargo fmt` in this repo; the tree is hand-formatted with tabs.**
There is no `rustfmt.toml`, so default rustfmt expands every tab to spaces
and rewrites the whole workspace — 108 files, `vendor/aidoku` included,
which `AGENTS.md` says must not be restyled. A single `cargo fmt --all`
produced a 31k-insertion/28k-deletion diff over tracked files; only
`git reset --hard` undid it. Match the surrounding indentation by hand;
CI checks clippy and tests, not formatting.
- Evidence: 2026-10-18 session, `cargo fmt --all` reformatted 108 files
  (including `vendor/aidoku`) before the fix was re-applied on the reset
  tree.

**The pre-merge re-check is its own step; the merge runs only after the
result is read.** A fresh-look that shares a shell command with the merge
(`check && merge`) is a log line, not a gate — the merge fired seven
minutes after a collaborator's explicit hold, un-read. Run the check,
look at the output, then decide; never chain the two.
- Evidence: 2026-10-18, PR #103 (release 0.5.0) merged at 15:50:13 with
  dyphire's "wait until the work is finished" (15:43:15) sitting in the
  thread; the release run was cancelled 16s in — no tag, no release —
  and 0.5.0 is held for his fixes.

**A Cloudflare clearance is bound to the client that solved it; a bypass
that replays it from another client silently re-challenges.**
`cf_clearance` is tied to the solving browser's user agent (and IP), so a
solver API's response must be replayed with that same user agent — the
relay and Suwayomi both do. Sumidoku routed a challenged request through
trawl once and then sent the cookie back over its own reqwest client with a
different (Chrome) user agent against trawl's Camoufox Firefox, so every
later request re-challenged. The fix keeps a challenged host on trawl, which
holds the clearance and user agent together. Check how a solver's output is
consumed before trusting a "transparent" handoff.
- Evidence: 2026-10-19, bakamh's managed challenge worked through
  aidoku-cf-relay and Suwayomi but not Sumidoku; `routed.rs:trawl_escalation`
  now marks the host and `route_for` keeps it on trawl.
- Superseded: 2026-10-23, the proxy-sticky fix traded the UA mismatch for two
  new failures — trawl's browser tiers answer HTML with the serialized DOM
  (charset-less fragments arrive as windows-1252 mojibake, see the zh.18mh
  entry below), and a browser runs per request. The pairing rule itself was
  right; the conclusion "so trawl must hold the pair" was not. Sumidoku now
  holds the pair itself: `solve_clearance` takes the solver's userAgent from
  the scrape answer together with cf_clearance and replays both over direct
  connections (relay.py's shape), with the proxy kept as the solve-failure
  fallback.

**A change event's `currentTarget` is dead by the time a deferred state
updater runs — read the value eagerly.** React nulls `currentTarget` when
the dispatch ends, so `setState((cur) => … e.currentTarget.value …)`
crashes with "Cannot read properties of null (reading 'value')" whenever
the updater is not eagerly evaluated during dispatch (batching defers
it). Grab `const v = e.currentTarget.value` first and close over `v`;
sites that survive on React's eager-state optimization are still
landmines. Type checking cannot see this — only an exercised UI catches
it, so UI changes get a real-browser smoke, not just `tsc`.
- Evidence: 2026-10-19, PR #112's localStorage input crashed the source
  settings modal on its first keystroke in real-browser smoke (fixed in
  ec3a91b); the same latent pattern in `SettingsPage.tsx` and
  `MangaDetailPage.tsx` filed as #113.

**Local UI smoke runs the dev loop, not the embedded build.** The vite
dev server proxies `/api` and `/opds` to a debug backend (README
documents it), giving hot reload and readable stacks; the embedded
production build costs a rebuild per edit, fights browser caches, and
hides stack traces behind minification — and its serving path is
already smoked by CI's docker leg on every PR. Reach for the release
binary only when the change touches the embed/serving layer itself.
- Evidence: 2026-10-19, PR #112's acceptance burned cycles on a stale
  embed (the disk branch wins over embed when `./webui/build` exists
  under the server's cwd), on cache busting, and on hand-decoding a
  minified `currentTarget` stack that dev-server source maps would have
  named directly; README.md:101 had the dev loop documented all along.

**chrono's `NaiveDateTime::parse_from_str` silently drops a parsed zone
offset — route offset-bearing formats through `DateTime`.** A format
containing `%z` parses fine into a `NaiveDateTime`; the offset is
discarded and the timestamp comes out wrong by however much the string's
zone differed from the one you attach afterwards. Any layer translating
format strings with zone tokens must branch those formats to
`DateTime::parse_from_str`. Two sibling traps from the same probe: `%f`
parses a nanosecond *count* while `%.f` parses a fraction of a second,
and only `%#z` accepts `Z`, `+09`, `+0900` and `+09:00` alike (`%z` and
`%:z` reject `Z` and the hours-only form).
- Evidence: 2026-10-19, issue #110's parse_date work; the chrono 0.4.45
  probe printed `Ok(2024-01-15T12:00:00)` for input `…+0900` under
  `%…%z` (the correct reading needs the −9h shift), and `500` under `%f`
  became 500ns rather than half a second; PR #124 routes zone-token
  formats through `DateTime::parse_from_str` and maps `S` to `%.f`.

**Re-check a same-repo PR is still open before pushing a fix to its head
branch.** A collaborator can merge the PR — and GitHub delete the head
branch — while the review is still running; `git push` then recreates
the deleted branch disconnected from the PR, and the fix has to be
rescued onto a fresh branch anyway. One `gh pr view <N> --json state`
before pushing costs a call and saves the detour.
- Evidence: 2026-10-19, PR #165: dyphire merged it mid-review and the
  head branch `webui` was deleted before the fix push, which recreated
  it as "[new branch]"; the fix was cherry-picked onto
  `fix/browse-updates-header` (PR #166) and the stray branch deleted.
- Seen again: 2026-10-19, PR #170 — the rule was applied before the
  fix push (state read OPEN), yet the author merged one minute before
  the merge command; no harm because the fix was already on the branch.

**Piping cargo output hides its exit code — check `${PIPESTATUS[0]}`
after the pipe.** `cargo clippy ... | tail -5` prints the errors and
still exits 0, because the pipeline's status is `tail`'s. A gate run
this way can report green while clippy is failing on screen. Read the
status of the left side, or drop the pipe.
- Evidence: 2026-10-19, #164's implementation session: a clippy gate
  piped to `tail` showed error output with `EXIT:0`; caught when the
  same gate was re-run unpiped before pushing.

**A compiler-cache wrapper does its own work in the project's name —
suspect the wrapper when build memory or disk goes wrong.** The ~2 GB
dsymutil processes behind a build's memory peak had the cache wrapper
(kache) as their parent, not cargo, and the wrapper ran them even when
the wrapped rustc carried `-C split-debuginfo=off` (kache never parses
that flag — kunobi-ninja/kache#1625). The same hiding covers the store
on disk: 177 GB of cached dSYM bundles filled the disk twice while
build targets got the blame. Put `RUSTC_WRAPPER` (kache/sccache) on the
suspect list for build-resource anomalies, put the cache store in every
disk sweep, and use the one-command bisect (`KACHE_DISABLED=1` or
unsetting the wrapper) before theorizing about the project.
- Evidence: 2026-10-19, pid pairings tied every dsymutil to the kache
  wrapper with `split-debuginfo=off` in the rustc line; 44 `.dSYM`
  dirs appeared under `off` vs 0 with `KACHE_DISABLED=1`; the store
  measured 177 GB; the affected builds moved to sccache (same full
  build: 636 s → 100 s, zero dsymutil).

**Install software through the machine's native package manager first;
the skill's generic static-binary fallback is a fallback, not the
default.** Check the distro and its repos (pacman/brew/apt) before
reaching for a release tarball — a repo-managed install gets updates
and clean removal for free.
- Evidence: 2026-10-19, a sccache install went in as a manually
  copied static binary pulled from upstream releases until the
  maintainer asked whether the native package manager carried it — it
  did; reinstalled through the package manager and removed the manual
  copy.

**`--match-head-commit` takes the sha from a live `gh pr view`, never
from memory.** A remembered sha fails loudly when it is not a real
object (GraphQL "Could not coerce … to GitObjectID"), and one that
happened to collide with a real object would pin the wrong head. The
standing rule lives in the patrol prompt; anchored here after a
same-day slip.
- Evidence: 2026-10-19, the first merge attempt on PR #171 was rejected
  for a from-memory sha; the real head (`288121b4dcb…`) fetched via
  `gh pr view` differed and merged.
- Seen again: 2026-10-19, PR #188 — passed the short sha from the local
  `git commit` output instead of the full sha in the `gh pr view` result
  fetched seconds earlier; same GraphQL rejection, retried with the
  fetched full sha.

**Contract compatibility claims get verified against the upstream
implementation, never against a second-hand quote.** A behavior copied
from one doc line can invert the real contract, and a fixture written
from the same reading then "confirms" the wrong behavior with a green
test — the strongest kind of false reassurance, since the pinned test
punishes the later correct fix. When emulating a host's behavior, read
the upstream host source; treat any fixture born from a quote as
evidence of nothing.
- Evidence: 2026-10-20, zh.jmcomic chapter images failed with
  `invalid image rid -1`: the processor input had been raw bytes since
  #119, implemented from a one-line doc quote, while AidokuRunner's
  `store(value:)` decodes when possible (pixels for canvas
  descrambling) and only falls back to raw bytes when undecodable; the
  rawimg fixture had pinned the misreading. Fixed in #223 after
  reading the upstream Swift host; two sabotage cycles confirmed the
  realigned tests catch each bug.

**A green pipeline that never executes the artifact proves nothing about
the artifact.** Every gate exercises the source tree — build, clippy,
tests — while the shipped binary can crash deterministically on a path
no test drives; only running the artifact on that path catches it. And
when a deployment reports 502s, read the process state before the app
logic: restart count, `journalctl` `traps:` lines and coredumps say
"crash-looping" faster than any handler theory.
- Evidence: 2026-10-20, linux x86_64 binaries ≤0.17.1 SIGSEGV'd on
  every async HTTPS fetch (`movaps` #GP in the TLS path) while CI
  stayed green for two releases; the 502 a user saw was nginx answering
  during container restart gaps, with four identical-offset cores in
  the journal. Follow-ups tracked in #234.

**A migration file is a shipped artifact, not source text — editing one
without an explicit compatibility alias breaks existing deployments at boot.**
sqlx embeds each migration's SHA-384 at compile time and validates it against
`_sqlx_migrations` at startup, so a comment translation has the same blast
radius as a schema change (a `VersionMismatch` panic). Restyling or "tidying"
an applied migration is a breaking change; schema work lands as a new numbered
file. Canonical files use English comments and LF. Compatibility requires a
closed list of exact historical checksums: deriving a CRLF alias from the
current file would silently extend acceptance with every later edit.
- Evidence: 2026-10-21, the comment-translation sweep (#236) touched 10
  applied migrations and 0.19.0 refused to boot on upgraded databases
  (`Migrate(VersionMismatch(1))`); the restore was verified by matching
  the restored file's SHA-384 against a pre-sweep database's recorded
  checksum.
- Seen again: 2026-10-25, #418 restored the reviewed English comments across
  all 24 migrations and registered the historical Chinese and CRLF SHA-384
  values explicitly. The English/LF guards and startup regressions live in
  `db.rs:shipped_migrations_use_ascii_comments_and_lf` and the migration tests.

**quick-xml's serde matches elements by local name — the namespace prefix is
stripped, so `dc:title` must be renamed to the bare `title`, and only
attributes take the `@` prefix.** A `rename = "dc:title"` never matches
anything, silently yielding `None`/empty vecs with no error. When parsing
namespaced XML (OPF, RSS, Atom), rename to the local name and verify with a
fixture that actually carries the prefix.
- Evidence: 2026-10-21, #272's OPF metadata parsing: `rename = "dc:title"`
  would never hit; quick-xml 0.42's `de/key.rs` matches on the local name.
  The same wrong mental model sits in `comic_info.rs`'s "matches literally"
  comment (masked by its merge logic).

**When an issue cites a reference implementation, the reference's code is
the spec — the issue text is only its summary.** "照 X 配" means reading
X's actual files before designing, not just the paragraphs that mention
X; edge semantics (field mappings, profile detection, fallback rules)
live in the reference's source and almost never survive into the issue
text. The recon checklist for such an issue names the exact files in the
reference and what each one pins down.
- Evidence: 2026-10-21, three local-source PRs built from issue scopes
  (#269 multi-dir, #272 EPUB, #274 metadata) were all reopened the same
  day with "refer to kmrs for re-improvement" — the kmrs clone sat in
  `~/src` unread while the implementations guessed at field mappings and
  profile detection that kmrs already pins down.

**The web UI test suite can fail with a transient `Error: UNKNOWN: unknown
error, read` (errno -4094) inside vite's SSR module runner on Windows —
green on re-run, so re-run before debugging code.** The full `npm test`
spawns one vite dev server per SSR test file in parallel; under that load a
locale read in `src/i18n/index.ts` intermittently returns errno -4094 with no
relation to the files' contents. The same tree passes when the affected
files run alone and on a second full run. Treat a -4094 read failure with an
otherwise-green suite as infrastructure flake, not a regression.
- Evidence: 2026-11-07, on the in-flow transition page change the full suite
  failed twice in `source-card-mobile.test.ts` and another SSR test with
  errno -4094 reading i18n locale modules; the three files passed alone
  (15/15) and the unchanged full suite then passed 340/340.
