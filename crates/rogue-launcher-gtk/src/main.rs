// SPDX-License-Identifier: GPL-3.0-or-later

mod animated;
mod app;
mod artwork_fetch;
mod asset_manager;
mod backdrop;
mod bigpicture;
mod card_grid;
mod cover_index;
mod cursors;
mod desktop_theme;
mod dialogs;
mod dynamic_theme;
mod fonts;
mod game_session;
mod gamepad;
mod jobs;
mod setup_guide;
mod smooth_scroll;
mod status;
mod thumbs;
mod wakeup;
mod widgets;

use clap::Parser;
use gio::prelude::*;
use rogue_launcher_core::{APP_ID, VERSION};

use std::io::Write;
use std::sync::{Arc, Mutex};

#[derive(Debug, Parser)]
#[command(
    name = "rogue-launcher",
    about = "A minimal Linux game launcher",
    version
)]
struct Args {
    /// Rescan all configured sources on startup.
    #[arg(long)]
    scan: bool,
    /// Open the Preferences dialog on startup (useful for debugging).
    #[arg(long)]
    preferences: bool,
    /// Print the resolved launch command for a game id and exit.
    #[arg(long, value_name = "GAME_ID")]
    check: Option<String>,
    /// Launch a game directly and print the result (for debugging).
    #[arg(long, value_name = "GAME_ID")]
    launch: Option<String>,
    /// Query the cover providers for a title, download the cover and exit.
    #[arg(long, value_name = "TITLE")]
    check_covers: Option<String>,
    /// Print the Steam hero, logo and icon URLs for a title and exit.
    #[arg(long, value_name = "TITLE")]
    check_artwork: Option<String>,
    /// Print whether the bundled icons resolve in the current theme and exit.
    #[arg(long)]
    check_icons: bool,
    /// Print Steam, Proton and overlay detection details and exit.
    #[arg(long)]
    check_steam: bool,
    /// Restrict --check-covers to one provider (igdb, rawg, steamgriddb, ...).
    #[arg(long, value_name = "PROVIDER")]
    provider: Option<String>,
    /// Open the cover manager for a game id on startup (diagnostics).
    #[arg(long, value_name = "GAME_ID")]
    pick_cover: Option<String>,
    /// Start directly in the controller-first Big Picture interface.
    #[arg(long)]
    big_picture: bool,
}

fn main() {
    let args = Args::parse();
    // Must happen before GTK creates any font map.
    fonts::configure();
    filter_glib_logs();
    init_logging();

    if let Some(id) = &args.check {
        check_launch(id);
        return;
    }
    if let Some(id) = &args.launch {
        launch_now(id);
        return;
    }
    if let Some(title) = &args.check_covers {
        check_covers(title, args.provider.as_deref());
        return;
    }
    if let Some(title) = &args.check_artwork {
        check_artwork(title);
        return;
    }
    if args.check_icons {
        check_icons();
        return;
    }
    if args.check_steam {
        check_steam();
        return;
    }

    let application = adw::Application::new(Some(APP_ID), gio::ApplicationFlags::NON_UNIQUE);
    application.connect_activate(move |app| {
        app::activate(
            app,
            args.scan,
            args.preferences,
            args.pick_cover.clone(),
            args.big_picture,
        )
    });
    // clap already consumed our arguments; GTK must not parse them again.
    let no_args: [&str; 0] = [];
    std::process::exit(application.run_with_args(&no_args).get() as i32);
}

#[derive(Clone)]
struct FileWriter {
    file: Arc<Mutex<std::fs::File>>,
}

