# AGENTS.md

Short context for future agents and chat sessions working on this repository.
Keep this file concise: update only the macro areas below when they change.

## What this project is

Rogue Launcher is a minimal Linux game launcher. It gathers Steam, Epic Games and
DRM-free/online-fix games in one GTK 4 grid, launches Windows games through
`umu-launcher` + a system Proton, and downloads covers from SteamGridDB.

Priorities right now, in this order:
1. Online-fix games must launch with the Steam overlay, replicating
   onlinefix-linux behaviour in our own Rust/GTK code (no delegation).
2. The app must open and react as fast as possible: no startup scan, covers
   loaded progressively, persistent tiles, background threads for heavy work.
  The GApplication must be NON_UNIQUE: single-instance D-Bus registration used
  to stall startup for ~20s when another instance still held the name.
3. Big Picture must remain a fast, controller-first presentation layer over the
   same library and backend, never a second app with duplicated logic.
Everything else already works well enough; avoid churn there. No store
accounts, no logins, no game installation/update management.

## Constraints that must not be broken

- Repository text, README, commits and metadata are in **English**.
- The product is **Rogue Launcher**. The window title and About dialog show it;
  no other screen displays the product name. Internal identity:
  `APP_ID = io.github.xBh4ne.RogueLauncher`, matching desktop file/icon names;
  `APP_SLUG = rogue-launcher` for config/data/cache dirs, generated `.desktop`
  entries and logs; `ROGUE_LAUNCHER_*` variables. The CLI binary is
  `rogue-launcher`.
- Custom symbolic icons live in `assets/icons/hicolor/symbolic/apps`: the
  hicolor `index.theme` only indexes `symbolic/apps`, so icons placed in other
  contexts (e.g. `symbolic/actions`) are silently ignored by the icon theme.
  The application icon is `assets/icons/hicolor/scalable/apps/io.github.xBh4ne.RogueLauncher.svg`
  (installed and AppImage scripts read it from there); the site header,
  favicons, manifest icons and OG card reuse the same artwork, so keep them in
  sync when the icon changes.
- The SteamGridDB API key is a **secret**: it lives only in the local config
  (`~/.config/rogue-launcher/config.json`) or `ROGUE_LAUNCHER_SGDB_KEY`. Never
  commit it, never hardcode it.
- The repository is public; keep commits, issues and release notes clean.
- Keep GTK/Libadwaita feature flags at `v4_22` / `v1_9`: CI runs on Ubuntu
  with GTK 4.22 and Libadwaita 1.9, while local dev may use newer versions.
- Tests must be self-contained: never depend on host binaries such as
  `/usr/bin/steam` existing.
- Never inject `STEAM_OVERLAY=1` into Proton launches: it made the overlay fail
  to load (`err 126`). Use `LD_PRELOAD` + `SteamOverlayGameId` (fake app id)
  instead; the overlay is on by default for online-fix games.
- Online-fix games are launched by our own Rust code, reimplementing
  onlinefix-linux: `proton run <exe>` wrapped in the matching SteamLinuxRuntime
  when available, with its exact env (WINEDLLOVERRIDES, WINEDEBUG,
  STEAM_COMPAT_*, Steam overlay via LD_PRELOAD/SteamOverlayGameId). Never
  delegate to external launchers and never use `umu-run` for them.
- Do not set `PROTON_USE_WINED3D` or `PROTON_ENABLE_WAYLAND` to `"false"` (or
  any non-empty value): Proton treats every non-empty string as enabled, which
  forces WineD3D and the native Wayland driver and made online-fix games exit
  without a window. Leave them unset to match onlinefix-linux.
- Imports are **local-data only** (manifests/install logs/folders). Do not add
  account-based or network-required import paths.
- Games without online-fix must keep launching normally; fix handling must be
  automatic but never required.
- Windows components: winetricks is bundled in `third_party/winetricks` and
  runs with the selected Proton's wine. Never bundle Microsoft
  redistributables; winetricks downloads them at runtime. Component
  installation must never prevent a game from launching when it fails.
- Big Picture uses only the existing library, settings, cover cache, launch
  planner and process tracker. Do not add a second database, launcher or process
  monitor.
- Controller support uses the Linux joystick API (`/dev/input/js*`) with no new
  crate. `ROGUE_LAUNCHER_GAMEPAD_DEVICE` is a diagnostic override for
  self-contained tests. Keep controller reading off the GTK main thread. The desktop runs its
  own reader for the center/guide button (`BTN_MODE`, found with
  `JSIOCGBTNMAP`, fallback js button 8); pressing it opens Big Picture even
  before the console page has been built. This reader is created lazily and is
  skipped on a `--big-picture` start, then started when Big Picture is left, so
  a diagnostic FIFO never has two competing readers. It must drain its wakeup
  pipe before polling, or the watch spins. Big Picture keeps its own reader;
  both may open the same real joystick device.
- Big Picture must not rebuild the hidden desktop while it is visible: `Ui`
  defers that work and rebuilds once on exit. Keep the library grid virtualized
  and all backdrops generated and cached on workers.

## Architecture (macro level)

- Rust workspace, edition 2024.
  - `crates/rogue-launcher-core`: no GTK dependency. Handles VDF parsing, Steam/Epic/
    local discovery, executable detection, online-fix detection and overrides,
    Proton discovery, launch planning, settings/library persistence, cover
    providers (SteamGridDB, Steam and the internal others), the cover source
    cache, the pure per-game `InfoView` derivation and winetricks component
    installation.
  - `crates/rogue-launcher-gtk`: binary `rogue-launcher`. GTK4/Libadwaita UI, background
    threads sending `Job`s to the main loop via `mpsc` + a self-pipe wakeup.
    `app.rs` owns the window and job dispatch, `widgets.rs` builds tiles/rows,
    `cover_index.rs` resolves cover files, `asset_manager.rs` edits the
    per-game covers and Big Picture artwork, `thumbs.rs` generates cached
    thumbnails, `animated.rs` decodes animation frames and `cursors.rs` gives
    every actionable control the pointer cursor (text fields keep I-beam).
    `bigpicture/` is the console-style presentation layer (orchestrator,
    cards, virtualized browser, home, detail, settings); `gamepad.rs` reads
    controllers, `backdrop.rs` builds cached blurred backdrops and
    `artwork_fetch.rs` downloads SteamGridDB heroes/logos/icons. Core
    `artwork.rs` owns the asset cache. `game_session.rs` owns each spawned
    game child on a worker and reports its lifecycle.
