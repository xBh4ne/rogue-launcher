# Architecture

Short map of Rogue Launcher: the crates, the data flow, the focus model and the
threads/channels. Domain rules and UI behaviour live in `AGENTS.md`; this file
is about how the pieces fit together.

## Workspace

- `crates/rogue-launcher-core`: no GTK dependency.
  - `model.rs`: `Game`, ids (`steam:`, `epic:`, `local:`), metadata.
  - `import/`: Steam/Epic/local discovery from files on disk only.
  - `launch.rs` / `proton.rs` / `onlinefix.rs`: launch planning, Proton and
    runtime discovery, online-fix detection and DLL overrides.
  - `library.rs`, `settings.rs`, `state.rs`: persistence (atomic JSON writes).
  - `winetricks.rs`: installs Windows components into a game's Wine prefix
    with the bundled winetricks and the selected Proton.
  - `artwork.rs` / `providers.rs`: cover providers, provider priority and the
    artwork cache index.
- `crates/rogue-launcher-gtk`: the `rogue-launcher` binary.
  - `app.rs`: `Ui` (application state), the desktop window, job dispatch.
  - `bigpicture/`: the console interface (`mod.rs` orchestrator, `home`,
    `browser`, `detail`, `settings_page`, `search`, `cards`, `layers`, `ring`,
    `home`/`backdrop`/`artwork_fetch` helpers, `gamepad` input).
  - `thumbs.rs`: shared thumbnail service (grid, list, Big Picture, search).
  - `backdrop.rs`: blurred backdrop / Home glass sheet / palette worker.
  - `dynamic_theme.rs`: Material You palette extraction and OKLab interpolation.
  - `animated.rs`: animated cover frame cache and playback.
  - `game_session.rs`: child process monitor for running games.
  - `jobs.rs`: the job channel and its wakeup pipe.
  - `wakeup.rs`: self-pipe used to wake the GTK main loop from workers.

## Data flow

1. Importers return `Game` values; `Library::upsert_imported` merges them,
   keeping user edits and removed ids. `AppState` owns `Library`, `Settings`
   and running sessions.
2. The UI reads the current `AppState` on the main thread. Background work is
   requested from `Ui` and reported back as `Job` values through
   `jobs::Sender`.
3. `Ui::poll_jobs` (main thread only) decodes jobs: scans, cover updates,
   thumbnails, animation frames, palettes, Big Picture artwork and game session
   events. It runs from the job wakeup pipe, never from a polling timer.
4. Covers always flow through one thumbnail service: decode once on a worker,
   write a static file to the cache keyed by source/mtime/size/tile size, and
   give `GtkPicture` only that file.
5. Launching builds a `LaunchPlan` in core and spawns it from `game_session`,
   which reports Running/Stopping/Exited back through the job channel.

## Threads and channels

- Main thread: GTK widgets, focus, state mutation, all `Rc`/`RefCell` access.
- `jobs::channel()`: mpsc `Job` queue plus a self-pipe. Producers write one
  byte per job; the main loop watches the read end with a `GSource`
  (`wakeup::Watch`) and drains the channel. If the pipe cannot be created the
  app falls back to a 16 ms polling timer.
- Gamepad: one blocking reader thread per `/dev/input/js*` device (kernel
  joystick API) and a hot-plug monitor thread. Each decoded event is sent over
  an mpsc channel and wakes the main loop through its own self-pipe. While a
  direction is held, a one-shot timer drives 380 ms + 105 ms repeats; idle
  input has no timer at all.
- Workers: thumbnail pool, backdrop pool, Home-blur pool, palette pool, artwork
  fetcher, cover-update worker, animation players (bounded by a frame budget)
  and game session monitors. Coalescing pools drop stale requests; animation
  players stop when their widget is no longer visible.
- Wakeups while idle: Big Picture has a minute-aligned clock source and a 15 s
  safety source (missed window size changes, game status refreshes). Nothing
  else runs periodically.

## Focus model

- The desktop uses GTK focus with a list/grid of tiles.
- Big Picture owns its own focus graph because the console UI is not a widget
  focus chain: `FocusZone` (content/top bar) plus per-screen indices (rail,
  grid, secondary actions, settings categories/rows, search keys/cards). Focus
  is moved with explicit `grab_focus` calls; CSS draws exactly one ring for the
  widget that really has focus.
- The top bar is reachable with Up from the first content row; Down returns to
  the exact widget that had focus. Screens restore their selection when
  remapped (a short restore window ignores focus events from GTK while a page
  is mapped).

## Persistence

- JSON only, atomic writes (temp file + rename), private mode for settings.
- Keys and formats are stable; new fields use serde defaults.
- Caches: cover thumbnails (`cache/thumbs`), animation frames
  (`cache/animations`, pruned), backdrops (`cache/backdrops`), artwork under
  `data/artwork` with an `index.json` negative cache.

## Measurement

`scripts/measure.sh` samples CPU, wakeups, RSS, threads, binary size and
startup for a release build. See `AUDIT.md` for the recorded baseline and the
virtual-pad screenshot/loop harness.