impl Write for FileWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut file = self
            .file
            .lock()
            .map_err(|_| std::io::Error::other("log lock poisoned"))?;
        file.write_all(buf)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file
            .lock()
            .map_err(|_| std::io::Error::other("log lock poisoned"))?
            .flush()
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for FileWriter {
    type Writer = FileWriter;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

fn init_logging() {
    use tracing_subscriber::prelude::*;

    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let dirs = rogue_launcher_core::paths::AppDirs::system();
    let _ = std::fs::create_dir_all(dirs.logs_dir());
    let log_path = dirs.log_file();
    // Keep the log bounded without pulling in a rotation dependency.
    if std::fs::metadata(&log_path).is_ok_and(|meta| meta.len() > 5 * 1024 * 1024) {
        let _ = std::fs::rename(&log_path, log_path.with_extension("log.1"));
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map(|file| FileWriter {
            file: Arc::new(Mutex::new(file)),
        });

    let result = match file {
        Ok(writer) => tracing_subscriber::registry()
            .with(filter)
            .with(
                tracing_subscriber::fmt::layer()
                    .with_writer(std::io::stderr)
                    .with_target(false),
            )
            .with(
                tracing_subscriber::fmt::layer()
                    .with_writer(writer)
                    .with_ansi(false)
                    .with_target(false),
            )
            .try_init(),
        Err(_) => tracing_subscriber::registry()
            .with(filter)
            .with(
                tracing_subscriber::fmt::layer()
                    .with_writer(std::io::stderr)
                    .with_target(false),
            )
            .try_init(),
    };
    if result.is_err() {
        eprintln!("Rogue Launcher {VERSION}: logging already initialized");
    } else {
        tracing::info!("logging to {}", log_path.display());
    }
}

fn check_covers(title: &str, provider: Option<&str>) {
    use rogue_launcher_core::model::{Game, LaunchMode, Source, meta};
    use rogue_launcher_core::providers;
    use rogue_launcher_core::settings;

    let dirs = rogue_launcher_core::paths::AppDirs::system();
    let settings = settings::load_settings(&dirs.settings_file()).settings;
    let mut configs = settings.providers.clone();
    if let Some(name) = provider {
        let Some(kind) = provider_kind(name) else {
            println!("Unknown provider \"{name}\"");
            return;
        };
        configs.retain(|config| config.kind == kind);
        if configs.is_empty() {
            let mut config = providers::ProviderConfig::new(kind);
            config.enabled = true;
            configs.push(config);
        }
        for config in &mut configs {
            config.enabled = true;
        }
        if !configs[0].has_credentials() {
            println!(
                "{} has no credentials configured in {}",
                configs[0].kind.label(),
                dirs.settings_file().display()
            );
            return;
        }
    }

    let mut game = Game::new(
        format!("probe:{}", rogue_launcher_core::util::fnv1a_hex(title)),
        title,
        Source::Local,
        LaunchMode::Native,
    );
    game.meta
        .insert(meta::PLATFORM.to_string(), serde_json::json!("windows"));

    println!("Checking covers for {title:?}");
    println!(
        "Data directory: {} (covers go to {})",
        dirs.data_dir.display(),
        dirs.covers_dir().display()
    );
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let result =
        providers::fetch_with_fallback(&game, &configs, true, &cancel, |event| match event {
            providers::ProviderEvent::Started(kind) => println!("→ querying {}", kind.label()),
            providers::ProviderEvent::Finished(kind) => println!("← {}", kind.label()),
        });
    for attempt in &result.attempts {
        println!(
            "  {}: {} in {} ms{}",
            attempt.provider,
            attempt.outcome.label(),
            attempt.elapsed_ms,
            attempt
                .message
                .as_ref()
                .map(|message| format!(": {message}"))
                .unwrap_or_default()
        );
    }
    match result.candidate {
        Some(candidate) => {
            println!(
                "Selected: provider={} title={:?} resource={} size={}x{} url={}",
                candidate.provider,
                candidate.title,
                candidate.resource_id,
                candidate.width,
                candidate.height,
                candidate.url
            );
            match providers::download_candidate(&candidate, &game, &dirs) {
                Ok(path) => {
                    let size = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
                    println!("Downloaded: {} ({size} bytes)", path.display());
                    if let Ok(bytes) = std::fs::read(&path) {
                        println!(
                            "Detected image format: {:?}",
                            rogue_launcher_core::covers::sniff_image_extension(&bytes)
                        );
                    }
                }
                Err(error) => println!("Download failed: {error}"),
            }
        }
        None => {
            println!(
                "No cover found (errors: {})",
                if result.has_errors() { "yes" } else { "no" }
            );
        }
    }
}

fn check_steam() {
    use rogue_launcher_core::import::steam;
    use rogue_launcher_core::launch;

    println!(
        "HOME={:?} XDG_DATA_HOME={:?}",
        std::env::var_os("HOME"),
        std::env::var_os("XDG_DATA_HOME")
    );
    println!("Steam roots:");
    for root in steam::steam_roots() {
        let steamapps = root.join("steamapps");
        let vdf = steamapps.join("libraryfolders.vdf");
        println!(
            "  {} exists={} steamapps={} libraryfolders={}",
            root.display(),
            root.is_dir(),
            steamapps.is_dir(),
            vdf.is_file()
        );
    }
    println!("steamapps directories:");
    let dirs = steam::find_steamapps_dirs();
    if dirs.is_empty() {
        println!("  none");
    }
    for dir in dirs {
        let manifests = std::fs::read_dir(&dir)
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|entry| {
                        entry
                            .file_name()
                            .to_string_lossy()
                            .starts_with("appmanifest_")
                    })
                    .count()
            })
            .unwrap_or(0);
        println!("  {} manifests={manifests}", dir.display());
    }
    match launch::resolve_steam() {
        Ok((program, args)) => println!(
            "Steam client: {} {} (exists={})",
            program.display(),
            args.join(" "),
            program.is_file()
        ),
        Err(error) => println!("Steam client: not found ({error})"),
    }
    println!("Proton installs:");
    let proton = rogue_launcher_core::proton::discover();
    if proton.is_empty() {
        println!("  none");
    }
    for install in proton {
        println!("  {} -> {}", install.label(), install.path.display());
    }
    if let Some(home) = dirs::home_dir() {
        let steam = home.join(".steam/steam");
        for lib in ["ubuntu12_32", "ubuntu12_64"] {
            let path = steam.join(lib).join("gameoverlayrenderer.so");
            println!("Overlay {lib}: {}", path.is_file());
        }
    }
}