- The desktop and Big Picture are two pages of one `gtk::Stack` in the same
  window. The console page is hosted in an overlay whose measured child is
  empty and whose page overlay is not measured: its full-window backdrop size
  requests must never become the window minimum, or the desktop cannot shrink
  below the monitor size after leaving Big Picture. `Ui` owns the shared state;
  both modes read the same `Library`, `Settings`, cover cache, `running` tracker
  and launch code.
- Marketing site: `site/` is a static Astro project served under
  `/rogue-launcher/` and deployed to GitHub Pages by
  `.github/workflows/pages.yml`. It reuses the launcher icon, the roaring-lion
  footer mascot, bundled Google Sans and real screenshots; product facts come from `README.md` and `AUDIT.md`
  with no invented claims. Primary download links and the FAQ work without
  JavaScript; JS enhances tabs, copy buttons, the grid video, latest-release
  metadata, Lenis smooth scrolling, Motion-powered hero/scroll reveals and a
  fullscreen original-image lightbox (Back/Esc/browser back, arrows, focus
  restore). Keep Lighthouse at 100/100/100/100 on mobile and desktop: inline
  CSS, preload the responsive AVIF/WebP hero poster, optimize icons through
  Astro, and defer video plus release-metadata requests until idle or user
  intent. `site/PRODUCT.md` and `site/DESIGN.md` document the site surface
  and design tokens.
- State lives in XDG dirs; see `AppDirs` in core. JSON files are written
  atomically; settings file is private.
- Game ids are stable (`steam:<appid>`, `epic:<ns>:<item>`, `local:<folder hash>`).
- Importers return `Game` values merged into the library, which preserves user
  edits and remembers removed ids.
- Launch planning: Steam → `steam -applaunch`, Epic → launcher URI, Windows →
  `umu-run`, Linux → direct exec. The mode is derived, never a user choice:
  store games use their client, local dual builds prefer the native Linux
  executable over the `.exe`, and a Steam or Epic import with an online-fix is
  switched to the direct Proton path instead of the store client. Steam is
  resolved from the configured path,
  `PATH`, the known install directories, or the Flatpak/Snap wrapper, because a
  Flatpak Steam has no `steam` binary and used to fail with "Steam was not
  found". Online-fix scans again at launch time and merges
  `WINEDLLOVERRIDES`.

## Behaviours to preserve when touching code

- Local games: one game per **folder**; rescans add new games and prune vanished
  local folders. Removing a configured root hides its games instead of
  forgetting them (`Library::sync_local_visibility`): entries, edits and
  caches survive on disk, generated `.desktop` entries follow visibility, and
  re-adding the root shows the same games again. A missing game below a
  configured root is pruned; outside the configured roots it is pruned only
  when its parent exists, so an unmounted drive (missing parent) keeps its
  games. Executable detection ignores installers,
  crash/updaters and redistributables. A clear winner is selected automatically;
  when several plausible executables remain the game is imported without a
  guessed executable and the UI asks the user to pick one. The choice is stored
  in the library and reused; a rescan replaces it only if the file is gone.
  Display names come from the folder first, then a readable executable stem for
  generic folders (`Game`, `bin`, `Win64`, ...), and are always editable. The
  folder, display name, independent cover search title, executable and stable
  game id are separate. Renaming a game never renames files or changes its id,
  and automatically updates the cover only when the current cover is automatic.
  The editor's danger zone is local-only: **Remove game** deletes the game
  folder from disk (an optional switch also removes its WINEPREFIX, default off)
  and **Reset prefix** deletes the prefix so it is recreated on the next launch.
  Steam/Epic games have no remove action, and the old hide-only removal is gone;
  `Library::remove_permanent` deletes the entry without adding it to `ignored`.
  Removal does not need the folder to still be listed in Preferences: the
  library's recorded game folder is validated (never `/`, home, a system path,
  a mount point, a configured root or a folder shared with other games), and an
  already missing folder still removes the entry.
- Online-fix: detect markers/DLLs near the executable, parse
  `RealAppId`/`FakeAppId`, build overrides from the current files; user overrides
  win. Reference behaviour comes from `onlinefix-linux`. Photon Launcher
  releases (`OnlineFix.json` or `launch_data.of*` beside `Launcher.exe`) are
  detected explicitly: importer/launch prefer `Launcher.exe` as the entry point,
  and before spawning `Newtonsoft.Json.dll` is copied next to it when missing
  (from the game's managed folder, else the bundled MIT fallback in
  `third_party/newtonsoft-json`, included in the binary) so Wine-Mono can
  resolve it before the launcher's embedded resolver runs.
