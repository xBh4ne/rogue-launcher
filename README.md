<p align="center">
  <img src="assets/icons/hicolor/scalable/apps/io.github.xBh4ne.LauncherX.svg" width="120" alt="Rogue Launcher icon">
</p>

<h1 align="center">Rogue Launcher</h1>

<p align="center">
  <b>Steam, Epic and DRM-free games in one fast, controller-first launcher.</b><br>
  Rust · GTK 4 · Libadwaita · local data only · no accounts, no telemetry
</p>

<p align="center">
  <a href="https://github.com/xBh4ne/rogue-launcher/releases/latest"><img src="https://img.shields.io/badge/Download-1.1.6-brightgreen?style=flat-square" alt="Download 1.1.6"></a>
  <a href="https://github.com/xBh4ne/rogue-launcher/releases/latest"><img src="https://img.shields.io/github/v/release/xBh4ne/rogue-launcher?style=flat-square&amp;label=release" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--or--later-blue?style=flat-square" alt="License"></a>
  <img src="https://img.shields.io/badge/platform-Linux-2b2b2b?style=flat-square" alt="Platform">
  <img src="https://img.shields.io/badge/GTK-4.22%2B-4a86cf?style=flat-square" alt="GTK 4.22+">
</p>

Rogue Launcher gathers installed **Steam** games, **Epic Games** titles and
**DRM-free / online-fix** folders in one clean grid. It reads local installation
data only: no store login, no background service, no telemetry. Windows games
run through [umu-launcher](https://github.com/Open-Wine-Components/umu-launcher)
with a system Proton; online-fix games use Rogue Launcher's own Proton launch
path.

## Media

### Desktop

<p align="center">
  <img src="docs/screenshots/desktop-grid.gif" width="80%" alt="Desktop grid with animated covers">
  <br>
  <sub><b>Grid</b>: covers, animated artwork and the category sidebar</sub>
</p>

<p align="center">
  <img src="docs/screenshots/desktop-preferences.jpg" width="49%" alt="Preferences">
  <img src="docs/screenshots/desktop-cover-manager.jpg" width="49%" alt="Cover manager">
  <br>
  <sub><b>Preferences</b>: engine, folders and components</sub>
  &nbsp;&nbsp;&nbsp;&nbsp;
  <sub><b>Cover manager</b>: current art and provider grids</sub>
</p>

### Big Picture

<p align="center">
  <img src="docs/screenshots/big-picture-home.jpg" width="49%" alt="Big Picture Home">
  <img src="docs/screenshots/big-picture-library.jpg" width="49%" alt="Big Picture Library">
  <br>
  <sub><b>Home</b>: hero artwork, title logo and the icon rail</sub>
  &nbsp;&nbsp;&nbsp;&nbsp;
  <sub><b>Library</b>: source filters and the virtualized grid</sub>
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

- **One library, local data only.** Import installed Steam and Epic games from
  their local files and add any number of DRM-free folders. Source filters live
  in a collapsible sidebar; search filters the whole library live. No account,
  login, telemetry or background service.
- **Local folders.** Every direct subfolder becomes a game; installers, crash
  handlers, updaters and redistributables are ignored, native Linux builds are
  preferred over `.exe` files, and ambiguous executables ask you to pick one.
  New games copied into a folder are detected automatically; removing a folder
  hides its games without touching files and re-adding it restores them.
- **Desktop grid.** Cover-size presets from Tiny to Colossal, animated covers
  (WebP/GIF/APNG) playing smoothly with disk-cached frames, hover title, and
  incremental cover loading that keeps large libraries responsive.
- **Game editor.** Opens from the pencil on a tile and autosaves. Shows origin,
  execution and online-fix info; edits name, executable, arguments and cover.
  Proton, WINEPREFIX and Windows components appear only for Proton launches.
  **Remove game** deletes the local folder (optionally its prefix); **Reset
  prefix** recreates it on the next launch. Steam and Epic entries cannot be
  removed.
- **Covers.** SteamGridDB and the keyless Steam storefront are tried in order
  with automatic fallback; Steam alone covers local and Epic games by title.
  Choose static or animated covers and update only **missing** covers or
  **re-download all**. The per-game cover manager edits static/animated covers,
  icon, title logo and background art with current art, provider grids, local
  uploaded covers (static, with per-image delete) and a loading shimmer.
- **Online-fix support.** Detects `OnlineFix*.dll`, `steamfix.ini`, `winmm.txt`,
  `dlllist.txt`, `launch_data.of*` and similar markers, rebuilds
  `WINEDLLOVERRIDES` from the current files on every launch, enables the Steam
  overlay via `LD_PRELOAD` + `SteamOverlayGameId` and uses the matching Steam
  Linux Runtime when available. Games without a fix keep their normal mode.
- **Windows components.** Bundled winetricks installs the selected runtime
  components into the game prefix (None, Minimal, Common, Moderate, Aggressive
  or a custom per-game list) before the first launch. Removing a verb rebuilds
  the prefix while preserving user profile, ProgramData and HKCU settings;
  failures never block launching.
- **Big Picture.** A fullscreen, controller-first view of the same library:
  Home icon rail with hero art and logo, virtualized Library grid, cinematic
  Detail with Play pill and secondary actions, global search with on-screen
  keyboard, and Settings. Uses a subtle Material You palette derived from the
  selected game's cover, neutral where nothing is selected; Steam and
  SteamGridDB artwork (hero, logo, icon) is cached in the background.
- **System theme.** The desktop follows the resolved GTK/Libadwaita theme
  colours with a restrained tint on backgrounds and pastel primary buttons;
  without a chromatic system accent/theme it falls back to neutral greyscale.
  Changes apply live, while Big Picture keeps its per-game palette.
- **Introduction guide.** A short six-page first-run tour with Back/Next, Skip
  and Start; reopen it from About (click the sidebar version number). Any close
  marks it as seen.
- **Preferences.** Global Proton, close-launcher-on-launch, environment
  variables, local folders and WINEPREFIX parent, Windows components, import
  sources, covers (static/animated, size, refresh, provider order and
  SteamGridDB key) and UI language (English/Italian, auto-detected).

## Performance

The launcher is event driven and does not poll when idle.

- **Fast startup:** the window appears in about 60 ms with warm caches; tiles
  and covers are created progressively so even very large libraries become
  interactive immediately.
- **Workers everywhere:** thumbnails, animated-cover frames, Big Picture
  backdrops, palettes and provider queries run off the GTK main thread and are
  cached on disk.
- **Quiet when idle:** Big Picture and the desktop with static covers settle to
  ~0% CPU and no main-loop wakeups. Animated covers are the only idle load and
  pause off-screen, behind dialogs or while a game is running.
- **Small footprint:** release binary ~8 MB; AppImage ~5 MB.

Detailed before/after measurements live in [AUDIT.md](AUDIT.md); the repeatable
sampler is [`scripts/measure.sh`](scripts/measure.sh).

## Requirements

- Linux with GTK 4.22+ and Libadwaita 1.9+ (GTK 4.24 / Libadwaita 1.10 also tested)
- `umu-launcher` for Windows games without online-fix
- `cabextract` and `curl` or `wget` for the winetricks component path
- `xdg-utils` for Epic URI launches
- `fuse2` to run the AppImage directly; not needed with `--appimage-extract-and-run`
- Steam and a Proton build for Steam/Windows games; the launcher discovers Proton from Steam
- The official Epic Games Launcher to import Epic games
- Optional: a [SteamGridDB API key](https://www.steamgriddb.com/api/v2) for its
  artwork. Steam covers work without any key
- Rust 1.92+ (edition 2024) when building from source
- winetricks is bundled with the launcher; do not install it separately

### Runtime dependencies

Arch/CachyOS:

```sh
sudo pacman -S --needed gtk4 libadwaita umu-launcher cabextract curl xdg-utils fuse2
```

Steam and Proton are separate because the Steam package is large and not needed
for a local-only library:

```sh
sudo pacman -S --needed steam
```

On vanilla Arch, if `umu-launcher` is not in your repositories, install it from
[its project page](https://github.com/Open-Wine-Components/umu-launcher).
`ffmpeg` and `icoextract` are optional for executable icons.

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
# or
paru -S rogue-launcher
```

A development package, `rogue-launcher-git`, builds the current `master`
(`yay -Syu --devel`). The two packages conflict because both install
`/usr/bin/rogue-launcher`. Publishing instructions are in
[`packaging/aur/README.md`](packaging/aur/README.md).

### AppImage

The x86_64 AppImage is attached to the
[latest release](https://github.com/xBh4ne/rogue-launcher/releases/latest)
(`RogueLauncher-1.1.6-x86_64.AppImage`).

```sh
chmod +x RogueLauncher-1.1.6-x86_64.AppImage
./RogueLauncher-1.1.6-x86_64.AppImage
```

The AppImage does **not** bundle GTK 4 or Libadwaita: install the runtime
dependencies above first. If they are missing, it prints the exact missing
libraries and the install command for Arch, Debian/Ubuntu and Fedora. Without
FUSE use:

```sh
./RogueLauncher-1.1.6-x86_64.AppImage --appimage-extract-and-run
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

Useful flags: `--scan` rescans on startup, `--preferences` opens Preferences,
`--big-picture` starts the fullscreen interface, `--check <game-id>` prints the
launch command, `--launch <game-id>` starts a game directly and
`--pick-cover <game-id>` opens the cover manager.

## Usage

1. **Launch the app.** Steam and Epic games are imported automatically from
   local data; nothing needs to be logged in. `Ctrl+R` rescans.
2. **Browse.** The sidebar filters by source; the search button or
   `Ctrl+K` / `Ctrl+F` opens the live inline filter; `Ctrl+B` toggles the
   sidebar. Left-click a tile to play; hover the pencil to edit.
3. **Add local games.** Open **Preferences → Game folders** and pick a folder:
   each direct subfolder becomes a game. New games are detected automatically;
   removing a folder hides its games without deleting anything. A rescan drops
   folders that were deleted, but keeps games on unmounted drives.
4. **Edit a game.** The editor autosaves on focus loss. For local games,
   **Remove game** deletes the folder from disk (with an optional switch for the
   prefix) and **Reset prefix** recreates it on the next launch.
5. **Covers.** **Preferences → Covers** switches static/animated covers, size,
   refresh actions and provider order; SteamGridDB's key lives there too. Use
   the pencil's **Manage covers…** or `--pick-cover <game-id>` for the per-game
   cover manager and Big Picture artwork.
6. **Windows components.** Enable **Preferences → Windows components** to
   prepare prefixes before first launch, or use **Install Windows
   components** in the editor. None installs nothing; presets and custom lists
   are available globally and per game. Failed verbs are skipped automatically
   and can be retried from the editor. The first run needs network access and
   `cabextract`.
7. **Big Picture.** Press the controller's center/guide button, click the
   expand icon in the header, start with `--big-picture`, or enable
   **Auto-start** in console settings. `Esc` / `Ctrl+B` return to the desktop.

### Shortcuts

| Shortcut | Where | Action |
| --- | --- | --- |
| `Ctrl+R` | Desktop | Rescan Steam, Epic and local folders |
| `Ctrl+B` | Desktop | Show/hide the category sidebar |
| `Ctrl+K` / `Ctrl+F` | Desktop | Open and focus the library search bar |
| Center / Guide / PS | Desktop | Open Big Picture |
| `Ctrl+F` | Big Picture | Open the global search overlay |
| `Ctrl+B` / `Esc` | Big Picture | `Ctrl+B` leaves; `Esc` goes back (leaves from Home) |
| Arrows / `Enter` | Big Picture | Move focus and confirm |

### Big Picture controls

- **D-pad / left stick** move; **A** confirm, **B / Esc** back, **Y** search,
  **LB / RB** switch Home ↔ Library, **LT / RT** cycle the library filter,
  **Start** opens console settings. Keyboard arrows, Enter and Esc work too.
- **Library:** A opens Detail, B returns. In Detail, Down from Play enters the
  secondary actions and Up goes back.
- **Settings:** Up/Down walk categories, Right enters rows; sliders change with
  Left/Right and each row is one focus target.

## How online-fix games are launched

Online-fix games are handled entirely by Rogue Launcher; there is no delegation
to `onlinefix-linux-launcher` and `umu-run` is not used for them:

```text
<SteamLinuxRuntime>/run -- <selected Proton>/proton run <exe> [arguments]
STEAM_COMPAT_DATA_PATH=<WINEPREFIX>
STEAM_COMPAT_CLIENT_INSTALL_PATH=~/.steam/steam
WINEDLLOVERRIDES=d3d11=n;dxgi=n;...;<detected DLL overrides>
WINEDEBUG=-all
SteamOverlayGameId=<FakeAppId or 480>
LD_PRELOAD=<Steam ubuntu12_32 and ubuntu12_64 gameoverlayrenderer.so>
```

Photon Launcher online-fix releases (`OnlineFix.json` or `launch_data.of*`
beside `Launcher.exe`) are detected automatically: the launcher starts
`Launcher.exe` (even if the inner game exe was selected), and copies
`Newtonsoft.Json.dll` next to it when missing — using the game's own managed
copy or the bundled MIT fallback — so Wine-Mono can start the launcher. Pick
the game's server in that window and click Connect to start the game.

`PROTON_USE_WINED3D` and `PROTON_ENABLE_WAYLAND` are deliberately left unset:
Proton treats any non-empty string (including `"false"`) as enabled, which
breaks the native-only DLL overrides and the game window. Overrides are detected
again at launch, so updating a fix needs no rescan; user overrides from the
editor are merged on top. The bogus `STEAM_OVERLAY=1` variable is not used: it
made the overlay fail to load (`err 126`).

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

The historical `launcher-x` directory names are kept so existing libraries,
settings and prefixes survive the rename to Rogue Launcher. Locations can be
overridden with `LAUNCHERX_CONFIG_DIR`, `LAUNCHERX_DATA_DIR` and
`LAUNCHERX_CACHE_DIR`.

## Troubleshooting

`rogue-launcher --check-steam` prints every Steam root, `steamapps` folder and
manifest, the Steam client it would use, Proton installs and overlay libraries.
`--check-covers "Title"` and `--check-artwork "Title"` do the same for covers
and Big Picture artwork.

## Limitations

- Epic games without an online-fix launch through the official Epic Games
  Launcher; Epic online-fix games use the direct Proton path.
- SteamGridDB and the Steam storefront rate-limit their public endpoints, so a
  large library fills gradually; the status pill reports progress and outcome.
- Steam and Epic library data must come from the real clients.
- Online-fix detection is file based; fixes needing registry edits, ini patches
  or external DLLs may need manual overrides.
- Windows components need network access and `cabextract`; Microsoft files are
  never bundled. Verbs needing a GUI or reboot may require a manual retry.
- The AppImage does not bundle GTK/Libadwaita and needs FUSE (or
  `--appimage-extract-and-run`).
- Changing the language requires restarting the app.
- No game installation, update, uninstall or store account management.

## AI assistance

Generative AI and a coding agent helped build this project. They were used to
speed up development; every design choice was made consciously, the code was
reviewed and tested, and performance and visual details were measured before
release. Read the full [AI assistance notice](AI_NOTICE.md).

## Credits

- [onlinefix-linux](https://github.com/ZzEdovec/onlinefix-linux), reference for
  online-fix detection, `WINEDLLOVERRIDES` and Steam handling.
- [Cartridges](https://codeberg.org/kramo/cartridges), reference for Steam
  import, SteamGridDB usage and animated cover rendering.
- [umu-launcher](https://github.com/Open-Wine-Components/umu-launcher) and
  Valve's Proton for running Windows games.
- [winetricks](https://github.com/Winetricks/winetricks) (LGPL-2.1-or-later)
  for installing Windows components. The bundled script is in
  `third_party/winetricks`, with its license.
- [Newtonsoft.Json](https://www.newtonsoft.com/json) (MIT): fallback assembly
  copied next to online-fix Photon Launchers, shipped in
  `third_party/newtonsoft-json` with its license.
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