fn check_icons() {
    // The icon theme needs a display; an offscreen one is enough for lookup.
    let _ = gtk::init();
    app::register_icon_paths();
    let Some(display) = gtk::gdk::Display::default() else {
        println!("No display available");
        return;
    };
    let theme = gtk::IconTheme::for_display(&display);
    for name in [
        "epic-symbolic",
        "steam-symbolic",
        "space-symbolic",
        "online-fix-symbolic",
        "applications-games-symbolic",
        "game-controller-symbolic",
    ] {
        let found = theme.has_icon(name);
        let paintable = theme.lookup_icon(
            name,
            &[],
            32,
            1,
            gtk::TextDirection::Ltr,
            gtk::IconLookupFlags::empty(),
        );
        let file = paintable
            .file()
            .and_then(|file| file.path())
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "no file".to_string());
        println!("{name}: found={found} file={file}");
    }
}

fn check_artwork(title: &str) {
    use rogue_launcher_core::model::{Game, LaunchMode, Source};
    use rogue_launcher_core::providers;

    let mut game = Game::new("probe:artwork", title, Source::Local, LaunchMode::Native);
    game.name = title.to_string();
    match providers::steam_assets(&game) {
        Ok(assets) => {
            println!("Steam app {} ({})", assets.app_id, assets.name);
            for (label, url) in [
                ("cover", assets.cover),
                ("hero", assets.hero),
                ("logo", assets.logo),
                ("icon", assets.icon),
            ] {
                match url {
                    Some(url) => {
                        let status = match providers::fetch_image(&url) {
                            Ok(bytes) => format!("{} bytes", bytes.len()),
                            Err(error) => format!("failed: {error}"),
                        };
                        println!("  {label}: {url} ({status})");
                    }
                    None => println!("  {label}: not published"),
                }
            }
        }
        Err(error) => println!("Artwork lookup failed: {error}"),
    }
}

fn provider_kind(name: &str) -> Option<rogue_launcher_core::providers::ProviderKind> {
    use rogue_launcher_core::providers::ProviderKind;
    match name
        .trim()
        .to_ascii_lowercase()
        .replace(['-', '_', ' '], "")
        .as_str()
    {
        "sgdb" | "steamgriddb" => Some(ProviderKind::SteamGridDb),
        "igdb" => Some(ProviderKind::Igdb),
        "rawg" => Some(ProviderKind::Rawg),
        "launchbox" | "lb" => Some(ProviderKind::LaunchBox),
        "thegamesdb" | "tgdb" => Some(ProviderKind::TheGamesDb),
        "screenscraper" | "ss" => Some(ProviderKind::ScreenScraper),
        "mobygames" | "moby" => Some(ProviderKind::MobyGames),
        "steam" => Some(ProviderKind::Steam),
        _ => None,
    }
}