- Covers: static and animated are stored separately; the UI can switch between
  them. Automatic lookups fetch both kinds for each game: the static cover from
  the configured provider chain (plus Epic catalog art) and the animated cover
  from SteamGridDB with an exact animated-grid request that never falls back to
  static. The global/per-game cover type only chooses which stored kind is
  displayed, falling back to the other when missing; static stays the canonical
  `game.cover` whenever both exist. The animated slot has its own outcome and
  path in `cover_sources.json` (existing animated files are adopted on
  upgrade), so a failed animated download retries even when the static cover is
  valid, and a manual static pick protects only the static slot while still
  receiving an automatic animated cover. Stale manual records whose file is
  gone are cleared before an automatic update (so writing the deterministic
  cover path again cannot look like a manual pick landing mid-run and block
  publishing); if one is re-added mid-run, the update still skips that game.
  Partial failures count as errors,
  keep the reset marker pending, and transient download errors retry once with
  a 300 s deadline; a quiet startup pass fills missing or failed kinds without
  pruning existing art.
  Animated WebP, GIF and APNG frames are decoded with the Rust `image` and
  `image-webp` decoders (gdk-pixbuf/libwebp is used for fast WebP frame
  decoding), scaled once to the tile size and sent to the main loop as shared
  `glib::Bytes`, because GTK 4 cannot render `PixbufAnimation` directly and
  decoding frames on the main thread stalled startup. Every visible cover
  plays its whole loop with no sampling or truncation, and playback runs at
  30-50 fps (delays slower than 33 ms are shortened). Frames are stepped with a
  virtual clock: gdk-pixbuf's animation iterator is time based, so advancing it
  with the wall clock in a decode loop stores duplicate frames and makes
  animations look frozen. Only covers inside the visible viewport animate:
  animations start when a tile enters the viewport and stop as soon as it
  leaves it (including after window resizes, fullscreen transitions, sidebar
  toggles or cover-size changes via the grid layout callback), and animations
  behind a modal dialog or Big Picture pause. Offscreen animated covers stay
  queued and start automatically when rendered. Playback streams frames from
  the cache file, so a cached cover costs one frame read to start. When the
  cache misses (new cover, reset cache or changed file), the first loop streams
  directly from the decoder to the tile and writes the cache in the same pass;
  `AnimationReady` is sent with the first frame, so visible animated covers
  start immediately instead of waiting for the whole loop to decode. Cache
  misses are prioritized in visible grid order and loading starts on window
  map with no delay before animations. Decoded frames are cached on disk
  (`cache/animations`, 1.5 GiB budget), warmed in the background for
  offscreen covers (skipping caches currently streamed, and cleaning stale
  temp files), so later starts and scrolling use the cached path. At most
  eight covers are decoded at once; a gdk-pixbuf fallback streams frames for
  files the fast decoders reject. Cover resolution follows the global/per-game
  type and falls back to the other stored kind; only an animated file chosen
  for display queues playback. Library format v2 triggers a one-time reset of
  automatic covers for existing libraries: automatic cover files, lookup
  records, frame cache and tile thumbnails are cleared, manual covers are
  preserved, and all existing games are quietly refreshed in the background;
  the pending marker persists until the refresh finishes without errors so an
  interrupted or partially failed run resumes on the next start without
  touching manual covers.
  Grid tiles keep a
  2:3 cover ratio and show only the game name: no source badge, no wrapping,
  and a marquee scroll on hover when the title is too long. The title is an
  overlay on the bottom of the cover, hidden until hover, over a dark gradient;
  it is never measured, so the card height is exactly the cover. Its scroller
  propagates the full title height and gives the label 3 px of top and bottom
  safety padding; the gradient padding is reduced by the same amount, so text
  position and card size stay unchanged while hinting differences cannot clip
  glyph tops. The cover width fixes the tile width so columns follow the cover
  size slider. A game without a decoded cover shows the shared theme-coloured
  `SpinWheel` spinner over the same rounded cover background, with no extra
  box or shadow; as soon as the chosen static or animated cover has a decoded
  paintable the placeholder disappears and the cover takes its place. Game
  lifecycle states use a
  full-cover tinted overlay with centered text (faded in/out): blue launching
  with spinner, dark 50% "IN GIOCO" while
  running, orange stopping, red error, nothing when idle.
- The desktop has one floating status pill at the bottom centre, 24 px above
  the window edge (one line, a small spinner while a task is active, no progress
  bar, same background as the app). The spinner is the hand-drawn
  `widgets::SpinWheel` (own 40 ms timer, faint track and rotating smooth arc),
  shared with the tile launch overlay; `GtkSpinner` looked frozen at that size.
  The pill is not measured by the overlay, so it never moves the grid or
  changes the window size; it appears only while there is a message and cannot
  be closed. Toast overlays no
  longer exist. Workers send status events through the job channel; `status.rs`
  owns priorities
  (error > active > completion), 4 s/8 s expiry, a `+N` counter for concurrent
  tasks, 120 ms progress coalescing and a 5 min stale-task timeout. A task
  handle is RAII: dropping it cancels the row.
  The UI arms a one-shot timer only while a deadline exists, so a hidden pill
  has no idle wakeup. Big Picture receives the same events but has no pill;
  leaving it repaints the current state. Long operations report source-based
  scan progress, cover counts, launch/session state and component installation.
- Every view loads covers through the same thumbnail service: decode once on a
  worker, write a static file to the cache (`cache/thumbs/tiles`, keyed by
  source path, mtime, size and tile size) and give `GtkPicture` only that file.
  Sources smaller than the requested size are still re-encoded: animated WebP
  cannot be rendered by `GtkPicture` and turns into a broken-image icon. This
  applies to the Big Picture hero too, not just tiles. Originals are still used
  by the editor for file operations; every manager preview, static or animated,
  goes through the thumbnail or animation cache. Big Picture covers are painted through a
  non-measured `GtkOverlay` frame: `GtkPicture` reports the paintable's natural
  size and the Detail asks for a larger thumbnail of the same game, so an
  unguarded picture widened the tile and reflowed the whole grid when the big
  file reached the library card. Settings and library writes
  from dialogs are debounced; the game editor writes the library after a short
  pause instead of on every focus change.
- Mouse-wheel scrolling is smooth across the app (`smooth_scroll.rs`): every
  list/grid scroller (desktop grid, cover manager, Preferences/editor dialogs,
  Big Picture Library/Search/Settings) animates wheel notches toward a target
  with a frame-clock exponential tween (step = 12% of the viewport, clamped
  48-128 px). Only `ScrollUnit::Wheel` is intercepted; touchpad/surface events
  stay native, custom handlers (Big Picture Home rail) still receive vertical
  wheel, external adjustment changes cancel the tween, and no tick runs when
  settled. Dialogs attach scrollers recursively after presentation for
  libadwaita's internal PreferencesPage scroller.
