// SPDX-License-Identifier: GPL-3.0-or-later

//! Minimal UI localization (English and Italian).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    En,
    It,
}

impl Lang {
    pub fn from_code(code: &str) -> Lang {
        let code = code.trim().to_ascii_lowercase();
        let language = code
            .split(['_', '.', '-', '@'])
            .next()
            .unwrap_or("")
            .to_string();
        if language == "it" { Lang::It } else { Lang::En }
    }

    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::It => "it",
        }
    }
}

/// Detects the language from the process environment.
pub fn detect() -> Lang {
    for var in ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(value) = std::env::var(var)
            && !value.is_empty()
            && !value.eq_ignore_ascii_case("c")
            && !value.eq_ignore_ascii_case("posix")
        {
            return Lang::from_code(&value);
        }
    }
    Lang::En
}

/// Resolves the effective language: an explicit setting wins, otherwise the
/// system locale, with English as the final fallback.
pub fn resolve(settings_language: Option<&str>) -> Lang {
    settings_language
        .map(Lang::from_code)
        .unwrap_or_else(detect)
}

/// Translates a UI string. Unknown keys fall back to English.
pub fn tr(lang: Lang, key: &str) -> &'static str {
    use Lang::*;
    match key {
        // Sidebar categories.
        "all_games" => match lang {
            En => "All games",
            It => "Tutti i giochi",
        },
        "steam" => match lang {
            En => "Steam",
            It => "Steam",
        },
        "epic" => match lang {
            En => "Epic Games",
            It => "Epic Games",
        },
        "local_single" => match lang {
            En => "Local",
            It => "Locale",
        },
        "local" => match lang {
            En => "Local games",
            It => "Giochi locali",
        },
        "online_fix" => match lang {
            En => "Online-fix",
            It => "Online-fix",
        },
        "info_origin" => match lang {
            En => "Origin",
            It => "Origine",
        },
        "info_execution" => match lang {
            En => "Execution",
            It => "Esecuzione",
        },
        "info_runtime" => match lang {
            En => "{system} · {engine}",
            It => "{system} · {engine}",
        },
        "info_executable_missing" => match lang {
            En => "Executable not selected",
            It => "Eseguibile non scelto",
        },
        "info_platform_unknown" => match lang {
            En => "Platform not detected",
            It => "Piattaforma non rilevata",
        },
        "info_choose" => match lang {
            En => "Choose…",
            It => "Scegli…",
        },
        "info_configure" => match lang {
            En => "Configure",
            It => "Configura",
        },
        "info_tile_a11y" => match lang {
            En => "{label}: {value}",
            It => "{label}: {value}",
        },

        // Header / toolbar.
        "categories" => match lang {
            En => "Categories",
            It => "Categorie",
        },
        "search_games" => match lang {
            En => "Search games",
            It => "Cerca giochi",
        },
        "toggle_categories" => match lang {
            En => "Toggle categories",
            It => "Mostra/nascondi categorie",
        },
        "show_categories" => match lang {
            En => "Show categories",
            It => "Mostra categorie",
        },
        "add_folder" => match lang {
            En => "Add a folder of games",
            It => "Aggiungi una cartella di giochi",
        },
        "rescan" => match lang {
            En => "Rescan installed games",
            It => "Riscansiona i giochi installati",
        },
        "preferences" => match lang {
            En => "Preferences",
            It => "Preferenze",
        },
        "about" => match lang {
            En => "About Rogue Launcher",
            It => "Informazioni su Rogue Launcher",
        },

        // Grid / list.
        "no_games" => match lang {
            En => "No games to show",
            It => "Nessun gioco da mostrare",
        },
        "no_games_desc" => match lang {
            En => "Add a folder of games or rescan your Steam and Epic libraries.",
            It => "Aggiungi una cartella di giochi o riscansiona le librerie Steam ed Epic.",
        },
        "no_local_games" => match lang {
            En => "No local games registered",
            It => "Nessun gioco locale registrato",
        },
        "no_local_games_desc" => match lang {
            En => "Assign a folder with your games: each subfolder becomes a game.",
            It => "Assegna una cartella con i tuoi giochi: ogni sottocartella diventa un gioco.",
        },
        "no_matches" => match lang {
            En => "No matches",
            It => "Nessun risultato",
        },
        "edit_game" => match lang {
            En => "Edit game",
            It => "Modifica gioco",
        },
        "play" => match lang {
            En => "Play",
            It => "Avvia",
        },
        "launching" => match lang {
            En => "Launching…",
            It => "Avvio in corso…",
        },

        // Game editor.
        "game" => match lang {
            En => "Game",
            It => "Gioco",
        },
        "info" => match lang {
            En => "Info",
            It => "Info",
        },
        "windows" => match lang {
            En => "Windows",
            It => "Windows",
        },
        "linux" => match lang {
            En => "Linux",
            It => "Linux",
        },
        "engine_epic" => match lang {
            En => "Epic Games",
            It => "Epic Games",
        },
        "engine_native" => match lang {
            En => "Native",
            It => "Nativo",
        },
        "engine_proton" => match lang {
            En => "Proton",
            It => "Proton",
        },
        "reset_prefix_automatic" => match lang {
            En => "Reset prefix",
            It => "Ripristina prefisso",
        },
        "reset_prefix_automatic_body" => match lang {
            En => "Use the automatic per-game WINEPREFIX? The custom path will be forgotten.",
            It => {
                "Usare il WINEPREFIX automatico per gioco? Il percorso personalizzato verrà dimenticato."
            }
        },
        "status_prefix_automatic" => match lang {
            En => "{name}: automatic prefix restored",
            It => "{name}: prefisso automatico ripristinato",
        },
        "name" => match lang {
            En => "Name",
            It => "Nome",
        },
        "placeholder_name" => match lang {
            En => "e.g. Game name",
            It => "es. Nome del gioco",
        },
        "name_desc" => match lang {
            En => {
                "Title shown in the library. Local games start from the folder name; if the folder is generic a readable executable name is used. Changing it never renames files."
            }
            It => {
                "Titolo mostrato nella libreria. Per i giochi locali si parte dal nome della cartella; se è generico viene usato un nome leggibile dall'eseguibile. Modificarlo non rinomina alcun file."
            }
        },
        "search_title" => match lang {
            En => "Cover search title",
            It => "Titolo per la ricerca copertine",
        },
        "search_title_desc" => match lang {
            En => "Used only for online cover searches. Leave empty to follow the displayed name.",
            It => {
                "Usato solo per la ricerca online delle copertine. Vuoto = segue il nome visualizzato."
            }
        },
        "arguments_desc" => match lang {
            En => "Optional command-line arguments appended when the game starts.",
            It => "Argomenti opzionali aggiunti alla riga di comando all'avvio.",
        },
        "detect_executables" => match lang {
            En => "Detect…",
            It => "Rileva…",
        },
        "choose_executable" => match lang {
            En => "Choose the executable",
            It => "Scegli l'eseguibile",
        },
        "use_executable" => match lang {
            En => "Use this executable",
            It => "Usa questo eseguibile",
        },
        "manual_cover_kept" => match lang {
            En => "Manual cover kept.",
            It => "Copertina manuale conservata.",
        },
        "executable" => match lang {
            En => "Executable",
            It => "Eseguibile",
        },
        "choose" => match lang {
            En => "Choose…",
            It => "Scegli…",
        },
        "not_set" => match lang {
            En => "Not set",
            It => "Non impostato",
        },
        "arguments" => match lang {
            En => "Arguments",
            It => "Argomenti",
        },
        "placeholder_arguments" => match lang {
            En => "e.g. -windowed -novid",
            It => "es. -windowed -novid",
        },
        "working_directory" => match lang {
            En => "Working directory",
            It => "Cartella di lavoro",
        },
        "executable_directory" => match lang {
            En => "Executable directory",
            It => "Cartella dell'eseguibile",
        },
        "launch_with" => match lang {
            En => "Launch with",
            It => "Avvia con",
        },
        "command_preview" => match lang {
            En => "Command preview",
            It => "Anteprima comando",
        },
        "proton_and_wine" => match lang {
            En => "Proton and Wine",
            It => "Proton e Wine",
        },
        "proton_version" => match lang {
            En => "Proton version",
            It => "Versione di Proton",
        },
        "auto_detect" => match lang {
            En => "Auto (detect best available)",
            It => "Auto (rileva il migliore)",
        },
        "global" => match lang {
            En => "Global",
            It => "Globale",
        },
        "setup_title" => match lang {
            En => "Before you start",
            It => "Prima di iniziare",
        },
        "setup_intro" => match lang {
            En => {
                "Rogue Launcher uses system components for the interface, Windows games and covers. Install them once:"
            }
            It => {
                "Rogue Launcher usa componenti di sistema per interfaccia, giochi Windows e copertine. Installali una volta:"
            }
        },
        "setup_need_gui" => match lang {
            En => "GTK 4 and Libadwaita for the interface (the AppImage does not bundle them)",
            It => "GTK 4 e Libadwaita per l'interfaccia (l'AppImage non li include)",
        },
        "setup_need_umu" => match lang {
            En => "umu-launcher to run Windows games",
            It => "umu-launcher per avviare i giochi Windows",
        },
        "setup_need_tools" => match lang {
            En => "cabextract and curl for the Windows components (winetricks is bundled)",
            It => "cabextract e curl per i componenti Windows (winetricks è incluso)",
        },
        "setup_need_steam" => match lang {
            En => "Steam with a Proton build for Steam and Windows games",
            It => "Steam con una build di Proton per giochi Steam e Windows",
        },
        "setup_copy" => match lang {
            En => "Copy command",
            It => "Copia comando",
        },
        "guide_title" => match lang {
            En => "Introduction guide",
            It => "Guida introduttiva",
        },
        "guide_skip" => match lang {
            En => "Skip guide",
            It => "Salta la guida",
        },
        "guide_back" => match lang {
            En => "Back",
            It => "Indietro",
        },
        "guide_next" => match lang {
            En => "Next",
            It => "Avanti",
        },
        "guide_start" => match lang {
            En => "Start",
            It => "Inizia",
        },
        "guide_show" => match lang {
            En => "Show introductory guide",
            It => "Mostra guida introduttiva",
        },
        "guide_library_title" => match lang {
            En => "All your games in one grid",
            It => "Tutti i giochi in un'unica griglia",
        },
        "guide_library_body" => match lang {
            En => {
                "Steam, Epic and DRM-free games gathered in one fast grid. No store accounts and no logins: everything is read from your own libraries and folders."
            }
            It => {
                "Giochi Steam, Epic e DRM-free raccolti in un'unica griglia veloce. Nessun account e nessun login: tutto viene letto dalle tue librerie e cartelle."
            }
        },
        "guide_library_steam" => match lang {
            En => "Steam games are imported automatically and launched through Steam.",
            It => "I giochi Steam vengono importati in automatico e avviati tramite Steam.",
        },
        "guide_library_epic" => match lang {
            En => "Epic games are imported locally and launched with the official launcher.",
            It => "I giochi Epic vengono importati in locale e avviati con il launcher ufficiale.",
        },
        "guide_library_local" => match lang {
            En => "Add a folder in Preferences: every subfolder is a game, even without a store.",
            It => {
                "Aggiungi una cartella nelle Preferenze: ogni sottocartella è un gioco, anche senza store."
            }
        },
        "guide_library_categories" => match lang {
            En => "The sidebar groups games by source, with counts and a live search (Ctrl+K).",
            It => {
                "La barra laterale raggruppa i giochi per origine, con contatori e ricerca live (Ctrl+K)."
            }
        },
        "guide_covers_title" => match lang {
            En => "Covers that download themselves",
            It => "Copertine che si scaricano da sole",
        },
        "guide_covers_body" => match lang {
            En => {
                "Static and animated covers come from SteamGridDB and Steam. Steam needs no API key, so even a fresh install gets artwork, and new games also fetch their Big Picture hero, logo and icon."
            }
            It => {
                "Copertine statiche e animate da SteamGridDB e Steam. Steam non richiede chiave API: anche senza configurare nulla il tuo gioco ha una copertina, e i nuovi giochi scaricano anche hero, logo e icona per Big Picture."
            }
        },
        "guide_covers_global" => match lang {
            En => {
                "In Preferences you choose cover size and whether animated covers play on the desktop."
            }
            It => {
                "Nelle Preferenze scegli dimensione e se le copertine animate devono animarsi sul desktop."
            }
        },
        "guide_covers_manager" => match lang {
            En => {
                "The pencil on a tile opens the cover manager: static and animated covers stay independent, and the per-game display type is its own choice."
            }
            It => {
                "La matita sulla tile apre il gestore copertine: statica e animata restano indipendenti e il tipo mostrato sul desktop si sceglie lì."
            }
        },
        "guide_covers_local" => match lang {
            En => {
                "Your own uploaded images are remembered per game, under the Local switch next to the providers."
            }
            It => {
                "Le tue immagini caricate restano ricordate per gioco, sotto lo switch Locali accanto ai provider."
            }
        },
        "guide_play_title" => match lang {
            En => "Click and play",
            It => "Clicca e gioca",
        },
        "guide_play_launch" => match lang {
            En => {
                "Click a tile to launch. The pencil opens the editor: name, executable, arguments and, for Windows games, Proton and prefix."
            }
            It => {
                "Clicca una tile per avviare. La matita apre l'editor: nome, eseguibile, argomenti e, per i giochi Windows, Proton e prefisso."
            }
        },
        "guide_play_windows" => match lang {
            En => {
                "Windows games run through Proton; an online-fix is detected automatically and keeps the Steam overlay."
            }
            It => {
                "I giochi Windows girano con Proton; un online-fix viene rilevato in automatico e mantiene l'overlay di Steam."
            }
        },
        "guide_play_components" => match lang {
            En => {
                "Windows components install before the first launch (winetricks is bundled). If one fails, the game still starts."
            }
            It => {
                "I componenti Windows si installano prima del primo avvio (winetricks è incluso). Se uno fallisce, il gioco parte comunque."
            }
        },
        "guide_play_close" => match lang {
            En => {
                "Prefer it out of the way? A desktop-only switch closes the launcher when a game starts."
            }
            It => {
                "Lo vuoi tra i piedi? Uno switch (solo desktop) chiude il launcher quando parte un gioco."
            }
        },
        "guide_bp_title" => match lang {
            En => "Big Picture, from the couch",
            It => "Big Picture, dal divano",
        },
        "guide_bp_body" => match lang {
            En => {
                "The same library in a fullscreen, controller-first presentation: Home, Library, game detail and settings, with colours derived from the selected cover. It never edits covers and always uses static artwork."
            }
            It => {
                "La stessa libreria in una presentazione a schermo intero pensata per il controller: Home, Libreria, dettaglio gioco e impostazioni, con i colori ricavati dalla copertina selezionata. Non modifica mai le copertine e usa sempre artwork statico."
            }
        },
        "guide_bp_enter" => match lang {
            En => {
                "Open it with the centre button on your controller, the expand icon in the header, or when the launcher starts."
            }
            It => {
                "Aprilo con il tasto centrale del controller, con l'icona di espansione in alto o facendolo partire all'avvio."
            }
        },
        "guide_bp_exit" => match lang {
            En => {
                "B or Esc takes you back, and leaving is immediate: no modal to drive with the pad."
            }
            It => {
                "B o Esc ti riportano indietro e l'uscita è immediata: nessuna modale da pilotare col pad."
            }
        },
        "guide_finish_title" => match lang {
            En => "You're all set",
            It => "Tutto pronto",
        },
        "guide_finish_shortcuts" => match lang {
            En => "Useful keys: Ctrl+R rescans, Ctrl+B toggles the sidebar, Ctrl+K searches.",
            It => {
                "Tasti utili: Ctrl+R rifà la scansione, Ctrl+B mostra/nasconde la barra laterale, Ctrl+K cerca."
            }
        },
        "guide_finish_auto" => match lang {
            En => {
                "Folders keep themselves updated: games copied into a configured folder appear on their own, no refresh needed."
            }
            It => {
                "Le cartelle si aggiornano da sole: i giochi copiati in una cartella configurata compaiono senza dover aggiornare a mano."
            }
        },
        "guide_finish_reopen" => match lang {
            En => {
                "Want to see this guide again? Click the version number at the bottom of the sidebar to open About, then “Show introductory guide”."
            }
            It => {
                "Vuoi rivedere questa guida? Clicca il numero di versione in basso nella barra laterale per aprire About, poi “Mostra guida introduttiva”."
            }
        },
        "setup_umu_note" => match lang {
            En => {
                "umu-launcher is not always in the distribution repositories: install it from its project page."
            }
            It => {
                "umu-launcher non è sempre nei repository della distribuzione: installalo dalla pagina del progetto."
            }
        },
        "done" => match lang {
            En => "Done",
            It => "Fatto",
        },
        "close_on_launch" => match lang {
            En => "Close the launcher when a game starts",
            It => "Chiudi il launcher quando avvii un gioco",
        },
        "wineprefix" => match lang {
            En => "Prefix",
            It => "Prefix",
        },
        "automatic_per_game" => match lang {
            En => "Automatic (per game)",
            It => "Automatica (per gioco)",
        },
        "environment_variables" => match lang {
            En => "Environment variables",
            It => "Variabili d'ambiente",
        },
        "environment_variables_desc" => match lang {
            En => "Per-game variables in KEY=value form, one per line or separated by commas.",
            It => {
                "Variabili del gioco nel formato CHIAVE=valore, una per riga o separate da virgole."
            }
        },
        "extra_winedlloverrides" => match lang {
            En => "Extra WINEDLLOVERRIDES",
            It => "WINEDLLOVERRIDES extra",
        },
        "overrides_desc" => match lang {
            En => "Additional DLL overrides merged with the ones detected for online fixes.",
            It => "Override DLL aggiuntivi uniti a quelli rilevati per le online-fix.",
        },
        "online_fix_desc" => match lang {
            En => "DLL overrides are detected again on every launch",
            It => "Gli override DLL vengono rilevati a ogni avvio",
        },
        "enable_online_fix" => match lang {
            En => "Enable online-fix support",
            It => "Abilita supporto online-fix",
        },
        "enable_online_fix_sub" => match lang {
            En => "Launch outside the store client with native DLL overrides",
            It => "Avvia fuori dal client dello store con override DLL nativi",
        },
        "detected_files" => match lang {
            En => "Detected files",
            It => "File rilevati",
        },
        "no_fix_files" => match lang {
            En => "No online-fix files detected",
            It => "Nessun file online-fix rilevato",
        },
        "cover" => match lang {
            En => "Cover",
            It => "Copertina",
        },
        "cover_art" => match lang {
            En => "Cover art",
            It => "Copertina",
        },
        "none" => match lang {
            En => "None",
            It => "Nessuna",
        },
        "actions" => match lang {
            En => "Actions",
            It => "Azioni",
        },
        "open_game_folder" => match lang {
            En => "Open game folder",
            It => "Apri cartella del gioco",
        },
        "open" => match lang {
            En => "Open",
            It => "Apri",
        },
        "remove" => match lang {
            En => "Remove",
            It => "Rimuovi",
        },
        "cancel" => match lang {
            En => "Cancel",
            It => "Annulla",
        },

        // Cover manager.
        "static" => match lang {
            En => "Static",
            It => "Statica",
        },
        "animated" => match lang {
            En => "Animated",
            It => "Animata",
        },
        "cover_manager" => match lang {
            En => "Cover manager",
            It => "Gestore copertine",
        },
        "manage_covers" => match lang {
            En => "Manage covers…",
            It => "Gestisci copertine…",
        },
        "desktop_cover" => match lang {
            En => "Cover",
            It => "Copertina",
        },
        "title_logo" => match lang {
            En => "Title",
            It => "Titolo",
        },
        "square_icon" => match lang {
            En => "Icon",
            It => "Icona",
        },
        "background_art" => match lang {
            En => "Background",
            It => "Sfondo",
        },
        "available_artwork" => match lang {
            En => "Available artwork",
            It => "Artwork disponibili",
        },
        "current_file" => match lang {
            En => "Current file",
            It => "File corrente",
        },
        "static_cover" => match lang {
            En => "Static cover",
            It => "Copertina statica",
        },
        "animated_cover" => match lang {
            En => "Animated cover",
            It => "Copertina animata",
        },
        "use_global_setting" => match lang {
            En => "Use global setting",
            It => "Usa impostazione globale",
        },
        "cover_display" => match lang {
            En => "Cover display",
            It => "Tipo copertina",
        },
        "cover_display_sub" => match lang {
            En => "Desktop only",
            It => "Solo desktop",
        },
        "custom_image" => match lang {
            En => "Choose from file…",
            It => "Scegli da file…",
        },
        "online" => match lang {
            En => "Online",
            It => "Online",
        },
        "local_covers" => match lang {
            En => "Local",
            It => "Locali",
        },
        "no_local_covers" => match lang {
            En => "No local images yet",
            It => "Nessuna immagine locale",
        },
        "remove_local_cover" => match lang {
            En => "Remove from local cache",
            It => "Rimuovi dalla cache locale",
        },
        "no_asset" => match lang {
            En => "Not set",
            It => "Non impostata",
        },
        "asset_loading" => match lang {
            En => "Loading available artwork…",
            It => "Caricamento artwork disponibili…",
        },
        "asset_no_results" => match lang {
            En => "No other artwork found",
            It => "Nessun altro artwork trovato",
        },
        "asset_applying" => match lang {
            En => "Applying…",
            It => "Applicazione…",
        },
        "apply_asset_failed" => match lang {
            En => "Could not apply the image",
            It => "Impossibile applicare l'immagine",
        },

        // Cover update progress and summary.
        "cover_update_running" => match lang {
            En => "A cover update is already running",
            It => "Un aggiornamento delle copertine è già in corso",
        },
        "cover_update_nothing" => match lang {
            En => "No games need a cover update",
            It => "Nessun gioco richiede un aggiornamento delle copertine",
        },
        "cover_no_providers" => match lang {
            En => "Enable at least one cover provider with valid credentials in Preferences",
            It => "Abilita almeno una fonte di copertine con credenziali valide nelle Preferenze",
        },
        "close" => match lang {
            En => "Close",
            It => "Chiudi",
        },
        "cover_size" => match lang {
            En => "Cover size",
            It => "Dimensione copertina",
        },
        "cover_size_sub" => match lang {
            En => "Base width of the desktop grid. Cards still stretch to fill each row.",
            It => {
                "Larghezza base della griglia desktop. Le card si adattano comunque a riempire la riga."
            }
        },
        "size_tiny" => match lang {
            En => "Tiny",
            It => "Minuscolo",
        },
        "size_small" => match lang {
            En => "Small",
            It => "Piccolo",
        },
        "size_medium" => match lang {
            En => "Medium",
            It => "Medio",
        },
        "size_large" => match lang {
            En => "Large",
            It => "Grande",
        },
        "size_huge" => match lang {
            En => "Huge",
            It => "Enorme",
        },
        "size_colossal" => match lang {
            En => "Colossal",
            It => "Colossale",
        },
        "cover_refresh_title" => match lang {
            En => "Cover refresh",
            It => "Aggiornamento copertine",
        },
        "cover_refresh_sub" => match lang {
            En => {
                "Missing only keeps the current art. Re-download everything searches again and removes covers no enabled source can find."
            }
            It => {
                "Solo mancanti conserva le copertine attuali. Riscarica tutto cerca di nuovo e rimuove quelle che nessuna fonte abilitata trova."
            }
        },
        "cover_refresh_missing" => match lang {
            En => "Missing",
            It => "Mancanti",
        },
        "cover_refresh_missing_tip" => match lang {
            En => "Download covers only for games that have none",
            It => "Scarica le copertine solo per i giochi che non ne hanno",
        },
        "cover_refresh_all" => match lang {
            En => "Re-download all",
            It => "Riscarica tutte",
        },
        "cover_refresh_all_tip" => match lang {
            En => "Search every game again and remove covers that are no longer found",
            It => "Cerca di nuovo tutte le copertine e rimuove quelle non più trovate",
        },
        "cover_refresh_all_q" => match lang {
            En => "Re-download every cover?",
            It => "Riscaricare tutte le copertine?",
        },
        "cover_refresh_all_body" => match lang {
            En => {
                "Covers that no enabled source can find any more will be removed, including art from a provider you disabled. Manually chosen covers are kept."
            }
            It => {
                "Le copertine che nessuna fonte abilitata trova più verranno rimosse, comprese quelle di un provider disattivato. Le copertine scelte manualmente restano."
            }
        },
        "retry_missing" => match lang {
            En => "Retry missing covers",
            It => "Riprova le copertine mancanti",
        },

        // Preferences.
        "engine" => match lang {
            En => "Engine",
            It => "Motore",
        },
        "engine_desc" => match lang {
            En => "Proton is shared by all Windows games unless overridden per game",
            It => "Proton è condiviso da tutti i giochi Windows salvo override per gioco",
        },
        "global_proton" => match lang {
            En => "Global Proton",
            It => "Proton globale",
        },
        "global_proton_desc" => match lang {
            En => "Proton version used by Windows games that do not have a per-game override.",
            It => "Versione di Proton usata dai giochi Windows senza override specifico.",
        },
        "umu_run_path" => match lang {
            En => "umu-run executable path",
            It => "Percorso eseguibile umu-run",
        },
        "umu_run_path_desc" => match lang {
            En => "Absolute path to umu-run. Leave empty to find it automatically in PATH.",
            It => "Percorso assoluto di umu-run. Vuoto = ricerca automatica nel PATH.",
        },
        "steam_path" => match lang {
            En => "steam executable path",
            It => "Percorso eseguibile steam",
        },
        "steam_path_desc" => match lang {
            En => "Absolute path to the Steam client. Leave empty to use the system installation.",
            It => "Percorso assoluto del client Steam. Vuoto = installazione di sistema.",
        },
        "global_env" => match lang {
            En => "Global environment variables",
            It => "Variabili d'ambiente globali",
        },
        "global_env_desc" => match lang {
            En => "Variables applied to every launch, in KEY=value form. Example: MANGOHUD=1",
            It => {
                "Variabili applicate a ogni avvio, nel formato CHIAVE=valore. Esempio: MANGOHUD=1"
            }
        },
        "placeholder_env" => match lang {
            En => "e.g. MANGOHUD=1",
            It => "es. MANGOHUD=1",
        },
        "game_folders" => match lang {
            En => "Game folders",
            It => "Cartelle dei giochi",
        },
        "game_folders_desc" => match lang {
            En => "Each subfolder of these folders is imported as a game",
            It => "Ogni sottocartella di queste cartelle viene importata come gioco",
        },
        "local_games" => match lang {
            En => "Local games",
            It => "Giochi locali",
        },
        "local_games_desc" => match lang {
            En => "WINEPREFIX parent folder used only by games imported from folders",
            It => "Cartella padre dei WINEPREFIX usata solo dai giochi importati dalle cartelle",
        },
        "prefix_folder" => match lang {
            En => "Prefix folder",
            It => "Cartella dei prefissi",
        },
        "default_prefix" => match lang {
            En => "Default: ~/.local/share/rogue-launcher/prefixes",
            It => "Predefinita: ~/.local/share/rogue-launcher/prefixes",
        },
        "windows_components" => match lang {
            En => "Windows components",
            It => "Componenti Windows",
        },
        "windows_components_desc" => match lang {
            En => {
                "Installed into each game prefix with winetricks. Components are downloaded from Microsoft at runtime; cabextract and curl or wget are required. Selecting None installs nothing. Removing components rebuilds the prefix while keeping the user profile and saves."
            }
            It => {
                "Installati nel prefisso di ogni gioco con winetricks. I componenti vengono scaricati da Microsoft al momento; servono cabextract e curl o wget. Selezionando Nessuno non viene installato nulla. Rimuovere componenti ricrea il prefisso conservando il profilo utente e i salvataggi."
            }
        },
        "install_winetricks" => match lang {
            En => "Prepare prefixes on first launch",
            It => "Prepara i prefissi al primo avvio",
        },
        "install_winetricks_sub" => match lang {
            En => "Keep the selected components in each Windows game prefix before the game starts",
            It => {
                "Mantiene i componenti selezionati nel prefisso di ogni gioco Windows prima dell'avvio"
            }
        },
        "winetricks_verbs" => match lang {
            En => "winetricks verbs",
            It => "Verbi winetricks",
        },
        "placeholder_verbs" => match lang {
            En => "e.g. vcrun2022 d3dx9 d3dcompiler_47",
            It => "es. vcrun2022 d3dx9 d3dcompiler_47",
        },
        "placeholder_api_key" => match lang {
            En => "e.g. paste your API key",
            It => "es. incolla qui la chiave API",
        },
        "placeholder_client_id" => match lang {
            En => "e.g. client ID",
            It => "es. ID client",
        },
        "placeholder_client_secret" => match lang {
            En => "e.g. client secret",
            It => "es. secret client",
        },
        "placeholder_username" => match lang {
            En => "e.g. username",
            It => "es. nome utente",
        },
        "placeholder_password" => match lang {
            En => "e.g. password",
            It => "es. password",
        },
        "winetricks_verbs_sub" => match lang {
            En => "Space separated, without the winetricks command. Empty means no components.",
            It => {
                "Separati da spazio, senza il comando winetricks. Vuoto significa nessun componente."
            }
        },
        "winetricks_preset" => match lang {
            En => "Preset",
            It => "Preset",
        },
        "winetricks_preset_sub" => match lang {
            En => "Apply a curated dependency set, then edit the verbs if needed",
            It => "Applica un set di dipendenze curato, poi modifica i verbi se serve",
        },
        "winetricks_preset_none" => match lang {
            En => "None",
            It => "Nessuno",
        },
        "winetricks_preset_global" => match lang {
            En => "Use global default",
            It => "Usa il predefinito globale",
        },
        "winetricks_preset_minimal" => match lang {
            En => "Minimal",
            It => "Minimo",
        },
        "winetricks_preset_common" => match lang {
            En => "Common",
            It => "Comune",
        },
        "winetricks_preset_moderate" => match lang {
            En => "Moderate",
            It => "Moderato",
        },
        "winetricks_preset_aggressive" => match lang {
            En => "Aggressive",
            It => "Aggressivo",
        },
        "winetricks_preset_custom" => match lang {
            En => "Custom",
            It => "Personalizzato",
        },
        "winetricks_game_verbs" => match lang {
            En => "Verbs for this game",
            It => "Verbi per questo gioco",
        },
        "winetricks_game_verbs_sub" => match lang {
            En => {
                "Leave empty to follow the global default. A value here replaces the global list for this game."
            }
            It => {
                "Lascia vuoto per seguire il predefinito globale. Un valore qui sostituisce la lista globale per questo gioco."
            }
        },
        "winetricks_status" => match lang {
            En => "winetricks",
            It => "winetricks",
        },
        "winetricks_not_found" => match lang {
            En => "not found; install it or use the AppImage",
            It => "non trovato; installalo o usa l'AppImage",
        },
        "install_windows_components" => match lang {
            En => "Install Windows components",
            It => "Installa componenti Windows",
        },
        "windows_components_hint" => match lang {
            En => "Install missing components and remove deselected ones from this game's prefix",
            It => {
                "Installa i componenti mancanti e rimuove quelli deselezionati dal prefisso di questo gioco"
            }
        },
        "install_now" => match lang {
            En => "Install now",
            It => "Installa ora",
        },
        "reset" => match lang {
            En => "Reset",
            It => "Ripristina",
        },
        "steam_provider_note" => match lang {
            En => "No API key needed",
            It => "Nessuna chiave API necessaria",
        },
        "steam_provider_note_desc" => match lang {
            En => {
                "Covers come from Steam's public storefront and also work for local and Epic games matched by title."
            }
            It => {
                "Le copertine arrivano dallo store pubblico di Steam e funzionano anche per i giochi locali ed Epic riconosciuti dal titolo."
            }
        },
        "sources" => match lang {
            En => "Sources",
            It => "Origini",
        },
        "scan_steam" => match lang {
            En => "Scan Steam",
            It => "Scansiona Steam",
        },
        "scan_steam_desc" => match lang {
            En => "Import installed Steam games. Proton runtimes and tools are ignored.",
            It => "Importa i giochi Steam installati. Runtime e strumenti Proton vengono ignorati.",
        },
        "scan_epic" => match lang {
            En => "Scan Epic Games",
            It => "Scansiona Epic Games",
        },
        "scan_epic_desc" => match lang {
            En => "Import games installed through the official Epic Games Launcher.",
            It => "Importa i giochi installati tramite l'Epic Games Launcher ufficiale.",
        },
        "scan_folders" => match lang {
            En => "Scan game folders",
            It => "Scansiona cartelle dei giochi",
        },
        "scan_folders_desc" => match lang {
            En => "Import every subfolder of the folders added below as a local game.",
            It => "Importa ogni sottocartella delle cartelle aggiunte sotto come gioco locale.",
        },
        "epic_games" => match lang {
            En => "Epic games",
            It => "Giochi Epic",
        },
        "epic_games_desc" => match lang {
            En => "Launch through the official launcher (recommended) or directly with Proton.",
            It => "Avvia tramite il launcher ufficiale (consigliato) o direttamente con Proton.",
        },
        "online_fix_group_desc" => match lang {
            En => "Behaviour is based on onlinefix-linux by ZzEdovec",
            It => "Comportamento basato su onlinefix-linux di ZzEdovec",
        },
        "start_steam_for_fix" => match lang {
            En => "Start Steam for online-fix games",
            It => "Avvia Steam per i giochi online-fix",
        },
        "start_steam_for_fix_sub" => match lang {
            En => "Some fixes expect a running Steam client",
            It => "Alcune fix richiedono Steam in esecuzione",
        },
        "steam_overlay" => match lang {
            En => "Steam overlay for online-fix games",
            It => "Overlay Steam per i giochi online-fix",
        },
        "steam_overlay_sub" => match lang {
            En => "Enabled by default, using the fake app id from the fix",
            It => "Abilitato per impostazione predefinita, usando l'app id falso della fix",
        },
        "steam_runtime" => match lang {
            En => "Steam runtime for online-fix games",
            It => "Runtime Steam per i giochi online-fix",
        },
        "steam_runtime_sub" => match lang {
            En => "Wrap Proton with the matching SteamLinuxRuntime when available",
            It => "Avvolgi Proton con lo SteamLinuxRuntime corrispondente quando disponibile",
        },
        "covers_group" => match lang {
            En => "Covers",
            It => "Copertine",
        },
        "covers_group_desc" => match lang {
            En => "SteamGridDB API keys are saved only in the local config file",
            It => {
                "Le chiavi API SteamGridDB vengono salvate solo nel file di configurazione locale"
            }
        },
        "animated_covers" => match lang {
            En => "Animated covers",
            It => "Copertine animate",
        },
        "animated_covers_sub" => match lang {
            En => "Show animated covers in the desktop grid; both kinds are downloaded",
            It => {
                "Mostra le copertine animate nella griglia desktop; entrambi i tipi vengono scaricati"
            }
        },
        "sgdb_key" => match lang {
            En => "SteamGridDB API key (local only)",
            It => "Chiave API SteamGridDB (solo locale)",
        },
        "sgdb_key_desc" => match lang {
            En => {
                r#"Required for SteamGridDB art and cover search. To get your API key, go <a href="https://www.steamgriddb.com/profile/preferences/api">here</a>."#
            }
            It => {
                r#"Necessaria per le griglie SteamGridDB e per Sfoglia copertine. Per ottenere la chiave API vai <a href="https://www.steamgriddb.com/profile/preferences/api">qui</a>."#
            }
        },
        "rawg_key_desc" => match lang {
            En => "Enables RAWG searches. Request a free key at rawg.io/apidocs.",
            It => "Abilita le ricerche RAWG. Richiedi una chiave gratuita su rawg.io/apidocs.",
        },
        "tgdb_key_desc" => match lang {
            En => "Enables TheGamesDB searches. Create a key from your TheGamesDB account.",
            It => "Abilita le ricerche TheGamesDB. Crea una chiave dal tuo account TheGamesDB.",
        },
        "moby_key_desc" => match lang {
            En => "Enables MobyGames searches. Requires a MobyGames API subscription key.",
            It => "Abilita le ricerche MobyGames. Richiede una chiave API MobyGames.",
        },
        "igdb_client_id_desc" => match lang {
            En => "Identifies the application to IGDB. Find it in the Twitch developer console.",
            It => {
                "Identifica l'applicazione presso IGDB. Si trova nella console sviluppatori Twitch."
            }
        },
        "igdb_client_secret_desc" => match lang {
            En => {
                "Private key used to authenticate with IGDB. Keep it secret; it is never written to logs."
            }
            It => {
                "Chiave privata per autenticarsi con IGDB. Tienila riservata; non viene mai scritta nei log."
            }
        },
        "screenscraper_devid_desc" => match lang {
            En => "Developer ID assigned by ScreenScraper when your application is approved.",
            It => {
                "ID sviluppatore assegnato da ScreenScraper quando l'applicazione viene approvata."
            }
        },
        "screenscraper_devpassword_desc" => match lang {
            En => "Developer password supplied with the ScreenScraper developer ID.",
            It => "Password sviluppatore fornita insieme all'ID sviluppatore ScreenScraper.",
        },
        "screenscraper_user_desc" => match lang {
            En => "Optional ScreenScraper account name; it unlocks higher request limits.",
            It => "Nome account ScreenScraper facoltativo; aumenta i limiti di richieste.",
        },
        "screenscraper_password_desc" => match lang {
            En => "Password for the optional ScreenScraper account.",
            It => "Password dell'account ScreenScraper facoltativo.",
        },
        "image_sources" => match lang {
            En => "Cover sources",
            It => "Fonti delle copertine",
        },
        "image_sources_desc" => match lang {
            En => {
                "Drag the handle to change priority. Only SteamGridDB, IGDB and TheGamesDB are available."
            }
            It => {
                "Trascina la maniglia per cambiare priorità. Sono disponibili solo SteamGridDB, IGDB e TheGamesDB."
            }
        },
        "provider_enabled" => match lang {
            En => "Enabled",
            It => "Abilitata",
        },
        "provider_disabled" => match lang {
            En => "Disabled",
            It => "Disabilitata",
        },
        "drag_to_reorder" => match lang {
            En => "Drag to reorder",
            It => "Trascina per riordinare",
        },
        "move_up" => match lang {
            En => "Move up",
            It => "Sposta su",
        },
        "move_down" => match lang {
            En => "Move down",
            It => "Sposta giù",
        },
        "test" => match lang {
            En => "Test",
            It => "Prova",
        },
        "language" => match lang {
            En => "Language",
            It => "Lingua",
        },
        "language_sub" => match lang {
            En => "Follows the system language by default",
            It => "Segue la lingua di sistema per impostazione predefinita",
        },
        "system_default" => match lang {
            En => "System default",
            It => "Predefinita di sistema",
        },
        "english" => match lang {
            En => "English",
            It => "Inglese",
        },
        "italian" => match lang {
            En => "Italian",
            It => "Italiano",
        },
        "games_folder" => match lang {
            En => "Games folder",
            It => "Cartella dei giochi",
        },
        "remove_folder" => match lang {
            En => "Remove folder",
            It => "Rimuovi cartella",
        },

        // Big Picture.
        "big_picture" => match lang {
            En => "Big Picture",
            It => "Big Picture",
        },
        "enter_big_picture" => match lang {
            En => "Enter Big Picture",
            It => "Entra in Big Picture",
        },
        "exit_big_picture" => match lang {
            En => "Exit Big Picture",
            It => "Esci da Big Picture",
        },
        "bp_home" => match lang {
            En => "Home",
            It => "Home",
        },
        "bp_library" => match lang {
            En => "Library",
            It => "Libreria",
        },
        "bp_search" => match lang {
            En => "Search",
            It => "Cerca",
        },
        "bp_settings" => match lang {
            En => "Settings",
            It => "Impostazioni",
        },
        "bp_recent" => match lang {
            En => "Continue playing",
            It => "Riprendi a giocare",
        },
        "bp_recently_added" => match lang {
            En => "Recently added",
            It => "Aggiunti di recente",
        },
        "bp_search_placeholder" => match lang {
            En => "Search your library",
            It => "Cerca nella libreria",
        },
        "bp_search_clear" => match lang {
            En => "Clear",
            It => "Svuota",
        },
        "bp_search_space" => match lang {
            En => "Space",
            It => "Spazio",
        },
        "bp_search_backspace" => match lang {
            En => "Del",
            It => "Canc",
        },
        "bp_search_shift" => match lang {
            En => "Shift",
            It => "Maiusc",
        },
        "bp_search_symbols" => match lang {
            En => "Symbols",
            It => "Simboli",
        },
        "bp_search_go" => match lang {
            En => "Go",
            It => "Vai",
        },
        "bp_search_empty_hint" => match lang {
            En => "Try another title",
            It => "Prova con un altro titolo",
        },
        "bp_search_results" => match lang {
            En => "results",
            It => "risultati",
        },
        "bp_search_global_placeholder" => match lang {
            En => "Search games…",
            It => "Cerca giochi…",
        },
        "bp_search_all_games" => match lang {
            En => "All games",
            It => "Tutti i giochi",
        },
        "bp_search_results_for" => match lang {
            En => "results for",
            It => "risultati per",
        },
        "bp_search_prompt" => match lang {
            En => "Type a title to search your library",
            It => "Scrivi un titolo per cercare nella libreria",
        },
        "bp_all" => match lang {
            En => "All",
            It => "Tutti",
        },
        "bp_sort_title" => match lang {
            En => "Title A-Z",
            It => "Titolo A-Z",
        },
        "bp_sort_recent" => match lang {
            En => "Last played",
            It => "Ultimo avvio",
        },
        "bp_sort_added" => match lang {
            En => "Recently added",
            It => "Aggiunti di recente",
        },
        "bp_sort" => match lang {
            En => "Sort",
            It => "Ordina",
        },
        "bp_details" => match lang {
            En => "Details",
            It => "Dettagli",
        },
        "bp_added" => match lang {
            En => "Added",
            It => "Aggiunto",
        },
        "bp_last_played" => match lang {
            En => "Last played",
            It => "Ultimo avvio",
        },
        "bp_never_played" => match lang {
            En => "Never played",
            It => "Mai avviato",
        },
        "bp_status_idle" => match lang {
            En => "Ready",
            It => "Pronto",
        },
        "bp_status_launching" => match lang {
            En => "Launching",
            It => "Avvio in corso",
        },
        "bp_status_running" => match lang {
            En => "In game",
            It => "In gioco",
        },
        "bp_status_stopping" => match lang {
            En => "Closing",
            It => "Chiusura in corso",
        },
        "bp_status_error" => match lang {
            En => "Launch error",
            It => "Errore di avvio",
        },
        "bp_controller" => match lang {
            En => "Controller",
            It => "Controller",
        },
        "bp_no_controller" => match lang {
            En => "No controller connected",
            It => "Nessun controller collegato",
        },
        "bp_controller_connected" => match lang {
            En => "connected",
            It => "collegato",
        },
        "bp_controller_mapping" => match lang {
            En => "Controller mapping",
            It => "Mappatura controller",
        },
        "bp_settings_general" => match lang {
            En => "General",
            It => "Generale",
        },
        "bp_settings_appearance" => match lang {
            En => "Appearance",
            It => "Aspetto",
        },
        "bp_background_dim_requires" => match lang {
            En => "Requires dynamic background",
            It => "Richiede lo sfondo dinamico",
        },
        "bp_reduce_motion_system" => match lang {
            En => "Active from system setting",
            It => "Attivo per impostazione di sistema",
        },
        "bp_controller_badge_connected" => match lang {
            En => "Connected",
            It => "Collegato",
        },
        "bp_controller_badge_offline" => match lang {
            En => "Not connected",
            It => "Non collegato",
        },
        "bp_open_preferences_sub" => match lang {
            En => "Opens the desktop preferences window",
            It => "Apre le preferenze della modalità desktop",
        },
        "bp_open_preferences_confirm_body" => match lang {
            En => "The desktop preferences window is not controller-navigable. Continue?",
            It => {
                "La finestra delle preferenze desktop non è navigabile con il controller. Continuare?"
            }
        },
        "bp_legend_navigate" => match lang {
            En => "Navigate",
            It => "Naviga",
        },
        "bp_legend_confirm" => match lang {
            En => "Confirm",
            It => "Conferma",
        },
        "bp_legend_back" => match lang {
            En => "Back",
            It => "Indietro",
        },
        "bp_legend_search" => match lang {
            En => "Search",
            It => "Cerca",
        },
        "bp_legend_section" => match lang {
            En => "Change section",
            It => "Cambia sezione",
        },
        "bp_legend_filter" => match lang {
            En => "Filter",
            It => "Filtro",
        },
        "bp_legend_settings" => match lang {
            En => "Settings",
            It => "Impostazioni",
        },
        "bp_legend_exit" => match lang {
            En => "Exit",
            It => "Esci",
        },
        "bp_controller_mapping_desc" => match lang {
            En => {
                "D-pad / left stick navigate · A confirm · B back · Y search · LB/RB section · LT/RT filter · Start settings · Back exit."
            }
            It => {
                "D-pad / stick sinistro navigano · A conferma · B indietro · Y cerca · LB/RB sezione · LT/RT filtro · Start impostazioni · Back esci."
            }
        },
        "bp_auto_start" => match lang {
            En => "Start in Big Picture",
            It => "Avvia in Big Picture",
        },
        "bp_auto_start_sub" => match lang {
            En => "Open this interface automatically when the app starts",
            It => "Apri questa interfaccia automaticamente all'avvio",
        },
        "bp_dynamic_background" => match lang {
            En => "Dynamic background",
            It => "Sfondo dinamico",
        },
        "bp_dynamic_background_sub" => match lang {
            En => "Use the selected game's artwork behind the interface",
            It => "Usa l'artwork del gioco selezionato dietro l'interfaccia",
        },
        "bp_background_dim" => match lang {
            En => "Background dimming",
            It => "Oscuramento sfondo",
        },
        "bp_background_dim_sub" => match lang {
            En => "Keeps covers and text readable over bright artwork",
            It => "Mantiene copertine e testi leggibili su artwork luminosi",
        },
        "bp_reduce_motion" => match lang {
            En => "Reduce animations",
            It => "Riduci animazioni",
        },
        "bp_reduce_motion_sub" => match lang {
            En => "Shorter, calmer transitions",
            It => "Transizioni più brevi e discrete",
        },
        "bp_open_preferences" => match lang {
            En => "Open full preferences",
            It => "Apri preferenze complete",
        },
        "bp_hint_home" => match lang {
            En => "A Details · Down Play · LB/RB Section · Y Search · B Exit",
            It => "A Dettagli · Giù Gioca · LB/RB Sezione · Y Cerca · B Esci",
        },
        "bp_hint_browser" => match lang {
            En => "A Details · B Back · Y Search · LT/RT Filter · LB/RB Section",
            It => "A Dettagli · B Indietro · Y Cerca · LT/RT Filtro · LB/RB Sezione",
        },
        "bp_hint_search" => match lang {
            En => "Type to search · Down results · B Back",
            It => "Scrivi per cercare · Giù risultati · B Indietro",
        },
        "bp_hint_detail" => match lang {
            En => "A Play · B Back · Up/Down Actions",
            It => "A Gioca · B Indietro · Su/Giù Azioni",
        },
        "bp_hint_settings" => match lang {
            En => "Up/Down Move · Left/Right Adjust · A Toggle · B Back",
            It => "Su/Giù Muovi · Sinistra/Destra Regola · A Conferma · B Indietro",
        },
        "bp_game_count" => match lang {
            En => "games",
            It => "giochi",
        },
        "bp_empty_library" => match lang {
            En => "Your library is empty. Add games from the desktop interface.",
            It => "La libreria è vuota. Aggiungi giochi dall'interfaccia desktop.",
        },
        "bp_play" => match lang {
            En => "PLAY",
            It => "GIOCA",
        },
        "bp_running" => match lang {
            En => "RUNNING",
            It => "IN GIOCO",
        },
        "bp_launching" => match lang {
            En => "Launching…",
            It => "Avvio…",
        },
        "bp_launching_game" => match lang {
            En => "Launching",
            It => "Avvio di",
        },
        "bp_launch_slow" => match lang {
            En => "The game may take longer to start",
            It => "Il gioco potrebbe richiedere più tempo",
        },
        "bp_launch_early_exit" => match lang {
            En => "The game closed right after starting",
            It => "Il gioco si è chiuso subito dopo l'avvio",
        },
        "bp_launch_timeout" => match lang {
            En => "The game did not start in time",
            It => "Il gioco non si è avviato in tempo",
        },
        "bp_stopping" => match lang {
            En => "CLOSING",
            It => "CHIUSURA",
        },
        "bp_error" => match lang {
            En => "LAUNCH ERROR",
            It => "ERRORE DI AVVIO",
        },
        "bp_keyboard_hint" => match lang {
            En => "Arrows navigate · Enter confirm · Esc back · Ctrl+B desktop",
            It => "Frecce navigano · Invio conferma · Esc indietro · Ctrl+B desktop",
        },
        "bp_no_controllers" => match lang {
            En => "Connect a controller to navigate from the couch",
            It => "Collega un controller per navigare dal divano",
        },

        // Desktop status bar.
        "status_scanning" => match lang {
            En => "Scanning library",
            It => "Scansione libreria",
        },
        "status_scan_progress" => match lang {
            En => "Scanning library {done}/{total}",
            It => "Scansione libreria {done}/{total}",
        },
        "status_covers" => match lang {
            En => "Downloading covers",
            It => "Scarico copertine",
        },
        "status_covers_progress" => match lang {
            En => "Downloading covers {done}/{total}",
            It => "Scarico copertine {done}/{total}",
        },
        "status_scan_done" => match lang {
            En => "Scan complete · added: {added} · updated: {updated} · removed: {removed}",
            It => {
                "Scansione completata · nuovi: {added} · aggiornati: {updated} · rimossi: {removed}"
            }
        },
        "status_launching" => match lang {
            En => "Launching {name}…",
            It => "Avvio di {name} in corso…",
        },
        "status_running" => match lang {
            En => "{name} is running",
            It => "{name} in esecuzione",
        },
        "status_exited" => match lang {
            En => "{name} closed",
            It => "{name} chiuso",
        },
        "status_launch_failed" => match lang {
            En => "Could not launch {name}",
            It => "Impossibile avviare {name}",
        },
        "status_launch_cancelled" => match lang {
            En => "Launch of {name} cancelled",
            It => "Avvio di {name} annullato",
        },
        "status_game_removed" => match lang {
            En => "{name} removed from disk",
            It => "{name} rimosso dal disco",
        },
        "status_removing_game" => match lang {
            En => "Removing {name}…",
            It => "Rimozione di {name}…",
        },
        "status_remove_failed" => match lang {
            En => "Could not remove {name}: {error}",
            It => "Impossibile rimuovere {name}: {error}",
        },
        "status_remove_not_allowed" => match lang {
            En => "Could not remove {name}: its folder is not a removable game folder",
            It => {
                "Impossibile rimuovere {name}: la cartella non è una cartella di gioco eliminabile"
            }
        },
        "status_prefix_resetting" => match lang {
            En => "Resetting the prefix of {name}…",
            It => "Resetto il prefisso di {name}…",
        },
        "status_prefix_reset" => match lang {
            En => "Prefix of {name} removed",
            It => "Prefisso di {name} eliminato",
        },
        "status_prefix_reset_failed" => match lang {
            En => "Could not reset the prefix of {name}: {error}",
            It => "Impossibile resettare il prefisso di {name}: {error}",
        },
        "status_prefix_missing" => match lang {
            En => "The prefix of {name} is already missing",
            It => "Il prefisso di {name} è già assente",
        },
        "status_game_running" => match lang {
            En => "Close {name} before changing its prefix",
            It => "Chiudi {name} prima di modificare il prefisso",
        },
        "danger_zone" => match lang {
            En => "Danger zone",
            It => "Zona pericolosa",
        },
        "remove_game" => match lang {
            En => "Remove game",
            It => "Rimuovi gioco",
        },
        "remove_game_sub" => match lang {
            En => "Deletes the game folder from disk. This cannot be undone.",
            It => "Elimina la cartella del gioco dal disco. L'operazione non può essere annullata.",
        },
        "remove_prefix_toggle" => match lang {
            En => "Also remove the prefix",
            It => "Rimuovi anche il prefisso",
        },
        "remove_game_confirm" => match lang {
            En => "Delete “{name}” from disk?\n\n{path}\n\nThis cannot be undone.",
            It => {
                "Eliminare “{name}” dal disco?\n\n{path}\n\nL'operazione non può essere annullata."
            }
        },
        "reset_prefix" => match lang {
            En => "Reset prefix",
            It => "Resetta prefisso",
        },
        "reset_prefix_action" => match lang {
            En => "Reset",
            It => "Resetta",
        },
        "reset_prefix_sub" => match lang {
            En => "Deletes the WINEPREFIX so it is recreated on the next launch.",
            It => "Elimina il WINEPREFIX, che verrà ricreato al prossimo avvio.",
        },
        "reset_prefix_confirm" => match lang {
            En => {
                "Delete the prefix of “{name}”?\n\n{path}\n\nIt will be recreated on the next launch."
            }
            It => {
                "Eliminare il prefisso di “{name}”?\n\n{path}\n\nVerrà ricreato al prossimo avvio."
            }
        },
        "status_covers_done" => match lang {
            En => "Covers updated: {found}",
            It => "Copertine aggiornate: {found}",
        },
        "status_covers_none" => match lang {
            En => "No cover found",
            It => "Nessuna copertina trovata",
        },
        "status_cover_missing_one" => match lang {
            En => "{n} cover was not downloaded",
            It => "{n} copertina non scaricata",
        },
        "status_cover_missing_many" => match lang {
            En => "{n} covers were not downloaded",
            It => "{n} copertine non scaricate",
        },
        "status_covers_cancelled" => match lang {
            En => "Cover update cancelled",
            It => "Aggiornamento copertine annullato",
        },
        "status_manual_covers_one" => match lang {
            En => "{n} manually chosen cover will be kept",
            It => "{n} copertina scelta manualmente verrà conservata",
        },
        "status_manual_covers_many" => match lang {
            En => "{n} manually chosen covers will be kept",
            It => "{n} copertine scelte manualmente verranno conservate",
        },
        "status_components_installing_list" => match lang {
            En => "Installing Windows components for {name}: {verbs}…",
            It => "Installo componenti Windows per {name}: {verbs}…",
        },
        "status_components_rebuilding" => match lang {
            En => "Rebuilding the Windows prefix for {name} to remove {verbs} (saves preserved)…",
            It => {
                "Ricreo il prefisso Windows per {name} per rimuovere {verbs} (salvataggi conservati)…"
            }
        },
        "status_components_reset_ready" => match lang {
            En => "Windows components updated for {name}; saves preserved",
            It => "Componenti Windows aggiornati per {name}; salvataggi conservati",
        },
        "status_components_missing_tool" => match lang {
            En => "winetricks not found: Windows components not installed for {name}",
            It => "winetricks non trovato: componenti Windows non installati per {name}",
        },
        "status_components_ready" => match lang {
            En => "Windows components ready for {name}",
            It => "Componenti Windows pronti per {name}",
        },
        "status_components_error" => match lang {
            En => "Windows components for {name}: {error}",
            It => "Componenti Windows per {name}: {error}",
        },
        "status_folder_error" => match lang {
            En => "Could not select the folder: {error}",
            It => "Impossibile selezionare la cartella: {error}",
        },
        "status_game_folder_missing" => match lang {
            En => "Game folder is not available",
            It => "Cartella del gioco non disponibile",
        },
        "status_no_executable" => match lang {
            En => "No executable found in the folder",
            It => "Nessun eseguibile trovato nella cartella",
        },
        "status_no_verbs" => match lang {
            En => "No winetricks verbs configured",
            It => "Nessun verbo winetricks configurato",
        },
        "status_no_components" => match lang {
            En => "No Windows components to install or remove for this game",
            It => "Nessun componente Windows da installare o rimuovere per questo gioco",
        },
        "status_winetricks_missing" => match lang {
            En => "winetricks was not found",
            It => "winetricks non trovato",
        },
        "status_cover_error" => match lang {
            En => "Could not download the cover: {error}",
            It => "Impossibile scaricare la copertina: {error}",
        },
        "status_provider_not_configured" => match lang {
            En => "{provider} is not configured",
            It => "{provider} non configurato",
        },
        _ => "",
    }
}

/// Replaces `{name}`-style placeholders in a translated message.
pub fn fill(lang: Lang, key: &str, pairs: &[(&str, &str)]) -> String {
    let mut text = tr(lang, key).to_string();
    for (name, value) in pairs {
        text = text.replace(&format!("{{{name}}}"), value);
    }
    text
}

/// Tiny `ngettext` equivalent for the singular/plural key pairs.
pub fn trn(lang: Lang, one: &str, many: &str, count: usize) -> &'static str {
    if count == 1 {
        tr(lang, one)
    } else {
        tr(lang, many)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_language_codes() {
        assert_eq!(Lang::from_code("it"), Lang::It);
        assert_eq!(Lang::from_code("it_IT.UTF-8"), Lang::It);
        assert_eq!(Lang::from_code("en_US"), Lang::En);
        assert_eq!(Lang::from_code("de"), Lang::En);
    }
}