fn check_launch(id: &str) {
    use rogue_launcher_core::launch::LaunchPlan;
    use rogue_launcher_core::library::Library;
    use rogue_launcher_core::paths::AppDirs;
    use rogue_launcher_core::settings;

    let dirs = AppDirs::system();
    let settings = settings::load_settings(&dirs.settings_file()).settings;
    let library = Library::open(dirs.library_file()).library;
    let Some(game) = library.game(id) else {
        println!("Game \"{id}\" is not in the library");
        return;
    };
    println!("Game: {} ({})", game.name, game.id);
    println!(
        "Source: {}, launch mode: {}",
        game.source.label(),
        game.launch_mode.label()
    );
    println!("Executable: {:?}", game.executable);
    println!("Online-fix: {}, app id: {:?}", game.online_fix, game.app_id);
    for install in rogue_launcher_core::proton::discover() {
        println!(
            "Proton found: {} -> {}",
            install.label(),
            install.path.display()
        );
    }
    match LaunchPlan::build(game, &settings, &dirs) {
        Ok(plan) => {
            println!("Command: {}", plan.command_line());
            println!("Working dir: {:?}", plan.working_dir);
            for (key, value) in &plan.env {
                println!("  {key}={value}");
            }
        }
        Err(error) => println!("Launch error: {error}"),
    }
}

fn launch_now(id: &str) {
    use rogue_launcher_core::launch::{self, LaunchPlan};
    use rogue_launcher_core::library::Library;
    use rogue_launcher_core::model::{LaunchMode, Source};
    use rogue_launcher_core::paths::AppDirs;
    use rogue_launcher_core::settings;
    use rogue_launcher_core::winetricks;

    let dirs = AppDirs::system();
    let settings = settings::load_settings(&dirs.settings_file()).settings;
    let library = Library::open(dirs.library_file()).library;
    let Some(game) = library.game(id) else {
        println!("Game \"{id}\" is not in the library");
        return;
    };
    if game.online_fix {
        println!("ensure Steam: {:?}", launch::ensure_steam(&settings));
    }
    if settings.install_winetricks
        && game.source == Source::Local
        && game.launch_mode == LaunchMode::Umu
        && game.is_windows()
    {
        match winetricks::sync_plan(game, &settings, &dirs, false) {
            Ok(plan) if !plan.stale.is_empty() || !plan.pending.is_empty() => {
                if !plan.stale.is_empty() {
                    println!(
                        "rebuilding the prefix to remove Windows components: {}",
                        plan.stale.join(" ")
                    );
                }
                if !plan.pending.is_empty() {
                    println!("installing Windows components: {}", plan.pending.join(" "));
                }
                let report = winetricks::sync(game, &settings, &dirs, false);
                match report.error {
                    Some(error) => println!("components error: {error}"),
                    None => {
                        if report.reset {
                            println!("components removed: {}", report.removed.join(" "));
                        }
                        if report.ran {
                            println!("components installed: {}", report.verbs.join(" "));
                        }
                    }
                }
            }
            Ok(_) => {}
            Err(error) => println!("components error: {error}"),
        }
    }
    match LaunchPlan::build(game, &settings, &dirs).and_then(|plan| {
        println!("command: {}", plan.command_line());
        plan.spawn(&dirs)
    }) {
        Ok((pid, _child)) => println!("started pid {pid}"),
        Err(error) => println!("launch error: {error}"),
    }
}

/// Some desktops ship an xdg-desktop-portal without the Inhibit interface.
/// GDK warns about it on every startup even though nothing in the app needs
/// session inhibition, so drop only that specific message.
fn filter_glib_logs() {
    glib::log_set_writer_func(|level, fields| {
        let domain = fields
            .iter()
            .find(|field| field.key() == "GLIB_DOMAIN")
            .and_then(glib::LogField::value_str)
            .unwrap_or_default();
        let message = fields
            .iter()
            .find(|field| field.key() == "MESSAGE")
            .and_then(glib::LogField::value_str)
            .unwrap_or_default();
        if domain == "Gdk" && message.contains("org.freedesktop.portal.Inhibit") {
            return glib::LogWriterOutput::Handled;
        }
        glib::log_writer_default(level, fields)
    });
}