- The desktop has a single Cartridges-style grid view: no list mode, no view
  switch and no size slider. The grid is a custom `GtkLayoutManager`
  (`card_grid.rs`, `CardGrid` + `GridLayout`), not a FlowBox: GTK has no
  `repeat(auto-fill, minmax(...))`. Its manually parented children are
  unparented in `dispose`; otherwise closing a dialog leaves dangling widgets
  and GTK segfaults on the next style pass (e.g. opening Big Picture). Cards
  use the selected cover-size minimum
  (110-350 px; default 180) and stretch to absorb the slack, so the gap is
  always exactly `GRID_GAP`; a new column resets them to that minimum.
  Positions use rounded column boundaries
  (`x_i = round(i * (W + GAP) / cols)`, width to the next boundary minus the
  gap), so the right edge lands on the pixel with no drift. All of it happens
  in measure/allocate: no timers, polling or debounce, and the grid width
  change is synchronous with the resize. Cards use an `AspectFrame` (2:3) for
  their height-for-width measurement; the title is a non-measured overlay.
  Thumbnails use one
  canonical size per preset bucket (240x360 up to 440x660 for Colossal), so a
  resize never re-decodes a cover; changing to another bucket reloads once.
  The container measures one card wide, so the window can always shrink.
  Saving a game or downloading one cover refreshes only that tile, never the
  whole grid.
  Static covers load through `Picture::set_file` (asynchronous GTK loading).
  Category/search changes reuse the persistent tiles: each rebuild computes a
  visibility and sort snapshot, then hides and re-appends the existing cards in
  that order, so switching sections never destroys widgets or re-decodes
  covers. Covers are
  loaded a few per main-loop tick after the window appears, never all at once
  during startup. Categories live in a full-height collapsible sidebar with a
  fixed width (`SIDEBAR_WIDTH`, 280 px) and a surface lighter than the grid: it
  cannot be resized, only shown or hidden, and that state is stored in settings.
  Its own header has the collapse toggle and the centered product name; the
  Adwaita header bar inside the column is flattened so the surface is continuous
  from the window top to the bottom. Every category shows a right-aligned count
  of visible games. The All category uses the theme's `view-grid-symbolic`
  (four panes), while Steam/Epic/Local/Online-fix use the bundled marks instead
  of theme icons, so every install sees the same marks; never rely on the
  `EpicGamesLauncher` or `input-gaming-symbolic` icons from the system theme.
  At the bottom of the column a dim, left-aligned version button (`v1.1.10`)
  opens the About dialog; About is only in the sidebar. Left click launches;
  the small pencil that appears on hover in the top-right opens the editor. The
  grid header keeps the reload action (Ctrl+R) on the content side, so it
  remains when the sidebar is hidden, with an inline search field that expands
  from its button to the right and hides that button while open; it closes
  when focus leaves it (Ctrl+K or Ctrl+F focuses it). Big Picture and the
  settings gear stay on the right; the gear opens Preferences directly and
  there is no quit item in the header. Ctrl+B toggles the sidebar. The
  categories follow the enabled
  import sources: turning Steam, Epic or local folders off in Preferences
  removes that category from the sidebar until it is turned back on.
  Adding folders and refreshing covers live in Preferences, and the empty state
  offers the folder picker while no local games exist.
- Two cover actions exist in desktop Preferences,
  side by side and labelled, never as a bare refresh icon: "missing" fetches
  only games without a valid cover, while "re-download all" re-searches every
  game and, for a game where no enabled provider finds anything, deletes the
  stored static and animated files and clears `game.cover`. It also prunes one
  stale kind while keeping a successful one. That is how a disabled provider
  leaves the cache; a network error or a failed download must never delete
  working art, and manual covers are always skipped.
- Covers come from two configurable providers tried in priority order with
  automatic fallback (SteamGridDB → Steam). These are the only sources exposed
  in Preferences; all provide portrait artwork suitable
  for the 2:3 grid. Steam is keyless by design and sits last: it queries the
  public storefront search, matches local and Epic titles by name, uses the
  game's own app id for Steam imports, and validates each candidate with
  `match_score` before checking the CDN really serves a portrait capsule. Try
  the short CDN path first and fall back to the hashed store asset path: PEAK
  and other recent apps only publish the latter, which made them look absent. It is
  what makes covers work for a user who configured nothing, so never make it
  require credentials. HTTP uses process-wide `ureq` agents so connections are
  reused across provider queries and downloads. RAWG, LaunchBox, ScreenScraper,
  MobyGames, IGDB and TheGamesDB are no longer selectable and are stripped from
  saved settings.
  Credentials stay in the private config; the source of each cover is recorded
  in `cover_sources.json` along with the last outcome (kept in memory with a
  hash index during an update and reloaded only when another writer changes
  it). Manually chosen covers are never replaced. A scan (file monitor, refresh
  button or a newly added folder) automatically searches covers only for games
  it added, quietly and on the same worker, for both cover kinds. The same newly
  added games are queued
  on the single shared artwork worker, so Big Picture heroes, logos and icons
  are cached even if the console view has not been opened yet. Directory
  monitors cover both the configured roots and their direct game folders, and
  are refreshed after every scan and folder change. A sleeping watcher thread
  fingerprints the roots every two seconds as a safety net for filesystems
  without events (it never wakes the main loop unless something changed), and
  startup compares the on-disk layout with the library
  (`import::local::local_layout_changed`) so games added while the launcher
  was closed are scanned in the background instead of needing a manual
  refresh; unchanged startups still scan nothing.
  Queries progress from the exact title to normalized, subtitle/edition-trimmed,
  franchise-prefix and Roman/Arabic variants; every result is validated with a
  similarity score so a sequel or remaster cannot be picked by mistake.
  Missing results use a short negative cache that explicit refresh/retry always
  bypasses; errors are never cached as "not found". The GTK update runs on a
  worker thread and reports its progress and final result in the shared
  desktop status pill; a manual refresh also opens a final summary with a retry
  action. Diagnostics are also written to `logs/rogue-launcher.log`;
  secrets are never logged. `rogue-launcher --check-covers "Title" --provider igdb`
  probes the full request/selection/download path.
  The per-game cover manager (`asset_manager.rs`) opens from the editor and is
  local-first: the same segmented switch used elsewhere (Cover, Icon, Title,
  Background) over one fixed page, with one section visible at a time. The
  Cover section shows the current static and animated covers side by side with
  their settings (local upload for the static one, remove, per-game
  Default/Static/Animated display preference). Clicking either current cover
  switches the provider grid below between static and animated results; there
  is no separate static/animated switch. Picking art only sets that kind and
  never changes the display preference, which moves only when the combo is used
  (or follows the global setting on Default). Custom files are static covers
  only and replace the static current cover. A per-game cache under
  `data/custom-covers/<game slug>` remembers every uploaded image; with the
  static cover selected, a small Online/Local switch changes the grid between
  the providers and that cache. Each local tile has its own small X button that
  deletes only that cached image; the applied cover is a separate copy and
  stays. Removing an asset deletes only the selected
  kind; when neither cover remains, the manual source entry and `game.cover`
  are cleared too. Grid previews animate through the shared frame
  worker, including both current covers, with at most two decodes queued at a
  time in `cache/animations/preview` (one 168×252 size so the grid cache is
  never pruned by the manager). Applying a cover rewrites only the selected
  current cover card; the library save is debounced and the cover-source write
  happens on a worker, so the dialog stays responsive. The Icon, Title and
  Background sections show one current asset with its settings above a wrapping
  provider grid. The sheet height follows the active section and only scrolls
  once it reaches its cap; Hero cards use two full-width columns. Preview
  pictures are overlay children of a fixed-size frame, so their aspect ratio
  cannot resize a card; the empty-state icon hides as soon as a paintable is
  set. Source priority is edited by dragging the handle (or the arrow buttons)
  in Preferences; rows are always rebuilt from a single state so reordering
  cannot duplicate providers.
