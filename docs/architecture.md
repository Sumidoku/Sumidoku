# Architecture

One page for the whole system, verified against the linked source. Update
the owning section in the same PR when a change alters a contract described
here. Link to symbols rather than copying details that drift.

## Server (`crates/server`)

axum 0.8, SQLite via sqlx. Entry `main.rs`; app wiring `lib.rs:build_app`.
`main` owns graceful shutdown (`Ctrl+C` or the shutdown watch) and startup
error context.

Desktop (Windows) contract. Non-Windows defaults and logging stay unchanged;
the one cross-platform change is the new `--config-dir` flag, with unknown
arguments now failing startup instead of being ignored:
release builds link `windows_subsystem = "windows"` (no console window; debug
builds keep the console), so a terminal launch re-attaches the parent console
until serving starts (`tray::attach_parent_console` / `tray::detach_console`)
and a fatal startup error without a console surfaces as a `MessageBoxW`
pointing at the logs folder (`tray::show_startup_error`). Desktop defaults
live in `desktop.rs`: Windows binds `127.0.0.1:3000` and roots data at
`%LOCALAPPDATA%\Sumidoku` (falling back to the USERPROFILE-derived path), and
`--config-dir <DIR>` — the only CLI argument, winning over
`SUMIDOKU_CONFIG_DIR` — is what the tray's autostart entry pins. Logging
(`logging.rs`) tees to a daily rolling file under `<config_dir>/logs` (7 kept)
plus stdout on Windows, and stays stdout-only elsewhere. The tray (`tray.rs`,
Windows-only) starts only in interactive sessions — the `OpenInputDesktop`
probe fails for services and scheduled tasks, which run headless — and runs
its Win32 message loop on a dedicated thread; left click / Open opens the
browser at the loopback-mapped listen address, the menu offers the config
dir, the logs dir, Start with Windows (the
`HKCU\...\CurrentVersion\Run\Sumidoku` value, checked state read back from
the registry) and Exit. Exit sends the shutdown watch `main` serves with;
when serving returns, the tray thread is stopped. A first start (no database
file yet) with a tray present opens the browser automatically.
Migrations in `crates/server/migrations`. Applied migrations are immutable:
sqlx embeds each file's SHA-384 at compile time and validates it against
`_sqlx_migrations` at startup, so a schema change is always a new numbered
file — never an edit, comments included (`db.rs:shipped_migrations_are_immutable`
pins the canonical set). Canonical files use English comments and LF, enforced
by `.gitattributes` and `db.rs:shipped_migrations_use_ascii_comments_and_lf`.
A closed per-version list records the exact historical Chinese and CRLF
checksums (`db.rs:LEGACY_MIGRATION_CHECKSUMS`). After a checksum mismatch,
`create_pool` validates every applied row before normalizing registered aliases
in one transaction and rerunning the migrator (`db.rs:normalize_migration_checksums`).
Unknown versions or checksums still abort startup without partial updates;
no alias is derived from migration text.

- REST API under `/api/v1` (`api/mod.rs`, `api/library.rs`, `api/reader.rs`,
  `api/page.rs`, `api/download.rs`, `api/update.rs`, `api/repo.rs`,
  `api/backup.rs`).
  One gzip `CompressionLayer` wraps the router and the web UI fallback inside
  the trace layer, with a predicate that compresses only a `Content-Type`
  allowlist (JSON, HTML, CSS, JavaScript, SVG, web manifest) at 1024 bytes or
  more; an allowlist keeps chapter files, backups, raster images and the NDJSON/SSE streams
  uncompressed so they keep `Content-Length` and stream line by line instead of
  being held back.
  `GET /api/v1/sources/{id}/home` (`api/mod.rs:get_home`) returns the Aidoku
  `HomeLayout` as-is — an ordered `components` array; the array index is the
  stable key a `send_partial_result` stream patches against. A source
  without `get_home` answers 501 `unsupported`, same as dynamic filters and
  listings.
  `POST /api/v1/sources/{id}/deep-link` (`api/mod.rs:deep_link`) hands a URL
  to the source's `handle_deep_link`. `Manga`/`Chapter` results are resolved
  to internal ids before answering — the manga is found or registered through
  the same find-or-register path a browse-page click takes
  (`find_or_register_manga`), and the chapter id is looked up by key (null
  when the source's chapter list lacks it, the web UI then lands on the manga
  page) — so the web UI navigates to `/manga/:id` or `/reader/:chapterId`
  with no second lookup; `Listing` passes through and the source browse page
  switches to that listing, and an unmatched URL answers `{"result": null}`.
  A source without the export answers 501 `unsupported`, same as `get_home`.
  `GET /api/v1/sources/{id}/listings` merges the source's declared listings —
  static `source.json` entries first, then the dynamic `get_listings` export —
  into one shape (`api::listings`). Static entries parse with AidokuRunner's
  `SourceInfo` decoding semantics: a bare string means `id = name = string`, a
  missing `name` falls back to the id, and `kind` is `List` only for the
  numeric value 1 (AidokuRunner decodes `ListingKind` as UInt8, anything else
  lands on `Default`). Every listing answers `{id, name, kind}` with `kind`
  normalized to the lowercase string `default` | `list` (static kinds are
  numeric, dynamic exports serialize the enum name — the server is the single
  shape authority, so both land on one string). The web UI renders a listing
  whose kind is `list` as a row layout (small cover, title, subtitle, tags)
  and keeps the cover grid otherwise (`webui/src/pages/SourceBrowsePage.tsx`).
  Listings embedded in deep-link results and home components pass through as
  the source returned them; the web UI consumes those for navigation only.
  `GET /api/v1/sources/{id}/listings/{listing_id}` (`api/mod.rs:get_manga_list`)
  resolves the real `Listing` before calling `get_manga_list`: the id is looked
  up in the source's declared listings, merged in the same order and with the
  same static decode semantics as the listings endpoint above. An unknown id
  passes through with an empty name and `Default` kind — Aidoku only ever
  sends a listing the source itself returned, so there is no upstream
  lookup-failure behavior to mirror, and the source decides how to answer. A
  failed dynamic-listings fetch degrades to the static list rather than
  failing the request.
- API documentation (`api/docs.rs`, `assets/api-docs/`): `/api/openapi.json`
  publishes the hand-maintained OpenAPI 3.0.3 document that is the single REST
  contract for every `/api/v1` route; external OPDS feeds are excluded. `cd webui && npm run
  generate:api` uses only Node built-ins to regenerate the committed
  `webui/src/api/types.ts` from the schema graph reachable through ordinary
  JSON parameters, requests and responses. `npm run build` regenerates first,
  and CI repeats generation followed by `git diff --exit-code` on the generated
  file to reject stale output. The test-only validator in
  `crates/server/tests/common/contract.rs` checks real JSON responses in the
  shared request helpers against path/method/status/content schemas, including
  references, required properties, maps, arrays, enums, nullable fields,
  oneOf/allOf and x-tuple. SSE streams and NDJSON events stay outside
  generation and response validation; their manually maintained TypeScript
  protocols live in `webui/src/api/protocol.ts`. Binary content and external
  OPDS feeds are excluded from generation and response validation as well.
  `/api/docs` and `/api/docs/` serve Swagger UI 5.34.0 with its JavaScript,
  CSS, Apache-2.0 license and bundled dependency notices embedded in the
  binary. `validatorUrl: null` disables external spec validation, so the page
  needs no external assets. The route drift test reads `api/mod.rs` and
  compares the complete path/method set with the JSON; update the document in
  the same PR as route or payload changes. Both Docker smoke tests require the
  spec and docs page.
- Unified event stream (`events.rs`, `api/events.rs`): `GET /api/v1/events`
  is a same-origin SSE endpoint for downloads and library updates. The event
  hub subscribes to the existing download/update broadcasts and keeps the
  latest 1024 events in process memory, in id order. A new connection replays
  retained events after `Last-Event-ID`, sends a current download/update
  snapshot, then sends live events with duplicate ids suppressed. Ring
  overflow or a process restart simply makes the snapshot authoritative. A
  cursor beyond the current maximum id is reset to that snapshot. Snapshot
  query failures close the stream instead of presenting an empty download
  list as current. The event names are `snapshot`, `download`, `running`,
  `update`, `updateSummary` and `updateComplete`. `updateSummary` carries the
  start and per-item counts, while `updateComplete` carries the final stopped
  state, so the updates page does not poll. Update jobs and summaries reach
  the hub through one ordered channel. A lagged client connection ends so
  native `EventSource` reconnects; a lagged forwarding subscription instead
  asks each connection for a fresh snapshot. Heartbeat comments are sent every
  15 seconds. The browser keeps one SSE connection open across route changes:
  `AppLayout` and the full-screen reader each hold a lease while the auth state
  allows, and releasing the last lease closes the stream after a one-second
  grace period so moving between them does not reconnect. Logout (a lease that
  disallows events) and unauthorized responses still close it at once. The
  manga detail page also seeds active downloads with `GET /downloads?mangaId=`
  and merges pending events into that response; only a live snapshot replaces
  the seed. Browser API requests use the
  login cookie, CLI clients may use bearer authentication, and URL access
  tokens are not accepted. The former download and update WebSocket endpoints
  are removed.
- Tracker integration (`tracker/`, `api/tracker.rs`, migration
  `0027_tracker.sql`): per-user account links to AniList, MyAnimeList, Bangumi
  and MangaBaka (#35). REST under `/api/v1/trackers`: binding CRUD
  (`links`), a recent-entries `ledger`, remote `search`/`state`/`update`
  proxies, and the OAuth handshake (`oauth/{provider}/start|status|logout|
  callback`). `POST /links/{id}/{provider}/sync` pulls a binding's
   remote progress onto the local reading history (Aidoku's "Sync Local
   History"); its `preview` body flag only computes the plan — no chapter
   rows are touched — so the web UI can show what would be marked before
   the user confirms. The all-user binding list uses the standard paged response
  envelope. Manga responses carry `trackerProviders` from local bindings only;
  list endpoints derive them with one page-scoped batch query and never call a
  provider. A remote route hit without a connected account answers 409
  `tracker_auth` — deliberately distinct from the auth layer's reason-free
  401, because the web UI must offer the connect flow, not a re-login. A
  provider's 429 answers 429 `tracker_rate_limited`, which the web UI translates;
  any other provider failure answers 502 with the action, status and readable
  part of the body (`tracker/mod.rs:response_failure`), and a failed request
  names its cause without its URL. The
  `/settings?section=trackers` page manages accounts and current-user bindings;
  `GET /trackers/links` pages by bound manga, so one manga's providers never
  split across pages, and carries the local title and cover plus unfiltered
  counts for the provider filter. `GET/PUT /trackers/preferences` hold the
  default tracker in the `tracker.default_provider` setting: the page sets it on
  a connected account, logout clears it, a full settings write can't replay it,
  and the add-binding and metadata-match dialogs preselect it unless it is
  already bound, falling back to the first free provider;
  the manga-detail tracker section handles search, linking and edits to the
  binding and remote entry. Remote searches require explicit submission, and
  binding-only edits do not issue a remote update. Each provider
  (`tracker/providers/*`) implements one `TrackerService` trait
  (login check, search, state read, update) over its HTTP contract: AniList
  GraphQL with a per-user score-format cache, MAL v2, Bangumi Next `/p1`
  (search and subject detail embed the caller's collection, so a search is
  one request; status/rating go through `PUT` and progress through `PATCH`)
  and MangaBaka v1 REST; on 401 every provider refreshes via `refresh_now`,
  replays the identical request once, and only then conditionally logs out —
  the delete is guarded on the access token that actually failed
  (`oauth.rs:logout_if_current`), so a racing re-login never loses its fresh
  credentials. OAuth needs pre-registered redirect URIs a self-hosted
  instance cannot have, so authorization codes return through the
  project-hosted static relay (`https://sumidoku.github.io/oauth`, the
  `Sumidoku/oauth` Pages repository) which bounces the browser to the
  instance callback carried in the OAuth state; the instance validates the
  state nonce against its pending table (one-shot `DELETE ... RETURNING`,
  ten-minute TTL). The callback remains inside `require_auth`; the session
  cookie is `SameSite=Lax` so the top-level cross-site return can carry it,
  while the nonce binds the code exchange to the pending admin sign-in.
  Client id/secret pairs are baked at build time from
  `SUMIDOKU_OAUTH_<PROVIDER>_CLIENT_{ID,SECRET}` (`option_env!`), PKCE is
  per-provider (AniList S256, MAL plain, Bangumi none, MangaBaka S256 plus
  scopes). Tokens are plaintext rows by design (the data directory's
  filesystem permissions are the boundary); refresh is lazy at use time and
  serialized, a rejected refresh (400/401/403) logs the account out while a
  transient one keeps it, and every token write is guarded on the seen
  access token. The push decision is pure (`tracker/core.rs:decide`): progress
  only moves forward, finishing the total marks completed on that very event,
  a planning entry starts reading with its start date, reopening a completed
  entry switches to rereading, and the chapter offset only clamps the
  overshoot it introduces; `TrackMode::Auto` resolves chapter-first from the
  chapter table's structured `number`/`volume`, so no filename parsing layer
  exists. Sync triggers (`api/reader.rs`): both chapter patch paths emit
  `(manga, user)` after commit when the merged progress is read, over a
  lossless unbounded channel (`tracker/sync.rs`) — not the SSE ring — that
  coalesces bursts, serializes each pair for the whole GET → decide → POST
  (an overlapping sequence could regress the remote value), evicts finished
  lock slots, and logs failures without ever failing the read that caused
  them; unread and deletion events do nothing. The pull direction is the
   mirror image (`tracker/core.rs:plan_pull`, mirroring Aidoku's
   `getChaptersToSyncProgressFromTracker`): the remote progress is adjusted
   by subtracting the binding's chapter offset (clamped to [0, total]),
   only moves local history forward — never marks unread — and the plan
   covers every chapter whose value fits the binding's track mode, locked
   chapters included. Applying runs the plain `ProgressPatch` semantics in
   one write transaction (no `last_read_at` stamp, no download deletion)
   and re-emits the sync event with the source provider as `skip`, so the
   just-marked progress pushes to the manga's other bindings without
   echoing a rounded value back to the tracker it came from.
- Background tasks (`task/mod.rs`, `api/task.rs`, migration `0023_task.sql`):
  the `task` table is the queue — a persistent row per task whose string id
  doubles as the deduplication key (e.g. `local_scan:3`). Enqueueing over a
  live (pending/running) row only bumps its priority — kind and source stay
  with the execution that owns them, while the payload reflects the newest
  trigger — while a terminal row is requeued fresh with the new trigger's identity and priority (kmrs's
  `ON CONFLICT` upsert; manual 8 > scheduled 4 > derived 1). `TaskManager`
  dispatches pending rows to a worker pool sized by
  `task_pool_size` (config file/env `SUMIDOKU_TASK_POOL_SIZE`, default 2) in
  priority-then-creation order with id as the tie-breaker, keyset-paging past
  blocked groups and failed kinds without skipping later candidates; tasks
  of one local source never run concurrently, and a global (source-less)
  task conflicts with everything (kmrs `GROUP_ID` semantics over `source_id`,
  0 reserved for the global group). Every transition is a single guarded
  UPDATE whose RETURNING row is what gets broadcast as the instance-wide
  `task` event through the SSE hub (`events.rs:forward_tasks`), so events
  never republish a state a later transition replaced. Enqueue, cancellation,
  supersession and terminal completion share the dispatcher lock through
  publication; cancellation publishes before history trimming,
  so a terminal requeue cannot overtake it or inherit its cancel flag.
  `DELETE /api/v1/tasks/{id}` cancels: the row flips
  to cancelled atomically for pending and running alike, a running handler
  also gets a flag it checks between items, and the worker's terminal write
  is guarded on status = 'running' so a mid-flight cancel always wins; a
  finished task answers 409 `task_finished`. Boot recovery
  (`TaskManager::recover`, wired in `build_app`) requeues rows left running
  by the previous process, so handlers must tolerate re-execution. A kind
  with no registered handler (e.g. a downgrade over a newer database) fails
  visibly instead of sitting pending. Finished rows are trimmed to the
  latest 100 on every terminal transition. `GET /api/v1/tasks` lists live
  work first and accepts `status`/`kind`/`sourceId` filters. Production
  kinds and producers: the local scan/analyze/empty_trash handlers
  (`internal/local/scan.rs:register_handlers`, wired in `build_app`) — scheduled and
  manual full scans (`local_scan:{id}`, `refreshMetadata` in the payload),
  derived analysis (`local_analyze:{id}`) and trash emptying (`empty_trash`)
  — plus the one-shot local scan scheduler (`local_scan_secs` /
  `local_scan_on_startup`). A settings write cancels the instance's live
  scan and enqueues a fresh one instead of converging a running scan on
  mixed inputs; a newer manual trigger only moves the payload, and the
  terminal write requeues when the live payload moved past the executing
  one instead of finishing the older request. Every trigger carries a
  unique `requestId`, so a genuinely newer trigger is never mistaken for a
  duplicate.
- Partial-result streaming (`api/partial.rs`): the home, search and
  manga-update endpoints honor `Accept: application/x-ndjson` as an explicit
  opt-in. The source's mid-request `send_partial_result` payloads arrive as
  one JSON event per line in send order, then a terminal event closes the
  stream: home emits `{"type":"layout","layout":…}` (replace whole layout)
  and `{"type":"component","index":N,"component":…}` (replace at index, or
  append when `index` equals the current length — the index is resolved
  from the upstream title-upsert semantics by the wasm layer, see
  `crates/wasm/src/partial.rs`), search emits per-Manga deltas
  `{"type":"manga","manga":…}`. The manga-update paths — `POST /api/v1/manga`
  (register), `GET /api/v1/manga/{id}?refresh` and
  `GET /api/v1/manga/{id}/chapters?refresh` (`api/mod.rs`) — emit the same
  `{"type":"manga","manga":…}` event per partial: mirroring AidokuRunner's
  `partialMangaPublisher`, each one is the complete source-side `Manga` as it
  stood mid-fetch, and unlike home there is no accumulation — the returned
  manga stays authoritative. Register answers a buffered `{"id":…}` when the
  manga is already registered (there is no source call to stream); the
  background library update (`update/mod.rs`) and migration keep the
  buffered call, since no client waits on them. All streams end with
  `{"type":"final","payload":…}` where the payload is the same JSON value
  as the buffered response, or `{"type":"error","error":{code,message}}`
  when the source call fails after streaming started. Requests without
  the header take the original buffered path unchanged. The connection is
  the key: a client disconnect drops the body stream, later sends fail and
  the forward task stops while the source call runs to completion.
- Cross-source aggregate search (`api/search.rs`): `POST /api/v1/search`
  takes `{query?, page?, sourceIds: number[]}` and runs one search per
  source concurrently — per-request fan-out capped at 4, with the shared
  call semaphore (`state.rs`) still gating source calls globally. Results
  come back in request order as `{"sources": [{sourceId, entries,
  hasNextPage, error?}]}`, entries tagged exactly like the single-source
  search (owning `sourceId`, plus the internal `id` when registered). The
  built-in local source answers from the same directory-scan arm as the
  single-source endpoint (see the local-source bullet). A
  failing source — unknown id, disabled, or a failed source call — only
  marks its own entry (`entries: []`, `hasNextPage: false`,
  `error: {code, message}`) and never fails the request. With
  `Accept: application/x-ndjson` the endpoint reuses the same stream
  plumbing: one `{"type":"source","source":…}` event per finished source
  and one `{"type":"sourceError","sourceId":…,"error":…}` per failed one,
  in completion order, then a final event whose payload is the same JSON
  value as the buffered response. The per-source failure type is
  `sourceError`, not `error`, because the streaming client treats
  `{"type":"error"}` as the terminal failure of the whole request. Closing
  the stream aborts the remaining per-source tasks immediately; a WASM call
  whose caller was cancelled is skipped when the actor dequeues it, so only
  an already executing source call may finish after disconnect. Local task
  events refresh only the affected local instance's views, never active
  remote or aggregate searches: those require explicit submission. The
  browse page's search view (`webui/src/pages/browse/SearchPanel.tsx`) renders
  each arriving section as a horizontal cover scroller and offers tri-state
  (include/exclude) content-rating / language / source filters persisted
  to localStorage — filtering is client-side and only decides which
  source ids are sent.
- Source repositories (`source/repo.rs`, `api/repo.rs`): Aidoku-style repo
  indexes are fetched on add/refresh and cached in the `source_repo` table;
  browsing, install and update detection all read the cache, so an
  unreachable repo never breaks the installed-source list. Refreshing is the
  only way the cache moves: the API's manual per-repo refresh, plus an
  optional periodic sweep of every repo when `repo_refresh_interval_hours`
  (config file/env `SUMIDOKU_REPO_REFRESH_INTERVAL_HOURS`, default 0 = off)
  is non-zero; a failed refresh keeps the old cache and records
  `fetch_error`. Install downloads
  the `.aix` (http/https only, 64 MiB cap) into `sources/` and registers it
  through the same `register_aix` path as the directory scan; versions
  compare as Aidoku's monotonic integers. Install also stamps
  `source.repo_id` with the installing repo (directory-scan sideloads stay
  NULL), and `repo::source_json` reports `missingFromRepos` when a
  repo-installed source's key is absent from every cached index — Aidoku's
  "missing source list" warning, the deprecation signal for external sources.
- Local `.aix` import (`api/source_import.rs`): `POST /api/v1/sources/import`
  (admin, multipart with a single file field) is the third install path, for
  sideloading a package file through the web UI. The route's body cap derives
  from the package entry caps in `crates/wasm/src/package.rs` (wasm payload +
  JSON metadata + icon, plus framing slack); an over-limit upload is a 413.
  The upload's manifest is read in memory first — its key names the landed
  file — then the bytes land atomically in `sources/` (temp name + rename,
  the repo-install pattern) and register through the same `register_aix`
  pipeline, so manifest parsing, settings seeding, feature stamping and icon
  extraction behave identically to the other two paths; a registration
  failure cleans up the landed file and the icon sidecar. A same-key import
  replaces the installed source with repo-update semantics: the response is
  `source_json` plus `migrationRequired`/`migrationWarnings` like
  `update_source`, and `source.repo_id` is left untouched (NULL on a fresh
  import, same as a directory sideload).
- Breaking-change key migration (`source/rekey.rs`): registration stores the
  manifest's `config.breakingChangeVersion` (Aidoku's
  `SourceInfo.Configuration`) in `source.breaking_change_version`, and
  `source_json` exposes it. Registration also persists the whole manifest
  `config` section verbatim in `source.config` (null when absent), and
  `repo::source_json` exposes it as `config` in the installed-source DTO.
  Registration also serializes the spawned instance's `SourceFeatures`
  into `source.features`; the DTO exposes `hasHome` from it. Rows installed
  before the column existed start NULL and are backfilled once at startup
  (`source::backfill_source_metadata`): each package's manifest re-stamps
  a NULL `config` and a stale `breaking_change_version` (MAX, never
  regressing), and its module is compiled without instantiating to
  re-stamp a NULL `features` (COALESCE keeps any live value). Rows whose
  package fails to read or compile stay NULL, and the web UI keeps the
  home entry visible on unknown rather than hiding it.
  The web UI honors `hidesFiltersWhileSearching` on the source browse page
  (a non-empty search box hides the filter UI and the search request drops
  filter values, mirroring AidokuRunner clearing filters on a non-empty
  query). Restored searches wait for the source configuration before their
  first request, so the same drop rule covers `?q=` deep links; normal sources
  apply stored or explicit deep-link filters once ready. Named filter groups
  (Aidoku saved searches) live in `webui/src/lib/sourceSavedFilters.ts`:
  localStorage `sumidoku.sourceSavedFilters.{id}` holds, per source, an array
  of `{name, query, filters}`; applying a group refills the query box and the
  panel draft through the same `applyFilterValues` restore (stale filter ids
  drop silently) and submits at once; an empty list removes the key, and a
  duplicate or blank name is refused with a toast. The manga detail page
  follows Aidoku's declared-first,
  derived-fallback tap-to-search (`config?.supportsX ?? …` in
  AidokuRunner): manifest `supportsTagSearch` submits a `Select` with id
  `genre` and the raw tag; when undeclared, a tag is clickable only on an
  exact, case-sensitive option-label match against an `is_genre`
  multi-select or select (submitted value `ids[i] ?? options[i]`), and a
  creator name is clickable when the served filter list (`GET
  /sources/{id}/filters`) has a text filter with id `author`/`artist`,
  submitted as a `Text` filter value — Aidoku's query-less filter search
  in both cases.
  `maximumParallelRequests` becomes a per-source call semaphore (see
  `state.rs` below). When an update crosses it
  (`old version < breakingChangeVersion <= new version`, Aidoku checks only
  the lower bound) and the source has manga rows, the update path runs key
  migration after the new package registers. With `features.migration` the
  flow mirrors Aidoku's `AppDelegate.handleSourceMigration`: every manga and
  chapter key is remapped through `handle_key_migration`
  (`system.startMigration`/`endMigration` notifications when the source has
  the notification feature, chapter calls pass the old manga key), mappings
  are collected outside the transaction and then applied in one transaction
  that re-keys rows in place — ids stay, so progress, categories and
  download flags ride along. Keys the source maps to an empty string, fails
  on, or leaves unchanged are skipped (empty/failed ones land in
  `warnings`); a new key that collides with `UNIQUE(source_id, key)` /
  `UNIQUE(manga_id, key)` is retried to a fixpoint (the occupying row may
  itself move) and otherwise keeps its old key with a warning — Aidoku does
  no collision handling at all (a failed Core Data save is only logged), so
  this is deliberately stricter. Without `features.migration` nothing is
  re-keyed; the update responses flag `migrationRequired` (only when the
  source has in-library rows, Aidoku's `forceMigrate` condition) and the web
  UI routes to `/migrate?source=<id>&sameSource=1`, the cross-source wizard
  prefilled with the same source as destination. `POST /sources/{id}/update`
  returns `migrationRequired`/`migrationWarnings` next to the source DTO;
  `POST /source-repos/update-all` groups them per source key. To serve that
  fallback, `POST /api/v1/migrate` accepts same-source entries when the
  target key differs from the origin's (identical `(source, key)` still
  reports `same_source`); the new-key row is fetched or reused and progress
  carries by chapter number as usual.
