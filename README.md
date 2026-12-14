<p align="center">
  <img src="assets/icons/hicolor/scalable/apps/io.github.xBh4ne.LauncherX.svg" width="120" alt="Rogue Launcher icon">
</p>

<h1 align="center">Rogue Launcher</h1>

<p align="center">
  <b>Steam, Epic and DRM-free games in one fast, controller-first launcher.</b><br>
  Rust · GTK 4 · Libadwaita · local data only · no accounts, no telemetry
</p>

<p align="center">
  <a href="https://github.com/xBh4ne/rogue-launcher/releases/latest"><img src="https://img.shields.io/badge/Download-1.1.2-brightgreen?style=flat-square" alt="Download 1.1.2"></a>
  <a href="https://github.com/xBh4ne/rogue-launcher/releases/latest"><img src="https://img.shields.io/github/v/release/xBh4ne/rogue-launcher?style=flat-square&amp;label=release" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--or--later-blue?style=flat-square" alt="License"></a>
  <img src="https://img.shields.io/badge/platform-Linux-2b2b2b?style=flat-square" alt="Platform">
  <img src="https://img.shields.io/badge/GTK-4.22%2B-4a86cf?style=flat-square" alt="GTK 4.22+">
</p>

Rogue Launcher gathers installed **Steam** games, **Epic Games** titles and
**DRM-free / online-fix** folders in one grid. It reads local installation data
only: no store login, no telemetry, no background service. Windows games run
through [umu-launcher](https://github.com/Open-Wine-Components/umu-launcher)
with a system Proton; online-fix games use Rogue Launcher's own Proton launch
path.

## Media

### Desktop

<p align="center">
  <img src="docs/screenshots/desktop-grid.jpg" width="80%" alt="Desktop grid">
  <br>
  <sub><b>Grid</b>: Cartridges-style tiles and the category sidebar</sub>
</p>

<p align="center">
  <img src="docs/screenshots/desktop-preferences.jpg" width="49%" alt="Preferences">
  <img src="docs/screenshots/desktop-cover-manager.jpg" width="49%" alt="Cover manager">
  <br>
  <sub><b>Preferences</b>: engine, folders, sources and covers</sub>
  &nbsp;&nbsp;&nbsp;&nbsp;
  <sub><b>Cover manager</b>: current art and provider carousels</sub>
</p>

### Big Picture

<p align="center">
  <img src="docs/screenshots/big-picture-home.jpg" width="49%" alt="Big Picture Home">
  <img src="docs/screenshots/big-picture-library.jpg" width="49%" alt="Big Picture Library">
  <br>
  <sub><b>Home</b>: hero artwork, title logo and the icon rail</sub>
  &nbsp;&nbsp;&nbsp;&nbsp;
  <sub><b>Library</b>: per-source filters and the virtualized grid</sub>
</p>

<p align="center">
  <img src="docs/screenshots/big-picture-detail.jpg" width="49%" alt="Big Picture Detail">
  <img src="docs/screenshots/big-picture-search.jpg" width="49%" alt="Big Picture Search">
  <br>
  <sub><b>Detail</b>: artwork, logo, Play and secondary actions</sub>
  &nbsp;&nbsp;&nbsp;&nbsp;
  <sub><b>Search</b>: live results and the on-screen keyboard</sub>
</p>

<p align="center">
  <img src="docs/screenshots/big-picture-settings.jpg" width="49%" alt="Big Picture Settings">
  <br>
  <sub><b>Settings</b>: dynamic background, dimming and motion</sub>
</p>

## Features

- **One library, three sources.** Import Steam and Epic from their local files,
  add any number of DRM-free folders, and edit everything from the same grid.
  Source filters (All / Steam / Epic / Local / Online-fix) live in a collapsible
  sidebar; search filters the whole library live.
- **Fast by design.** No blocking startup scan and no polling: covers load
  incrementally, thumbnails and animation frames are cached, heavy work runs on
  workers, and once idle the launcher performs no periodic main-loop work.
- **Steam import** from `libraryfolders.vdf` and `appmanifest_*.acf` on all
  library drives (including Flatpak Steam). Proton builds, Steam Linux Runtimes
  and redistributables are filtered out, so only real games appear. Games launch
  with `steam -applaunch <appid>`.
- **Epic import** from the official native launcher's `installations.jsonl`,
  `library-cache.json` and `catalog-cache.json`. Games launch through the
  `com.epicgames.launcher://` URI handler; an online-fix switches to the direct
  Proton path. Rescans drop Steam/Epic games whose install folder disappeared;
  a disabled source or an unmounted drive keeps its entries.
- **Game folders.** Pick one or more folders; every direct subfolder becomes a
  game. Installers, crash handlers, updaters and redistributables are ignored
  and the remaining executables are ranked; a dual native Linux build is
  preferred over its `.exe`. A clear winner is selected automatically; when
  several plausible executables remain the game is imported without guessing
  and a dialog asks which one starts it. The choice is saved and reused. Display names come from the folder, then from a readable
  executable name for generic folders (`Game`, `bin`, `Win64`, ...). Folder,
  display name and executable stay separate;
  ids are stable across rescans. Local games also get a one-way `.desktop`
  entry in the application menu, which uses the game's own Steam client icon
  when one is available.
- **Online-fix support** based on
  [onlinefix-linux](https://github.com/ZzEdovec/onlinefix-linux): markers such as
  `OnlineFix*.dll`, `steamfix.ini`, `winmm.txt`, `dlllist.txt`,
  `launch_data.of*` and `winmm/winhttp.dll` + `steam_api*.dll` are detected,
  `RealAppId`/`FakeAppId` are parsed and `WINEDLLOVERRIDES` is rebuilt on every
  launch. The Steam overlay is enabled with `LD_PRELOAD` +
  `SteamOverlayGameId`, the Steam Linux Runtime is used when available, and
  games without a fix keep their normal launch mode.
- **Covers** from SteamGridDB and Steam itself, tried in the configured order
  with automatic fallback. Steam needs no account and no API
  key: it uses the public storefront database and matches local and Epic games
  by title, so a fresh install gets covers for the whole library immediately.
  Two adjacent actions sit in **Preferences → Covers**:
  **Missing** downloads only games without art, **Re-download all** searches
  every game again and removes the covers that no enabled source can find any
  more, so disabling a provider really clears its art. Both run on worker
  threads and report progress and the final result in the floating status pill;
  a manual refresh also shows a final summary with a retry action. Choose **static** or **animated** covers
  (WebP/GIF/APNG; every visible loop plays at 30-50 fps, decoded frames are
  cached on disk, and off-screen or modal-covered grids pause). If an animated
  grid is missing, a static one is used instead. Epic games can also use their
  official catalog art without an API key.
  Each game has a **cover manager** in its editor with a segmented switch
  (**Cover**, **Icon**, **Title**, **Background**). Each section shows the
  current asset and its settings above a wrapping grid of provider artwork. The
  Cover section keeps the current static and animated covers side by side:
  clicking either one changes the grid below to that kind, and the separate
  static/animated switch is gone. Local upload is offered for the static cover,
  remove acts on the selected kind, and the per-game
  **Default / Static / Animated** desktop preference stays its own control.
  With the static cover selected, the grid can switch between **Online**
  providers and the **Local** images remembered for that game; each local
  image has its own small remove button, and deleting it leaves the applied
  cover untouched.
  Choosing art never changes the display preference. Applying art updates only
  that current card, so the dialog stays responsive. The Icon, Title and
  Background sections manage the Big Picture square icon, logo and hero with
  their own grids; Background heroes fill two full-width columns. The dialog
  grows with the active section and only scrolls when its content exceeds the
  available height. Artwork fills its preview tile, logos stay wholly visible,
  and the loading placeholder disappears as soon as an image arrives. Big
  Picture itself never edits covers and always uses static artwork.
- **Desktop grid.** Covers use a desktop-only **Small / Medium / Large** preset
  as their base width; the number of columns
  follows the window width and the tiles stretch so every row ends flush. Tiles
  are just the cover: the game name fades in on hover over a dark bottom
  gradient and scrolls when too long, with a launching spinner during the
  session. Left-click a tile to play; the small pencil that appears in the
  top-right corner on hover opens the editor. The version number at the bottom
  left of the sidebar opens About.
- **Big Picture.** A PS5-inspired, fullscreen, controller-first presentation of
  the same library. Home shows an unfiltered horizontal rail with every game
  (most recently played first), a full-bleed SteamGridDB hero, a transparent
  title logo and a compact Play pill. The library, search and detail screens
  share the same backend, and source filters live only in the library. Every
  screen uses a dynamic Material You palette derived from the selected cover;
  the Home and Detail heroes have a real blurred glass sheet on the left, and
  games without a hero get a muted two-tone gradient instead of a stretched
  cover. The global search overlay includes an on-screen keyboard and restores
  the exact previous result and scroll position when you go back. New imports
  pre-fetch their default hero, logo and icon in the background (Steam needs no
  key, SteamGridDB fills the rest), and every asset is also cached on demand
  under `data/artwork` without blocking the UI thread.
- **Windows components.** The AppImage ships winetricks. On the first launch
  of a local Windows game it installs the components chosen in
  **Preferences → Windows components** into that game's WINEPREFIX, so the
  common VC++ and DirectX runtimes are ready without opening an installer. The
  global selector offers None, Minimal, Common, Moderate, Aggressive and a
  custom list; None installs nothing, and a cleared list never falls back to
  hidden defaults. Each game can override it in its editor with the same
  presets: unless the game selects **Use global default**, its non-empty list
  replaces the global one. Verbs already recorded as installed are skipped.
  When the selection shrinks, the launcher rebuilds that game's prefix because
  winetricks has no uninstall command, then installs the remaining selection.
  The rebuild copies back the user profile (Documents, Saved Games, AppData),
  ProgramData and the HKCU registry (with Wine DLL-override entries removed),
  so saves and per-user settings survive;
  files inside the game's own folder are never touched. **Install Windows
  components** and the automatic pre-launch preparation both perform the same
  sync. Failed verbs are recorded and skipped
  on later launches; **Install Windows components** in the editor retries them.
  Microsoft files are downloaded by winetricks at runtime and are never stored
  in the repository; cabextract and curl or wget must be installed.
- **Per-game editor** with autosave on focus loss / switch changes. A read-only
  Info section shows the origin, the automatic execution ("Windows · Proton",
  "Linux · Nativo") and an Online-fix badge only when it is active; there is no
  engine picker and no "No" column. Its title and content start on the same
  group-title axis. If the executable
  or platform is missing, the section shows an attention banner that opens the
  existing executable picker.
  It edits name, executable, arguments and cover. Proton, WINEPREFIX and
  Windows components appear only for Windows Proton launches. **Remove game**
  deletes the local folder after confirmation; Steam and Epic entries have no
  remove action.
- **Introduction guide**: a short multipage modal (Back/Next, dots, Skip)
  shown on first run. The first page lists what the system must provide, with
  the install command for Arch, Debian/Ubuntu or Fedora detected from the
  system and a copy button; the following pages explain the library, covers,
  launching and Big Picture. Closing it in any way marks it as seen, and it
  can be reopened any time from About (the version number in the sidebar):
  **Show introductory guide**. The About dialog also carries the version,
  credits, project page and license.
- **Preferences** for the global Proton, closing the launcher when a game
  starts (desktop only), environment variables, local game folders and
  WINEPREFIX parent, Windows components, import sources, covers
  (animated/static, size, refresh, providers), and UI language
  (English/Italian, auto-detected from the system locale). Import sources
  switched off disappear from the sidebar, which has a fixed width.

## Performance

These numbers come from the 1.0.22 release build on a 1920x1080 Wayland session
(GTK 4.22, Libadwaita 1.9), measured with `/proc` sampling over 20 seconds
after 40 seconds of settling. The launcher is event driven: when nothing is
happening it does not poll.

| Scenario | CPU | Main loop wakeups | RAM (RSS) | Startup |
| --- | --- | --- | --- | --- |
| Big Picture, settled Home | 0.0 % | 0 /s | ~212 MiB | ~240 ms |
| Desktop grid, static covers | 0.0 % | 0 /s | ~143 MiB | ~60 ms |
| Desktop grid, animated covers | ~11 % | ~680 /s | ~193 MiB | ~60 ms |
| Game running (window hidden, playback paused) | ~0 % | 0 /s | stable | n/a |

- Animated covers are the only idle load: the visible loops render at 30-50
  fps and their frame timers account for the wakeups in that row. Static covers
  and Big Picture settle at zero main loop wakeups.
- The first seconds after start can wake the loop 2-4 times per second while
  thumbnails, palettes and artwork arrive, then the process goes quiet.
- 33 threads in Big Picture and 29 on the desktop, including worker pools that
  sleep when idle.
- Release binary: about 7.5 MB. AppImage: about 3.6 MB.
- Startup: about 60 ms until the desktop window is ready with warm caches.
  Big Picture takes about 240 ms because it waits for the compositor's
  fullscreen round trip.

Details, before/after tables and the measurement method are in
[AUDIT.md](AUDIT.md); the repeatable sampler is
[`scripts/measure.sh`](scripts/measure.sh). Results depend on the machine,
drivers and library size.

## Requirements

- Linux with GTK 4.22+ and Libadwaita 1.9+ (GTK 4.24 / Libadwaita 1.10 also tested)
- `umu-launcher` for Windows games without online-fix
- `cabextract` and `curl` or `wget` for the winetricks component path
- `xdg-utils` for Epic URI launches
- `fuse2` to run the AppImage directly; not needed with `--appimage-extract-and-run`
- Steam and a Proton build for Steam/Windows games; the launcher discovers Proton from Steam
- The official Epic Games Launcher if you want to import Epic games
- Optional: a [SteamGridDB API key](https://www.steamgriddb.com/api/v2) for its
  artwork. Steam covers work without any key
- Rust 1.92+ (edition 2024) when building from source
- winetricks is bundled with the launcher; do not install it separately

### Runtime dependencies

Arch/CachyOS:

```sh
sudo pacman -S --needed gtk4 libadwaita umu-launcher cabextract curl xdg-utils fuse2
```

Steam and Proton are separate, because the Steam package is large and is not
needed for a local-only library:

```sh
sudo pacman -S --needed steam
```

On vanilla Arch, if `umu-launcher` is not in your repositories, install it from
[its project page](https://github.com/Open-Wine-Components/umu-launcher).
`ffmpeg` is optional and improves the icons extracted from Windows
executables; without it the launcher uses the game cover. `icoextract` is an
optional extra for executable icons.

Debian/Ubuntu:

```sh
sudo apt install libgtk-4-1 libadwaita-1-0 cabextract curl xdg-utils libfuse2
```

Install `umu-launcher` from its project documentation (it is not always
packaged), and Steam plus a Proton build for Windows games.

Fedora:

```sh
sudo dnf install gtk4 libadwaita umu-launcher cabextract curl xdg-utils fuse
```

### Build dependencies

Arch:

```sh
sudo pacman -S --needed base-devel rust gtk4 libadwaita
```

Debian/Ubuntu:

```sh
sudo apt install build-essential pkg-config libgtk-4-dev libadwaita-1-dev cargo rustc
```

## Install

### Arch/CachyOS (AUR)

An AUR package is prepared in [`packaging/aur`](packaging/aur). Once it is
published, pacman installs the runtime dependencies automatically:

```sh
yay -S rogue-launcher
```

or:

```sh
paru -S rogue-launcher
```

The package depends on GTK 4, Libadwaita, umu-launcher, cabextract, curl and
xdg-utils. Steam, `ffmpeg` and `icoextract` are optional. Publishing
instructions are in [`packaging/aur/README.md`](packaging/aur/README.md).
Until the package is published, use the AppImage or build from source.

A development package, `rogue-launcher-git`, builds the current `master` and is
the easiest way to test changes. Update it with:

```sh
yay -Syu --devel
```

The two packages conflict because both install `/usr/bin/rogue-launcher`.
The stable package is updated with `packaging/aur/update.sh` after a release.

### AppImage

The x86_64 AppImage is attached to the
[latest release](https://github.com/xBh4ne/rogue-launcher/releases/latest)
(`RogueLauncher-1.1.2-x86_64.AppImage`).

An AppImage cannot install system packages. Install the runtime dependencies
above first; on Arch/CachyOS the AUR package is the simpler path.

```sh
chmod +x RogueLauncher-1.1.2-x86_64.AppImage
./RogueLauncher-1.1.2-x86_64.AppImage
```

The AppImage does **not** bundle GTK 4 or Libadwaita: install the runtime
dependencies above, then run it. The system must provide `libgtk-4.so.1` and
`libadwaita-1.so.0`. If they are missing, the AppImage prints the exact missing
libraries and the install command for Arch, Debian/Ubuntu and Fedora instead of
failing with a bare loader error. The AppImage does include winetricks; the
Microsoft components it installs are downloaded at runtime. Running it directly
requires FUSE; without FUSE use:

```sh
./RogueLauncher-1.1.2-x86_64.AppImage --appimage-extract-and-run
```

### From source

```sh
git clone https://github.com/xBh4ne/rogue-launcher.git
cd rogue-launcher
./scripts/install.sh
```

This builds a release binary and installs it, the `.desktop` file and the icon
under `~/.local`. To build only:

```sh
cargo build --release -p rogue-launcher
```

Useful flags: `rogue-launcher --scan` forces a rescan on startup,
`rogue-launcher --preferences` opens Preferences directly, `--big-picture`
starts in the controller-first fullscreen interface, `--check <game-id>` prints
the resolved launch command and `--launch <game-id>` starts a game directly
(both useful when debugging a launch).

## Usage

1. **Launch the app.** On first start Steam and Epic games are imported
   automatically from local data; nothing needs to be logged in. Press
   `Ctrl+R` (or the reload button) to rescan at any time.
2. **Browse the library.** The sidebar filters by source, and the search
   button expands an inline search field (`Ctrl+K` or `Ctrl+F` focuses it)
   that filters the library live and closes when focus moves elsewhere.
   `Ctrl+B` shows/hides the sidebar.
   Left-click a tile to play; the pencil that appears on hover opens the editor.
3. **Add local games.** Open **Preferences → Game folders** (or click the
   button shown while no local games exist) and select a folder: each direct
   subfolder becomes a game. If several executables look plausible, the editor
   asks you to choose; the choice is remembered. Add more folders in the same
   section and rescan. New games copied into a folder are picked up
   automatically (also after a restart); removing a folder there hides its
   games without deleting anything, and re-adding it brings them back. A
   rescan drops local games whose folder was deleted; games on an unmounted
   drive (missing parent folder) are kept.
4. **Edit a game.** Right-click a grid tile.
   The editor autosaves on focus loss and switch changes. For local games,
   **Remove game** deletes the game folder from disk (with an optional switch
   to remove the prefix too) and **Reset prefix** deletes the WINEPREFIX so it
   is recreated at the next launch. It also works when the folder was already
   deleted or removed from the scan list. Steam and Epic games cannot be
   removed here, and there is no hide-only action.
5. **Windows components.** For local Windows games, enable **Preferences →
   Windows components** to prepare each prefix once on first launch, or use
   **Install Windows components** in the game editor. The global selector offers
   None, Minimal, Common, Moderate, Aggressive and a custom list; None installs
   nothing and there are no hidden defaults. In the editor, leave the game on
   **Use global default** to follow that selection, or pick a preset / edit the
   list for that game only; a non-empty per-game list replaces the global one.
   Already installed verbs are skipped. Deselecting a verb rebuilds the prefix
   (winetricks cannot uninstall) while preserving the user profile, ProgramData
   and HKCU registry, so saves survive; the remaining selection is then
   installed. The same sync runs before launch while the automatic switch is on.
   Failed verbs are not retried automatically on later launches, so use
   **Install now** to retry them. The first run needs network access and
   `cabextract`.
6. **Covers.** **Preferences → Covers** switches between static and animated
   covers, picks the cover size for the desktop (from **Tiny** to
   **Colossal**) and offers **Missing** (only games
   without a cover) or **Re-download all** (searches everything again and
   removes covers no enabled source finds).
   **Preferences → Cover sources** enables and orders SteamGridDB and Steam,
   stores the SteamGridDB key and tests each provider. Steam
   works without a key, so it also fills the covers of local and Epic games
   that it recognises by title. Open the game editor with the pencil on the
   tile and choose **Manage covers…**, or run `--pick-cover <game-id>` to open
   the manager directly, for the per-game carousels, custom static cover and
   Big Picture assets.
7. **Big Picture.** Press the controller's center/guide button from the
   desktop, click the expand icon in the header, start with `--big-picture`,
   or enable **Auto-start** in the console settings. Use a controller or the
   keyboard; `Esc` / `Ctrl+B` return to the desktop.

### Shortcuts

| Shortcut | Where | Action |
| --- | --- | --- |
| `Ctrl+R` | Desktop | Rescan Steam, Epic and local folders |
| `Ctrl+B` | Desktop | Show/hide the category sidebar |
| `Ctrl+K` / `Ctrl+F` | Desktop | Open and focus the library search bar |
| Center / Guide / PS | Desktop | Open Big Picture |
| `Ctrl+F` | Big Picture | Open the global search overlay |
| `Ctrl+B` / `Esc` | Big Picture | Leave Big Picture (`Esc` also goes back) |
| Arrows / `Enter` | Big Picture | Move focus and confirm |
| `Enter` | Desktop | Activate the focused control |

### Big Picture controls

- D-pad / left stick: move. **A** confirm, **B / Esc** back, **Y** search,
  **LB / RB** switch Home ↔ Library, **LT / RT** cycle the library filter,
  **Start** opens the console settings. Keyboard arrows, Enter and Esc work as
  well; `Ctrl+F` opens search and `Ctrl+B` leaves Big Picture.
- Library: A opens the Detail screen, B returns to the previous screen. In
  Detail, Down from GIOCA enters the secondary actions and Up goes back to
  GIOCA.
- Settings: Up/Down walk the categories, Right enters the rows; sliders change
  with Left/Right, and every row is one focus target.

## How online-fix games are launched

Online-fix games are handled entirely by Rogue Launcher; there is no delegation
to `onlinefix-linux-launcher` and `umu-run` is not used for them. The launch plan
is:

```text
<SteamLinuxRuntime>/run -- <selected Proton>/proton run <exe> [arguments]
STEAM_COMPAT_DATA_PATH=<WINEPREFIX>
STEAM_COMPAT_CLIENT_INSTALL_PATH=~/.steam/steam
WINEDLLOVERRIDES=d3d11=n;dxgi=n;...;<detected DLL overrides>
WINEDEBUG=-all
SteamOverlayGameId=<FakeAppId or 480>
LD_PRELOAD=<Steam ubuntu12_32 and ubuntu12_64 gameoverlayrenderer.so>
```

`PROTON_USE_WINED3D` and `PROTON_ENABLE_WAYLAND` are deliberately left unset:
Proton treats any non-empty string (including `"false"`) as enabled, which
breaks the native-only DLL overrides and the game window. The override list is
detected again at launch time, so updating a fix does not require a rescan.
User overrides entered in the editor are merged on top. Games without a fix keep
their normal Steam/Epic/native launch mode and still work. Steam is started
automatically when needed, and the Steam overlay is enabled by default for
online-fix games. The bogus `STEAM_OVERLAY=1` variable is not used: it made the
overlay fail to load (`err 126`).

## Files and directories

| Path | Content |
| --- | --- |
| `~/.config/launcher-x/config.json` | settings, paths, API key (mode `0600`) |
| `~/.local/share/launcher-x/library.json` | game library and ignored ids |
| `~/.local/share/launcher-x/covers/` | downloaded covers |
| `~/.local/share/launcher-x/prefixes/` | WINEPREFIX directories, named after each game's stable id (e.g. `steam-413150`); older name-based directories are reused when present |
| `~/.local/share/launcher-x/logs/launcher-x.log` | application and cover-provider diagnostics |
| `~/.local/share/launcher-x/logs/games.log` | game process output |
| `~/.local/share/launcher-x/logs/winetricks.log` | Windows component installation output |
| `~/.cache/winetricks/` | Microsoft components downloaded by winetricks |
| `~/.local/share/applications/launcher-x-*.desktop` | generated entries for local games |

The historical `launcher-x` directory names are intentionally kept, so existing
libraries, settings and prefixes survive the rename to Rogue Launcher. All
locations can be overridden with `LAUNCHERX_CONFIG_DIR`, `LAUNCHERX_DATA_DIR` and
`LAUNCHERX_CACHE_DIR`.

## Troubleshooting

`rogue-launcher --check-steam` prints every Steam root the launcher looked at,
which `steamapps` folders and manifests exist, the Steam client it would use,
the Proton installs it found and whether the overlay libraries are present. Run
it when Steam or Proton are not detected. `--check-covers "Title"` and
`--check-artwork "Title"` do the same for covers and Big Picture artwork.

## Limitations

- Epic games without an online-fix are launched through the official Epic
  Games Launcher; an Epic online-fix uses the same direct Proton path as a
  local fix. The manual direct executable mode has been removed.
- SteamGridDB and the Steam storefront rate-limit their public endpoints, so a
  large library is filled gradually. The floating status pill reports the
  current progress and the final outcome.
- RAWG, LaunchBox, ScreenScraper and MobyGames integrations are retained in the
  codebase but are no longer selectable in Preferences.
- Steam library data must be generated by the real clients; the launcher cannot
  discover games that were never installed locally.
- Online-fix detection is file based. Fixes that need manual registry edits,
  ini patching or extra DLLs outside the game folder may need manual overrides.
- Windows components are installed by winetricks into the game prefix. They
  need network access and `cabextract`; Microsoft files are never bundled.
  Verbs that require a GUI or a reboot may not install automatically, and
  failed verbs require a manual retry from the game editor.
- The AppImage does not bundle GTK/Libadwaita and needs FUSE (or the
  `--appimage-extract-and-run` flag).
- Changing the language requires restarting the app.
- No game installation, update, uninstall or store account management.

## AI assistance

Generative AI and a coding agent helped build this project. They were used to
speed up development; every design choice was made consciously, the code was
reviewed and tested, and performance and visual details were measured before
release. Read the full [AI assistance notice](AI_NOTICE.md).

## Credits

- [onlinefix-linux](https://github.com/ZzEdovec/onlinefix-linux), reference
  for online-fix detection, `WINEDLLOVERRIDES` and Steam handling.
- [Cartridges](https://codeberg.org/kramo/cartridges), reference for Steam
  import, SteamGridDB usage and animated cover rendering.
- [umu-launcher](https://github.com/Open-Wine-Components/umu-launcher) and
  Valve's Proton for running Windows games.
- [winetricks](https://github.com/Winetricks/winetricks) (LGPL-2.1-or-later)
  for installing Windows components. The bundled script is in
  `third_party/winetricks`, with its license.
- [Google Sans](https://github.com/googlefonts/googlesans) (SIL Open Font
  License 1.1): bundled UI font, shipped as static instances in
  `assets/fonts/GoogleSans-*.ttf` with `assets/fonts/OFL.txt`.
- [PS5ish](https://github.com/davidkgriggs/PS5ish) by davidkgriggs: PS5 UI
  reference for Big Picture (focus, press pulse, rotating ring and title
  timings). MIT; see `third_party/ps5ish/LICENSE`. The Sony artwork and
  PlayStation4 font vendored under `third_party/ps5ish/assets` are **not**
  MIT-licensed and are not included in the compiled binary.

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