- Animated vs static covers are chosen with a switch in global Preferences and
  per game with a Default/Static/Animated preference; Big Picture only ever
  uses the static cover and exposes no cover editing. The desktop resolves the
  per-game preference through `cover_path_for`, falling back to the other
  stored type when the wanted one is missing.
  Local games may use a custom WINEPREFIX parent folder; imported games do not.
  Automatic prefix directories are named after the stable game id (slugified,
  e.g. `steam-413150`), so renaming a game never orphans its prefix; a
  pre-existing name-based directory (e.g. `moon-sweepers`) is still used when
  present.
- Steam import skips Proton builds, runtimes and redistributables. Rescans drop
  Steam/Epic entries whose install folder disappeared: a missing folder under an
  existing parent is pruned, a missing parent is treated as an unmounted drive
  and kept, and a disabled source is never pruned.
- Preferences stay short: Proton choice, the desktop-only "close the launcher
  when a game starts" switch and global environment, local folders with the
  WINEPREFIX parent in one group, Windows components, import source switches,
  one Covers group (animated, size preset, refresh, providers) and the
  language. Executable paths, the Epic launch mode, the online-fix
  switches and the winetricks location are not exposed; Epic games always go
  through the official launcher.
- The game editor autosaves on field focus-out and switch/combo changes; there
  are no manual Save or Play buttons inside it. It opens with a read-only Info
  section (no card) derived by the pure `info::info_view`: an Origin tile, an
  Execution tile ("System · Engine") and, only when active, the Online-fix
  badge. Its title and content share the group-title axis; the tile row is a
  wrapping FlowBox. A missing
  executable or platform becomes an attention banner whose button reuses the
  existing executable picker; there is no "No" badge or empty column. It then edits name,
  executable and arguments; its cover row opens the asset manager, which owns
  static/animated covers and the Big Picture artwork. There is no launch-mode choice. Proton,
  WINEPREFIX and Windows components appear only for Windows Proton launches,
  never for native Linux or plain store launches. The prefix row's Reset is
  disabled without a custom prefix and asks for confirmation. The cover search
  title, working directory, command preview, per-game environment and extra DLL
  overrides are not exposed; the working directory is derived from the
  executable when missing. Rows whose title is enough carry no description.
- Local games get a one-way `.desktop` entry in `~/.local/share/applications`,
  created if missing and removed when the game leaves the library. The entry
  icon is the executable icon when `icoextract` and `ffmpeg` are available,
  then the game's own Steam client icon (cached in `icons/`, with a few day
  negative marker), then the cover, then the launcher icon.
- UI language (English/Italian) is auto-detected from the system locale and can
  be changed in Preferences (applies after restart).
- The introduction guide (`setup_guide.rs`) is a multipage modal shown on
  first run: page one is the original system-packages setup, then library,
  covers, launching and Big Picture pages with Back/Next, dots, Skip and a
  final Start button. Any close marks it seen (`hide_setup_guide`); there is
  no "do not show again" switch. The sidebar version button opens a custom
  About dialog whose **Show introductory guide** entry reopens it.