- Built-in local sources (`internal/local/mod.rs`, migration `0011_source_kind.sql`):
  `source.kind` is `aidoku` for every installed package and `local` for local
  instances; `local.local` is the seeded default instance. Registration goes
  through the shared internal-source endpoint `POST /api/v1/sources/internal`
  (`api/internal_source.rs`, a tagged-union dispatch — a future built-in kind is
  one more variant): `{type: "local", name, paths, oneshotsDir?}` validates
  every path (must exist and is a directory), derives the key as `local.<slug>`
  after NFC normalization so canonically equivalent names share a slug, with a
  `-2` collision counter (the opds rule), and never pins — the Browse
  page groups internal sources into their own Internal sources section, with
  pinning an opt-in on top. Every local instance is deletable through the
  ordinary surface — except that deleting `local.local` answers 400 while the
  deployment config explicitly names local roots (`SUMIDOKU_LOCAL_DIRS` / file),
  because boot (`local::ensure_default_instance`, wired in `build_app`) would
  otherwise recreate it empty. Every wasm-capability endpoint (filters,
  listings, home, deep link, login) answers 501 `unsupported` for local rows.
  Browsing reads the scan index (the `manga` table), never the filesystem;
  the walker contract below is the scan's discovery engine — the
  instance's own `paths` source setting wins; the default
  instance additionally falls back to the legacy global `local.dirs` setting
  and then the config layer (config `local_dirs` (`SUMIDOKU_LOCAL_DIRS`,
  semicolon-separated with empty segments ignored; the single
  `SUMIDOKU_LOCAL_DIR` / `local_dir` spelling is a one-item fallback, default
  `[<config_dir>/local]`); `state.rs:local_dirs` resolves the layers, and a
  wrong-shaped stored value counts as unset) — `POST
  /sources/{id}/search` (`api/mod.rs:search_source`) branches for
  `kind = local` to the index read (`local_search`), whose rows the scan
  produces through `scan_roots_full`, discovering manga top-down
  with nearest-qualifying-ancestor absorption: a directory directly
  holding chapter archives qualifies (the Komga trigger), one with no
  archive anywhere below qualifies by the backward-compatible relaxed
  rule (nested levels included), anything else is a pure container and
  discovery descends; a claimed manga absorbs its subtree, so nested
  series never appear as manga of their own and a flat single-level
  library scans byte-identically to the pre-nesting behavior. A
  configured oneshots name (the instance's `oneshotsDir` source setting —
  an explicit blank turns the rule off, an absent setting falls back for
  the default instance to the legacy global `local.oneshots_dir`, then to
  config `local_oneshots_dir` / `SUMIDOKU_LOCAL_ONESHOTS_DIR`) outranks
  both passes: a
  directory whose relative path contains it (case-insensitive
  substring, kmrs's `ScanOptions::oneshots_dir`) is never claimed —
  each archive directly inside becomes its own one-chapter manga keyed
  by the archive path (`oneshots/Foo.cbz`) and titled by the file
  stem, nothing below the directory is picked up, and the ComicInfo.xml
  / `series.json` / `cover.*` next to an archive are ignored as series
  sidecars (archive-internal ComicInfo/OPF metadata still applies, so
  the file stem is only the fallback title). Such
  a key names a file, not a directory: chapter listing, page reads and
  the cover chain treat it as the degenerate form whose only chapter
  is the archive itself (chapter key = the leaf name, the same shape
  as a top-level archive chapter), so the cover resolves to that
  chapter's first page. Keys are
  paths relative to their root (validated: no `..`, empty segments,
  absolute or drive-prefixed forms) carrying the root index: a bare
  path addresses root 0 (the pre-multi-dir form, so rows persisted
  before multiple roots keep resolving) and `N:<path>` addresses root
  N ≥ 1; `0:` is rejected so a root-0 manga has exactly one key form,
  and an out-of-range index answers not found. Browsing unions the
  roots and deduplicates by relative path: the same path present in
  several roots lists once, from the lowest-indexed root (first
  directory wins), while shadowed copies stay addressable by their
  numbered keys. The index read hides trashed rows and applies one
  visibility rule shared by search and every home listing
  (`internal/local/mod.rs:hidden_ids`): a key whose Unicode-lowercased
  text contains an exclusion is hidden (a literal substring, as in
  discovery), and a relative path present under several roots shows
  only its lowest-root row. Search and the home listings compute the
  hidden ids once per request and bind them as one JSON array
  (`json_each`), so visibility filtering runs in SQL on both. Titles are
  the leaf segment of the relative path (analysis later replaces them
  with metadata titles); search's author/artist/tag filter values are
  case-insensitive exact matches on the JSON metadata columns and its
  free-text query is a substring match across title, authors, artists
  and tags (Suwayomi's `contains(query, ignoreCase = true)`, folded by
  SQLite's ASCII-only `LIKE`, so the query is bound as typed and a
  non-ASCII capital matches only itself), all pushed into the same SQL statement,
  while the natural key sort has no SQL expression, so ordering and the
  page slice run over the filtered rows in Rust and `hasNextPage`
  reports the matches remaining after the page; every index row carries
  its internal id, the response is always buffered (there is no source
  call to stream),
  an instance with no rows gets its first scan kicked at manual
  priority, and the aggregate search reuses the same arm so a selected
  Local yields a section instead of an error entry. The local source
  synthesizes its own Aidoku-style home page (`internal/local/home.rs`):
  `continue-reading`, `latest-updates`, `latest-added`, and
  `recently-read`. Every section is one row per manga: `continue-reading`
  lists manga with a started-but-unfinished chapter and `recently-read`
  manga with a finished chapter, each carrying the manga's most recently
  read chapter of that kind (a per-manga windowed rank, so a manga with
  several such chapters still occupies one row) and ordered by that
  chapter's `chapter_user.last_read_at`; the listing pages dedupe the same
  way, so a page matches its section. `latest-updates` lists manga whose
  content changed after first indexing (`manga.updated_at IS NOT NULL`)
  ordered by `manga.updated_at`; `latest-added` lists manga ordered by
  first-indexed time (`manga.created_at`). A manga persists
  when opened, shelved, or indexed by a scan: a never-indexed open
  registers through `find_or_register_manga`'s full `manga_update`
  chain (the one synchronous expensive path); every other online access
  to a persisted row is an entry-level enumeration
  (`internal/local/scan.rs:scan_manga_entry`) that reconciles chapters in trash
  mode and kicks the analysis pass. Metadata resolves by a
  first-hit-wins chain (no per-field merge) — top-level `ComicInfo.xml`
  (authoritative when present, even
  unparsable) → the first chapter archive carrying one, in chapter
  order (extracted in-memory) → a `series.json` sidecar (flat schema or
  Mylar's nested `metadata`: title, role-mapped creators, description,
  combined genres/tags, status, age rating and `readingDirection`; a broken
  file warns and falls through) → the first EPUB chapter whose OPF parses
  (EPUB 3 `belongs-to-collection`, then OPF 2 `calibre:series`/`series`, then
  the first `dc:title`; role-aware creators, the first HTML-cleaned
  `dc:description`, normalized/deduplicated `dc:subject` and spine
  `page-progression-direction`; no status counterpart). JSON arrays and OPF
  author/artist/tag lists stay structured, so their commas are literal; flat
  series.json scalars and ComicInfo.xml fields use comma splitting. Mylar
  `readingDirection` and OPF
  spine direction set `Manga.viewer`. OPF `series_index` and language stay
  unmapped rather than leaking the first EPUB's book metadata into every
  chapter. The result feeds the same
  `upsert_manga` + `reconcile_chapters` as an online fetch; the scan
  skips dot entries, `@eaDir` and unreadable items at every level
  (failed items land in the reconcile protection set by full relative
  path, a failed container prefix-protecting its unwalked subtree) and
  dedupes by key. Chapters are `.cbz`/`.zip`/`.epub` archives and
  image-leaf
  directories (direct image files) at any depth under the manga, keyed
  by their path relative to the manga directory, ordered by the number
  parsed from the name (`第?N话` / `ch.?\s*N` / `vol.?\s*N`) descending
  with a natural-order tiebreak, unnumbered ones last; pages are a
  chapter's own direct image files, sorted case-insensitive naturally.
  A divina-profile EPUB (image-based books; reflowable text is out of
  scope) instead takes its page list from direct image spine items or
  XHTML/SVG pages that each resolve to exactly one image (`internal/local/epub.rs`:
  the `mimetype` entry must be `application/epub+zip`, and the package
  document is located through `META-INF/container.xml`). Manifest, spine
  and zip entries must agree, body text must stay within 15 normalized
  UTF-16 units per page, and invalid or non-divina packages yield no
  pages. A page's mime is the OPF-declared media type with the extension
  mapping as fallback. Migration 0021 clears cached local EPUB page rows
  and counts from older parsers while preserving reading progress; the
  next open rebuilds them under these rules. Migration 0022 adds
  `chapter.epub_divina_compatible`: true for divina, false for other
  EPUBs, and NULL for non-EPUB or unknown. Local scans and page rebuilds
  refresh the value.
  `load_pages`
  (`source/mod.rs`) lists the chapter from the filesystem for local manga
  and stores `{"Local": entry}` page rows; the reader (`api/page.rs`)
  reads image files directly and extracts single archive entries
  (`by_name`) through a version-checked 16-handle `ZipArchive` LRU
  (`internal/local/zip_cache.rs`), so replaced archives are reopened. The
  cache lock covers only the lookup; each archive has its own lock while one
  entry is extracted, archives open outside the cache lock, and a panic
  during extraction drops that handle instead of poisoning later reads. Page rows,
  counts, and compatibility are committed together. The downsample pipeline
  is untouched. Covers reuse the disk cache with
  the byte source switched to the fallback chain (`local::resolve_cover`):
  `cover.*` sidecar in the manga directory → first page of the chapter
  list's last chapter (Suwayomi's `chapters.last()`, the lowest-numbered
  one) → 404 placeholder, and local covers are served capped at 600px
  wide (the downsample pipeline's Lanczos3 helper; the cache stores the
  downscaled PNG).    `?refresh=1` and the library update scheduler both
  run the entry-level scan (`internal/local/scan.rs:scan_manga_entry`), never the
  archive-opening chain.
  Auto-download skips local manga (files are already local), and the web
  UI hides the download buttons for `kind = local`, shows a manual refresh
  button on the chapter list, and edits each instance's roots and oneshots
  marker in its source settings: `GET/PUT /api/v1/sources/{id}/settings`
  answer a server-synthesized definition for local rows (`paths` and
  `exclusions` as unknown-to-Aidoku `list` types, a `oneshotsDir` text and
  the `forceModifiedTime`/`analyzePages`/`analyzeMetadata` toggles) with the
  effective, fallback-resolved values; PUT validates `paths` against the
  filesystem and rejects unknown keys, `null` clears an override back to
  the config layer, reset clears every override (the roots have no
  default), and editing a scan-affecting key enqueues a rescan (kmrs's
  `check_library_should_rescan`). The retired global `local` settings group
  is rejected on write
  (400); the legacy flat `local.dirs` / `local.oneshots_dir` keys remain
  accepted and keep working as the default instance's fallback layer. RAR/CBR, PDF and 7z are
  out of scope (no mature pure-Rust
  readers, or an external runtime library).
  Phase 2 (migration `0025_local_trash.sql`, `internal/local/scan.rs`,
  `internal/local/analyze.rs`): the scheduled full scan (config `local_scan_secs` /
  `SUMIDOKU_LOCAL_SCAN_SECS`, 0 = off; `local_scan_on_startup` enqueues at
  boot) indexes every discovered manga and chapter at enumeration cost —
  leaf-name title, `initialized = 0`, no archive IO — and diffs persisted
  rows against the filesystem: a vanished, unprotected row is trashed
  (`trashed_at`, kmrs's `DELETED_DATE`), never deleted; reappearance clears
  the flag in place (a same-dir rename needs no user action). Protection
  layers: unreadable entries prefix-protect their subtrees
  (kmrs's `failed_directories`), a missing/unreadable root fails the whole
  scan (kmrs's unavailable library), a readable root with no visible
  entries and live rows underneath also fails it (an unmounted mount
  point reads as an empty directory: zero hits, zero failures, so the
  diff cannot tell it from "everything deleted"; a root with nothing at
  risk is a plain empty library and scans to empty), a zero-hit scan
  with any failure
  trashes nothing, excluded subtrees (`exclusions`, case-insensitive
  substrings — browse skips them too) and entries that exist but are not
  directories are out of the diff's sight. `scan_mtime` is the change
  detector: the max directory mtime across the manga subtree (chapters nest
  at any depth, so top-level mtime alone is insufficient), plus file mtimes
  when the instance's `forceModifiedTime` is on (kmrs's
  `scan_force_modified_time`, for in-place archive edits); an unchanged,
  non-trashed manga skips reconciliation, and a changed one is marked
  `initialized = 0` — only with the caller's metadata-refresh opt-in
  (`refresh_metadata`, kmrs's OUTDATED; enumeration alone never invalidates
  metadata) — so the analysis pass re-reads its embedded metadata. Migration
  0026 adds `manga.local_entry_kind`: `directory` or `archive`, learned from
  actual filesystem metadata by full and entry scans; migration 0037
  backfills the column for pre-existing local rows from the key suffix (the
  only signal a migration has — a directory named like an archive is
  corrected by the next scan), so the recorded kind is the single shape
  authority. Unchanged fast paths backfill only a missing value without
  reconciling chapters — a safety net for rows a restored backup brings in
  without a kind.
  Manual restore and entry-level refresh compare the current entry with the
  recorded kind, never the filename. Manual restore answers 409 for a missing,
  mismatched or unknown shape; entry refresh can answer 404 for a missing path.
  Restore also verifies inside the write transaction that the original row id
  is still trashed, so a late request cannot claim a same-key replacement or
  restore the same row twice. Live rows may backfill a missing kind; trashed
  rows need a full scan to learn it before they can be restored. A full scan also restores a discovered
  trashed row in place when its recorded kind matches (or is still unknown);
  a trashed row whose key now holds the other kind stays trashed. The post-scan analysis pass (`local_analyze` task, gated by
  `analyzeMetadata`/`analyzePages`) fills metadata — one open per archive:
  CBZ ComicInfo.xml / EPUB OPF drive the manga chain, per-chapter titles
  (ComicInfo `Title`, OPF `dc:title`), writers into `scanlators`, and
  manga-level authors/artists/tags aggregated from chapters when the chain
  found none — and page rows through the reader's own `load_pages` write
  path. A chapter the page pass leaves at zero pages (no images, an
  unreadable archive) gets `chapter.pages_analyzed_at` (migration 0029)
  and is skipped by later passes until a scan reconciles its manga, which
  clears the stamp. Opening an indexed-but-unanalyzed manga stays cheap and kicks the
  analysis task; only a never-indexed open pays the synchronous chain.
  Trashed rows stay visible: manga/chapter JSON carry a `trashed` boolean —
  an additive field in every source's response schema (online and OPDS
  sources are untouched in fetch/reconcile logic, but their JSON gains the
  field too; OpenAPI marks it required) — the update scheduler skips them,
  and the trash API lives at
  `GET/DELETE /api/v1/local/trash` (emptying runs as `empty_trash` tasks),
  `DELETE /api/v1/local/trash/{id}` and `POST .../restore` (409 while the
  entry is missing or its shape cannot be validated). `POST /api/v1/local/scan` enqueues manual
  scans. All three run as tasks (see the task bullet), per-instance serial.
- Built-in OPDS source (`internal/opds_source/mod.rs`): `source.kind = opds` turns an
  OPDS catalog — Komga, Kavita, Calibre-Web — into a first-class source,
  multi-instance from day one. Both wire formats are accepted, detected per
  response by Content-Type with a JSON body sniff for mislabeled servers: 1.2
  (Atom) through `parse_feed`, 2.0 (JSON) through `parse_feed_json`, both
  filling the same `Feed` model, which preserves top-level navigation,
  publications, and OPDS 2 groups while retaining flattened entries for
  chapter updates and search. Registration shares the internal-source
  endpoint: `POST /api/v1/sources/internal` with `{type: "opds", name, url,
  username?, password?}` takes
  name + catalog URL + optional basic credentials; keys are `opds.<slug>`
  after NFC normalization, with a counter on collision (`opds.komga`, `opds.komga-2`), credentials
  land in `source_setting` (`username`/`password`), instances are
  deletable (cascade) and excluded from repo management and metadata
  backfill (`kind = 'aidoku'` scope), and every wasm-capability endpoint
  answers 501 `unsupported` exactly like the local source. Capability
  mapping: search = the catalog's OpenSearch descriptor (`rel="search"`
  link on the root feed → descriptor-relative URL template selected by its
  result media type) or a directly templated `rel="search"` link in Atom or
  JSON (`{searchTerms}`, `{?query}`, and `{query}` expanded with encoded
  query values),
  falling back to a
  bounded BFS traversal (depth 2, 12 feeds) when search links are absent
  and flagging the response `degraded`; templated search follows the
  `rel="next"` link for the requested page (maximum 20 pages; repeated links
  are errors) and
  reports `hasNextPage`; source listings expose `All` followed by the root
  feed's top-level navigation entries; root group navigation remains inline
  in its group. Non-root listing payloads expose their top-level and group
  navigation inline with feed contents; nested listing IDs encode the feed URL path from
  the catalog root, and each hop is validated against its parent feed's
  navigation links. The payload includes the parent listing ID for an explicit
  return path. The browse page opens in Search
  without implicitly requesting an unfiltered root feed. Browsing All or a
  selected navigation feed shows that feed's publications, makes its
  top-level navigation visible, and gives each OPDS 2 group a separate
  horizontal row containing its navigation links and publications. Atom subsection links with
  Atom feed media type are navigation regardless of `kind`; they remain
  drillable and are excluded from manga results. Feed-linked series open
  their feed; acquisition-only publications open as a single-work manga with
  one chapter. manga = a drill-down entry (Atom `<id>` is the key, its feed
  link is `manga.url`); standalone acquisition, PSE template/count, or
  manifest locators persist in a versioned internal `chapter.url` value for
  reading after catalog disappearance. Registration resolves publication
  identity and page locators from the fetched feed, treating client chapters
  as hints only. PSE and manifest locators retain the acquisition archive as
  fallback. Discovery search and browse results carry a per-install HMAC over
  the locator, source, manga, chapter and discovery-feed URL. Registration may
  use only a single signed chapter whose decoded publication ID and MAC match;
  unsigned or invalid hints require a feed lookup. A per-install HMAC key in
  private `server_state` authenticates persisted locators. A logical import into another
  database cannot validate old signatures and needs a feed refresh before
  offline standalone reading. Pre-feature raw URLs and typed PSE/manifest fragments remain
  readable for series, whose chapters came from fetched feeds. Unversioned
  standalone locators are unverifiable because the earlier registration path
  accepted client chapter hints; they are not used for requests while their
  feed is unavailable and can be replaced by a refresh after it returns.
  Chapters = the series feed's acquisition entries, paginated feeds
  followed through up to 20 pages, resolving each relative next link against
  the page that supplied it. A later-page request error or repeated link fails
  the update; larger feeds retain the existing 20-page cap. Pages = the entry's OPDS-PSE
  stream link expanded into `Url` pages (`pse:count`, 0-based page
  numbers — Komga's `books/{id}/pages/{n}` needs no archive download)
  or, on 2.0, the publication manifest's `readingOrder` enumerated into
  the same per-page `Url` rows (the book entry's `self` link carries the
  manifest, and it wins over the acquisition archive when both exist),
  else the acquisition archive is downloaded once to
  `config_dir/opds-cbz/<chapter_id>` and image entries are served through
  the shared `ZipCache` LRU as an `OpdsZip` page-content variant
  (invalidated on page-row rewrite, self-healing after cache loss);
  covers = the first book entry's `image`/`thumbnail` link through the
  existing disk cover cache. All catalog traffic goes out with the
  instance's basic credentials through `http_get`/`fetch_page_image`/
  `fetch_cover_image` opds arms; a 401 surfaces as `bad_gateway` with the
  status in the message. Search, register, refresh, the background
  updater, aggregate search and migrate all branch to the catalog client
  the same way they branch for `kind = local`, so migrate between an
  OPDS instance and any other source works unchanged. The Browse page
  gets an admin-only internal-source dialog (`BrowsePage.tsx`
  `InternalSourceModal`, a kind picker over the registration dispatch) and
  hides the home/settings buttons on opds cards.
  The OPDS metadata mapping (`parse_feed` and `parse_feed_json`) carries Atom
  category labels (falling back to terms) and authors into manga tags/authors.
  OPDS 2 maps `metadata.subject` and `metadata.author` plus recognized
  artist-role fields and contributor role codes into manga tags, authors,
  and artists; unknown contributor roles do not imply an author or artist.
  Navigation remains separate from work entries and is shown as directory
  links in its feed or group; Atom subsection and specialized sort links are
  navigation regardless of destination `kind`, while alternate `type=entry`
  links are never treated as feeds. Navigation IDs encode a root-to-feed URL
  path, and each hop is validated against that parent's top-level or group
  navigation across bounded pagination; repeated targets and paths are rejected.
  Publications become entries (`metadata.identifier/title/modified/description`
  onto the 1.2 fields; a feed-typed `self` link is the series drill-down, any
  other JSON `self` link the book's manifest; `images[0]` is the cover, the
  rest thumbnails). Group publications remain in their group listing; group
  navigation is displayed separately and never becomes a work result.
- Pinned sources (`api/pins.rs`): an ordered list of source keys in the
  global `setting` table under `browse.pinned_sources` — Aidoku's
  `Browse.pinnedList` analogue, no schema migration. The array order is the
  pin order and seeds the destination priority of cross-source migration.
  `GET /api/v1/sources` items carry `pinned` and `pinOrder` (index in that
  list, null when unpinned) via `repo::source_json`.
  `PATCH /api/v1/sources/{id}` takes `{pinned?: bool, enabled?: bool}`;
  pinned pins (appended to the tail) or unpins (removed), and enabled
  toggles whether the source can be instantiated. Disabling a source updates
  the row and evicts any running instance so the next capability call observes
  the new state; enabling leaves the row as enabled and lets the next access
  respawn the instance. `POST /api/v1/sources/reorder-pinned` `{ids: [...]}`
  replaces the order wholesale and answers 400 unless ids are exactly the
  current pinned set, so a reorder never silently drops a pin.
  `delete_source` prunes the key. The Browse page shows the pinned sources
  in an ordered section above the full list, with drag-to-reorder
  (`webui/src/pages/BrowsePage.tsx`).
- Cross-source migration (`api/migrate.rs`): moves the requesting user's
  library entries between
  sources, Aidoku-style. `GET /api/v1/migrate/sources` lists installed
  sources with their in-library `mangaCount` (plus pin data from
  `source_json`); `GET /api/v1/migrate/lookup?mangaId=&targetSourceId=[&query=]`
  runs a title search on one destination source through the source's normal
  search path (rate limits intact) and returns the candidates with internal
  ids attached — the batch flow's auto-match calls it per destination in
  priority order and takes the first source with any hit (its first
  result), the single flow calls it across all destinations 3 at a time.
  `POST /api/v1/migrate` `{mode, entries: [{fromMangaId, toSourceId,
  toMangaKey, toManga?}]}` executes serially: each entry is one SQLite
  transaction (the `get_manga_update` fetch that initializes a new target's
  metadata and chapters happens before the transaction), so a failed entry
  never rolls back the ones already committed and reports
  `{ok: false, reason}` (`not_found`, `not_in_library`, `source_not_found`,
  `same_source`, `fetch_failed`) next to the successful
  `{ok: true, toMangaId, warnings}`. An existing target row is reused and
  merged into. Carried state: library membership (target keeps its own
  `in_library_at` when already in library, else inherits the origin's),
  category membership (union), and reading progress matched by chapter
  `number` (duplicates resolve to the lowest `source_order`; numberless
  origin chapters fall back to `volume` but only match numberless target
  chapters), merged with max(`last_page_read`), OR-ed `is_read`/
  `is_bookmarked` and the newest `last_read_at`; unmatched chapters land in
  the entry's `warnings`. Modes: `copy` keeps the origin untouched,
  `migrate` removes it from the library and resets its progress fields (the
  row stays for the download flag), `migrateWithHistory` removes it from
  the library but keeps its progress rows. The web UI has the batch
  source-first wizard at `/migrate` (`webui/src/pages/migrate/`) and the
  single-manga flow in the detail page's more-menu
  (`webui/src/pages/manga/MigrateModal.tsx`).
- Authentication (`auth.rs`): only the built-in admin (`USER_ID = 1`) can
  authenticate; its login identity lives in the `user` table. Login is
  username + password (`POST /api/v1/auth/login`), answered with an admin
  session token (`auth_token.user_id`, SHA-256 at rest, 30-day rolling expiry)
  and the `{id, username}` identity; there is no role field or user management
  API. The login username defaults to `admin` and can be set in config
  (`auth.username` / `SUMIDOKU_AUTH_USERNAME`), re-seeded onto the user row on
  every boot; `/api/v1/auth/status` exposes it as a top-level `username` only
  with a valid authenticated identity and omits it for anonymous requests.
  Auth is off until the built-in admin has a password, seeded from config on
  every boot or stored by a previous password change. With auth off every
  request acts as the same admin. `require_auth` is the only route gate:
  bearer credentials resolve against UI-managed keys (SHA-256 fingerprints in
  the `api_key` table, created and revoked through `/api/v1/auth/api-keys`,
  plaintext returned once at creation) or an admin session, and handlers
  continue to bind the legacy `AuthUser.id` storage key (always 1). Password
  changes revoke every admin session, while the config-set password is
  re-seeded at boot. Login runs argon2 for unknown usernames too (against a
  fixed dummy hash), so timing does not reveal which usernames exist, and
  backs off per client: after five failed attempts each further one must
  wait 1, 2, 4… seconds (capped at 60) or gets 429 with `Retry-After`; a
  success clears the client, and its failures are forgotten after 15 quiet
  minutes. The client is the TCP peer address (an IPv6 peer by its /64).
  `X-Forwarded-For` is not trusted, so behind a reverse proxy all clients
  share the proxy's backoff.
- Single-owner migration (`0019_single_owner.sql`): non-admin settings and
  sync origins are deleted explicitly, then non-admin users and their
  user-owned rows are removed through existing foreign-key cascades. The
  built-in row is forced back to the admin role, while admin data and sessions
  remain. Legacy `user_id` columns remain only as
  storage details, and migration 0033 flattened the `user.1.*` settings keys; there are no additional accounts, roles or role-dependent
  product branches. Before those deletions, the migration rehomes each latest
  admin-owned tombstone that has a non-admin origin and rewrites its identity
  to the admin. A one-time `sync.single_owner_rebaseline` marker then appends
  current admin rows and latest tombstones as local events, preserving the
  existing sequence history. Every appended version is strictly newer than
  that entity's prior events, so preserved state also wins equal-time conflicts
  on existing peers. Live row versions and snapshot timestamps move together;
  the marker is cleared in the same transaction and otherwise retried on the
  next boot. Ordinary compaction is unchanged. Incoming sync changes with any
  other `origin_user_id` are rejected so old peers cannot reintroduce reader
  data.
- The web UI is served from the binary: release builds embed `webui/build`
  (`webui_assets.rs`, rust-embed); debug builds read it from disk.
- Library model (`model.rs`, `api/library.rs`): manga → chapter → page rows
  hold shared content; owner state lives in `manga_user` (library
  membership, viewer override, incognito, sort key) and `chapter_user`
  (progress, read/bookmark/download flags, history stamp). Their legacy
  composite keys include `user_id`, which is always 1, and every REST query
  and write binds that same admin identity. `source_order` is the source's own chapter
  index.   `GET /api/v1/manga/{id}/chapters` orders by
  `sort=source|chapter|date` (the source's listing order, chapter number and
  upload date respectively) and `order=asc|desc` — absent keeps the key's
  default: source stays ascending while chapter and date default to
  newest-first; invalid values answer 400. Numberless chapters count lowest
  and missing dates sink to the bottom of the default date order.
  `GET /api/v1/library`
  filters by `search`, `categoryId`, `filter`/`filterExclude` (comma-separated
  boolean flags `unread`/`downloaded`/`bookmarked`/`tracked` and publication
  status `completed`, chapter flags using EXISTS / NOT EXISTS, `completed`
  using `m.status = 2` / `!= 2`) and the tri-state pairs
  `contentRating`/`contentRatingExclude` (comma-separated manga-level
  ratings 1..=3, `IN` / `NOT IN` on `manga.content_rating`),
  `source`/`sourceExclude` (source ids, `IN` / `NOT IN` on
  `manga.source_id`),
  `category`/`categoryExclude` (comma-separated category ids, EXISTS / NOT
  EXISTS over the user's `category_manga` rows; id `0` is the
  uncategorized arm — include means no category rows, exclude means at
  least one) and
  `author`/`authorExclude`/`tag`/`tagExclude` (comma-separated names,
  exact case-insensitive membership in the manga's `authors`/`tags` JSON
  arrays via `json_each`; a name containing a comma cannot be expressed —
  the comma is the separator — and a manga with empty arrays never matches
  an include): within one dimension the include set is an OR and the
  exclude set a NOT-OR, dimensions combine with the other filters via AND
  (Aidoku's library filter semantics). Empty or whitespace-only values are
  treated as absent; invalid tokens answer 400. The entry payload's
  `unreadCount`, `sort=unread` and the ad-hoc `filter=unread` all count a
  chapter with no read `chapter_user` row as unread, including a missing row.
  `sort=latestChapter` orders by each title's maximum chapter `fetched_at`
  (the chapter's first-seen time), descending with `manga.id ASC` ties;
  titles without chapters sort last.
- Sync change foundation (`sync.rs`, migrations `0017_sync_change_tracking.sql`
  and `0018_sync_protocol.sql`): local `user_id` and accepted
  `origin_user_id` values are always 1; user references below are legacy
  protocol fields for the admin, not additional accounts. Tracked rows have an internal
  `last_modified_at` integer Unix-millisecond timestamp, default `0` for
  pre-tracking history. Only sync-relevant value changes stamp it and append a
  `sync_change` event: identical upserts, ignored inserts and timestamp-only
  updates stay quiet, as do the manga fetch/scheduler bookkeeping columns and
  chapter `fetched_at`. Every non-delete event has
  `modified_at == snapshot.lastModifiedAt`; a delete event instead carries the
  deletion time while its snapshot retains the deleted row's previous version.
  Entity writes go through `store/` (`store/mod.rs` pins which file owns which
  table), and each store journals in the transaction of the write: it reads
  the published fields, writes, compares, and appends through `sync/journal.rs`.
  Migration 0034 dropped every journal trigger, so a write outside the stores
  never reaches peers. Migration 0035 dropped the `sync_manga_state` view: the
  manga identity and snapshot are `journal::MANGA_STATE`, so changing a sync
  payload needs no migration. Ordinary updates and deletes use `max(now, old + 1)`. A
  new row uses `max(now, the entity key's historical maximum + 1)`, so
  recreating a deleted key cannot move its version backwards. Sync apply
  stores the version it received, then `sync/apply.rs:finish` rewrites what the
  stores journaled during the batch with the event's origin metadata. The stores
  never move a row to another key except on rekey (`manga::try_rekey`,
  `chapter::try_set_key`), whose alias rewrite stays in `sync/apply.rs`.
  The journal has no foreign keys to
  tracked entities and belongs to users through `user_id ON DELETE CASCADE`;
  deleting a user removes only that user's events. Its `AUTOINCREMENT`
  sequence, not a wall-clock time, is the delta cursor. Migration 0017 seeds an
  ordered baseline of parent manga, user state, categories and memberships at
  modification time `0`; manga without user state have no per-user baseline.
  A new user row journals its parent manga first, and user-state or membership
  changes also journal a parent-manga signal for that user. These signals only
  allocate a fresh sequence for a composite refresh and keep the shared parent
  version; child entities carry their own versions.
  Migration 0018 adds `origin`, `origin_user_id`, `origin_entity_key` and
  `origin_sequence`. Existing rows are backfilled from the local instance,
  user, mapped entity key and sequence. `sync.instance_id` is seeded once with 16
  random bytes encoded as hex (it moved to `server_state` in migration 0032), and `sync/journal.rs:localize`
  fills local origin metadata only when `origin_sequence = 0`. `entity_key`
  remains the local mapped key; the origin fields retain the original event
  identity. `sync_alias` stores remote-to-local entity mappings separately from
  event versions, so stale events and compaction cannot change the current
  version's origin. `sync_origin_state` records the greatest applied origin
  sequence per origin/origin user/local user/kind/original key, while the
  singleton `sync_checkpoint` starts at base sequence zero. `changes_since` reads one
  SQLite snapshot, uses `limit + 1`, and returns the last returned sequence
  while more of the user's events exist, otherwise the global sequence
  high-water mark, including other users' sequences; a cursor ahead of that
  mark is rejected.
  Chapter and progress baselines are zero-version and ordered parent first.
  Their audience is the union of users with `manga_user` and `chapter_user`;
  history-only users receive parent manga/chapter events without gaining
  library membership. Chapter changes emit a parent-manga signal, and progress
  changes emit parent manga then parent chapter signals before their own event.
  `sync_chapter_state` keeps the chapter's local ids, source/manga/chapter
  natural keys and content snapshot. Chapter snapshots exclude `fetched_at`;
  progress tracks only page/read/bookmark/history values, not `is_downloaded`,
  download queue rows, files or page blobs. `chapter_user.last_read_at` remains
  a reading-history timestamp in seconds, not the millisecond modification
  version. Rekeying keeps the local entity key and refreshes natural identity.
  Source, manga and chapter deletion capture chapter/progress snapshots before
  the parent rows disappear, so their tombstones retain natural identity and
  the cascades do not duplicate them. REST and backup-v1 shapes are unchanged.
- Direct instance sync (`api/sync.rs`, `sync/apply.rs`, `sync/compact.rs`):
  `GET /api/v1/sync/changes?origin=<peer>&since=<cursor>&limit=<1..500>` is
  authenticated; the peer origin is required, `since` defaults to zero, and
  the default limit of 100 is capped at 500. One SQLite snapshot returns only
  the authenticated user's rows after the local cursor whose original origin
  is not the peer. The response is `{origin, userId, nextCursor, hasMore,
  changes}` with the local instance id in `origin`. Every change has `origin`,
  `originUserId`, `originSequence`, `entityKind`, `entityKey`, `deleted`,
  `modifiedAt`, `identity` and `snapshot`; wire `entityKey` is
  `origin_entity_key`, never the local mapped id. Local sequences are only
  delta cursors, while origin and origin sequence identify the original event.
  `POST /api/v1/sync/changes` accepts `{origin, changes}` in the same shape.
  The envelope sender must not be the local instance; individual events may
  retain a third-party origin. The whole batch is validated before writing,
  then each event gets its own `BEGIN IMMEDIATE` transaction and an
  `{originSequence, status}` result of `applied`, `duplicate`, `stale` or
  `skipped` (`reason = source_unavailable`). Exact repeats and older origin
  sequences are rejected by `sync_origin_state`; applied events, legitimate
  no-ops and stale events advance it, but an unavailable source rolls the event
  back without advancing so installing the source and resending works. A stale
  event leaves the row unchanged but records its origin mapping so a later
  rekey still updates the same local entity. `sync_alias` owns these
  remote-to-local mappings independently of event versions; local events also
  register their own origin so a relay can sync back to the source instance.
  First matches use source/manga/chapter natural keys and category names; a
  numeric category id alone never proves a match. A rename leaves no name to
  match, so a category event's identity also carries `categoryAliases`, the
  other keys `sync_alias` knows it by, added when the event is served. A peer
  resolves those before falling back to the name. Category snapshots always
  carry numeric `includeInDownload: 0` for older peers that require the field.
  Apply accepts legacy values but normalizes the journaled snapshot to `0` and
  never writes the retired column; compaction likewise rewrites reused live and
  tombstone snapshots to `0`, so legacy history cannot reintroduce old values
  into a new baseline. Category membership identities
  carry `categoryOrigin`, `categoryOriginUserId` and `categoryOriginEntityKey`
  from their current parent event, allowing parent resolution across relay
  origins in either arrival order. Missing parents become zero-version stubs
  without fake events or library membership; a later authoritative parent fills
  them. Ordinary
  entities compare `(modified_at, origin, origin_sequence)`: newer tombstones
  delete, newer updates recreate, and deleting an absent entity only advances
  dedupe. Category membership versions consider the current local key and every
  historical key linked by `sync_alias`, so a tombstone left by stub merging
  still orders later relayed updates. Stub coalescing applies each relation's
  winning live/deleted state; if the winning physical row has a higher version
  than its latest event, a local event records that version explicitly. Progress
  comparisons include the actual row's `last_modified_at` even when its current
  journal event is absent.
  Progress merges `is_read` with OR, page and history with
  NULL-safe max, and bookmark by the deterministic version winner. A result
  equal to current state only advances dedupe; an exact incoming result keeps
  the incoming origin, while a new merged result gets a local-origin event.
  Apply captures the starting local sequence, removes only its automatic
  journal entries, writes the final row version explicitly, then journals the
  authoritative remote event and locally derived parent/cascade events with
  their proper origins. Shared manga/chapter fanout is rebuilt for every
  affected local user, while user-owned state stays with the authenticated
  user. `sync_chapter_state` is retained except for real deletion.
  Admin-only `POST /api/v1/sync/compact` compacts in one immediate transaction.
  It writes current rows and every latest tombstone in manga, manga_user,
  category, chapter, chapter_user, category_manga order. Baseline rows receive
  new local cursor sequences and preserve each current entity event's origin;
  `sync_alias` retains the other remote-to-local mappings. A current stub
  recreated after a tombstone instead gets a local origin; tombstones keep
  their own origins. The response `{baseCursor, removed}` records the first new
  baseline sequence; `sync_alias` and `sync_origin_state` are untouched. A
  nonzero cursor below
  that sequence gets 409 `resync_required` and must restart at zero, which
  returns the complete baseline rather than an empty pseudo-page. Replaying a
  baseline is idempotent through the same dedupe and merge rules, and later
  deltas continue from the new high-water mark. Compaction is operator-invoked,
  never scheduled, and tombstones and origin state survive it.
- Filter groups (`api/filter_groups.rs`, migration `0013_filter_group.sql`):
  Aidoku-style saved rule sets. A `filter_group` row belongs to the admin
  (`unique (user_id, name)` with `user_id = 1`, `sort_order`), its
  `filter_group_rule` rows cascade with it (`unique (group_id, type, value)`;
  flag rules carry a NULL value, so the write path — not the index — dedupes
  them, SQLite treating NULLs as distinct). `GET`/`POST /api/v1/filter-groups`,
  `PATCH`/`DELETE /api/v1/filter-groups/{id}` (PATCH renames and/or
  replaces the rule set wholesale) and `PATCH .../reorder` follow the
  category handlers' shape. Rule types: `downloaded` (EXISTS
  `chapter_user.is_downloaded`), `started` (EXISTS
  `chapter_user.last_read_at`), `completed` (`m.status = 2`),
  `has_unread` (default-unread: EXISTS a chapter with no read
  `chapter_user` row, including a missing row), the valued
  `source` / `content_rating` / `category` (one id per row) and the
  text-valued `author` / `tag` (one name per row, exact case-insensitive
  membership in the manga's `authors`/`tags` JSON arrays, mirroring the
  ad-hoc library params). Evaluation
  matches Aidoku's filter loop (`compile_group`): includes OR within one
  valued dimension, excludes apply per value, dimensions and flag rules
  AND — "all rules ANDed" holds only across dimensions.
  `GET /api/v1/library?groupId=` compiles one group into the same WHERE
  clause, ANDed with the ad-hoc parameters; a nonexistent group 404s like a
  nonexistent category. The web UI manages groups in Settings →
  Filter groups and renders them as a single-select chip strip above the
  category chips; two admin display settings (next to
  `incognito.enabled`) steer the page: `library.default_category`
  (`all` / `uncategorized` / a category id) seeds the initial chip only
  on the first visit — a stored chip selection (#243's localStorage
  prefs) always wins afterwards — and `library.show_uncategorized`
  hides the uncategorized chip.
  `GET /api/v1/library/source-counts` returns per-source in-library totals
  (`{sourceId, count}`) for the web UI's source filter dropdown — counts
  include disabled sources' rows and only in-library manga.
  `GET /api/v1/library/authors` and `/api/v1/library/tags` return the
  distinct names across the caller's in-library manga with entry counts
  (`{name, count}`, case variants collapse into one entry, sorted
  case-insensitively) — the option lists behind the author/tag filter
  dropdowns. Chapter reconcile
  (`source/mod.rs:reconcile_chapters`) keeps a chapter the source stopped
  listing when it has download rows, and deletes it otherwise — except keys
  in the `protected` set (the local source's failed-directory protection,
  see below), which survive the pass unread. In delete mode (`trash == false`,
  every remote and OPDS refresh path) an absent (`None`) or empty
  (`Some([])`) chapter list never removes existing untrashed chapters: while
  any exist the reconcile returns 502 `empty_chapter_list` before writing any
  chapter, and the caller's write transaction rolls back (including a
  `refresh_metadata` upsert in the same transaction), leaving chapters,
  progress and journal untouched; with no untrashed chapters both are a no-op
  (an absent list logs a warning). Only a non-empty `Some` list runs the
  normal upsert/rekey/lock/protect/delete pass, so a title whose chapters were
  all legitimately removed upstream keeps failing refresh until it leaves the
  library. Local trash-mode reconcile keeps its separate empty-root
  protection and is unchanged. A previously unseen key with one
  unique vanished number match rekeys that existing row in place rather than
  deleting and recreating it: the chapter id, reading progress, download rows
  and artifacts survive, and its `fetched_at` is preserved. Page rows are
  cleared and `page_count` resets to zero so the next page load fetches the new
  key. Only truly new chapters receive the current timestamp; rekeyed replacements remain in
  `new_ids`, leaving update results and notifications intact while the
  downloads-only re-upload filter decides their candidates. Manga rows
  persist the source `viewer` (aidoku `Viewer` as int) and chapter rows the
  source `thumbnail`; a source declaring exactly one language fills missing
  chapter languages with it on reconcile, and a whitespace-only chapter title
  folds to NULL, matching the Aidoku host's `""` → nil normalization. A non-zero
  `manga_user.viewer_flags` is the admin's viewer override: API responses
  report it as the manga `viewer` while the source value stays stored.
- Incognito reading (`api/reader.rs`): "history" is `chapter_user.last_read_at`,
  stamped whenever `lastPageRead` is written; the history page selects rows
  where it is non-null. The admin's
  `incognito.enabled` setting or a per-manga `manga_user.incognito` flag
  (Aidoku's pause-history analogue) pauses the stamp: a progress write still
  saves `last_page_read`/`is_read` but leaves `last_read_at` untouched — new
  reads never enter history and existing stamps are kept. Marking unread
  (a bare `isRead: false` — no `lastPageRead` in the same request — on
  `PATCH /api/v1/chapter/{id}` or the `/chapter/batch` equivalent) is
  Aidoku's mark-unread, not a plain flag write: it wipes the
  whole reading trace — `last_page_read`, the resume target and the history
  stamp all go (explicit user intent, so incognito does not protect the
  stamp), while the bookmark survives; the detail page's row menu and batch
  selection share this semantic. The batch endpoint also accepts `mangaIds`,
  expanded to each manga's untrashed chapters and merged deduplicated with
  `chapterIds`: a mark-read expansion targets only readable chapters — a
  locked chapter vanished from the source and can still be read only from
  its downloaded artifact, so it is skipped until the user has it
  downloaded — while mark-unread and other patches target every untrashed
  chapter. A patch carrying `lastPageRead` alongside
  `isRead: false` is "still reading" and keeps the trace. Marking read never touches the stamp by
  itself, deliberately diverging from Aidoku's date-refresh. `GET`/`PATCH
  /api/v1/manga/{id}` carries `incognito` (the PATCH upserts the `manga_user`
  row, so the flag also works for manga not in the library), and the backup
  document round-trips it, defaulting to off for backups predating the field.
  The web UI exposes the admin-wide toggle in Settings (`SettingsPage.tsx`) and
  the per-manga toggle as an icon button in the detail header
  (`MangaDetailPage.tsx`).
- Backup export/import (`api/backup.rs`, `api/backup/stream.rs`): `GET /api/v1/backups/document`
  streams a gzip-compressed JSON attachment (`sumidoku-backup-<yyyymmdd>.json.gz`,
  `application/gzip`) with the admin's portable
  reader state: library rows and metadata, categories with membership, reading
  progress, app settings and source settings, plus source identity (key, name,
  version and a best-effort repo URL). `write_backup_gzip` serializes BackupDoc
  v1 record by record from SQL cursors inside one read transaction through an
  async gzip encoder into a bounded pipe (`Body::from_stream`), so neither
  export nor a slow download buffers the whole backup in memory.
  `POST /api/v1/backups/document` restores into the
  same owner state, optionally limited by `?sections=` to some of `library`,
  `categories`, `progress`, `settings`, `sourceSettings`. Uploads (capped at
  64 MiB compressed) are spooled to a temp file under `config_dir` before the
  write transaction starts, then sniffed by magic bytes: gzip (`1f 8b`) is
  gunzipped and parsed one record at a time on a blocking thread
  (`stream::parse_gzip_backup`, 512 MiB decompressed cap) feeding a bounded
  channel into the single write transaction (`import_backup_gzip`, requiring
  `library` before `categories`/`progress`), while plain JSON takes the
  buffered legacy reader (`import_backup_doc`, arbitrary field order).
  `?dryRun=true` runs the same validation and transaction and rolls it back,
  reporting `version`, `createdAt`, `dryRun`, `restored` counts and `warnings`;
  the web UI previews uploads with it and sends the `File` itself on confirm.
  Restore upserts by natural key — source
  key + manga key, chapter key, category name — inside one SQLite
  transaction; an unknown `version` or an invalid row answers 400 with the
  database untouched. Entries naming a source that is not installed are
  skipped and listed in the response `warnings`; the `restored` map counts
  applied rows per section. Category update and automatic-download exclusions
  use the backup-only `includeInUpdate` and `includeInDownload` fields (`2` for
  excluded categories, `0` for all others). Legacy `includeInDownload: 1` marks
  include-only categories, which an exclusion list cannot represent. A category
  restore containing any such entry forces `auto_download_new_chapters` to
  `false`, even when the target or backup enables it; review and reconfigure
  category exclusions and automatic downloads before re-enabling them. The raw
  `library.excluded_update_categories` and `library.excluded_download_categories`
  settings are omitted from exports and ignored during settings restore;
  category restoration maps names to target-local ids and merges them into the
  existing exclusion settings without writing the retired category columns.
  Progress entries carry a
  chapter metadata snapshot so a fresh instance can recreate chapter rows ahead of the
  source's first fetch. The document's `version` field (currently `1`) is
  the format contract, and source setting values round-trip in the same
  bare-JSON form `PUT /sources/{id}/settings` accepts, so a backup can
  contain source credentials: treat the file as sensitive. Plaintext API keys,
  API-key fingerprints and session-token hashes are neither exported nor
  restored; imports preserve the target's existing admin credentials, so a new
  instance requires its own admin password and newly created API keys.
  The streaming writer (`write_backup_gzip`) and the restore entry
  (`import_backup_file`) are shared with the scheduler and the
  restore-from-list endpoint below, so a scheduled file is the same
  document an admin's GET handler serves.
- Aidoku backup import (`api/aidoku_backup.rs`):
  `POST /api/v1/backups/import/aidoku` accepts a `.aib` upload — a binary plist of
  Aidoku's Codable `Backup` struct, decoded with the `plist` crate into
  tolerant structs that only name the consumed fields. It imports into the
  requesting user's own state: library
  membership (`library` + `manga` metadata), reading progress (`history` +
  `chapters` metadata, creating manga/chapter rows as needed, not in
  library for manga the backup does not list), and categories with
  membership (top-level `categories`, accepting both the bare-string and
  object plist shapes), and tracker bindings (top-level `trackItems`).
  Aidoku's `mangaId`/`chapterId` are the same source-ecosystem keys as
  Sumidoku's `manga.key`/`chapter.key`, so rows
  reconcile by (source key, manga key[, chapter key]) with no URL
  translation; Aidoku's `nsfw` stores ContentRating raw value minus one,
  so it maps 1→2 (suggestive) and 2→3 (NSFW) with 0 read as unknown.
  Unlike the BackupDoc restore's upsert, the merge is additive: existing
  library entries and categories keep their state (only `in_library` is
  raised and membership added), and progress merges
  `max(last_page_read)`, OR-ed `is_read` and the newer `last_read_at`.
  Tracker rows become `tracker_link` bindings: Aidoku's tracker ids map
  `anilist`/`bangumi`/`mangabaka` directly and `myanimelist` to `mal`, while
  a tracker with no provider here is skipped as `tracker not supported`
  rather than guessed at; the row's `id` becomes the binding's `track_id`,
  `chapterOffset` carries over, and the track mode follows the backup's
  `Manga.chapterDisplayMode.<sourceKey>.<mangaKey>` setting (1 → chapter,
  2 → volume, absent → auto). A binding that already exists for the same
  (manga, provider) is kept untouched, so re-importing the same backup
  changes nothing.
  Entries whose source is not installed are skipped and reported in the
  response `skipped` list with a reason; the `imported` map counts
  processed entries per section. `?dryRun=true` runs the same single
  transaction and rolls it back, so the report is identical to a real
  run's and the database is untouched; an unparseable or wrongly shaped
  file answers 400 with no writes. The web UI settings page has the
  upload → dry-run preview → confirm flow under the backup section.
- Suwayomi/Mihon backup import (`api/suwayomi_backup.rs`):
  `POST /api/v1/backups/import/suwayomi` accepts a Suwayomi-Server or
  Mihon/Tachiyomi backup as a binary body. Both apps write the same
  bytes — gzip around one protobuf `Backup` message — whatever the
  extension (`.tachibk`, `.proto.gz`); the endpoint sniffs magic bytes
  and also accepts a raw proto (as Mihon's decoder does) and, defensively,
  a zip holding a `.proto` entry. The prost messages are hand-written
  against the wire schema (Suwayomi's `backup/proto/models`, Mihon's
  `data/backup/models`), declaring only consumed fields so memos,
  preferences and Suwayomi's `meta` maps are skipped on decode.
  The merge lands in the requesting user's own state and reuses the same
  additive primitives as the Aidoku import
  (`api/import_merge.rs`), with two format-specific twists: a manga is
  in the library only when `favorite` is set (kotlinx ProtoBuf omits
  default-valued scalars, so the wire never carries `favorite=true` —
  absence decodes as true), and category membership references category
  `order` values, not array positions. Timestamps arrive as epoch
  milliseconds with 0 meaning absent. The hard part is source mapping:
  backups name Mihon sources by int64 id plus a display name (no
  language on the wire), while Sumidoku runs Aidoku sources. Each
  backup source group auto-matches only when exactly one installed
  source shares the normalized name (lowercase, alphanumeric only);
  zero or multiple hits stay unmatched — the importer never guesses —
  and the response `sources` list reports every group's state
  (`auto`/`mapped`/`unmatched`, plus the name-match candidates) with
  manga counts. A real run accepts
  `?sourceMapping={"<mihonSourceId>": "<aidokuSourceKey>"}` (ids are
  int64 hashes that can exceed 2^53, hence string keys) to resolve
  groups explicitly; unmatched-and-unmapped groups skip wholesale into
  the `skipped` list. `?dryRun=true` rolls back the same transaction.
  The web UI walks upload → grouped dry-run preview → per-source
  mapping dropdowns → confirm → result. Tracker bindings ride inside
  each manga entry (`BackupManga` tag 18) and restore onto the same
  manga row: the `syncId` maps onto a local provider (1 MAL, 2
  AniList, 5 Bangumi, 11 MangaBaka — Mihon only), the remote entry id
  comes from `mediaIdInt` (tag 3, what Suwayomi-Server writes) when
  set and `mediaId` (tag 100, Mihon) otherwise, and the binding lands
  as `auto`/0 because the format carries neither a track mode nor a
  chapter offset. An existing binding for the same (manga, user,
  provider) wins; trackers without a local provider (Kitsu, Shikimori,
  Komga, MangaUpdates, Kavita, Suwayomi, Hikka, Comick) and entries
  never synced upstream (no media id) skip with a stated reason, and
  bindings inside an unmatched source group skip wholesale with it.
  Extension settings, saved searches and server preferences are out of
  scope. The manga
  `url` is the Mihon source's internal key, whose shape can differ
  from the corresponding Aidoku source's (Suwayomi's copymanga
  extension stores site paths — `/comic/<slug>`,
  `<slug>/chapter/<uuid>` — where Aidoku's `zh.copymanga` uses the
  bare `<slug>`/`<uuid>`); a per-source registry (`api/key_realign.rs`)
  rewrites the known shapes to the target source's native format
  before any row lands — manga, chapter and history keys alike,
  idempotently — and the group report counts the rewrites under
  `realignedKeys`. Keys of sources without a registry entry import
  as-is, which may not line up with the Aidoku source's — such
  entries import but a later refresh can miss them.
- Scheduled backups (`backup/mod.rs`): a `BackupScheduler` task (wired in
  `build_app` like the update scheduler) wakes every 60s, re-reads the
  `backup.*` keys from the `setting` table and, when `backup.enabled` is
  set and the run is overdue — no `backup.last_run` yet, or more than
  `backup.interval_hours` since it — writes
  `sumidoku-backup-<yyyymmdd-HHMMSS>.json.gz` (UTC) to the backup dir through
  a tmp+rename swap, stamps `backup.last_run`, and prunes. The scheduled
  document is always built as the built-in admin: a streamed server-side full
  export (global settings and source settings included). The
  first tick doubles as the startup overdue check. Pruning keeps the newest
  `max(backup.retention_count, 1)` files by timestamp then name — the newest file
  is never deleted, even at retention 0 — and ignores files not matching
  the name pattern (`.json.gz` and legacy `.json` both match, `.tmp` does not).
  Each setting resolves env (`SUMIDOKU_BACKUP_ENABLED` /
  `_INTERVAL_HOURS` / `_RETENTION_COUNT` / `_DIR`) over the `setting`
  table over the built-in defaults (disabled, 24h, keep 10,
  `<config_dir>/backups`). `GET /api/v1/backups/files` lists the dir
  (name/size/createdAt, newest first, plus the effective `dir`);
  `POST /api/v1/backups/files/restore` streams a listed file server-side through
  `import_backup_file` (gzip or legacy JSON), accepting only names that match the
  backup pattern (everything else, `..` included, is a 400; a
  well-shaped but missing file is a 404).
- Downloads (`download/mod.rs`): serial within a source, parallel across
  sources, with a page-level fetch cap inside a chapter. Download rows use
  the legacy `(chapter_id, user_id)` primary key with `user_id = 1`: enqueue,
  pause, cancel, list and stream events all belong to the admin.
  `DownloadSettings::load` reads the admin's current settings for enqueue,
  dispatch, update and reader operations: format and source concurrency are not
  captured at manager construction, and the update scheduler likewise reloads
  its behavior toggles. Only `downloads_dir` stays fixed at deployment time.
  Artifact files stay at deterministic paths and are reused when a chapter is
  already downloaded. Both normal completion and existing-artifact settlement
  commit the finished `download` row and the admin's
  `chapter_user.is_downloaded` flag in one `BEGIN IMMEDIATE` transaction;
  either write failing rolls both back, and the `finished` event is emitted
  only after commit. The manga detail seeds its active queue and per-page
  progress with one download-list request, then follows events; terminal events
  clear the activity and completion sets `isDownloaded`. Manual batch downloads
  accept selected chapters or whole-manga unread, newest-N and all rules; the UI
  skips downloaded chapters and the server deduplicates active rows. Non-text pages are measured from newly fetched bytes on
  every download, but their page-row updates commit only after packaging
  succeeds: a failed attempt writes no partial metadata, and the move-failure
  fallback still commits the measurements with the valid artifact. A row's
  stored `path` resolves through `download::product_path` — absolute is used
  as-is, relative joins `downloads_dir` — and every read/delete site
  (`api/download.rs`) goes through it. The default product path is
  `<source>/<manga title>/<chapter display name>`, where the display
  name is a zero-padded `source_order` prefix plus the webui
  chapterLabel composition (`第 V 卷`, a nonzero `第 N 话` — sources
  use 0 as a no-number sentinel — and a nonblank title, joined by
  ` · `, falling back to `未命名章节`), e.g. `0005 - 第 12 话`;
  products sort in source reading order, and a same-titled manga can
  still map a different chapter to the same path. Before packaging, `claim_paths` checks the default
  path and its move target against other chapters' rows and the in-flight
  claims of concurrent downloads; on a clash the base name gains
  ` [<chapter id>]`. Claims are released when the chapter's worker exits.
  `DownloadManager::delete` is the shared removal routine for explicit and
  read-driven deletion: it removes the row, clears `is_downloaded` and deletes
  the artifact once no other row references it. `POST /api/v1/downloads/clear`
  only sets `dismissed_at` on terminal finished/error rows; shared list and SSE
  snapshots hide dismissed rows, while the row, path, artifact and downloaded
  flag remain available to offline reading, CBZ export and path claims. A new
  execution clears dismissal. Explicit deletion can still remove a dismissed
  product. `POST /api/v1/downloads/delete` accepts deduplicated `chapterIds`
  and `mangaIds`, optionally guarded by `finishedOnly` in the deletion
  transaction, and answers `{deleted}`. The enqueue endpoint likewise
  accepts `mangaIds`, expanded to each manga's untrashed chapters of remote
  sources (local chapters are already on disk) and merged with `chapterIds`.
  Manual progress
  (`isRead: true` without `lastPageRead`) and reader completion
  (`lastPageRead = pageCount - 1`) have independent `delete_after_manual_read`
  and `delete_after_read` switches. Read-driven deletion skips bookmarks unless
  `allow_delete_bookmarked` is enabled; that check does not restrict explicit
  deletion. `enqueue_reader_ahead` runs after a successful reader page load:
  `downloads.download_ahead` enables it and `downloads.download_ahead_count`
  bounds the following unread chapters in source reading order. Existing
  downloaded/queued/running chapters are skipped, errors may retry, and the
  ordinary enqueue dedupe prevents repeated page loads from growing the queue;
  download workers and image requests never recurse into reader-ahead.
- Chapter page cache (`cache.rs`, `source/mod.rs`): page JSON rows, materialized
  image blobs, validated remote URL/Zip original responses, and OPDS acquisition CBZ files share a persistent
  per-chapter LRU budget. `cache.chapterMaxBytes` defaults to 2 GiB and accepts
  nonnegative integer byte budgets. Collection is always enabled; the former
  `cache.chapterLruEnabled` setting is ignored and omitted from settings responses.
  A zero budget bypasses remote original cache reads and writes. Page rows,
  materialized Image blobs and
  OPDS working archives retain their existing read lifecycle and can be reused
  between requests. Zero also remains a collection target: active leases and the
  five-minute recent-use grace still protect working data, so usage need not drop
  to zero immediately. Cache stats `enabled` means the budget is positive.
  Startup cache reconciliation (`cache::reconcile_all`) runs in a background
  task spawned by `build_app`, so the listener is never held behind it; a
  failure is logged instead of aborting startup. Under the global cache write
  lease it sweeps top-level orphan, `.previous` and `.staging` entries in
  `page-blobs/` and `opds-cbz/`, checking chapter existence inside the lease
  for only the ids found on disk. It then visits only chapters that can hold
  cached bytes (an existing `chapter_cache_state` row, `page` rows, or files on
  disk), skipping any chapter currently held for refresh or eviction, taking
  each chapter's accounting lock across measurement (which also clears crash
  leftovers in `originals/*.staging`), writing nothing when the stored
  breakdown already matches, and committing the changed rows in batches of 128.
  `GET /api/v1/cache/chapters/reconcile` reports the state, progress and error
  of the current or last pass (kept in memory), `POST` to it starts a recount
  and `POST …/reconcile/cancel` stops one between batches; one pass runs at a
  time. A manual recount skips the orphan sweep, so it never needs the global
  write lease and does not hold back reads behind a running download. Settings
  polls the state once a second while a pass runs.
  Until the startup pass finishes, `GET /api/v1/cache/chapters` and the 60-second
  sweep see the pre-restart accounting. That sweep evicts least-recently-used
  chapters above the soft limit, allowing a five-minute grace period. Page reads and whole-download packaging
  hold a global read lease and per-chapter read lease; refresh takes that
  chapter's write lease, and manual clear takes the global write lease before
  removing page rows and derived assets. Clearing preserves page count and
  reading progress, resets `pages_analyzed_at`, and advances each affected
  chapter's `cacheRevision`, returned with `GET /api/v1/chapter/{id}/pages`.
  `chapter_cache_state` splits each chapter's bytes into page rows, remote
  originals, materialized blobs and OPDS archives (`page_bytes`,
  `original_bytes`, `blob_bytes`, `opds_bytes`; the total always equals their
  sum), so `GET /api/v1/cache/chapters` reports both the per-type `breakdown`
  and a per-source `sources` list alongside usage and errors. The matching POST
  clear endpoint reports actual post-clear usage and accepts an optional
  `{"sourceId": N}` body to clear only one source's chapters; an unknown source
  id is a 400.
- Remote page originals (`cache.rs`, `api/page.rs`, `download/mod.rs`): URL and
  Zip page bytes after source image processing (or Zip extraction), with the
  response MIME, are stored as a staged entry under
  `page-blobs/<chapter_id>/originals/<index>/`. The entry records the source
  identity and a SHA-256 digest; incomplete entries, changed page identities,
  and byte corruption are cache misses. A weakly indexed per-page flight shares
  overlapping reader/download fetches without retaining an in-memory image
  cache. With a positive budget, reader misses persist exact originals;
  download-only misses fetch into the product without adding cache files. Local, Image, and OpdsZip page kinds
  keep their existing storage.
- Finished download cache cleanup (`download/mod.rs`): after the product row
  commits, the server takes the chapter write lease, rechecks the finished row
  and artifact, removes page originals, materialized blobs and OPDS
  acquisition files, reconciles actual bytes, and advances `cacheRevision`
  before broadcasting completion. Source page rows, dimensions, page count and
  reading state remain. Deleting a finished product serializes on the same
  chapter lease and advances the revision.
  Deleting a nonfinished row removes its row and downloaded flag transactionally
  without waiting for an active upstream call; the worker cleans its temporary
  and output files after that call drains, while source page cache assets remain.
  If the product is later missing, a reader encountering a missing materialized
  `Image` blob refreshes source page rows under the chapter write lease.
- Download move (`download/mod.rs:move_product`): when
  `download.move_path` is set (setting table, env
  `SUMIDOKU_DOWNLOAD_MOVE_PATH` overrides), a finished package is moved
  to the path its template renders to. Variables `{source}`,
  `{title}`/`{manga}`, `{author}`, `{artist}`, `{chapter}` (the display
  name including its `source_order` prefix) and
  `{filename}` (the default base name, no extension) each pass through
  `sanitize()`, with empty or unknown variables rendering as `Unknown`.
  A template containing `{filename}` renders the full file name (`.cbz`
  is appended when it lacks a known archive extension); anything else
  renders a directory the default product name is appended under. The
  move creates parents and renames, falling back to copy+remove on
  cross-device targets (a mounted share is normally another filesystem);
  a failed move (mount down, permission, disk full) logs and keeps the
  product at its default location without failing the download. Moved
  rows store the absolute target (a relative template target stays
  relative under `downloads_dir`), so the move target is a shared
  content area: downloading the same chapter again renders the same
  absolute file, overwrites it with identical content or settles onto it
  without repacking, and deletion removes the file only
  once no row references it (an already-missing file counts as
  deleted). Metadata edits only steer future downloads — earlier
  products stay where they were moved.
- Page blobs (`source/mod.rs:materialize_image_pages`): a
  `PageContent::Image` page holds an actor-local rid, so `load_pages`
  exchanges it for PNG bytes in the same call that fetched the page list
  and stores them under `config_dir/page-blobs/<chapter_id>/<idx>.png`; the
  page row keeps just the file name. The reader (`api/page.rs`) and
  downloads (`download/mod.rs:page_bytes`) read the blob; chapter dirs whose chapter row is gone
  are swept by the startup cache reconciliation (`cache::reconcile_all`).
- Downloaded chapters read from the product (`download/mod.rs:pages_from_product`,
  `read_product_page`): a finished download artifact is the preferred reader page source.
  `GET /chapter/{id}/pages` derives the page list from the product (text entries inlined as
  `Text`, image entries as `{"Downloaded": <entry>}`) and
  `GET /chapter/{id}/page/{index}` serves bytes straight from the artifact — no source
  access, so downloaded chapters stay readable offline. CBZ handles go through the shared
  `ZipCache` (version-checked, so atomic re-downloads never serve stale bytes); folder
  products read page files directly. The derived rows are live, never written to the page
  table, so a deleted/moved product falls back to the page cache/source path unchanged.
  A usable finished product remains authoritative when `refresh` is requested:
  explicit refresh does not change the downloaded chapter's displayed pages or
  images. Refresh rebuilds source page rows only when no usable product exists.
- Page image dimensions (`source/page_dimensions.rs`, migration
  `0015_page_dimensions.sql`): the stored `PageRow` projection carries
  nullable `width`/`height` and an internal `dimensions_checked` marker. Dimensions
  are measured on two paths, both through image 0.25's
  `ImageReader::into_dimensions` (decoder metadata, not full pixel decoding).
  During downloads (`download/mod.rs:fetch_page`), after the page file is
  written, the downloader reads only the first 64 KiB head; if the head is
  inconclusive and the file is larger than the window, it falls back to a full
  read, a read failure leaves the row retryable, and invalid image bytes become
  checked with nulls. During reading (`api/page.rs:get_page`), any page served
  from bytes already in memory is measured and backfilled when its row is still
  unchecked (`persist_measured` adds a `dimensions_checked = 0` guard, so a
  read-path probe never overwrites the download path's authoritative values;
  undecodable bytes stay unchecked and retryable rather than pinned as nulls).
  Page-list loads (`load_pages`) do not fetch or measure images just for
  metadata. Page-row rewrites reset all three fields so changed images cannot
  inherit stale dimensions. `GET /api/v1/chapter/{id}/pages` keeps the existing
  content/index shape and adds top-level `width`/`height` only when both are
  known; text and unknown pages omit the pair.
- Reader page images (`api/page.rs`): `GET /api/v1/chapter/{id}/page/{index}`
  always serves the original image bytes — the earlier `?width=` server-side
  downsample variant cache was removed because the display size changes on
  the client (orientation flips, window resizes), so scaling to the box is
  the client's job (browser `object-fit` scaling in the web reader). A
  legacy `width` query parameter is ignored. Missing metadata takes the
  normal original path. Recency writes on image and page-list read paths
  are best effort and log failures without failing the response. A chapter
  reload (`materialize_image_pages`' wipe) or the startup cache reconciliation
  invalidates cached originals for free. Downloads and finished products
  stay byte-identical to the unmodified pipeline. Local covers still
  downsample to a 600px longest edge on cache miss via
  `source/downsample.rs:downsample_jpeg`.
- Page descriptions (`source/mod.rs:fetch_page_descriptions`): per the
  Aidoku contract a page with `has_description` and no inline
  `description` gets its text from the source's `get_page_description`, so
  `load_pages` fetches it in the same pass that materializes image pages
  and stores it in the page row's `description` field. A failed
  description export fails the whole chapter load, same as image
  materialization. The reader renders a flagged page with a description
  as a text page (`webui/src/pages/ReaderPage.tsx:pageText`); downloads
  keep reading only the page `content`.
- Image processors: when a source exports `process_page_image` /
  `process_cover_image`, `fetch_page_image` / `fetch_cover_image`
  (`source/mod.rs`) pass the fetched response through the actor
  (`SourceHandle::process_page_image`) and replace the bytes with the
  returned PNG — for the reader, downloads and the cover endpoint alike. The processor input follows AidokuRunner's `store(value:)`
  semantics: bytes the host can decode arrive as pixels, so width/height
  and canvas composition work (jmcomic-style descrambling depends on it)
  and `ImageRef.data()` returns a PNG re-encode; bytes the host cannot
  decode arrive raw (`ImageRef.data()` returns them byte-for-byte), so
  sources with encrypted-at-rest images can decrypt them. A source may
  also return the input image unchanged (jmcomic's unscrambled chapters
  and GIF pages do); the actor then yields the input pixels, or the raw
  bytes when they were never decodable. Cover caching is unchanged: the
  processed bytes are what the on-disk cache stores.
- Browse/home covers are proxied through
  `GET /api/v1/sources/{id}/image?url=…` (`source/cover.rs:get_source_image`):
  only http/https URLs are accepted and the response goes through
  `fetch_cover_image` (so a declared cover processor runs) without a disk
  cache, so a hotlink-protected host sees the source's `get_image_request`
  headers exactly as on the detail and reader paths. The response is
  browser-cacheable for 7 days (the URL addresses the image) and carries an
  ETag, so an expired entry revalidates with a 304.
- Manga covers (`source/cover.rs`): `GET /api/v1/manga/{id}/cover` serves a
  disk cache (`covers_dir/<id>` plus an `<id>.content-type` sidecar) and
  refetches `manga.cover_url` through `fetch_cover_image` only when the
  file is missing or `last_fetched_at` is newer than its mtime. Local covers
  are downsampled to fit a 600px longest edge; their cache hits also require
  an `<id>.variant` sidecar matching the current transform, so unversioned
  original-size artifacts cannot bypass the cap. The cache is an LRU over
  mtime: a hit touches the file (the new mtime stays at or after
  `last_fetched_at`, so freshness is unchanged), and past
  `SUMIDOKU_COVER_CACHE_MAX` covers of manga outside the library are evicted
  before any library cover, least recently served first.
  `GET /api/v1/cache/covers` reports entry count, bytes (bodies plus sidecars)
  and the configured cap; `POST /api/v1/cache/covers/clear` removes every
  cached cover file, after which a cover re-fetches on its next view.
  `GET /api/v1/manga/{id}/covers/alternates` calls the source's
  `get_alternate_covers` with the stored manga row and returns the URL
  list, 501 when the source does not export it.
  `PUT /api/v1/manga/{id}/cover` `{url}` persists a pick to
  `manga.cover_url`, hands the cover column back to the entry's own source
  and deletes the cache files: the freshness key is `last_fetched_at`, which a
  user pick must not move, so without the delete the stale bytes keep serving
  and the pick never takes effect. The write also records ownership, by source
  key, in the cover lock: the bytes then take the source image chain rather
  than the direct-URL path a tracker or manual cover needs, and a later refresh
  cannot overwrite the pick. Reselecting the cover an entry already owns stamps
  nothing, so the selection stays journal-idempotent.
  The web UI versions cover `<img>` URLs with the manga's `cover` string
  (`webui/src/api/client.ts:coverUrl`), so a changed cover is a new URL: a
  `?v=` request is cacheable for 30 days, an unversioned one or any local
  cover (whose file can change under the same `cover` value) for 1 day.
  Every cover response carries a strong ETag over the served bytes and
  answers a matching `If-None-Match` with 304. The detail page's picker
  (`webui/src/pages/manga/CoverPickerModal.tsx`) grids the alternates
  through the source-image proxy above.
  A cover matched from a tracker or typed by hand becomes the entry's
  `cover_url`; for a local entry that URL now replaces the on-disk cover:
  `get_cover` serves the local pipeline only while no external cover lock is
  recorded, and otherwise fetches the stored URL directly instead of
  resolving `cover.png` or the first page. The external bytes never pass
  the local downsample, so they are cached without the local transform
  variant, and unlocking the field returns the entry to its own file.
- Metadata locks and matching (`metadata.rs`, `api/metadata.rs`,
  `tracker/metadata.rs`, migration `0036_metadata_locks.sql`): an entry's
  metadata stays in the `manga` row, and external writes are expressed as
  column-level locks rather than a second store. `manga.metadata_locks` is a
  JSON object keyed by camelCase field name (`title`, `authors`, `artists`,
  `description`, `tags`, `status`, `contentRating`, `cover`) whose values are
  `{provider, remoteId?, appliedAt}`. `provider` is `tracker:<anilist|mal|bangumi|mangabaka>`,
  `source:<source key>` or `manual`, so the lock doubles as provenance. A
  source is named by its natural key (`source.key`), never its instance id: the
  map travels through backup documents and sync events, where an id would name
  a different or absent source on the target. The wire reference a client
  sends is still `source:<id>`, resolved to the key when the lock is written;
  the UI labels a lock by looking the key up in the source list. A locked
  column wins over the source: `store/manga.rs:upsert_from_source` wraps every
  lockable `ON CONFLICT DO UPDATE` assignment in
  `CASE WHEN json_extract(manga.metadata_locks, '$.<field>') IS NOT NULL THEN manga.<column> ELSE excluded.<column> END`,
  so an entry refresh, a scheduled update and a backup restore keep the
  value, while unlocked columns still follow the source. Backups carry the
  map (`metadataLocks` on the exported entry) and a document without one
  leaves the target's locks alone. A metadata write reads the lock map
  before changing it, so `apply`, `restore`, the PATCH metadata block and the
  cover pick run in `db::begin_write` (`BEGIN IMMEDIATE`): upgrading a
  deferred transaction that already read would fail with
  `SQLITE_BUSY_SNAPSHOT`, which `busy_timeout` does not retry. A refresh that
  journals a new version commits the row and its events in one write
  transaction. Reads are unchanged: `manga_json` and
  `manga_json_batch` add a `metadataLocks` object built from the column, and
  the aggregate search, OPDS and reader responses are untouched. `trashed_at`,
  `url` and `viewer` are deliberately not lockable.
  The lock map is journaled like the values it protects: the
  `journal::MANGA_STATE` snapshot in `sync/journal.rs` includes `metadataLocks`,
  and `store/manga.rs` writes the journal row in the same transaction as
  `set_metadata`, so a peer applies values and provenance together.
  `GET /api/v1/manga/{id}/metadata/preview?provider=<ref>&remoteId=<id>`
  fetches the remote record — tracker services answer through
  `TrackerService::metadata`, a default trait method that errors with
  "metadata is not supported by this tracker" (all four providers implement
  it; a `source:<id>` wire reference resolves the id to the source key and
  fetches a fresh `get_manga_update`
  through the source runtime) — and returns
  `{candidate, linked, fields}`. A tracker whose detail endpoint is public
  reports `metadata_is_public()`, so MangaBaka previews work without a login;
  the other three read their record with an OAuth token and answer
  `NotLoggedIn` themselves. Each field carries the current value, the
  incoming value, `selectable` (false when the remote has no value or the
  type cannot be applied), a `reason` and `alternatives`: the title spellings
  the record offers, and for the fields that name people (`authors`, `artists`)
  every other spelling the provider records, under the provider's own label.
  A title alternative's `value` is a string and a names alternative's is a
  list. The providers differ in where those spellings come from: AniList's
  staff records carry a native and a latin `full` name, so the native list is
  the default and a `Full` list is offered whenever it differs. Bangumi's
  people fields are read from the structured staff list
  (`/p1/subjects/{id}/staffs/persons`, paginated 100 at a time), where each
  record carries the positions it credits — 作者/原作/脚本 (2001/2007/2010) as
  authors, 作者/作画/插图/人物原案 (2001/2002/2003/2009) as artists, mirroring
  komf — and the person's `nameCN`; the Chinese spelling is the default and the
  `Original` spelling the alternative. The infobox listing is the fallback for
  records the staff list credits nobody on: there `localized_names` rewrites the
  infobox names through the staff endpoint's `(name, nameCN)` pairs, keeping the
  original spelling for names it cannot spell differently, and the `Original`
  alternative carries the infobox listing. The staff read is best-effort — a
  failed one leaves the infobox listing in place instead of failing the match.
  A field no spelling changes offers no alternative. The user
  picks another list per field. `linked`
  reports whether a `tracker_link` for that provider and record already
  exists. Matching and editing are library features: preview, apply, restore
  and metadata edits through PATCH answer 409 `not_in_library` for an entry
  that is not shelved, while `updateStrategy`/`incognito` keep working on any
  entry. Local sources are exempt — their entries are the user's own files and
  are editable without a `manga_user` row. `POST …/metadata/apply` takes `{provider, remoteId, fields, values?, bind?}`:
  `fields` is required and non-empty, the server refetches the record, and
  `values` overrides a confirmed field: `title` must still be a variant that
  record offers, while any other field takes the user's edit, validated by
  `metadata::parse_value`, with null or an empty list clearing it. A single
  transaction writes the values, stamps locks for exactly the
  applied fields and, for tracker references with `bind: true`, upserts the
  `tracker_link` through `tracker/dao.rs:upsert_link_tx`. An applied `cover`
  invalidates the disk cover cache, and a tracker-sourced cover is fetched
  with `fetch_direct_image` (a plain outbound GET) instead of
  `fetch_cover_image`, so a source's cover processor never rewrites another
  provider's image. `POST …/metadata/restore` unlocks the listed fields (or
  every field when the body is absent or `fields` is omitted) and, with
  `refresh: true`, immediately re-fetches the source metadata under the
  remaining locks. `PATCH /api/v1/manga/{id}` still accepts
  `updateStrategy`/`incognito`, and now also accepts the eight metadata
  fields (written with a `manual` lock) plus `metadataUnlock` (a field list),
  which is how the edit dialog saves manual values and drops single locks.
- Library updates (`update/mod.rs`): serial per source, at most 3 sources at
  once, broadcasting progress as `UpdateEvent`s. The global
  `library.skip_titles` setting defaults to `hasUnread`, `completed` and
  `notStarted`; `library.refresh_metadata` defaults to false;
  `library.update_interval_hours` falls back to config
  `update_interval_hours` (default 0 = never); and
  `library.excluded_update_categories` defaults to an empty array of category
  ids.
  The admin can read and write all library settings. Migration
  `0016_excluded_update_categories.sql` originally converted per-user legacy
  `category.include_in_update = 2` ids; after migration 0019 only the admin's
  setting remains. Selection keeps `update_strategy = Never` and the admin's
  exclusion list: a title whose categories overlap that list is skipped. The
  category API does not expose or consult `include_in_update`;
  `PATCH /api/v1/categories/{id}` with any `includeInUpdate` field answers 400
  and names the owner setting instead. The web UI exposes all update controls
  to the admin. A manual `POST /api/v1/update/fetch`
  with a `categoryId` ignores that category in the global exclusion list,
  matching Aidoku's behavior when pulling a specific category. The skip
  predicates are evaluated against the admin's `chapter_user` rows:
  `hasUnread` skips when any chapter has no read row (a missing row is
  unread), `notStarted` skips when the admin has no read chapter (including a
  title with no chapters), and `completed` skips status 2. A source schedule
  (`next_update_is_fallback = 0`) skips while its stored `next_update_time`
  is in the future. A fallback schedule (`= 1`) instead tests
  `chapters_last_fetched_at + the current effective interval`, so shortening,
  lengthening or disabling the interval takes effect without rewriting old
  manga rows; interval 0 is immediately due. The stored next update time is
  still advanced after success for the next source round trip. Manual fetches
  and the scheduled run both use the admin's library and auto-download rules.
  Each update reloads `auto_download_new_chapters`, `auto_download_limit` and
  the download filters. `library.excluded_download_categories` is the single
  admin category exclusion list; migration
  `0020_excluded_download_categories.sql` converts only the admin's legacy
  `include_in_download = 2` ids and preserves an existing new setting. Legacy
  `include_in_download = 1` include-only categories cannot be represented by an
  exclusion list, so any such row also forces `auto_download_new_chapters` to
  `false`; review and reconfigure the exclusions and automatic downloads before
  re-enabling them. Category REST responses omit `includeInDownload`, a PATCH
  carrying it answers 400 and names the new setting, and backup remains its only
  portable tri-state representation. REST and sync deletion remove the id from
  both owner-scoped exclusion arrays in the same transaction, so a reused id
  does not inherit the deleted category's exclusions. Exclusions affect only
  update-driven automatic downloads, never an explicit manual enqueue. With
  `downloads.auto_skip_manga_with_unread`, the unread query excludes the
  current `new_ids`, so only pre-existing unread chapters block and a missing
  progress row counts as unread. `downloads.auto_ignore_reuploads` removes
  candidates whose number is below the previous latest chapter number; it does
  not alter `new_ids`, update counts, unread state or notifications.
  The scheduler checks due every 60s and reloads the interval instead of
  capturing it at construction, so setting changes need no restart. A scheduled
  union stamps `library.last_scheduled_run_at` in `server_state` at start and
  finish; due uses that persisted timestamp and is immediate when no scheduled
  batch has run. Every finished batch also stamps
  `library.last_update_finished_at` there, which the summary reads for `last_run_at` while its in-memory value is empty after a restart;
  the scheduled clock is its fallback on a database that has not finished a
  batch since. Manual batches still stamp the summary's `last_run_at` for
  reporting, but never the scheduled-only clock, so
  they cannot postpone the union. Restarting the process does not defer a due
  union by another interval.
  Each manga fetch also reloads refresh/interval. WASM receives the refresh
  flag as `needs_details`; details returned by WASM, local or OPDS are
  upserted only when it is true. Before that upsert, the write transaction
  re-reads the current update strategy, so a Never set during a slow fetch is
  not overwritten by the pre-fetch snapshot. On success, only a returned
  `Some(at)` different from the pre-fetch value is a new source schedule: it
  is stored with `next_update_is_fallback = 0`. None or an exact echo of the
  old value means no new source schedule: a positive interval stores success
  time + interval hours with the flag 1, while interval 0 stores NULL with
  the flag 0. Other detail-upsert paths preserve provenance when the
  timestamp is unchanged and reset it to 0 when the timestamp changes; the
  update transaction's final write stores the resolved provenance. The same
  transaction reconciles chapters and stamps `chapters_last_fetched_at`; a
  failed fetch or persistence pass does not advance either timestamp. A
  rejected absent/empty chapter list rolls back the whole transaction and
  counts the manga as failed so the next scheduled run retries; manual chapter
  refresh answers 502 `empty_chapter_list` (or a terminal NDJSON error event
  with the same code), keeps the stored list, and the web UI refetches that
  list instead of keeping streamed placeholders. Events
  and the summary carry the fetch's owner. The SSE stream and
  `GET /api/v1/update/summary` present manual and scheduled updates to the admin.
- Source instances (`state.rs`): a `SourceHandle` actor spawns lazily on
  first use (`get_handle`) and lives in a registry keyed by source id;
  concurrent spawns for the same source collapse to the first arrival.
  Instances leave the registry on package update/uninstall
  (`evict_source`) and through an idle sweep (`run_idle_eviction`, wired
  in `build_app` like the update scheduler): every 60s it removes entries
  whose `last_used` — stamped at spawn and refreshed on every `get_handle`
  hit — is older than `source_idle_evict_minutes` (default 30; `0` or
  negative disables the sweep). Idle candidates are filtered under the
  read lock, re-checked and removed under a short write lock, and shut
  down outside the lock via the same `Arc::try_unwrap` courtesy as
  `evict_source`: an in-flight call keeps its instance until the last
  reference drops, while a new lookup respawns immediately. The sweep
  exists because WASM linear memory only grows — eviction is the one
  path that returns an idle instance's memory to the OS, at the price of
  a seconds-long recompile on the next access. Aggregate pressure has
  its own watcher (`run_rss_monitor`, same 60s cadence, spawned when the
  startup probe reads the process RSS through `sysinfo`, which covers
  every supported OS): above `rss_threshold_mb` (default 1024 MiB; `0`
  disables) it evicts most-idle-first, re-reading RSS after each
  eviction until the reading drops under the threshold or nothing
  evictable remains. The pressure pass ignores the idle threshold —
  responses stream or land on disk and there is no in-memory page cache
  to drop, so resident instances are the only memory that can be
  returned — and skips instances with outside `Arc` references entirely:
  detaching an in-flight instance frees nothing, and the next lookup
  would respawn a second one while the first still runs. When RSS stays
  over the threshold with nothing left to evict, the monitor only logs
  loudly (`tracing::warn!` with before/after/threshold and the resident
  count); restarting the process stays an operator decision.
  Per-instance `Limits`
  (`crates/wasm/src/runtime/limits.rs`) are server-configured at spawn:
  `wasm_memory_max_mb` (default 128 — Aidoku sources rarely exceed 64
  MiB, but a tighter cap makes `memory.grow` fail and kills the source),
  `wasm_fuel`, `wasm_call_timeout_secs` and `net_body_max_mb`; the
  sleep/net-timeout/js/browser knobs stay hardcoded. Every export call also passes two admission
  semaphores (`crates/wasm/src/runtime/actor.rs:call`): the global
  `call_concurrency` cap, and — only when the source manifest declares
  `config.maximumParallelRequests` — a per-source cap of
  `max(1, declared)` permits built at spawn and held on the
  `SourceEntry`. Aidoku applies the same declaration as
  `max(1, min(config, default))` to page-download groups; stacking the
  two semaphores reproduces the `min(declared, global)` bound while
  undeclared sources keep the global cap alone.
- Network trust boundary: a source's net imports and the server-side
  fetches made for it (covers, page images, the
  `GET /api/v1/sources/{id}/image?url=` proxy) apply no destination
  filter. Loopback, link-local and private ranges — this server's own
  `/api` included — are reachable like any public host. Installing a
  source is the trust decision (like a browser extension), and the image
  proxy's caller-chosen URL is guarded only by API authentication, so a
  deployment with authentication disabled must only be reachable by
  trusted clients. Source credentials stay scoped to their own origin:
  an OPDS catalog's basic auth is attached only to URLs with the
  catalog's origin (`internal/opds_source/mod.rs:Catalog::request`).
- Outbound requests pass a `NetPolicy` (`source/routed.rs:SumidokuNetPolicy`):
  direct, per-domain relay, or a global proxy, decided per host. A direct
  request answered 403/503 with Cloudflare headers first triggers a clearance
  solve through the trawl scrape API (`net.browser_trawl`,
  `browser/trawl.rs:solve_clearance`), ahead of the 429/5xx backoff — in the
  source net imports (`crates/wasm/src/imports/net.rs:perform`) and in the
  server's own fetches alike. The answer's `cf_clearance` and the solving
  browser's user agent are cached per host and replayed on plain direct
  requests: CF binds the cookie to that UA, so the pair travels together and
  the replayed request drops the Chrome-only suite members (Firefox has no
  `sec-ch-ua`) and carries Firefox's navigation `Accept` (no
  `signed-exchange`). A refused clearance is dropped and re-solved once per
  request. Only when no solver is configured or the solve fails does the host
  fall back to the trawl forward proxy (MITM CA in `net.trawl_ca`) and stay
  marked "challenged" — the proxy's browser tiers answer HTML with the
  serialized DOM, which mangles fragment responses that declare no charset,
  so it is the fallback, not the default. `net.direct_domains` opts a host
  out of solving and escalation, `net.relay_domains` routes a host through
  trawl from the first request.
  Set-Cookie on the solved response still lands in the source's cookie jar.
  These server-side fetches — covers, page images and zip pages
  (`fetch_remote` / `http_get`) — bypass the wasm net host, so they attach
  the same per-source `Accept-Language` default themselves (via
  `RoutedClients::get_with` / the image-request builder); a source that set
  its own `Accept-Language` on an image request keeps it, and a source-set
  `User-Agent` likewise wins over the global one
  (`RoutedClients::request_with`, insert-only-if-absent) rather than being
  appended as a second value — Cloudflare reads only the first and 403s a
  duplicated header. The same insert-only-if-absent paths fill the browser
  header suite (`aidoku_wasm::BROWSER_HEADERS`: the `sec-ch-ua` trio,
  `accept`, the `sec-fetch-*` quartet and `upgrade-insecure-requests`), and
  both reqwest builders negotiate HTTP/2 — the user agent claims Chrome,
  and passive Cloudflare checks exactly that coherence of protocol and
  header suite rather than the TLS fingerprint. The suite sits behind a
  per-policy knob (`NetPolicy::browser_headers`, config
  `net.browser_headers`, default on): `sec-fetch-*`'s navigate semantics
  are a mild lie for API/XHR requests, so the knob keeps the honest
  option. The lie also has one hard failure mode, repaired in the source
  net imports (`crates/wasm/src/imports/net.rs:perform`): Django REST
  framework negotiates on `Accept`, and the suite's document-class
  `Accept` turns an API call into DRF's browsable-API HTML page, which
  breaks the source's JSON parse. When a direct 2xx `text/html` response
  carries the `Django REST framework` marker
  (`traits.rs:is_drf_browsable_page` — the marker, never "is HTML", so
  legitimate page fetches are not double-fetched), the request is resent
  once with exactly the headers the host injected stripped from it — a
  source-declared `Accept` stays — which reproduces what AidokuRunner
  sends, since it injects no headers at all. Their response bodies are
  capped as well: covers and
  page images share the net host's `net_body_max_mb`, while zip pages —
  a whole chapter packed into one archive — fall under the higher
  `net_zip_body_max_mb` (default 128 MiB).

## WASM sources (`crates/wasm`)

Aidoku source packages (`.aix`, zip) run in wasmi. One actor per source
(`runtime/actor.rs`) owns the store (`runtime/store.rs`), per-source rate
limiting (`runtime/rate_limit.rs`), and the host functions sources import
(`imports/`), including the HTML DOM helper (`html_dom.rs`) and the Boa
JavaScript engine (`js_engine.rs`) behind the `js` context functions — one
isolated context per ABI descriptor, time- and loop-limited, with no host
access beyond what the ABI exposes. Each instance runs under the `Limits`
from its `SourceConfig` (`runtime/limits.rs`): a fuel budget per
export call, a per-call timeout that fuses and restarts the instance, and
a linear-memory cap enforced through wasmi `StoreLimits` — the server
sets these from its own config when it
spawns an instance, defaulting the memory cap to 128 MiB.
Every export call funnels through the actor's private `call`, which logs
one structured line per outcome — `source`/`op`/`dur_ms`, plus the entry
count on success at info or a sanitized error at warn; guest and reqwest
error text can embed full URLs, so payloads are scrubbed down to the host
and capped before they reach the log.
The `abort`, `print`, `sleep` and `send_partial_result` host functions are
registered under both the legacy `env` module and the newer `std` module
(`imports/mod.rs`).
The net host (`imports/net.rs`) aligns request behavior with the
Aidoku/URLSession host. Response bodies are buffered under a
configurable cap (`net_body_max_mb`, default 32 MiB, decoded bytes —
gzip is counted after decompression): a declared content-length over
the cap fails fast, otherwise streaming reads stop at the cap, and an
oversized body fails the request with the ABI's generic request error
while naming the limit in the source log. `html()` decodes the body by BOM, then
a declared UTF-16 charset, then strict full-document UTF-8 validation, then the
Content-Type charset, then a `<meta charset>` sniff of the first 1024 bytes,
falling back to UTF-8 with replacement (encoding_rs). The UTF-8 validation
outranks a declared single-byte charset on purpose: servers frequently serve
UTF-8 pages under a lying label such as `iso-8859-1`, which would otherwise
decode as windows-1252 mojibake, and the Aidoku host decodes bodies as UTF-8
outright; genuinely non-UTF-8 pages (GBK/Big5) fail the validation and follow
the declared or sniffed charset as before. When decoding still leaves U+FFFD
replacement chars, the document's own charset declaration is recovered from the
decoded text (ASCII-compatible encodings keep the `<meta>` tag readable) and
the raw bytes re-decode once — covering declarations past the sniff window; a
non-UTF-8 page decodes instead of failing the call. gzip, br and deflate
are negotiated and decoded; a source may still override `Accept-Encoding`
itself. Stored jar cookies merge in front of a source-set `Cookie` header
(`jar; source`) instead of being dropped, and a default `Accept-Language`
goes out when the source set none — derived from the source's language by
`default_accept_language` (e.g. `zh` → `zh-CN,zh;q=0.9`, unknown → `en-US`),
standing in for the device locale URLSession supplies on Aidoku; a
multi-language source takes its seeded `languages`/`language` setting first
(the user's pick), then the manifest's list.
The `webview` ABI functions split in two (`imports/js.rs`, `webview.rs`).
The script-running subset is backed by the same Boa engine with one isolated
engine per webview descriptor, separate from `js` contexts:
`webview_load_html` resets the engine (a new document replaces the old
one's state), installs a `window = globalThis` and a `location.href` shim —
there is no DOM, so `document.*` is deliberately absent — and runs the
document's inline `<script>`s in order. External `src` scripts are skipped
(there is no document loader), non-JavaScript `type`s are not executed,
user scripts wrap the page scripts by injection time, and a failing script
is logged without failing the load or the scripts after it.
`webview_wait_for_load` is a synchronous no-op; `webview_eval` /
`webview_eval_async` behave like their `context_*` counterparts under the
same time and loop limits.
The navigation and cookie functions — `webview_load`,
`webview_get_cookies`, `webview_delete_cookie` — run on a trawl browser
backend (`browser.rs`, `browser/trawl.rs`; trawl is an external HTTP
sidecar, Sumidoku ships no browser). With `net.browser_trawl` unset they
return `-1` (`JsError::MissingResult`; the ABI has no "unsupported" code)
and log the function name and reason, so a source relying on them sees the
calling operation fail with a diagnosable line in the source log. With
`net.browser_trawl` pointing at a trawl API URL, every webview
rid maps to one keepPage session named `sumidoku-<source>-<rid>`, created
lazily on first use and deleted (`DELETE /sessions/:id`) eagerly on destroy
— trawl caps concurrent sessions per instance (`BROWSER_SESSION_MAX_ENTRIES`,
default 4), so sessions are never pooled. `webview_load` navigates via
`POST /scrape` (GET only) and waits for the page load event — the
same completion signal as WKWebView's `didFinish` on iOS — and
`webview_get_cookies` reads `GET /sessions/:id/cookies` (HttpOnly included).
`webview_eval` /
`webview_eval_async` both run through `POST /sessions/:id/eval`, which
evaluates in the kept page's main JS context and awaits returned promises —
scalar results come back in their JS string form, objects/arrays as compact
JSON. A 404/410 (session expired, its browser replaced, or retired by an
eval timeout — trawl sessions are in-memory and lost on restart) recreates
the session under the same id and retries the operation once; a duplicate
id on create is adopted (a restarted Sumidoku reuses rid numbers while
trawl may still hold the old session); 409 busy, 429 (registry full) and
503 are single-operation failures like a navigation timeout.
`webview_delete_cookie` has no trawl endpoint and is explicitly
unsupported.
Cookies from the browser session flow into
the source's session jar after every load and on every `get_cookies`,
keyed by each cookie's own `Domain` attribute — that is what makes
webview login work: the source loads the login page, the login completes
in the browser, and the source's plain API requests then carry the
session cookie. `webview_load` only navigates GET requests (trawl's
scrape API is GET-only; iOS would load the full URLRequest) and a non-GET
request fails with `-1` and a log line rather than silently degrading.
`webview_set_rule_list` (content blocking) stays explicitly unsupported.
An invalid
webview rid maps to `-4` (`InvalidHandler`), and webview and js-context
rids are not interchangeable.
`send_partial_result` payloads are decoded per in-flight call and pushed
to streaming callers (`SourceHandle::get_home_streaming` /
`get_search_manga_list_streaming` / `get_manga_update_streaming`); home
partials pass through the upstream title-upsert accumulator (`partial.rs`)
so consumers receive index-addressed events, and an empty final layout
falls back to the accumulated partials, while search and manga-update
partials forward each decoded `Manga` as-is (a full snapshot per event,
matching upstream's `partialMangaPublisher`). Calls without a streaming
caller discard partials, as before. The `canvas` ABI (`imports/canvas.rs`)
is rendered by
tiny-skia: a context is a premultiplied-RGBA pixmap plus a current
transform, and images live in the same store as straight RGBA8 buffers
(`runtime/store.rs:ImageData`), converted at the boundary. `fill` /
`stroke` take postcard-encoded `aidoku::canvas::Path` / `StrokeStyle`
payloads, `set_transform` reassembles the source-side decomposition as
translate·scale·rotate (the ABI's radians become tiny-skia's degrees),
and `draw_image` / `copy_image` blit through a bilinear pattern fill
whose transform maps image space onto the destination rect. Text is laid
out glyph by glyph from `ttf-parser` outlines with no shaping or kerning,
placed as AidokuRunner places it (`CTLineGetImageBounds`): `(x, y)` is the
top of the text, so the baseline moves down by the rendered line's
glyph-bounding-box height and a string with descenders sits one descender
lower. Fonts come from a process-global `fontdb`
(`fonts.rs`): an embedded DejaVu Sans (`assets/`, Bitstream Vera license)
is the fallback that keeps Docker/headless hosts working, system font
directories are scanned once for coverage (notably CJK), and `load_font`
fetches over the source's own net policy into the same database.
`new_font` matches AidokuRunner's `UIFont(name:)`: an exact PostScript-name
or family match wins, and a name matching nothing fails with `invalidFont`
(-10) instead of silently falling back; `system_font` always resolves,
falling back to the embedded face when no match exists. Canvas RIDs follow
the normal `destroy` lifecycle, and the host
consumes them eagerly wherever a result must outlive the actor call:
`SourceHandle::take_page_image` encodes an image rid to PNG and drops it.
The one exception is the encoded copy `get_image_data` hands to
`ImageRef::data()` (`runtime/store.rs:ImageCopy`): the guest's `read_buffer`
never calls `destroy`, so `imports/std.rs:read_buffer` frees that rid itself
once a full read has copied every byte into guest memory.
The `std` host's `parse_date` (`imports/std.rs`) follows Swift's
DateFormatter as AidokuRunner drives it: the format string is translated
token-wise (including `'…'` quoted literals, `S` fractional seconds and
the `X`/`x` ISO-8601 zone offsets real sources use), a date-only string
parses as midnight, an offset carried in the string wins over the timezone
argument, and the timezone defaults to the host's current zone
(`iana-time-zone` → `chrono-tz`) when absent, `current` or unparseable.
chrono parses English month names only, so locale support is a
substitution table covering the locales sources actually pass (es, it, pt,
tr, fr, id, ar and the CJK numeric 月/월 forms); month names in other
locales, localized digits such as Eastern Arabic numerals, and localized
weekday names stay English-only.
`source.rs`
loads and validates packages; `package.rs` reads the `.aix` zip layout
(`Payload/source.json` manifest, `Payload/main.wasm` payload, optional
`Payload/icon.png`) into memory without extracting. The server scans the
`sources/` directory under `config_dir` for `.aix` files and extracted
source directories alike; both register the same way, with `wasm_path`
pointing at the `.aix` or the directory's `main.wasm`. An `.aix` icon is
written next to the package as `<name>.png` so installed sources serve
`/sources/{id}/icon` the same way the directory scan's `icon.png` does.
Uninstall (`DELETE /api/v1/sources/{id}`) removes the on-disk package
with the database row — the source directory, or the `.aix` plus its
`<name>.png` sidecar, only ever paths inside `sources/` — so a later
directory scan cannot re-register a deleted source; OPDS instances have
no package and only lose the row.
Registration also resolves the source's dynamic base URL, mirroring the
`try? await runner.getBaseUrl()` in AidokuRunner's `Source.init`: when the
payload exports `get_base_url` a throwaway instance answers it (carrying
the stored defaults and cookies, empty on a fresh install — the Runner
resolves before `register(defaults:)`, so the source sees the previously
registered values) and the result lands in `source.base_url`; a missing
export, a failed call or an unparsable URL only logs a warning and the
manifest's static `info.url` stands instead. That column is the truth
source every consumer reads — the synthesized base-URL setting's
candidates and seeded default, the login-host fallback, the `baseUrl`
DTO — so the settings list and the fallback never disagree.
The `languages` column stores language codes only: object-form manifest
entries (`{"code", "isDefault"}`, accepted by `source_languages`) are
normalized at registration — every consumer (the source DTO,
`Accept-Language` derivation) decodes `[String]`, while `isDefault` is read
from the manifest text by the synthesis/seeding path.
Static package files (`source.json`, `settings.json`, `filters.json`) are
read by the same helper: directory sources from next to `main.wasm`, `.aix`
sources from `Payload/` inside the zip without extracting. Only declared
dynamic exports are called: when `get_settings`, `get_filters` or
`get_listings` is absent, the corresponding merge uses static package data
without a source call. Source settings
(`GET/PUT /api/v1/sources/{id}/settings`) merge the static `settings.json`
with the dynamic `get_settings` export — static first, dynamic appended,
matching AidokuRunner's `staticSettings + getSettings()` — deduplicated by
leaf key with the first occurrence kept (AidokuRunner shows duplicates;
Sumidoku's rule is the same one the synthesized settings use). The static
Aidoku schema (flat, camelCase) is normalized
to the nested shape the dynamic export produces (`api::settings`), so the
API and web UI see a single contract.
`GET /api/v1/sources/{id}/filters` (`api/mod.rs:get_filters`) merges the same
way — static entries from the manifest's `filters` array (or `filters.json`
when the manifest declares none) first, the dynamic `get_filters` export
appended — and the static filter schema (flat, camelCase, `id` optional) is
normalized to the flat snake_case shape the dynamic export produces
(`api::filters`): `id` derives as `id ?? title ?? type`, Aidoku's static-filter
decode (without it every id-less filter shares an empty id, and the web UI's
id-keyed state and React keys overwrite each other); the capability keys map
camelCase to snake_case (`canAscend`→`can_ascend`, `canExclude`→`can_exclude`,
`isGenre`→`is_genre`, `usesTagStyle`→`uses_tag_style`,
`hideFromHeader`→`hide_from_header`, `defaultIncluded`→`default_included`,
`defaultExcluded`→`default_excluded`); and each variant's absent fields come
back null. Dynamic exports pass through untouched — the server is the single
authority for the shape. Defaults are seeded into
`source_setting` with UserDefaults `register(defaults:)` semantics: every
seed also records the default in the row's `seeded_value`, and a later seed
(a source update, or the next `get_settings` fetch) rewrites the live value
only while it still equals the previously seeded default — user-set values
are never overwritten, while untouched defaults (including the base URL)
track the new package. Rows written before the column existed carry a NULL
`seeded_value` and are treated as user values; a live value that merely
equals the seeded default counts as untouched (a materialized row cannot
tell an explicit set-to-default apart from never-touched; AidokuRunner's
registered-defaults model can). Seeding happens
for the language, base-URL and `settings.json` defaults at install/reset, and a
dynamic source's `get_settings` defaults on every successful fetch,
mirroring AidokuRunner's `register(defaults:)`. The rules match
`loadSettingsDefaults`: recurse `group` and `page`, fall back to the first
value for `select` and `picker`, and treat a `switch` without a default as
`false`. A source whose `source.json` sets
`config.allowsBaseUrlSelect` and ends up with more than one base-URL
candidate gets a synthesized base-URL `select` (key `url`) prepended to the
list, mirroring AidokuRunner's extra settings: the candidates are the
persisted `source.base_url` prepended to the manifest's `info.url` +
`info.urls` (skipped when already present, the Runner's dedup), so a
resolved dynamic value leads the list and is the default, and an untouched
`url` value tracks each re-resolution while a user-picked mirror survives
updates; a source declaring
more than one language gets a synthesized language setting (key
`languages`, or `language` when `config.languageSelectType` is `single`)
  prepended ahead of it, with the default from each language's `isDefault`
  (AidokuRunner picks the device-language intersection; the server has no
  device locale, so it falls back to the first). A synthesized setting is
  skipped when the source already declares the same key, so the list never
  shows two entries keyed alike.
Saving settings restarts a running instance with the
new defaults and then delivers every repeated `?notify=` query parameter to
`handle_notification` in order; the web UI collects the `notification`
string of each changed setting that declares one, mirroring Aidoku firing
it on every change. `POST .../notify` delivers a notification without a
restart — the `Button` setting's press semantics — and the web UI renders
Button settings as working buttons wired to it (a Button without a
`notification` string has no action and renders disabled, same as Aidoku's
no-op). A changed setting's `refreshes` entries map to client-side query
invalidations, Aidoku's `refresh-*` notifications: `settings` refetches the
source settings, `filters` and `listings` the respective queries, and
`content` the source home. In the web UI a `Link` opens in a new tab when
`external` is set and in the current tab otherwise (Aidoku's system browser
vs in-app Safari view), and a `Page` renders its `info` line and URL `icon`
alongside the title.
`POST .../settings/reset` clears the
overrides and re-seeds package defaults; `POST .../login/basic` runs the
source's `handle_basic_login` and, on success, persists the credentials and
a `logged_in` marker into `source_setting`; `POST .../login/web`
(`api/login.rs:web_login`) takes the login host's cookies pasted by the user
(a browser SPA cannot read third-party cookies, so there is no automatic
path), persists `<key>.keys` / `<key>.values` / `<key>.ls.<lsKey>` first —
Aidoku's store-first order, and the wasm host pre-seeds the same pair into
the running instance so the source can read them back via
`defaults_get_map` during the call — then runs the source's
`handle_web_login` when exported (a veto answers 502, a source without the
export simply stores), marks `<key>="logged_in"` (empty cookies clear the
marker and the host's cookie rows instead), upserts the cookies into
`source_cookie` under the login page's host (resolved from the setting's
`url`, the default pointed at by `url_key`, or the source `base_url`) and
restarts the instance. Persistence is synchronous SQL rather than the sink
channel: the restart right after would read stale rows from the
not-yet-flushed batch writer. `POST .../login/logout` prefix-deletes
`<key>` and all `<key>.*` children and clears the login host's cookie rows
only when the setting declares `clear_cookies_on_log_out` or the request
passes `clearCookies` (falling back to the whole jar when the host cannot
be resolved), then restarts. `POST .../cache/clear` drops the
source's cookies and restarts the instance. Per-source state spans two
tables: `source_setting` (defaults and login credentials) and
`source_cookie` (cookies keyed `(source_id, domain, name)`). A running
instance's cookie jar reports changes through a `CookieSink` to a batch
writer, so a login session survives the restart that follows a settings
change.

`method: "oauth"` logins (`api/oauth.rs`) reproduce Aidoku's app-layer flow
with a manual callback step — a browser SPA cannot intercept the
custom-scheme redirect sources bake into `redirect_uri` /
`callback_scheme`. `POST .../login/oauth/start` resolves the authorization
URL from the setting's `url` (or the default pointed at by `url_key`) and,
when `pkce`, persists a 128-char unreserved-set verifier at
`<key>.codeVerifier` and appends `code_challenge` (unpadded base64url
SHA-256 of the verifier) / `code_challenge_method=S256` /
`response_type=code` to the query; the web UI opens it in a new tab.
`POST .../login/oauth/complete` parses the pasted callback URL: with `pkce`
and `token_url` it POSTs
`grant_type=authorization_code&code&code_verifier[&redirect_uri][&client_id]`
— parameters not percent-encoded, `redirect_uri` / `client_id` captured
from the authorization URL's query — to `token_url` and stores the raw
response body at `<key>` regardless of status (Aidoku stores whatever the
endpoint answers); otherwise it stores the callback URL string at `<key>`
and fires the setting's notification (best-effort, matching Aidoku's
log-and-continue). Either way the instance restarts so the source reads the
new value, and the shared logout's prefix delete already covers
`<key>.codeVerifier`.

`vendor/aidoku` is the vendored upstream `aidoku` crate with the `imports`
feature. It tracks upstream; local fixes don't belong there.

## Web UI (`webui`)

Vite 8 + React 19 SPA, TypeScript. `src/pages` are the routes,
`src/components` shared pieces, `src/api` the REST client,
`@tanstack/react-query` for server state. `npm run check` is
`tsc --noEmit`, and `npm test` runs the Node test suite. The build lands in
`webui/build` and the server embeds it (see above). The installable PWA shell
uses `vite-plugin-pwa`'s `generateSW` strategy. Precaching covers only the built
JavaScript, CSS and HTML plus the web manifest and install icons; API requests
and manga media are network-only at the service-worker layer, and `/api` and
`/opds` navigations bypass the SPA fallback. Both disk and embedded serving
return `Cache-Control: no-cache` for `/sw.js` and `/manifest.webmanifest`, while
hashed assets and other responses keep their existing cache policies. The
Workbox MIT notice is served at `/licenses/workbox.txt`. The worker registers with
`registerType: 'autoUpdate'`: a new worker skips waiting and claims open clients, so
a deployed update reloads every open tab on its own, with no confirmation prompt.
This provides installation and an application shell, not
offline chapters or offline reading progress.
Typography uses system stacks through `--font-sans`, `--font-display`,
`--font-brand` and `--font-mono`; brand marks use the rounded brand stack,
page-header titles use display serif, and content names and controls stay sans.
Colors, radii, shadows and motion come from `src/styles/tokens.css`: three
surface levels (`--bg`, `--bg-elev`, `--bg-raise` for floating layers), one
set of easing/duration variables, and `--accent-grad` for primary fills.
Route changes render in place with no `.page` entrance animation, view
transition, grid stagger or cover fade/zoom on load: skeletons show while a
query is pending, and content or cached covers paint directly when ready.
Links do not pass `viewTransition`, and `src/styles/app.css` neutralizes the
`::view-transition-*` pseudo tree because React Router persists earlier
view-transition navigations in `sessionStorage` and otherwise replays a UA
cross-fade when history pops back between those paths. A cover card still
hands its cover URL over in router state so the detail page's loading
skeleton shows the art in the hero's position. Motion stays on direct
feedback and overlays: active nav states, card hover zoom (only under
`@media (hover: hover)`), reader page turns (configurable), floating menus
(opacity and `clip-path` only, because they position themselves from
`getBoundingClientRect` before first paint, which a transform would skew),
dialogs, sheets, toasts and the batch bar.
Route handles provide translated fallback document titles, and
`DocumentTitleProvider` appends ` · Sumidoku`. Source, manga and reader pages
replace the fallback with content names through `useDocumentTitle`; overrides
are scoped to the current pathname so a previous page cannot overwrite the next
page's title.

When authentication is on, the
login page takes the admin username + password with an initially empty username
field, browser API requests use the login cookie, CLI clients may send a
bearer header, and any `401` lands on `/login`. Desktop navigation keeps library,
browse and updates at the top level; activity and settings start collapsed and
open on an active route. The browse page keeps cross-source search above its
installed/repository views, with `/search` redirecting to its search view.
Remote source and cross-source searches run on explicit submission; local-source
filtering uses a 500ms debounce. Clearing a source's search box resubmits an
empty query so the unsearched results return without waiting for submission.
Aggregate rating/language/source filters can be
changed before the first query, and the search view's URL changes on submission.
The manga detail page's more-menu reaches metadata through two dialogs that
reuse the same infrastructure instead of adding a separate search surface:
`MatchMetadataDialog.tsx` searches trackers (a linked tracker is offered as a
one-click shortcut) or the aggregate source search, renders the preview diff
with per-field checkboxes, title alternatives, a spelling select on the people
fields and lock provenance, and applies
the selected fields; `EditMetadataDialog.tsx` edits the lockable fields directly
and shows each field's source as follow-the-source, written by a provider, or
manual, with per-field unlock and a restore-to-source action. Both live in
`webui/src/pages/manga/`, share `metadata.css`, and are only offered while the
entry is in the library or its source is local.
Settings sections are linked from the settings group, while mobile keeps the
settings page's own tabs. The settings page shows the admin account and
all management controls; there is no Users page or role-dependent UI. The
System section lists the cover cache above the chapter-page cache: the cover
cache shows cached entries, its entry cap and usage plus a confirmed clear,
while the chapter-page cache shows its automatic LRU budget, usage, last error,
the state of the cache reconciliation with start and cancel buttons,
and a confirmed whole-cache clear. The chapter-page cache's per-source usage
and per-source clear live in a "By source" disclosure that starts collapsed. The reader
appends each page's `cacheRevision` to visible image and preload URLs, and
revalidates the page list on chapter entry so a cache clear cannot leave the
reader pointing at stale image bytes. The downloads page clears finished and
failed entries from its list by refetching the server snapshot; the downloaded
product and offline reading remain available. It groups the list on the client:
running first, then failed, queued with paused, and finished, with buttons that
show one group; rows are drawn 50 at a time, while Select all covers the whole
shown group. Manga chapter actions can
explicitly remove only chapters whose download is finished, individually or
from the batch action menu, and confirm that their server files will be
removed. The reader uses positive known page dimensions (populated during
downloads) as image intrinsic dimensions and continuous/webtoon container aspect ratios,
reserving space before lazy loads; text, unsupported and unknown-dimension
pages get no forced ratio, and paged mode keeps its fixed viewport.
The authenticated SSE connection uses route-owned leases: `AppLayout` owns it
for normal pages, while `ReaderCore` owns it for the full-screen reader outside
that layout. Both routes subscribe to cache invalidation; a finished download
invalidates that chapter's page query and cache-usage stats, while an SSE
snapshot or reconnect invalidates all chapter page queries and cache stats so
resumed image/preload URLs receive current `cacheRevision`. Progress events do
not refetch page queries.
The reader uses positive known page dimensions (populated during downloads and by the
read-path backfill in `get_page`, so a remote chapter reports dimensions from its
second open onward) as
image intrinsic dimensions and continuous/webtoon container aspect ratios,
reserving space before lazy loads; text and unsupported pages get no forced
ratio, and paged mode keeps its fixed viewport. Pages the server has not
measured (remote chapters never downloaded) start without a ratio and get one
from the image itself: the prefetch probe polls `naturalWidth` past the header
parse (`reader/spreads.ts:measureWhenKnown`, capped at 600 frames and probing
the current page too — the browser coalesces its duplicate request with the
rendered image), so pairing and wide-page splitting settle before the image
finishes loading, while the spread `<img>`, the continuous-mode `<img>` and the
probe `onload` still report through `recordMeasured` as the fallback, which only
fills gaps (server values win, unchanged values keep the map identity), so
double-page spreads re-pair when a loaded image turns out landscape without
moving the current page. While the effective URL is in flight the image
paints a centered spinner on its box (`reader__img--loading`, a CSS background,
so there is no wrapper and nothing to intercept taps; the class comes off on
load so it never shows through transparent regions, and
`prefers-reduced-motion` swaps the SMIL animation for a static arc). Paged mode
gives the unloaded image a 64px minimum, since the scale modes that size it
from its content would otherwise leave a 0x0 box. In continuous mode a page
whose size was never measured gets a viewport-tall placeholder until its
dimensions arrive (`reader/spreads.ts:continuousPageClass`): progress counts
pages that enter the viewport, so a stack of 0x0 pages would mark the chapter
read on open. A page image
that fails to load retries once
automatically with an `r=N` cache-buster the server ignores, and latches into a failed placeholder
that keeps the slot's aspect-ratio box
(`reader/PageImage.tsx`, state machine in `reader/pageRetry.ts`, keyed by src
so a component reused for another page cannot inherit a stale failure; the
loading indicator keys on the exact effective URL, so the automatic retry
re-arms it). The retry affordance differs by mode because the paged tap zones
cover the page area and the spread track's transform creates a stacking context
no in-slot z-index can escape, so an in-slot button is unreachable there
(hit-testing it returns the zone): continuous mode keeps the retry button
inside the placeholder (its click stops propagation so it does not also toggle
the toolbar), while paged mode drops the in-slot button and, whenever a page of
the visible spread is latched failed, overlays a retry above the zones
(`.reader__page-retry`) that retries every failed page of the spread at once —
each `PageImage` reports its latch through `onFailed` and a bumped `retryToken`
tells it to reload.
Text pages also offer font-family, font-size and line-height controls persisted
in `sumidoku.reader.typography`; the same style applies to paged and continuous
rendering, and typography changes recompute paged text columns. Reading direction
(`sumidoku.reader.dir`, paged mode only) is a reading-order contract, not just a
tap mapping: it swaps which tap zone, arrow key and bottom-bar side moves forward,
flows paged text columns right-to-left with a matching transform sign
(`reader/readerPrefs.ts`), and mirrors the page slider so page 1 sits on the right.
Direction and reading mode both default to the manga's metadata `viewer`
(source-supplied, or from local EPUB spine / ComicInfo / series.json, with the
per-user `viewer_flags` override already folded into the API response):
RightToLeft/LeftToRight set the direction, Webtoon selects webtoon mode and
Vertical continuous mode. Reader toggles write per-manga overrides in
`sumidoku.reader.dir.<id>` / `sumidoku.reader.mode.<id>` (cleared when they match
the metadata), and the global settings are the fallback for manga whose viewer
carries no corresponding preference. Per-manga overrides exist only for
content-dependent settings — mode, direction, page layout, page scale, stretch,
split and filters (`reader/overrideStore.ts`); personal preferences (canvas
background, tap zones, turn animation, transition page) are global-only, so
changing them in the reader writes the same global key as the settings page.
The override store is self-cleaning: writing the value the resolution would
already produce without an override deletes the key, removing a manga from the
library drops its keys (`clearReaderOverrides` in the mutation's onSuccess),
and a one-time sweep on reader mount (`sweepGlobalizedOverrides`) removes the
per-manga keys the globalized settings left behind. The paged mode also offers a page layout
(`reader/spreads.ts`, ported from KMReader): `double` and `doubleNoCover` pair
pages into spreads in reading order, giving the cover and closing page a blank
mate and always showing landscape pages solo. Blank slots copy their mate's
aspect ratio (KMReader's `blankOf` convention, with a 2:3 fallback while the
mate's size is unknown) and contain-fit inside their half, so the visible page
sits exactly where the joined pair would place it. Inside a spread every image
slot carries an inline aspect-ratio box (`spreads.ts:slotAspectRatio`): the
real dims once measured, the same 2:3 fallback before, so an unloaded page
already occupies its own half instead of collapsing to a zero-size box and
letting the loaded mate sit in the middle until its size arrives. The images
size with `width: auto; height: auto` (`reader.css`), so the box clamps
ratio-preserving and each page hugs its content — a two-page spread joins in
the middle, where explicit sizes would clamp each axis independently and
letterbox a gap between the slots. Spreads carry page indexes, so
progress reporting and the page slider stay page-based while turning moves by
spread; the layout persists in `sumidoku.reader.layout(.<id>)` with the same
override-over-global resolution but no metadata counterpart. Paged spreads are
laid out as one sliding track (after KMReader's PagedReader): the track is a flex
row of viewport-sized spreads inside the zoom wrapper, and a page turn translates
it by a whole spread width (`spreads.ts:trackOffsetPercent`, sign-flipped under
rtl) with a 200ms `cubic-bezier(0.25, 0.9, 0.35, 1)` transition instead of
swapping the content in place.
Each spread is its own scroll container holding a margin-auto inner box, and only
spreads within two of the current one mount their images — distant spreads render
aspect-ratio placeholders, which keeps the track cheap while guaranteeing both
ends of a turn animation are live. Text spreads render their column layout
statically on neighbouring spreads (column 0) and live on the current one. The
animation can be switched off (`sumidoku.reader.anim`, default on,
`0` disables) and `prefers-reduced-motion` always disables it; text pages slide
between columns with the same transition. `sumidoku.reader.turn` selects the
paged turn style: `slide` translates the track and is the default, while `fade`
cross-fades the current spread against the target painted underneath; a stored
`auto` (which used to pick fade on landscape windows) reads back as `slide`.
Under fade a drag drives the outgoing spread's opacity through `--paged-fade`
instead of sliding the track, capped at a quarter while the target image has
not decoded, and the commit completes the fade before the page changes.
Wide-page splitting always
slides. Page turns hold the outgoing spread until every target image has decoded
or failed; after 500ms — 250ms under fade, where the target already sits
underneath — a loading indicator appears over the held spread instead of
revealing an unfinished target. The held spread stays mounted while waiting, so
a slow image cannot blank the canvas or skip ahead through repeated decode waits.
Opening alignment and non-adjacent slider jumps position the track instantly;
only adjacent spread changes slide, so a distant jump never sweeps through
unloaded middle pages.
In continuous/webtoon mode `sumidoku.reader.continuousScale` chooses fit-width
or original measured width, `sumidoku.reader.continuousPadding` sets side
padding (0–40%), and `sumidoku.reader.continuousGap` sets page spacing (0–40px).
`continuousPrefs.ts:continuousPageStyle` applies the spacing outside the page
slot's reserved height, while `continuousImageStyle` sizes the image by its own
aspect ratio, keeping the gap unchanged after dimensions arrive. A boundary turn does not switch
chapters outright (`ReaderPage.tsx:boundaryNav`): with the preference on it
parks the track on a transition page (`reader/TransitionPage.tsx`) naming the
current and target chapter with its scanlator. The page is not an overlay but
a track page absolutely parked on a virtual slot past either chapter end
(`--transition-slot`, -1 or the spread count), mounted only while the first or
last spread is current so forward reading never meets the previous-chapter
page; the ordinary turn translation slides it in, and under fade it takes part
in the fade as the turn's target (`--current` once the commit points at it) or
as the parked layer a drag fades onto (`--under`). A second boundary turn
in the same direction confirms the jump, an opposite turn or Esc cancels it,
and any in-chapter move (`gotoPage`) clears it. With no chapter left in that
direction the same page answers with an end-of-list state (once the chapter
list is fetched) whose confirming turn leaves the reader for the manga page.
The page is on by default and disabled by `sumidoku.reader.transition`
storing `0`; switching it off while parked unparks the track first. Every mode
also offers a pull-to-next-chapter gesture at the
chapter end (`reader/pullNextChapter.ts:PullGestureController`): further input
in the reading-forward direction past the end accumulates a raw pull distance,
and the visible offset is that distance compressed by a rubber-band curve
(`rubber()`, 1:1 at the origin, bounded near 267px), so the content resists
increasingly and never flies off. Releasing past the 96px threshold opens the
next chapter — a wheel pull commits on the crossing event itself and only
counts after the wheel has gone quiet for 250ms at the edge, so fling inertia
can never be read as a pull; a touch/pointer pull commits when the finger
lifts. Reversing the gesture shrinks the pull back, and abandoning it is the
cancel — there is no post-jump undo. Continuous/webtoon pull vertically at the
scroll hard bottom (wheel and touch; `touchmove` turns non-passive once the
pull owns the drag) and render the hint in-flow after the last page with real
padding so it is never a zero-height box; paged pulls horizontally via pointer
drag (the wheel keeps its WheelTurnController → boundaryNav path), and where
the pull starts depends on the transition page: with the page off it starts
right at the last spread — the hint is the track's trailing child, kept
viewport-wide so the spread translation percentages are unaffected and the rtl
row direction mirrors it for free — and jumps in one release; with the page on
the last-spread drag is the plain swipe that reveals it, the pull starts on
the page itself with the progress track inside it, and a pull released
anywhere else only parks the track on the page. The pull adds its damped
offset through the
`--paged-pull` variable so a re-render cannot clobber an active drag, while a
`--dragging` class cuts the turn transition mid-pull and its removal animates
the spring-back. A click trailing a pull (or any real drag) is swallowed before
it can reach the tap zones. Progress paints through inline styles and CSS
variables so a drag never re-renders the reader; only the armed flip is React
state. A committed pull slides the content off for 180ms before navigating.
The gesture requires a next chapter and is suspended while pinch-zoomed. A
text page opts out of the paged pull (its hint strip is not rendered): a text
chapter is a single page, so without the opt-out every drag would arm a
chapter jump mid-reading. Its chapter boundary keeps arriving through the
transition page, and the pull only applies to text chapters in the continuous
modes, where the text is one tall block in the scroll list and the hard-bottom
pull works unchanged.

Paged mode also turns by swipe (`reader/swipeTurn.ts:decideSwipe`, sharing the
pull's pointer listeners): a horizontal drag follows the finger 1:1 — the
track on image pages, the column strip on text pages (the `--text-swipe`
variable composes with the column base the way `--paged-pull` composes with
the spread base, and a `reader__swiping` class cuts the column transition
mid-drag) — and releasing turns through the same `turn()` the tap zones
use when the drag crossed the turn distance, or when flicking at 0.2px/ms with
at least 16px of travel, so text columns, spreads, double-page and boundary
behaviour stay in one place; anything less springs back. The turn distance is
a fraction of the viewport width (`swipeTurnThreshold`: 8%, clamped to 32–56px)
measured at the lift: the drag is 1:1, so 8% of the width is 8% of the page's
own travel, and a fixed distance was either too short for a tablet, where a
horizontal wobble during a scroll carried the page away, or too long for a
phone thumb. There is no velocity projection — the flick gate already answers
the quick swipe, and a projection turned a slow release with leftover speed
into a turn.

Past the content's own end in the drag
direction the follow offset is rubber-banded instead. The drag locks to the
horizontal axis past 8px of travel so vertical wobble never moves the page, but
the lock only decides what follows the finger; the commit may disagree. A
release that locked to y still turns when the spread never scrolled (at most
2px of `scrollTop`/`scrollLeft` on the element under the pointer at
pointerdown) and the travel is clearly horizontal (`rescuesHorizontal`: |dx|
over the threshold and 1.25 times |dy|), so a diagonal the early lock misread
is not lost — a `pointercancel` never rescues, because the browser already used
the gesture. Velocity is measured over the last 100ms of movement (a finger slows before
it lifts, so a whole-drag average under-reads the release), and a second
finger abandons the drag for the pinch. At the last spread of an image page a
forward drag belongs to the pull — once it owns the drag the swipe stays out
of the shared variable — so the chapter end keeps one gesture. A drag suppresses
the click that follows it when the pointer ever left the 10px tap slop,
measured as displacement from the pointerdown point rather than distance
travelled, so a thumb that rolls while tapping still reaches the tap zone while
a swipe that came back still cancels. Swipes need no
next chapter; only pinch zoom suspends them.
Keyboard shortcuts
are mapped in `reader/hotkeys.ts` (pure and unit-tested): ArrowLeft/Right turn
pages in paged mode, PageUp/PageDown and Space/Shift+Space turn pages or scroll
a screen in the continuous modes, Home/End jump to the ends, m toggles the
toolbar, f toggles fullscreen, h toggles the grouped keyboard-shortcut dialog, and
keys aimed at form controls never reach the reader. The toolbar opens visible
and hides itself once after 1 second (`reader/readerChrome.ts:AUTO_HIDE_MS`);
any toolbar, settings, shortcut-help or chapter-list action first, or a pointer
or focus inside a bar when the timer fires, cancels that hide. Each chapter
remounts the reader, so a chapter change shows the bar briefly again. In paged mode the wheel also turns pages (`reader/wheelTurn.ts`):
deltas accumulate past a threshold into one turn per gesture, locked until
200ms of wheel quiet so trackpad inertia cannot flip multiple pages. The paged
tap zones are a configurable layout (`reader/readerPrefs.ts:zoneWidths/zoneAt`,
`sumidoku.reader.tapzones`, paged mode only): `lr`/`rl` keep the default
28/44/28 geometry and only swap which side moves forward, `edge` shrinks the
turn zones to 15%, `kindle` makes the menu a full-width top strip above a
75/25 prev/next split, and `off` removes the zone buttons so every tap falls
back to toggling the toolbar. The hit-test helper and the CSS geometry are the
single source of truth and must change together. The settings panel follows the
app theme, keeps the reading-mode switch that was previously in the toolbar, and
renders those tap layouts as 1:1.414 previews through a small grid sampled from
the same resolver (`reader/TapZonePreview.tsx`), so a preview cannot drift from
the actual tap action. Its legend paints SVG swatches rather than applying
SVG's `fill` to elements with no SVG fill geometry. For text-only chapters the
panel hides image-specific options (page layout, scale, split, stretch, tap zones
and page-turn style), leaving reading mode, direction, animation, transition,
background and typography controls. Scrolling a text chapter hides the paged
groups outright instead of marking them paged-only, drops the original-size page
scale (text has no intrinsic image dimensions) and the image filters group
(filters target page scans, not EPUB text), leaving reading mode, side padding,
page gap, background and typography. The reader canvas background
(`sumidoku.reader.bg`, all modes) is a class on the reader root —
`dark` is the classless default, `gray` matches the app chrome, and `light`
also lifts the dim page-counter and unsupported-page text that assumes a dark
canvas. `auto` is not a class: it resolves through `useResolvedTheme()` so the
canvas follows the app theme (dark under a dark theme, white under light),
reacting live to theme and system preference changes. Paged text columns drop
their card background and paint directly on the canvas, so their colour switches
with the canvas background to stay legible on white. Fullscreen uses the Fullscreen API on the reader root so the fixed
toolbar and settings card move into the fullscreen subtree; the toggle hides
when the API is unavailable (iOS Safari) and Esc exits fullscreen ahead of the
reader's own Esc chain.
Paged page scale (`sumidoku.reader.scale` + `.scale.<id>`, after Suwayomi's
ReaderPageScaleMode) is a `data-scale` variant on the paged container: `screen`
contain-fits (the default), `width` fills the width, `widthShrink` only shrinks
to the width without upscaling, `height` fills the height, and `original`
shows natural pixels. The scrollable modes (width/widthShrink/original) grow the
spread's inner content box past the viewport and let the spread itself scroll —
the zoom wrapper and track stay viewport-sized — while the hugContent modes
(height/original) let an overwide pair scroll sideways the same way; text pages
keep their fixed-height column layout under every scale. The wheel page-turner
leaves the wheel to the scrollable modes, and pinch zoom resets on scale
changes like any layout change.
changes like any layout change. A stretch flag (`sumidoku.reader.stretch` +
`.stretch.<id>`, `1`/`0`) upscales pages smaller than the viewport under the
screen scale via a full-size object-fit: contain box. The c hotkey cycles the
scale modes (`reader/readerPrefs.ts:SCALE_CYCLE`).

Wide-page splitting (`sumidoku.reader.split` + `.split.<id>`, `1`/`0`, paged
mode + single layout only, after Tachiyomi/Mihon's "split double pages") turns
a landscape page into two half-pages in reading order. The split is pure client
navigation: the half-box carries the page's (w/2):h aspect ratio and the same
image renders with `object-fit: cover` + `object-position` to crop each side
(`splitSides` orders halves right-to-left under rtl), so the slider, page
numbers, saved progress and restore all stay in real page indexes
(`reader/splitWide.ts:turnSplit` walks half-steps inside landscape pages).
Mark-read deliberately waits for the LAST half of a split final page
(`splitWide.ts:splitEndReached`), otherwise the first half would already fire
tracker sync and read-chapter download cleanup. Splitting shares the spread
builder's wide-page rule (strictly wider than tall) and the same measured-dims
pipeline, so unknown-dimension pages render whole until `recordMeasured` proves
them landscape and the halves appear without moving the current page.

Custom image filters (`sumidoku.reader.filters` + `.filters.<id>`, after
Suwayomi's ReaderCustomFilter, `reader/filters.ts`) adjust page rendering
client-side: brightness/contrast/saturate/hue sliders, sepia/grayscale/invert
toggles and an RGBA blend-mode tint. `buildFilterString` folds the enabled
entries into one CSS `filter` list carried on the reader root as
`--reader-filter`, and both image paths (`.reader__img` and
`.reader__pg > img`) read the variable, so paged and continuous stay in sync
without per-call-site props; text pages are deliberately excluded. CSS has no
tint-with-blend-mode filter function, so the tint joins the chain last as
`url(#reader-tint)` (kmrs #360): `reader/TintFilterDefs.tsx` defines an SVG
filter whose `feFlood` is clipped to the image's own alpha
(`feComposite operator="in"`) before `feBlend` composites it like
`mix-blend-mode` — the canvas letterbox and transparent page areas are never
tinted, and no overlay div, z-index dance or text-only gate is needed.
Unlike Suwayomi the AUTO canvas background is not re-filtered (Sumidoku has
no page-colour extraction) and filters take per-manga overrides like the
other reader keys. `parseFilters` clamps into the documented ranges, keeps
defaults for fields missing from older stored blobs, and rejects malformed
values and unknown blend modes, so a hand-edited localStorage entry can
never inject an arbitrary `filter` string.

## Known gaps

### Source login: OAuth callback capture

All three `Login` methods (`basic` / `web` / `oauth`) are implemented
(`api/mod.rs:basic_login`, `api/login.rs`, `api/oauth.rs`) and share the
logout endpoint. The remaining constraint is inherent to a browser SPA: the
OAuth callback lands on a custom scheme (or a cross-origin redirect the page
cannot read), so completing a login means the user pastes the redirected URL
by hand; there is no automatic capture path short of a hosted callback for
the rare rewritable `redirect_uri`.

### Source settings: biometric gates and iOS-only page metadata

`authToOpen` (select / multi-select / page) and `authToDisable` (toggle)
gate the action behind iOS LocalAuthentication (device biometrics) in the
Aidoku app. A browser has no equivalent primitive, so the web UI renders
these settings ungated; the flags pass through the API unchanged. Two
`Page` fields are likewise iOS-only: `inlineTitle` only selects the pushed
page's navigation-bar title mode, which has no analog in the web UI's
inline rendering, and a `system` icon names an SF Symbol — URL icons
render, system icons are ignored.

### HTML DOM fidelity vs SwiftSoup

The wasm host builds its DOM with html5ever — a spec-conformant HTML5 tree
builder — and serializes through scraper (`crates/wasm/src/html_dom.rs`),
while Aidoku's host parses and serializes with SwiftSoup (jsoup lineage).
Well-formed documents behave the same under both, but three divergence
classes are known and accepted rather than chased case by case:

- Serialization: `html()` / `outer_html()` output can differ at the byte
  level — void-element form, attribute quoting and ordering, and which
  non-ASCII characters serialize as named entity references versus literal
  UTF-8.
- Tree construction on malformed markup: foster parenting of text inside
  tables, `<template>` contents, foreign content (SVG/MathML), and
  misnested or unclosed tags — html5ever follows the WHATWG tree-builder
  algorithm exactly, while SwiftSoup follows jsoup's, which resolves some
  of these corners differently.
- Entity tables: the set of named character references each engine decodes
  does not line up one to one, and the host `escape` covers only `&amp;` /
  `&lt;` / `&gt;` where SwiftSoup's `Entities` covers the full table. The host
  `unescape` is aligned: it decodes the full HTML5 named and numeric reference
  set (via `html-escape`), matching what aidoku sources expect from
  `SwiftSoup.Entities.unescape`.

These are class-level differences between two engine families, not bugs
with a bounded fix list: byte parity would mean reimplementing jsoup's
serializer and tree-builder quirks wholesale. What sources actually
consume is selector matching plus the `text()` / `attr()` / `data()`
accessors, and those paths are aligned with jsoup semantics — for
`data()` that means script/style elements return their contents and
other elements return `""`, matching jsoup's `DataNode` model for the
direct call (jsoup additionally recurses into descendants' data nodes,
which the html5ever text-node model does not reproduce).

Source authors should therefore never post-process `html()` /
`outer_html()` output with string operations (regex, splitting,
index-of): extract data with selectors and the text/attr accessors
instead. When a concrete source does break on one of these differences,
open an issue naming the source and the page; that case gets fixed on
its own.

## CI/CD (`.github/workflows`)

- `ci.yml`: a paths-filter gates the legs — rust legs (clippy, nextest,
  compile on ubuntu + macOS) skip web-only changes; the web leg (tsc +
  build) skips rust-only ones. The docker leg always runs: it is the only
  check that exercises the embedded web UI, and it smoke-tests `/health`,
  the served `<title>`, and `/api/v1/settings`. The terminal `ci` job
  aggregates every leg (skipped counts as filtered-out, failure fails it);
  branch protection pins `changes` and `ci` because a skipped matrix leg
  never reports its expanded `build (os)` name.
- `release.yml`: a push to `main` touching `Cargo.toml` reads the
  workspace version and skips when that release already exists
  (`workflow_dispatch` is the manual fallback). Builds cross-compile the
  two linux targets, build both darwin targets on `macos-latest`, and
  build the Windows desktop app on `windows-latest` — there a headless
  smoke run of the exe (health endpoint plus the log file a GUI-subsystem
  process must write) gates packaging into the portable zip. The build job
  supplies tracker OAuth credentials through its environment, and `Cross.toml`
  forwards them into the Linux build containers. The pipeline then pushes the
  same multi-arch image to Docker Hub
  (`sumidoku/sumidoku`) and GitHub Container Registry
  (`ghcr.io/sumidoku/sumidoku`), each tagged
  `latest`/`X.Y.Z`/`<major>.x` (e.g. `0.x`), and creates the GitHub release
  with the five archives. The ghcr login uses the run's `GITHUB_TOKEN`, so
  the job asks for `packages: write`. The ghcr package starts private on
  first push and must be flipped to public in the org's package settings
  once — anonymous pulls fail until then.