- Big Picture: fullscreen in the same window (`--big-picture`, Auto-start or
  the header button; inside it Ctrl+B still leaves), dark palette with a cached
  blurred backdrop, a PS5-inspired Home
  (unfiltered icon rail with every visible game, most recently played first;
  SteamGridDB hero, transparent title logo fitted to a max size and aligned
  with the Play pill, Play pill), virtualized library grid, search, cinematic
  detail with GIOCA and Big Picture settings. The top
  bar has Home and Library sections only. Every screen change is a single 240 ms
  crossfade (`SCREEN_FADE_MS`) with no slide, including Home ↔ Library ↔
  Detail ↔ Settings and the desktop ↔ Big Picture switch; reduce motion makes
  it instant.
  The Home and Detail heroes have a real blurred copy behind a glass sheet on
  the left, faded into the sharp artwork at its right edge; the sheet is an
  extra cache entry produced by the backdrop worker and is the *same left
  region* of the hero (not a re-crop of its centre), so the blur always
  corresponds to the artwork underneath instead of looking like a clone.
  When SteamGridDB has no hero for a game, Home and Detail show a muted
  45° two-tone Material You gradient from the cover palette (`bg` →
  `primary_container`) instead of stretching the cover. The blurred cover, the
  sharp hero and the glass sheet are two-picture crossfades
  (`bigpicture/layers.rs`) that only start once GTK has decoded the incoming
  texture: a change of game never exposes a half-decoded or previous-game
  image, and the finished texture moves to the back layer instead of being
  decoded twice. Title logos (`bigpicture/logo.rs`) and the shared status
  mapping (`bigpicture/status.rs`) follow the same rules, and the glass sheet
  is cleared as soon as the hero changes so it can never overlap unrelated
  artwork. The outgoing logo is removed before the incoming one appears, the
  sharp hero fades out faster than the new one so a title baked into the old
  artwork never sits under the new logo, and a mouse hover cannot interrupt
  the Home title dissolve. Replaced animations must be paused
  (`stop_animation`): dropping an `AdwTimedAnimation` does not stop it. The
  Detail left column relies on the shared page inset and `overflow: visible`
  so focus outlines, borders and shadows are never clipped at the content
  edge. Source filter chips exist only in Library, never on Home or Search.
  Big Picture uses a Material You-style dynamic palette derived from the
  selected cover (`dynamic_theme.rs`): the palette worker decodes the cover
  once, extracts a chroma-weighted OKLCH source, clamps it to
  `DYNAMIC_MAX_CHROMA`/`DYNAMIC_BLEND` and produces the `@dyn_*` roles used by
  every Big Picture rule (`bg`, primary/on-primary, containers, secondary,
  surfaces, on-surface/variant, outline, scrim, error/warning). `bg` is the
  page backdrop and is darker than the surface roles; no fixed white or black
  remains in Big Picture. Results are cached per game in memory; a 90 ms
  token-guarded debounce then a 260 ms OKLab interpolation rewrites one small
  CSS provider (reduced motion applies it instantly). Guide game: the selected
  game on Home/Detail/Library, the focused-or-last-focused card in Search,
  neutral elsewhere: Library with no selection, zero search results and
  Settings always use the monochrome dark-grey neutral palette. Only Big
  Picture reads the roles, so the desktop theme is untouched. The Library and
  Search background is a single Material You surface (the palette `surface`
  role, derived from the selected cover); the dim layer only darkens Home/Detail
  artwork so the Library keeps one flat colour. The blurred cover backdrop is
  Home-only and Detail uses the hero. Buttons, chips, the search field, the nav pill and the
  Play pill are flat, fully rounded pills tinted by those roles (no glass
  gradients or inset highlights). Library/Search covers are sized to
  fill the content axis exactly (column count from the fixed preferred cover
  width, then the covers stretch to both edges; the leftover pixels go after the
  last card of each row so the grid always ends flush right), and a selected
  grid card never resizes, so the surrounding covers cannot move; only its ring
  and title panel change. The grid keeps a `GRID_BLEED` gutter for that ring
  and the cover shadow, but the bleed is measured out of the page through a
  non-measured `GtkOverlay` child: its margins must never raise the page
  minimum width, or the whole content box grows past the window and pushes the
  top bar and the filter row to the right. The viewport edges are masked by
  `bp-grid-fade-top/bottom`: 56 px gradients painted in `@dyn_surface`, the same
  single colour as the page, shown only when more grid exists in that direction.
  Covers are still cut by the scroller, but the cut dissolves into the
  background instead of forming a hard line. The selected row is also scrolled
  a `GRID_SHADOW_ROOM` (56 px) above the bottom edge, so its `0 16px 38px`
  shadow is whole; the bottom fade hides once the last row is reached and the
  shadow is shown in full. The top Home rail is modular: unselected squares occupy 1×,
  the selected one grows to 2× and the
  row reflows horizontally, top-aligned (vertical space for the focused height
  is reserved); click pulse 1 → 1.5 → 1 in 75 ms per leg, and a title panel
  always allocated at its final height that only fades its opacity. Exactly
  one focus indicator exists at a time: the ring is the dynamic
  `@dyn_outline` and is painted by CSS only while the card itself has GTK
  focus (`.bp-icon-card:focus`, `.bp-card:focus`). Selection keeps the 2x
  scale, title panel and caption after focus moves to the Play pill, a
  secondary action or the nav, and mouse hover only adds a subtle shadow.
  The top bar is a focus zone too: Up from the first content row reaches
  Home/Libreria/ricerca/impostazioni/uscita, Left/Right move inside it, Down
  restores the exact content widget and B/Esc returns to content. Search,
  settings and exit are activated with A; exit uses an `adw::AlertDialog`
  whose default action is Cancel and warns when a game is running. The
  Library header has no title or search entry: filter chips carry per-source
  counts from the model (empty ones stay visible but dimmed), with the sort
  control right-aligned in the same row. Global search is a single fullscreen
  overlay opened from the top bar in both modes, with a GTK virtual keyboard
  (letters, accents, symbols, space/delete/clear/shift/results), live
  accent-insensitive results and a shared focus ring; physical typing updates
  the same entry. The overlay is fully opaque and disables the launcher
  underneath; it reuses `home::content_padding` and `MAX_CONTENT_WIDTH` so the
  field, heading, rail and keyboard share the exact left/right edges of the
  top bar, Home and Library. The layout is vertical: full-width field, heading,
  one fixed-height horizontally scrolling rail of recycled 2:3 result tiles
  (single-line title below the cover, clipped at the tile edge and scrolled by
  a focus-only marquee like the desktop Library tile, width driven by the
  cover, never by text),
  a flexible spacer, then a full-width homogeneous keyboard anchored at the
  bottom with no inner side bands and a 48 px `SEARCH_KEYBOARD_BOTTOM_MARGIN`.
  Cover size is derived from the free vertical space (225-360 px tall), so the
  rail uses the room left by the keyboard. An explicit focus graph connects
  field, rail and keyboard (Up/Down, Vai/Start, B back): Up from any key uses
  the last visited game id (reset when the text changes) or the first card,
  never the key's x position, while Vai/Start always goes to the first card.
  Rail Left/Right move by filtered index with no wrap, and opening a result
  saves a search snapshot so B from the game restores query, results, scroll
  and focused card; the rail offset is reapplied without running the comfort
  zone (the overlay is still hidden, so the scroller page size is stale and the
  focus would push the rail far to the right). Hover is suppressed after controller/keyboard input.
  Scrolling rows use a shared `FOCUS_BLEED` (16 px) so focus rings and the 1.05
  scale are never clipped; the rail hides its scrollbar and fades at both
  edges. Keyboard Up/Down follow geometric columns via a `preferred_col`, so
  wide action keys keep vertical alignment; there is no hint bar, Space uses
  a custom centred `space-symbolic` icon and `:` replaces `®`. The overlay is
  full-bleed only for the result rail: field, heading and keyboard keep the
  shared content margins; the rail pads by `content_padding + FOCUS_BLEED`,
  scrolls edge-to-edge and keeps the focused card a full content inset away
  from the screen edge (the comfort zone includes that leading inset, so the
  rail moves before the focus reaches the edge), with fades painted in the
  page colour. The page ground, fades and every control use overlay-scoped
  `dyn_search_*` roles from the focused game's cached palette (debounced when
  derived from results), animated in OKLab; a palette that was never extracted
  on Home is requested on demand by a search-only job that never repaints the
  Home palette, and the search background is a dark cover-tinted surface. The
  Home palette underneath is never rewritten. Big Picture
  Settings is a two-pane page on the same content axis: 340 px category cards
  on the left, a 48 px gap, then the right pane to the content right margin in
  a bleed-protected scroller; both panes share the same top edge (the pane is
  pulled up by the focus bleed because `GtkOverlay` never grows its child above
  its own top). D-pad Up/Down walk the categories, Right enters the rows, and
  Up on the first category reaches the top bar. Switches and scales never take
  focus, the whole row does, with a right-aligned fixed control column, 80 px
  rows and the shared `FOCUS_BLEED`. Fades use the neutral page background and
  only show where more rows exist. Sliders use Left/Right on the focused row,
  other rows return to the categories with Left, dependent rows dim and are
  skipped, and the full desktop preferences action asks for confirmation.
  Settings hides the game artwork and uses the neutral palette. The Detail hero uses named `HERO_GAP_*`
  spacing: badges → logo/title → optional description → GIOCA → secondary
  actions → a wrapping horizontal info row. GIOCA and the secondary row are two
  focus levels: Down (or Right) enters the row, Up from any secondary action
  returns to GIOCA, and Left/Right only move inside the row. Informational tags use a wrapping
  `FlowBox` with `HERO_CHIP_HEIGHT = 28`, 13 px text, 8 px gap and no focus or
  hover state. `HERO_PLAY_HEIGHT = 64` and `HERO_SECONDARY_HEIGHT = 52` keep
  GIOCA dominant in every tier; the more button is a 56 px circle. The text
  group and the cover are centred siblings of the same row, so their centres
  coincide for any logo height. A global `@dyn_scrim` veil plus a radial
  spotlight behind the cover (opacity from cached artwork luminance, capped at
  ~0.65 combined) makes the cover stand out without hiding the artwork. Focus uses a two-level ring:
  a light `dyn_focus_ring` outer outline (3 px at 3 px offset) guaranteed >=3:1
  on the surface, a dark `dyn_focus_ring_inner` separator guaranteed >=3:1 on
  the fill, plus a soft primary glow; `dyn_primary_focus` brightens GIOCA.
  Secondary/more controls use the same colours at 2 px/2 px. The outline
  always follows each widget's own corner radius; only top-bar pills are fully
  round, and search keys keep their 12 px radius without scaling on focus.
  The Library chip row gives back the horizontal and vertical `FOCUS_BLEED` on
  its children so all four sides of the ring stay visible. The Home rail pads
  by `content_padding + FOCUS_BLEED` to cancel the scroller's negative bleed,
  putting the selected cover exactly on the content axis. The rail ring sits on the cover picture with a 2 px offset, so reserved
  caption space can never enter the frame; Library rings sit on the cover
  slot. Every other tile is cleared of ring/scale on selection and remap. Tile radius
  is 20 px (18 px for
  the single-row icon rail) at the 1920×1080 design size, so selecting a card
  never changes its measure or moves the grid. The Home rail is a fixed-cursor
  carousel: the selected card always stops on the same left anchor and the
  strip (with reserved trailing space, even after the last game) scrolls
  underneath it with a short eased tween. The Home page is full-bleed and the
  hero content (logo/title, metadata, buttons) shares
  `content_padding(width)` with the card anchor: 8% of the width clamped to
  48-160 px, then the content column is capped at 1600 px and centred, so wide
  screens grow the margins instead of the covers; the
  padding lives inside the scrollable strip, so cards before the selection stay
  visible to its left up to the real window edge. The top bar, Library,
  Detail and Settings pages use the same `content_padding` as their symmetric
  horizontal page margin (the top bar subtracts its 4 px CSS padding), so the
  header and every section share one content axis. The library grid scrolls
  with the same kind of tween. The
  selected game's name is a single label on the page overlay, hung beside the
  selected card's lower-right corner (bottom edge 20 px above the card) and
  faded in/out; it never participates in the card layout. While the rail is
  moving, the selected icon stays at 1x and only the strip scrolls; the old
  icon collapses before the tween and the new one grows to 2x when the tween
  completes after the direction is released (the caption follows after the
  growth). The title logo/metadata settle at 400 ms
  and the hero cover/background at 550 ms; late artwork may only apply to that
  settled background game. An in-flight info fade is aborted so an intermediate
  game can never flash; hover previews the info panel after a short delay and
  never swaps the artwork. Returning from Detail
  restores the same selected game: while
  a page is remapped, a focus event for a card other than the selected one is
  ignored until the real selection is focused. D-pad/left stick
  navigate with dead zone, hysteresis and
  repeat; A confirms, B/Back/Esc goes back or exits, Y opens search, LB/RB
  switch between Home and Library, LT/RT cycle filter, Start opens
  settings. Keyboard (arrows, Enter, Esc, Ctrl+B, 1-4) and mouse remain fully
  usable. Focus is always visible, screens restore their selection, and
  card/status/cover changes update only the affected game. Home backdrops are
  generated at 480×270 by a worker and cached in `cache/backdrops`; Library
  and Search extract the cover's Material You palette in a coalescing worker;
  heroes and logos come from Steam first (keyless, so Big
  Picture works without any API key) and SteamGridDB fills whatever Steam does
  not publish; square icons stay SteamGridDB-only and fall back to the cover.
  A dedicated worker fetches them and stores them under `data/artwork` with an
  `index.json` negative cache; new imports are queued immediately even without
  a key, and each type tries the ranked candidates in order so a broken URL
  falls through to the next artwork. SteamGridDB asset queries do not filter
  by MIME (most official icons are ICO). ICO images are decoded to PNG when
  stored or thumbnailed, while previews use SteamGridDB's PNG thumbnail when
  available; unsupported URLs fall back to the thumbnail and dimensions are
  parsed for ranking. Every returned icon/logo/hero candidate is shown in the
  manager (no 14-item cap), and ICO is accepted by the custom image picker.
  Transient partial results are marked incomplete and retried after 5 minutes
  instead of 3 days; legacy partial entries retry immediately, while a manual
  removal clears the flag so empty slots are not refetched. Big Picture cards
  use the shared thumbnail
  pool; selecting a game fetches its artwork lazily (cover-derived square icons
  are shown until the real icon arrives), and the Home rail only requests
  covers around the viewport even though it lists the whole library.
- Leaving Big Picture is immediate: the exit pill (or B/Esc from Home) returns
  to the desktop with no confirmation modal, because a modal could not be driven
  reliably by the pad. The previous desktop geometry and maximized state are
  restored once the fullscreen transition settles.
- Big Picture launches keep the launcher open. There is no cover/spinner
  overlay: the Play pill of the selected game writes the state ("Avvio…" then
  "IN GIOCO") and is insensitive while the session lasts. After 1.8 s, or 8 s
  at the latest, the launcher leaves fullscreen so the game window can take
  focus and cover it, while the process and the window stay alive. When the
  session ends the window is presented and fullscreen again with the same
  screen, game and focus selected, and the Play pill returns to "GIOCA". A 30 s
  fallback restores the launcher and logs a localized slow-launch warning.
  Closing the
  launcher while a game runs never kills the game. Cancel (B/Esc) only
  terminates direct launches (their own process group, SIGTERM); Steam and
  Epic launches are left alone. Gamepad input is drained while a session is
  active because the pad read is global and must not drive the launcher behind
  the game. The desktop "close on launch" switch is ignored here.
- Game sessions are tracked by a background monitor (`game_session.rs`) that
  owns the spawned `Child` and watches the install root or a command-line
  marker (`AppId=...` or the executable path). It reports
  Running/Stopping/Exited (or EarlyExit/Timeout) through the job channel, so
  the GTK main thread never scans `/proc`. `LaunchPlan::spawn` puts the child
  in its own process group and returns it to the caller.
- Windows components are installed before the first launch of a local Windows
  game with `winetricks` (bundled) and the selected Proton's wine, targeting
  the real Wine prefix: `<prefix>/pfx` for umu/Proton compat data, or the root
  for `WINEPREFIX`-style prefixes (including `pfx -> .`). The effective verb
  list is the per-game override from the editor, then the global selection in
  Preferences (None, Minimal, Common, Moderate, Aggressive or a custom list).
  An empty value means None: no components are installed and there is no hidden
  built-in fallback. A per-game "Use global default" follows the global
  selection exactly. Recorded verbs are skipped. When the selection shrinks,
  winetricks cannot uninstall, so the prefix is rebuilt: the user profile
  (`drive_c/users`), `drive_c/ProgramData`, `user.reg` and `userdef.reg` are
  copied into the fresh prefix with the global Wine DLL-override key stripped,
  then the remaining verbs are installed. The reset uses a journal plus backup
  and rolls back on failure, so an interrupted rebuild restores the old prefix
  on the next run. Both "Install now" and the automatic pre-launch switch run
  this sync. The game editor exposes the same
  presets and a free-form per-game list. Pending verbs are installed in one
  winetricks process; a failing batch is split recursively to isolate the bad
  verb instead of restarting winetricks for every verb. The Aggressive preset
  omits `wmp10`, which is 32-bit only and always fails in the win64 prefixes
  used by Proton. A marker in the prefix stores installed verbs; failed verbs
  are recorded and skipped by the automatic path, and the editor's install
  action retries them. Long installs keep the verb list fixed in the status pill
  and show its process spinner until winetricks exits. Failures are logged to
  `logs/winetricks.log` and never block the launch.
- The desktop and Big Picture both use the bundled Google Sans static instances
  (`assets/fonts/GoogleSans-{Regular,Medium,SemiBold,Bold}.ttf`, OFL), with the
  family in `style.css` and the `.bp-root` rule in `bigpicture.css`. Static
  instances are bundled instead of the variable font because FreeType lazily
  decodes the variable font's multi-megabyte `gvar` table on the first glyph of
  each new style (~9 ms), making the first open of text-heavy dialogs janky.
  The files cover Latin, Greek, Cyrillic, Vietnamese and punctuation; other
  scripts fall back to the system font. GTK cannot register a font file, so
  `fonts.rs` copies the bundled files out of the AppImage squashfs into the
  user cache (stable, ordinary files instead of a mmap of a random read-only
  mount), writes a small fontconfig config that includes the system one plus
  that folder and points `FONTCONFIG_FILE` at it before GTK starts. The
  AppImage, install script and AUR package all ship the fonts under
  `/usr/share/rogue-launcher/fonts`; the AppImage build unpacks the finished
  image and compares every font byte-for-byte with the source. Do not introduce
  per-widget fonts that bypass it.
- The desktop palette follows the resolved system GTK/Libadwaita theme
  (`desktop_theme.rs`): it reads the theme named colours (`@window_bg_color`,
  `@accent_bg_color`, ...), softly caps surface chroma (<=0.018) and softens the
  primary-button accent (pastel on dark, lighter on light, foreground contrast
  >=4.5), preserving existing custom theme tints (e.g. DankMaterialShell) and
  falling back to a neutral greyscale palette when no chromatic system
  accent/theme is detected. The generated palette overrides the named colours
  above `GTK_STYLE_PROVIDER_PRIORITY_USER` and updates live via
  `AdwStyleManager` signals; Big Picture keeps using its per-game `@dyn_*`
  palette and must stay untouched. Desktop CSS must use named colours
  (`@accent_*`, `@warning_color`, `@error_color`, `@lx_cover_bg`) instead of
  hardcoded hex values.
- Keep repository text and this file in English.

## Verification

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release --workspace
```

Site: `cd site && npm ci && npm run check && npm run build` (the Pages workflow
builds it on `master`).

A GUI smoke test is useful after UI changes: the window must open, scan local
Steam/Epic data and keep running until closed. For Big Picture, start with
`--big-picture`, verify entry/exit (`Esc`, controller B/Back, `Ctrl+B`), section
switching, detail/play and settings. `ROGUE_LAUNCHER_GAMEPAD_DEVICE` can point at
a FIFO for self-contained controller navigation tests. `LX_SHOW_TITLES=1
LX_TITLE_DIAG=1` forces every grid title visible and prints `TITLE_CLIP` with
viewport/ink/slack for each tile; every line must end with `ok=true`. Run it on
the native build and the AppImage.

## Maintenance

**Update this file.** Any agent or human changing project goals, architecture,
constraints or verification steps must refresh `AGENTS.md` in the same change,
keeping it short and limited to these macro areas. Do not turn it into a full
manual: details belong in `README.md` and in code comments.
