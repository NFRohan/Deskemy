// Release builds are GUI-only on Windows (no console window).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ab_loop;
mod awake;
mod caption;
mod career;
mod course_page;
mod course_panel;
mod dialogs;
mod history;
mod importing;
mod instance;
mod library;
mod mini;
mod pages;
mod pdf;
mod plan;
mod search;
mod seeking;
mod session;
mod settings;
mod snapshot;
mod stats;
mod stats_page;
#[cfg(test)]
mod testing;
mod tracks;
mod updates;
mod video;

use deskemy_core::{db, paths};
use session::Db;
use slint::ComponentHandle;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tracing_subscriber::EnvFilter;

slint::include_modules!();

enum Mode {
    /// The normal app.
    Window,
    /// `--snapshot <file.png> [course]`: render one frame offscreen and exit;
    /// `course` shows the most recently opened course's page.
    /// `--snapshot-player <file.png> [menu]` does the same for the player
    /// overlay, filled with sample state and optionally a menu open ("sleep",
    /// "speed", …); no mpv, so the video area stays blank.
    Snapshot { path: PathBuf, player: Option<String>, page: Option<String> },
    /// `--play <lecture id | video file>`: open straight into playback. With
    /// a copy already running it only shows that copy: nothing registers
    /// Deskemy as a video handler yet; handing the file over can come then.
    Play(String),
}

fn parse_args() -> Mode {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some(flag @ ("--snapshot" | "--snapshot-player")) => {
            let path = args.next().unwrap_or("snapshot.png".into()).into();
            let extra = args.next();
            match flag {
                "--snapshot-player" => Mode::Snapshot { path, player: Some(extra.unwrap_or_default()), page: None },
                _ => Mode::Snapshot { path, player: None, page: extra },
            }
        }
        Some("--play") => args.next().map_or(Mode::Window, Mode::Play),
        // Release check: does this signed installer verify against the key
        // this build trusts? Prints the answer (and exits 1 if not).
        Some("--verify-update") => {
            let (Some(installer), Some(sig)) = (args.next(), args.next()) else {
                eprintln!("usage: deskemy --verify-update <installer.exe> <installer.exe.sig>");
                std::process::exit(2);
            };
            match updates::verify_file(std::path::Path::new(&installer), std::path::Path::new(&sig)) {
                Ok(()) => {
                    println!("OK: {installer} is signed with the release key.");
                    std::process::exit(0);
                }
                Err(e) => {
                    eprintln!("NOT VERIFIED: {e}");
                    std::process::exit(1);
                }
            }
        }
        _ => Mode::Window,
    }
}

/// Where this run logs: the console in debug builds; in release (no console)
/// `<data dir>/logs/deskemy.log`, rewritten each launch with the previous
/// run's kept as `deskemy.prev.log`.
fn log_file() -> Option<std::fs::File> {
    if cfg!(debug_assertions) {
        return None;
    }
    let dir = paths::data_dir()?.join("logs");
    std::fs::create_dir_all(&dir).ok()?;
    let log = dir.join("deskemy.log");
    let _ = std::fs::rename(&log, dir.join("deskemy.prev.log"));
    std::fs::File::create(log).ok()
}

fn main() -> Result<(), slint::PlatformError> {
    let mode = parse_args();
    // One copy per data folder: a second launch shows the running one and
    // exits — before it rotates the log or touches the library. Snapshots
    // (QA, with their own scratch folder) don't take part.
    let instance = match (&mode, paths::data_dir()) {
        (Mode::Snapshot { .. }, _) | (_, None) => None,
        (_, Some(dir)) => match instance::claim(&dir) {
            instance::Claim::Ours(claim) => Some(claim),
            instance::Claim::Running(pid) => {
                instance::show_running(&dir, pid);
                return Ok(());
            }
        },
    };

    // arboard (the clipboard) warns at every use on Linux under XWayland, the
    // default, that the Wayland clipboard isn't there; X11's is used instead.
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("deskemy=debug,deskemy_core=debug,arboard=error,info"));
    match log_file() {
        Some(file) => tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_ansi(false)
            .with_writer(Mutex::new(file))
            .init(),
        None => tracing_subscriber::fmt().with_env_filter(filter).init(),
    }
    // A panic in release would otherwise vanish with no console to print to.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        tracing::error!(%info, "panic");
        default_hook(info);
    }));

    if let Some(why) = instance.as_ref().and_then(|i| i.problem.as_deref()) {
        tracing::warn!(why, "running without the single-instance lock");
    }
    let offscreen = match &mode {
        // DESKEMY_SNAPSHOT_HEIGHT renders a taller frame, to see a long page
        // whole; DESKEMY_SNAPSHOT_WIDTH a narrower one (the mini player).
        Mode::Snapshot { .. } => {
            let dimension = |name: &str| std::env::var(name).ok().and_then(|v| v.parse().ok());
            let width = dimension("DESKEMY_SNAPSHOT_WIDTH").unwrap_or(1280);
            Some(snapshot::install(width, dimension("DESKEMY_SNAPSHOT_HEIGHT").unwrap_or(800))?)
        }
        // Video is rendered by mpv through OpenGL, so real windows need an
        // OpenGL-backed renderer: Skia, for its text, or FemtoVG with
        // DESKEMY_RENDERER=femtovg.
        _ => {
            let renderer = std::env::var("DESKEMY_RENDERER").unwrap_or_else(|_| "skia-opengl".into());
            tracing::info!(%renderer, "renderer");
            let backend = slint::BackendSelector::new().renderer_name(renderer).require_opengl();
            #[cfg(target_os = "linux")]
            let backend = prefer_x11(backend);
            backend.select()?;
            None
        }
    };

    let ui = AppWindow::new()?;
    #[cfg(unix)]
    if let Some(instance) = &instance {
        let ui = ui.as_weak();
        instance.listen(move || {
            let _ = ui.upgrade_in_event_loop(|ui| show_window(&ui));
        });
    }
    let (db, config) = open_library(&ui);
    let prefs = std::rc::Rc::new(settings::SettingsPage::new(config.clone(), db.clone(), paths::data_dir()));
    // Theme, and what the player reads from config.
    prefs.show(&ui);
    ui.global::<Prefs>().set_version(settings::VERSION.into());
    wire_window(&ui);
    caption::wire(&ui);
    let library = library::LibraryPage::new(db.clone());
    library.reload(&ui);
    let thumbs = paths::data_dir().map(|d| d.join(deskemy_core::courses::THUMBNAILS_DIR));
    let course = course_page::CoursePage::new(db.clone(), config.clone(), thumbs.clone());
    let tracks = career::TracksPage::new(db.clone(), library.clone(), thumbs);
    tracks.show_today(&ui);

    if let Mode::Snapshot { path, player, page } = mode {
        let window = offscreen.expect("snapshot platform installed");
        if let Some(menu) = player {
            snapshot::sample_playback(&ui, &menu, &db);
        }
        if let Some(list @ ("favorites" | "history" | "bookmarks" | "stats" | "settings")) = page.as_deref() {
            let nav = ui.global::<Nav>();
            nav.set_page(list.into());
            let title = format!("{}{}", list[..1].to_uppercase(), &list[1..]);
            nav.set_crumbs(course_panel::model(vec![title.into()]));
            show_list(&ui, &db, &library, list, &config);
            prefs.show_storage(&ui);
        }
        // "settings-run:<action>" runs a maintenance action (inline — no event
        // loop here) and shows Settings with its result.
        if let Some(key) = page.as_deref().and_then(|p| p.strip_prefix("settings-run:")) {
            ui.global::<Nav>().set_page("settings".into());
            ui.global::<Nav>().set_crumbs(course_panel::model(vec!["Settings".into()]));
            let message = settings::run_task(key, &db, paths::data_dir().as_deref());
            ui.global::<Prefs>().invoke_set_result(key.into(), message.into());
            prefs.show_storage(&ui);
        }
        // "import-preview" / "import-scanning": the Add Folder flow, with sample
        // figures (no folder is probed).
        if page.as_deref() == Some("import-preview") {
            snapshot::sample_import_preview(&ui);
        }
        // "import-probe:<folder>" probes a real folder (reading it only) and
        // shows its preview.
        if let Some(folder) = page.as_deref().and_then(|p| p.strip_prefix("import-probe:")) {
            let importer = importing::Importing::new(db.clone(), config.clone());
            let started = std::time::Instant::now();
            match importing::probe(importer.importer(), &db, std::path::Path::new(folder), true, |_, _| {}) {
                Ok((preview, ..)) => importing::show_preview(&ui.global::<Import>(), &preview),
                Err(e) => ui.global::<Import>().set_error(e.into()),
            }
            tracing::info!(elapsed = ?started.elapsed(), "probed");
        }
        // "import-course:<folder>" imports a real folder (reading it only) into
        // the data directory's library and shows its page.
        if let Some(folder) = page.as_deref().and_then(|p| p.strip_prefix("import-course:")) {
            let importer = importing::Importing::new(db.clone(), config.clone());
            match importing::probe(importer.importer(), &db, std::path::Path::new(folder), true, |_, _| {}) {
                Ok((_, snap, plan)) => {
                    match importer.importer().persist_and_index(&db, None, &snap, &plan) {
                        Ok(id) => course.show(&ui, &id),
                        Err(e) => tracing::error!(error = %e, "import"),
                    }
                }
                Err(e) => tracing::error!(error = %e, "probe"),
            }
        }
        if page.as_deref() == Some("import-scanning") {
            ui.global::<Import>().set_scanning(true);
            ui.global::<Import>().set_progress(importing::progress_label(7, 42).into());
        }
        // "import-batch" / "import-batch-running": several courses at once,
        // before and while they import (sample rows).
        if let Some(stage) = page.as_deref().and_then(|p| p.strip_prefix("import-batch")) {
            snapshot::sample_batch(&ui, stage == "-running");
        }
        // "import-find:<folder>": what adding a real folder finds (reading it
        // only): a folder of courses shows the batch, one course its preview.
        if let Some(folder) = page.as_deref().and_then(|p| p.strip_prefix("import-find:")) {
            match importing::find_courses(&[PathBuf::from(folder)]) {
                Ok(found) if found.folders.len() > 1 => {
                    let rows = importing::batch_rows(&db, &found.folders);
                    let name = found.parent.as_deref().and_then(|p| p.file_name()).unwrap_or_default();
                    importing::show_batch(&ui.global::<Import>(), name.to_string_lossy().into(), found.parent.is_some(), rows);
                }
                Ok(found) => tracing::info!(course = %found.folders[0].display(), "one course"),
                Err(e) => ui.global::<Import>().set_error(e.into()),
            }
        }
        // "library-scrolled": the library as it's found back from a video,
        // scrolled down.
        if page.as_deref() == Some("library-scrolled") {
            ui.global::<Library>().set_scroll_y(-120.0);
        }
        // "pdf:<file>": the PDF viewer on a real PDF, its first pages rendered.
        if let Some(file) = page.as_deref().and_then(|p| p.strip_prefix("pdf:")) {
            let width = std::env::var("DESKEMY_SNAPSHOT_WIDTH").ok().and_then(|w| w.parse::<f32>().ok()).unwrap_or(1280.0);
            pdf::sample(&ui, file, (width - 48.0).clamp(120.0, 880.0));
        }
        // "drop": the library with folders dragged over it.
        if page.as_deref() == Some("drop") {
            ui.global::<Import>().set_drop_hover(true);
        }
        // "update:<page>": that page with an update on offer (banner, Settings).
        if let Some(rest) = page.as_deref().and_then(|p| p.strip_prefix("update:")) {
            let updates = ui.global::<Updates>();
            updates.set_version("2.1.0".into());
            updates.set_status(if rest.ends_with("-downloading") { "downloading" } else { "available" }.into());
            updates.set_progress(42);
            let name = rest.trim_end_matches("-downloading");
            ui.global::<Nav>().set_page(name.into());
            ui.global::<Nav>().set_crumbs(course_panel::model(vec![if name == "settings" { "Settings" } else { "Library" }.into()]));
        }
        // "settings-import": Settings with the import confirmation open.
        if page.as_deref() == Some("settings-import") {
            ui.global::<Nav>().set_page("settings".into());
            ui.global::<Nav>().set_crumbs(course_panel::model(vec!["Settings".into()]));
            ui.global::<Prefs>().set_import_confirm(true);
        }
        // "search:<query>" shows the search page with that query's results.
        if let Some(query) = page.as_deref().and_then(|p| p.strip_prefix("search:")) {
            ui.global::<Nav>().set_page("search".into());
            ui.global::<Nav>().set_crumbs(course_panel::model(vec!["Search".into()]));
            ui.global::<Search>().set_query(query.into());
            search::run(&ui, &db, query);
        }
        // "tracks" (the list), or "track" — the first track — optionally with a
        // dialog open ("track-add", "track-edit", "track-delete").
        if let Some(page) = page.as_deref().filter(|p| p.starts_with("track")) {
            snapshot::sample_tracks(&ui, &tracks, page);
        }
        // "course", or "course-cover" / "course-delete" with that dialog open;
        // "course-pair[:<name>]" pairs the resource named so (the first one);
        // "course-scrolled", as it's found back from a video, scrolled down;
        // "course-section:<title>" opened at that section, as from search;
        // "course-tags", with tags offered while one is typed, and a website.
        if let Some(page) = page.as_deref().filter(|p| p.starts_with("course")) {
            snapshot::sample_course(&ui, &db, &course);
            let dialog = page.strip_prefix("course-").unwrap_or_default();
            if let Some(title) = dialog.strip_prefix("section:") {
                snapshot::reveal_section(&ui, &db, &course, title);
            } else if let Some(name) = dialog.strip_prefix("pair") {
                let name = name.trim_start_matches(':');
                let resources = course
                    .id()
                    .and_then(|id| db::queries::list_course_attachments(&db.lock().unwrap_or_else(|e| e.into_inner()), &id).ok())
                    .unwrap_or_default();
                if let Some(a) = resources.iter().find(|a| a.name.contains(name)) {
                    course.pair_open(&ui, &a.id);
                }
            } else if dialog == "scrolled" {
                ui.global::<Course>().set_scroll_y(-320.0);
            } else if dialog == "tags" {
                // A tag on it, and two in use elsewhere offered (UI only).
                let page = ui.global::<Course>();
                page.set_tags(course_panel::model(vec!["AWS".into()]));
                page.set_tag_suggestions(course_panel::model(vec!["DevOps".into(), "dev tools".into()]));
                // And its page on the web.
                page.set_homepage("https://www.udemy.com/course/deskemy-qa/".into());
                page.set_homepage_label("udemy.com/course/deskemy-qa".into());
            } else {
                ui.global::<Course>().set_dialog(dialog.into());
            }
        }
        ui.show()?;
        snapshot::save(&window, &path).map_err(slint::PlatformError::Other)?;
        tracing::info!(path = %path.display(), "snapshot written");
        return Ok(());
    }

    let on_ready: Option<video::OnReady> = match mode {
        Mode::Play(target) => {
            ui.set_playing(true);
            Some(Box::new(move |session: &session::Session| {
                let file = PathBuf::from(&target);
                let opened = if file.is_file() {
                    session.open_file(&file)
                } else {
                    session.open(&target)
                };
                if let Err(e) = opened {
                    tracing::error!(error = %e, %target, "open");
                }
            }))
        }
        _ => None,
    };
    let player = video::Player::start(&ui, db.clone(), config.clone(), on_ready)
        .map_err(slint::PlatformError::Other)?;

    let (session, weak, library_db) = (player.session().clone(), ui.as_weak(), db.clone());
    ui.global::<Library>().on_open_course(move |course, resume| {
        let Some(ui) = weak.upgrade() else { return };
        let opened = library::lectures_to_open(&library_db, &course, &resume)
            .into_iter()
            .any(|id| match session.open(&id) {
                Ok(()) => true,
                Err(e) => {
                    tracing::warn!(error = %e, lecture = %id, "open lecture");
                    false
                }
            });
        if opened {
            ui.set_playing(true);
        }
    });
    let (weak, page, p) = (ui.as_weak(), library.clone(), prefs.clone());
    ui.global::<Library>().on_set_hide_finished(move |hide| {
        if let Some(ui) = weak.upgrade() {
            p.change(&ui, "hide-finished", if hide { "true" } else { "false" });
            ui.global::<Library>().set_scroll_y(0.0);
            page.apply(&ui);
        }
    });
    let (weak, page) = (ui.as_weak(), library.clone());
    ui.global::<Library>().on_apply(move || {
        if let Some(ui) = weak.upgrade() {
            // Another list: from its top.
            ui.global::<Library>().set_scroll_y(0.0);
            page.apply(&ui);
        }
    });
    // After watching or an edit, every view may be stale.
    let (weak, page, course_view, track_view, lists_db, cfg) =
        (ui.as_weak(), library.clone(), course.clone(), tracks.clone(), db.clone(), config.clone());
    ui.on_refresh_library(move || {
        if let Some(ui) = weak.upgrade() {
            page.reload(&ui);
            course_view.refresh(&ui);
            track_view.refresh(&ui);
            track_view.show_today(&ui);
            show_list(&ui, &lists_db, &page, &ui.global::<Nav>().get_page(), &cfg);
            if ui.global::<Nav>().get_page() == "tracks" {
                track_view.show_list(&ui);
            }
        }
    });
    let (weak, page, track_view, lists_db, cfg, p) =
        (ui.as_weak(), library.clone(), tracks.clone(), db.clone(), config.clone(), prefs.clone());
    // The app opens on the library: the first place to go back to.
    history::visit(history::Place::Page("library".into()));
    ui.on_page_shown(move |name| {
        if let Some(ui) = weak.upgrade() {
            // A course or a track records itself, by which one it is.
            if name != "course" && name != "track" {
                history::visit(history::Place::Page(name.to_string()));
            }
            show_list(&ui, &lists_db, &page, &name, &cfg);
            match name.as_str() {
                // A new day may have begun since it was last shown.
                "library" => track_view.show_today(&ui),
                "tracks" => track_view.show_list(&ui),
                "settings" => p.show_storage(&ui),
                _ => {}
            }
        }
    });
    wire_tracks(&ui, &tracks);
    let importing = std::rc::Rc::new(importing::Importing::new(db.clone(), config.clone()));
    importing.start_watching(&ui, player.session().clone());
    wire_import(&ui, &importing);
    wire_window_events(&ui, &importing, Back { db: db.clone(), course: course.clone(), tracks: tracks.clone() });
    let viewer = pdf::Viewer::new(db.clone());
    pdf::register(&viewer);
    wire_pdf(&ui, &viewer);
    let mini = mini::MiniPlayer::new(&ui, config.clone());

    // Updates: a quiet check shortly after launch (the Tauri app's), and
    // sweep the installer a previous update left in the temp dir.
    let updater = updates::Updater::new();
    std::thread::spawn(updates::sweep);
    let (u, weak) = (updater.clone(), ui.as_weak());
    ui.global::<Updates>().on_check(move || {
        if let Some(ui) = weak.upgrade() {
            u.check(&ui, false);
        }
    });
    let (u, weak) = (updater.clone(), ui.as_weak());
    ui.global::<Updates>().on_install(move || {
        if let Some(ui) = weak.upgrade() {
            u.install(&ui);
        }
    });
    let (u, weak) = (updater.clone(), ui.as_weak());
    slint::Timer::single_shot(std::time::Duration::from_secs(3), move || {
        if let Some(ui) = weak.upgrade() {
            u.check(&ui, true);
        }
    });
    let (p, weak) = (prefs.clone(), ui.as_weak());
    ui.global::<Prefs>().on_set(move |key, value| {
        if let Some(ui) = weak.upgrade() {
            p.change(&ui, &key, &value);
            // Some settings change what pages show (resources inline).
            ui.invoke_refresh_library();
        }
    });
    let (p, weak) = (prefs.clone(), ui.as_weak());
    ui.global::<Prefs>().on_run(move |key| {
        if let Some(ui) = weak.upgrade() {
            p.run(&ui, &key);
        }
    });
    let (p, weak) = (prefs.clone(), ui.as_weak());
    ui.global::<Prefs>().on_confirm_import(move || {
        if let Some(ui) = weak.upgrade() {
            p.confirm_import(&ui);
        }
    });
    wire_lists(&ui, &db, player.session());
    wire_search(&ui, &db, &course, player.session(), &viewer);
    wire_course(&ui, &course, player.session(), &importing);

    // A new day: today's plan (the library's Welcome back, the open track's
    // card) moves on even with the app left open overnight.
    let day_watch = slint::Timer::default();
    let (t, weak) = (tracks.clone(), ui.as_weak());
    let shown_for = std::cell::Cell::new(chrono::Local::now().date_naive());
    day_watch.start(slint::TimerMode::Repeated, std::time::Duration::from_secs(60), move || {
        let today = chrono::Local::now().date_naive();
        if today != shown_for.replace(today) {
            if let Some(ui) = weak.upgrade() {
                t.show_today(&ui);
                t.refresh(&ui);
            }
        }
    });

    log_launch_window(&ui);
    let result = ui.run();
    // Quitting from the mini player: keep where it sat for next time.
    mini.remember(&ui);
    player.shutdown();

    // A staged backup import is swapped in by the next start. Let go of the
    // library first — the window's callbacks hold it too — so the files
    // aren't locked when it does.
    let restart = prefs.restart_requested();
    let installer = updater.pending_installer();
    drop((ui, library, course, tracks, prefs, importing, updater, db, config));
    // A downloaded, verified update: its installer replaces this build and
    // relaunches it.
    if let Some(installer) = installer {
        match updates::run_installer(&installer) {
            Ok(()) => tracing::info!(installer = %installer.display(), "installing the update"),
            Err(e) => tracing::error!(error = %e, "run the update installer"),
        }
        return result;
    }
    if restart {
        // Let go of the data folder first: the new run claims it.
        drop(instance);
        match std::env::current_exe().and_then(|exe| std::process::Command::new(exe).spawn()) {
            Ok(_) => tracing::info!("relaunching to apply the imported backup"),
            Err(e) => tracing::error!(error = %e, "relaunch after import"),
        }
    }
    result
}

/// Load a simple page's data (Favorites, History, Bookmarks, Stats) when it
/// shows.
fn show_list(ui: &AppWindow, db: &Db, library: &library::LibraryPage, page: &str, config: &settings::Config) {
    match page {
        "favorites" => ui.global::<Lists>().set_favorites(course_panel::model(library.favorites())),
        "history" | "bookmarks" => pages::show(ui, db, page),
        "stats" => stats_page::show(ui, db, settings::lock(config).daily_goal_minutes),
        _ => {}
    }
}

fn wire_lists(ui: &AppWindow, db: &Db, session: &std::sync::Arc<session::Session>) {
    let lists = ui.global::<Lists>();
    let (s, weak) = (session.clone(), ui.as_weak());
    lists.on_play_at(move |lecture, start| {
        let Some(ui) = weak.upgrade() else { return };
        match s.open_at(&lecture, Some(start as f64)) {
            Ok(()) => ui.set_playing(true),
            Err(e) => tracing::warn!(error = %e, %lecture, "open lecture"),
        }
    });
    let (s, db, weak) = (session.clone(), db.clone(), ui.as_weak());
    lists.on_delete_bookmark(move |id| {
        s.delete_bookmark(&id);
        if let Some(ui) = weak.upgrade() {
            pages::show(&ui, &db, "bookmarks");
            // The lecture in the player may be the one it was in.
            video::show_bookmarks(&ui.global::<Playback>(), &s);
        }
    });
}

fn wire_search(
    ui: &AppWindow,
    db: &Db,
    course: &std::rc::Rc<course_page::CoursePage>,
    session: &std::sync::Arc<session::Session>,
    viewer: &std::rc::Rc<pdf::Viewer>,
) {
    let search = ui.global::<Search>();
    let (d, weak) = (db.clone(), ui.as_weak());
    search.on_run(move |query| {
        if let Some(ui) = weak.upgrade() {
            search::run(&ui, &d, &query);
        }
    });
    let weak = ui.as_weak();
    search.on_show_all(move |kind| {
        if let Some(ui) = weak.upgrade() {
            search::show_all(&ui, &kind);
        }
    });
    // Lectures play (resuming), sections open their course there, resources
    // open as from the course page; a course opens its page.
    let (s, page, v, d, weak) = (session.clone(), course.clone(), viewer.clone(), db.clone(), ui.as_weak());
    search.on_open(move |hit| {
        let Some(ui) = weak.upgrade() else { return };
        match hit.kind.as_str() {
            "lecture" => match s.open(&hit.id) {
                Ok(()) => ui.set_playing(true),
                Err(e) => tracing::warn!(error = %e, "open lecture"),
            },
            "section" => page.open_section(&ui, &hit.course, &hit.id),
            "attachment" => {
                let attachments = db::queries::list_course_attachments(&d.lock().unwrap_or_else(|e| e.into_inner()), &hit.course);
                match attachments.ok().and_then(|all| all.into_iter().find(|a| a.id == hit.id.as_str())) {
                    // Its tick in the viewer saves through the course page's
                    // handler, which goes by the resource alone.
                    Some(a) => v.open_resource(&ui, &course_page::resource_item(&a), pdf::Opener::Course),
                    None => tracing::warn!(resource = %hit.id, "search hit: resource not found"),
                }
            }
            _ => page.open(&ui, &hit.course),
        }
    });
    let (s, weak) = (session.clone(), ui.as_weak());
    search.on_play_at(move |lecture, start| {
        let Some(ui) = weak.upgrade() else { return };
        match s.open_at(&lecture, Some(start as f64)) {
            Ok(()) => ui.set_playing(true),
            Err(e) => tracing::warn!(error = %e, %lecture, "open lecture"),
        }
    });
}

/// Add Folder: pick, probe, preview, import.
fn wire_import(ui: &AppWindow, importing: &std::rc::Rc<importing::Importing>) {
    let import = ui.global::<Import>();
    let (i, weak) = (importing.clone(), ui.as_weak());
    import.on_add_folder(move || {
        if let Some(ui) = weak.upgrade() {
            i.add_folder(&ui);
        }
    });
    let (i, weak) = (importing.clone(), ui.as_weak());
    import.on_confirm(move || {
        if let Some(ui) = weak.upgrade() {
            i.confirm(&ui);
        }
    });
    let (i, weak) = (importing.clone(), ui.as_weak());
    import.on_cancel(move || {
        if let Some(ui) = weak.upgrade() {
            i.cancel(&ui);
        }
    });
    let (i, weak) = (importing.clone(), ui.as_weak());
    import.on_batch_toggle(move |row| {
        if let Some(ui) = weak.upgrade() {
            i.batch_toggle(&ui, row as usize);
        }
    });
    let (i, weak) = (importing.clone(), ui.as_weak());
    import.on_batch_confirm(move || {
        if let Some(ui) = weak.upgrade() {
            i.batch_confirm(&ui);
        }
    });
    let (i, weak) = (importing.clone(), ui.as_weak());
    import.on_batch_as_one(move || {
        if let Some(ui) = weak.upgrade() {
            i.batch_as_one(&ui);
        }
    });
    let (i, weak) = (importing.clone(), ui.as_weak());
    import.on_batch_stop(move || {
        if let Some(ui) = weak.upgrade() {
            i.batch_stop(&ui);
        }
    });
    let (i, weak) = (importing.clone(), ui.as_weak());
    import.on_batch_close(move || {
        if let Some(ui) = weak.upgrade() {
            i.batch_close(&ui);
        }
    });
}

/// The career tracks pages' actions. Membership and order feed the library's
/// track filter, so edits refresh it too.
fn wire_tracks(ui: &AppWindow, page: &std::rc::Rc<career::TracksPage>) {
    let tracks = ui.global::<Tracks>();
    macro_rules! action {
        ($on:ident, |$page:ident, $ui:ident $(, $arg:ident)*| $body:expr) => {{
            let (p, weak) = (page.clone(), ui.as_weak());
            tracks.$on(move |$($arg),*| {
                if let Some($ui) = weak.upgrade() {
                    let $page = &p;
                    $body;
                }
            });
        }};
    }
    action!(on_open, |p, ui, id| p.open(&ui, &id));
    action!(on_filter, |p, ui, query| p.filter(&ui, &query));
    action!(on_create, |p, ui, name, description| {
        p.create(&ui, &name, &description);
        ui.invoke_refresh_library()
    });
    action!(on_save, |p, ui, name, description| {
        p.save(&ui, &name, &description);
        ui.invoke_refresh_library()
    });
    action!(on_delete_track, |p, ui| {
        p.delete(&ui);
        ui.invoke_refresh_library()
    });
    action!(on_pick_header, |p, ui| p.pick_header(&ui));
    action!(on_clear_header, |p, ui| p.clear_header(&ui));
    action!(on_add_course, |p, ui, id| {
        p.add(&ui, &id);
        ui.invoke_refresh_library()
    });
    action!(on_remove_course, |p, ui, id| {
        p.remove(&ui, &id);
        ui.invoke_refresh_library()
    });
    action!(on_move, |p, ui, index, dir| {
        p.move_course(&ui, index.max(0) as usize, dir);
        ui.invoke_refresh_library()
    });

    let plans = ui.global::<crate::Plans>();
    let (p, weak) = (page.clone(), ui.as_weak());
    plans.on_typed(move |typed| {
        if let Some(ui) = weak.upgrade() {
            p.preview_plan(&ui, &typed);
        }
    });
    let (p, weak) = (page.clone(), ui.as_weak());
    plans.on_save(move |typed| {
        if let Some(ui) = weak.upgrade() {
            p.set_plan(&ui, Some(&typed));
            ui.invoke_refresh_library();
        }
    });
    let (p, weak) = (page.clone(), ui.as_weak());
    plans.on_clear(move || {
        if let Some(ui) = weak.upgrade() {
            p.set_plan(&ui, None);
            ui.invoke_refresh_library();
        }
    });
    let weak = ui.as_weak();
    plans.on_go(move |lecture| {
        if let Some(ui) = weak.upgrade() {
            ui.global::<Course>().invoke_play(lecture);
        }
    });
    let (p, weak) = (page.clone(), ui.as_weak());
    plans.on_edit_plan(move |id| {
        if let Some(ui) = weak.upgrade() {
            p.edit_plan(&ui, &id);
        }
    });
    let (p, weak) = (page.clone(), ui.as_weak());
    plans.on_open_track(move |id| {
        if let Some(ui) = weak.upgrade() {
            p.open(&ui, &id);
        }
    });
}

/// The course page's actions.
fn wire_course(
    ui: &AppWindow,
    page: &std::rc::Rc<course_page::CoursePage>,
    session: &std::sync::Arc<session::Session>,
    importing: &std::rc::Rc<importing::Importing>,
) {
    let library = ui.global::<Library>();
    let (p, weak) = (page.clone(), ui.as_weak());
    library.on_show_course(move |id| {
        if let Some(ui) = weak.upgrade() {
            p.open(&ui, &id);
        }
    });

    let course = ui.global::<Course>();
    let (s, weak) = (session.clone(), ui.as_weak());
    course.on_play(move |lecture| {
        let Some(ui) = weak.upgrade() else { return };
        match s.open(&lecture) {
            Ok(()) => ui.set_playing(true),
            Err(e) => tracing::warn!(error = %e, %lecture, "open lecture"),
        }
    });
    // Each edit redraws the page and refreshes the library behind it.
    macro_rules! action {
        ($on:ident, |$page:ident, $ui:ident $(, $arg:ident)?| $body:expr) => {{
            let (p, weak) = (page.clone(), ui.as_weak());
            course.$on(move |$($arg)?| {
                if let Some($ui) = weak.upgrade() {
                    let $page = &p;
                    $body;
                    $ui.invoke_refresh_library();
                }
            });
        }};
    }
    action!(on_toggle_favorite, |p, ui| p.toggle_favorite(&ui));
    // These change nothing in the library: no reload behind them.
    let p = page.clone();
    course.on_open_folder(move || p.open_folder());
    let p = page.clone();
    course.on_open_homepage(move || p.open_homepage());
    let (p, weak) = (page.clone(), ui.as_weak());
    course.on_type_tag(move |typed| {
        if let Some(ui) = weak.upgrade() {
            p.type_tag(&ui, &typed);
        }
    });
    let (p, weak) = (page.clone(), ui.as_weak());
    course.on_set_homepage(move |typed| weak.upgrade().is_some_and(|ui| p.set_homepage(&ui, &typed)));
    action!(on_toggle_complete, |p, ui, id| p.toggle_complete(&ui, &id));
    action!(on_add_tag, |p, ui, tag| p.add_tag(&ui, &tag));
    action!(on_remove_tag, |p, ui, tag| p.remove_tag(&ui, &tag));
    action!(on_pick_cover, |p, ui| p.pick_cover(&ui));
    action!(on_paste_cover, |p, ui| p.paste_cover(&ui));
    action!(on_clear_cover, |p, ui| p.clear_cover(&ui));
    let watch = importing.clone();
    action!(on_relocate, |p, ui| {
        p.relocate(&ui);
        // The course's new folder.
        watch.sync_watcher()
    });
    let (p, weak) = (page.clone(), ui.as_weak());
    course.on_delete_course(move || {
        let Some(ui) = weak.upgrade() else { return };
        if p.delete(&ui) {
            let course = ui.global::<Course>();
            course.set_dialog("".into());
            // One card fewer: from the top, not past the end.
            ui.global::<Library>().set_scroll_y(0.0);
            let nav = ui.global::<Nav>();
            nav.set_page("library".into());
            nav.set_crumbs(course_panel::model(vec!["Library".into()]));
            nav.set_crumb_targets(course_panel::model(vec!["".into()]));
            ui.invoke_refresh_library();
        }
    });
    let (p, weak) = (page.clone(), ui.as_weak());
    course.on_toggle_section(move |id| {
        if let Some(ui) = weak.upgrade() {
            p.toggle_section(&ui, &id);
        }
    });
    let (p, weak) = (page.clone(), ui.as_weak());
    course.on_toggle_resource(move |id, done| {
        if let Some(ui) = weak.upgrade() {
            p.set_resource_done(&ui, &id, done);
        }
    });
    let (p, weak) = (page.clone(), ui.as_weak());
    course.on_pair_open(move |id| {
        if let Some(ui) = weak.upgrade() {
            p.pair_open(&ui, &id);
        }
    });
    let (p, weak) = (page.clone(), ui.as_weak());
    course.on_pair_filter(move |query| {
        if let Some(ui) = weak.upgrade() {
            p.pair_filter(&ui, &query);
        }
    });
    let (p, weak) = (page.clone(), ui.as_weak());
    course.on_pair_with(move |lecture| {
        if let Some(ui) = weak.upgrade() {
            p.pair_with(&ui, Some(lecture.as_str()).filter(|l| !l.is_empty()));
        }
    });
    let (p, weak) = (page.clone(), ui.as_weak());
    course.on_pair_reset(move || {
        if let Some(ui) = weak.upgrade() {
            p.pair_reset(&ui);
        }
    });
}

/// The PDF viewer, and every way a resource opens (PDFs go to the viewer).
fn wire_pdf(ui: &AppWindow, viewer: &std::rc::Rc<pdf::Viewer>) {
    let (v, weak) = (viewer.clone(), ui.as_weak());
    ui.global::<Course>().on_open_resource(move |item| {
        if let Some(ui) = weak.upgrade() {
            v.open_resource(&ui, &item, pdf::Opener::Course);
        }
    });
    let (v, weak) = (viewer.clone(), ui.as_weak());
    ui.global::<Playback>().on_open_resource(move |item| {
        if let Some(ui) = weak.upgrade() {
            v.open_resource(&ui, &item, pdf::Opener::Player);
        }
    });
    let pdf = ui.global::<Pdf>();
    let (v, weak) = (viewer.clone(), ui.as_weak());
    pdf.on_close(move || {
        if let Some(ui) = weak.upgrade() {
            v.close(&ui);
        }
    });
    let (v, weak) = (viewer.clone(), ui.as_weak());
    pdf.on_mark_done(move |done| {
        if let Some(ui) = weak.upgrade() {
            v.mark_done(&ui, done);
        }
    });
    let v = viewer.clone();
    pdf.on_open_outside(move || v.open_outside());
    let (v, weak) = (viewer.clone(), ui.as_weak());
    pdf.on_zoom_by(move |direction| {
        if let Some(ui) = weak.upgrade() {
            v.zoom_by(&ui, direction);
        }
    });
    let (v, weak) = (viewer.clone(), ui.as_weak());
    pdf.on_step(move |delta| {
        if let Some(ui) = weak.upgrade() {
            v.step(&ui, delta);
        }
    });
    let (v, weak) = (viewer.clone(), ui.as_weak());
    pdf.on_follow(move |page, url| {
        if let Some(ui) = weak.upgrade() {
            v.follow(&ui, page, &url);
        }
    });
    let (v, weak) = (viewer.clone(), ui.as_weak());
    pdf.on_viewport(move |top, height, width| {
        if let Some(ui) = weak.upgrade() {
            v.viewport(&ui, top, height, width);
        }
    });
}

/// Open a resource in its default app. The shell can't take a path of 260+
/// characters, nor the `\\?\` form mpv gets, so a long one goes by its short
/// (8.3) name, on drives that have them.
pub(crate) fn open_resource(path: &str) {
    let target = shell_path(path);
    if let Err(e) = open::that_detached(target.as_ref()) {
        tracing::warn!(error = %e, %path, "open resource");
    }
}

#[cfg(windows)]
fn shell_path(path: &str) -> std::borrow::Cow<'_, str> {
    use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
    let long = deskemy_core::mpv::file_arg(path);
    if !long.starts_with(r"\\?\") {
        return path.into();
    }
    let wide: Vec<u16> = long.encode_utf16().chain([0]).collect();
    let mut buf = vec![0u16; 2048];
    // SAFETY: a NUL-terminated path and a buffer of the length given.
    let n = unsafe { GetShortPathNameW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n == 0 || n >= buf.len() {
        tracing::warn!(path, "no short name for a long path");
        return path.into();
    }
    let short = String::from_utf16_lossy(&buf[..n]);
    let short = match short.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => short.strip_prefix(r"\\?\").unwrap_or(&short).to_string(),
    };
    if short.encode_utf16().count() < 260 {
        short.into()
    } else {
        tracing::warn!(path, %short, "short name still too long");
        path.into()
    }
}

#[cfg(not(windows))]
fn shell_path(path: &str) -> std::borrow::Cow<'_, str> {
    path.into()
}

/// The first window after installing came up behind other windows (it looked
/// minimized): the setup launches Deskemy and exits before the window is up,
/// and Windows only lets the foreground program — and what it launched while
/// it still was — take the front. The logs showed it: visible, not
/// minimized, not in front, launched by an exited process.
///
/// So the first check (0.3s, or 1s on a slower start) that finds the window
/// visible but not in front brings it forward once — unless Explorer (the
/// Start menu, a shortcut) launched it. The process list is only walked
/// then, to tell. The window's state at 0.3s / 1s / 3s is logged.
#[cfg(windows)]
fn log_launch_window(ui: &AppWindow) {
    let tried = std::rc::Rc::new(std::cell::Cell::new(false));
    for ms in [300, 1000, 3000] {
        let (weak, tried) = (ui.as_weak(), tried.clone());
        slint::Timer::single_shot(std::time::Duration::from_millis(ms), move || {
            let Some(ui) = weak.upgrade() else { return };
            let Some(hwnd) = mini::hwnd(&ui) else { return };
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                GetForegroundWindow, GetWindowPlacement, IsIconic, IsWindowVisible, WINDOWPLACEMENT,
            };
            // SAFETY: a live window handle; WINDOWPLACEMENT is sized for the call.
            let (minimized, visible, foreground, show) = unsafe {
                let mut p: WINDOWPLACEMENT = std::mem::zeroed();
                p.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
                let show = (GetWindowPlacement(hwnd, &mut p) != 0).then_some(p.showCmd);
                (IsIconic(hwnd) != 0, IsWindowVisible(hwnd) != 0, GetForegroundWindow() == hwnd, show)
            };
            tracing::info!(after_ms = ms, minimized, visible, foreground, ?show, "launch window state");
            if ms < 3000 && !tried.get() && visible && !minimized && !foreground {
                tried.set(true);
                let launcher = parent_process_name().unwrap_or_else(|| "?".into());
                if launcher.eq_ignore_ascii_case("explorer.exe") {
                    tracing::info!(%launcher, "launched by the shell; left where it is");
                } else {
                    let raised = bring_to_front(hwnd);
                    tracing::info!(%launcher, raised, "brought the first window to the front");
                }
            }
        });
    }
}

/// Bring `hwnd` in front of the foreground window: share input with the
/// foreground window's thread for the call, which lets SetForegroundWindow
/// through the foreground lock.
#[cfg(windows)]
pub(crate) fn bring_to_front(hwnd: windows_sys::Win32::Foundation::HWND) -> bool {
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, SetForegroundWindow,
    };
    // SAFETY: live window handles and thread ids; input is detached again.
    unsafe {
        let ours = GetCurrentThreadId();
        let theirs = GetWindowThreadProcessId(GetForegroundWindow(), std::ptr::null_mut());
        let attached = theirs != 0 && theirs != ours && AttachThreadInput(ours, theirs, 1) != 0;
        BringWindowToTop(hwnd);
        let ok = SetForegroundWindow(hwnd) != 0;
        if attached {
            AttachThreadInput(ours, theirs, 0);
        }
        ok
    }
}

#[cfg(not(windows))]
fn log_launch_window(_: &AppWindow) {}

/// Bring the window forward for a later launch (see instance.rs). X11 window
/// managers generally let it take focus; Wayland only does with a token the
/// launch didn't pass, so there it may just be marked in the dock.
#[cfg(unix)]
fn show_window(ui: &AppWindow) {
    use slint::winit_030::WinitWindowAccessor;
    ui.window().set_minimized(false);
    ui.window().with_winit_window(|w| w.focus_window());
}

/// On Linux, run on X11 (XWayland on a Wayland desktop) where there is one.
/// Wayland lets an app neither keep its window on top nor place it, so the
/// mini player would be an ordinary window there, and winit has no drag &
/// drop on Wayland. DESKEMY_WAYLAND=1 runs on Wayland anyway. Chosen here
/// rather than by unsetting WAYLAND_DISPLAY, which the apps Deskemy opens
/// (the PDF app, the browser) would inherit.
#[cfg(target_os = "linux")]
fn prefer_x11(backend: slint::BackendSelector) -> slint::BackendSelector {
    use slint::winit_030::winit::event_loop::EventLoop;
    use slint::winit_030::winit::platform::x11::EventLoopBuilderExtX11;
    let wayland_asked = std::env::var_os("DESKEMY_WAYLAND").is_some_and(|v| v == "1");
    if wayland_asked || std::env::var_os("DISPLAY").is_none() {
        tracing::info!(wayland_asked, "window system: as the session has it");
        return backend;
    }
    tracing::info!("window system: X11");
    let mut event_loop = EventLoop::<slint::winit_030::SlintEvent>::with_user_event();
    event_loop.with_x11();
    backend.with_winit_event_loop_builder(event_loop)
}

/// The executable name of the process that started this one.
#[cfg(windows)]
fn parent_process_name() -> Option<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    // SAFETY: a process snapshot walked with a correctly sized entry, then closed.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return None;
        }
        let name = |e: &PROCESSENTRY32W| {
            let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            String::from_utf16_lossy(&e.szExeFile[..len])
        };
        let mut entries = Vec::new();
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut e) != 0 {
            loop {
                entries.push((e.th32ProcessID, e.th32ParentProcessID, name(&e)));
                if Process32NextW(snap, &mut e) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
        let me = GetCurrentProcessId();
        let parent = entries.iter().find(|(pid, _, _)| *pid == me)?.1;
        Some(
            entries
                .iter()
                .find(|(pid, _, _)| *pid == parent)
                .map(|(_, _, n)| n.clone())
                .unwrap_or_else(|| format!("pid {parent} (exited)")),
        )
    }
}

/// Window events Slint doesn't handle (one filter for all: winit takes one).
///
/// The mouse's back button, anywhere in the player's window — over the
/// video, the control bar, the title bar or the mini player (a button under
/// the pointer would otherwise take the click). As the browser's back did in
/// the Tauri app: close an open dialog or menu first, then leave the mini
/// player, then the player.
///
/// Folders dropped on the window (not the player, nor over a dialog) are
/// added as Add Folder's are. winit reports a drop of several one by one, all
/// in the same turn of the event loop; they're added together after it.
/// A folder can be dropped now: on the library or a page, nothing open over it.
fn accepts_drop(ui: &AppWindow, importing: &importing::Importing) -> bool {
    !ui.get_playing() && !ui.get_page_dialog() && !ui.global::<Pdf>().get_open() && importing.ready(ui)
}

/// What the mouse's back button needs on the pages: the places to go back to.
struct Back {
    db: session::Db,
    course: std::rc::Rc<course_page::CoursePage>,
    tracks: std::rc::Rc<career::TracksPage>,
}

impl Back {
    /// On the library and its pages: close a course or track dialog, else go
    /// back to the page before (as a browser's back), else to the library.
    fn go(&self, ui: &AppWindow) {
        if ui.get_page_dialog() {
            if ui.global::<Course>().get_dialog() != "" {
                ui.global::<Course>().set_dialog("".into());
            } else if ui.global::<Tracks>().get_dialog() != "" {
                ui.global::<Tracks>().set_dialog("".into());
            }
            return;
        }
        let exists = |place: &history::Place| {
            let conn = self.db.lock().unwrap_or_else(|e| e.into_inner());
            match place {
                history::Place::Page(_) => true,
                history::Place::Course(id) => matches!(db::queries::course_folder(&conn, id), Ok(Some(_))),
                history::Place::Track(id) => matches!(db::queries::get_track(&conn, id), Ok(Some(_))),
            }
        };
        let nav = ui.global::<Nav>();
        match history::back(exists) {
            Some(history::Place::Course(id)) => self.course.show(ui, &id),
            Some(history::Place::Track(id)) => self.tracks.open(ui, &id),
            Some(history::Place::Page(name)) => {
                nav.set_page(name.as_str().into());
                nav.set_crumbs(course_panel::model(vec![history::page_title(&name).into()]));
                nav.set_crumb_targets(course_panel::model(vec!["".into()]));
            }
            None if nav.get_page() != "library" => {
                nav.set_page("library".into());
                nav.set_crumbs(course_panel::model(vec!["Library".into()]));
                nav.set_crumb_targets(course_panel::model(vec!["".into()]));
            }
            None => {}
        }
    }
}

fn wire_window_events(ui: &AppWindow, importing: &std::rc::Rc<importing::Importing>, back: Back) {
    use slint::winit_030::winit::event::{ElementState, MouseButton, WindowEvent};
    use slint::winit_030::{EventResult, WinitWindowAccessor};
    let weak = ui.as_weak();
    let importing = importing.clone();
    let dropped: std::rc::Rc<std::cell::RefCell<Vec<PathBuf>>> = Default::default();
    ui.window().on_winit_window_event(move |_, event| {
        let Some(ui) = weak.upgrade() else { return EventResult::Propagate };
        match event {
            // Over the PDF viewer, back closes it.
            WindowEvent::MouseInput { button: MouseButton::Back, state, .. } if ui.global::<Pdf>().get_open() => {
                if *state == ElementState::Released {
                    ui.global::<Pdf>().invoke_close();
                }
                EventResult::PreventDefault
            }
            WindowEvent::MouseInput { button: MouseButton::Back, state, .. } if ui.get_playing() => {
                if *state == ElementState::Released {
                    let playback = ui.global::<Playback>();
                    match playback.get_open_menu().as_str() {
                        "bookmark" => playback.invoke_close_bookmark(),
                        "" if playback.get_mini() => playback.invoke_toggle_mini(),
                        "" => playback.invoke_back(),
                        _ => playback.set_open_menu("".into()),
                    }
                }
                EventResult::PreventDefault
            }
            // On the library and its pages: back to the page before.
            WindowEvent::MouseInput { button: MouseButton::Back, state, .. } => {
                if *state == ElementState::Released {
                    back.go(&ui);
                }
                EventResult::PreventDefault
            }
            WindowEvent::HoveredFile(_) => {
                ui.global::<Import>().set_drop_hover(accepts_drop(&ui, &importing));
                EventResult::Propagate
            }
            WindowEvent::HoveredFileCancelled => {
                ui.global::<Import>().set_drop_hover(false);
                EventResult::Propagate
            }
            WindowEvent::DroppedFile(path) => {
                ui.global::<Import>().set_drop_hover(false);
                let first = dropped.borrow().is_empty();
                dropped.borrow_mut().push(path.clone());
                if first {
                    let (weak, importing, dropped) = (ui.as_weak(), importing.clone(), dropped.clone());
                    slint::Timer::single_shot(std::time::Duration::ZERO, move || {
                        let paths = std::mem::take(&mut *dropped.borrow_mut());
                        let Some(ui) = weak.upgrade() else { return };
                        if accepts_drop(&ui, &importing) {
                            tracing::info!(?paths, "dropped on the window");
                            importing.add(&ui, paths);
                        } else {
                            tracing::info!(?paths, "dropped while busy; ignored");
                        }
                    });
                }
                EventResult::Propagate
            }
            _ => EventResult::Propagate,
        }
    });
}

/// Frameless-window actions for the custom title bars.
fn wire_window(ui: &AppWindow) {
    let chrome = ui.global::<WindowChrome>();
    let weak = ui.as_weak();
    chrome.on_minimize(move || {
        if let Some(ui) = weak.upgrade() {
            ui.window().set_minimized(true);
        }
    });
    let weak = ui.as_weak();
    chrome.on_toggle_maximize(move || {
        if let Some(ui) = weak.upgrade() {
            let window = ui.window();
            window.set_maximized(!window.is_maximized());
        }
    });
    // Hiding the only window ends the event loop, so shutdown saves as usual.
    let weak = ui.as_weak();
    chrome.on_close(move || {
        if let Some(ui) = weak.upgrade() {
            let _ = ui.hide();
        }
    });
}

/// Fix section titles broken by the old folder-name cleaner ("04. IAM" → "04").
fn repair_titles(conn: &mut db::Connection) {
    match deskemy_core::importer::repair_section_titles(conn) {
        Ok(0) => {}
        Ok(n) => tracing::info!(sections = n, "repaired section titles"),
        Err(e) => tracing::warn!(error = %e, "repair section titles"),
    }
}

/// Open the user's library and config. Without a library yet (fresh install)
/// the app still runs on an empty in-memory one, so files can be played.
fn open_library(ui: &AppWindow) -> (Db, settings::Config) {
    let dir = paths::data_dir();
    // A backup import staged from Settings is swapped in now, before
    // anything opens the database.
    if let Some(dir) = &dir {
        if let Err(e) = deskemy_core::backup::apply_pending_import(dir) {
            tracing::error!(error = %e, "apply staged data import");
        }
    }
    let config = dir
        .as_ref()
        .map(|d| d.join(paths::CONFIG_FILE))
        .and_then(|p| deskemy_core::config::AppConfig::load(&p).ok())
        .unwrap_or_default();

    // Created on first run (a fresh install has none). Only with no data
    // directory at all does the library live in memory.
    let db_path = dir.map(|d| d.join(paths::DB_FILE));
    let conn = match db_path.as_ref().map(|p| db::open(p)) {
        Some(Ok(mut conn)) => {
            tracing::info!(db = %db_path.as_ref().unwrap().display(), "database ready");
            repair_titles(&mut conn);
            // Search kept in step with the base tables: rebuilt only when it
            // isn't (an entry missing, from an older version or a failed
            // write), not on every launch.
            if !db::queries::search_index_in_step(&conn).unwrap_or(false) {
                tracing::info!("search index out of step: rebuilding");
                if let Err(e) = db::queries::rebuild_search_index(&conn) {
                    tracing::warn!(error = %e, "rebuild search index");
                }
            }
            Some(conn)
        }
        Some(Err(e)) => {
            tracing::error!(error = %e, "could not open library");
            ui.global::<Library>().set_status_text(format!("Could not open the library: {e}").into());
            None
        }
        None => {
            tracing::warn!("no data directory: the library won't be saved");
            None
        }
    };
    let conn = conn.unwrap_or_else(|| db::open_in_memory().expect("in-memory database"));
    (Arc::new(Mutex::new(conn)), settings::shared(config))
}

#[cfg(all(test, windows))]
mod tests {
    use super::shell_path;

    #[test]
    fn a_long_resource_path_opens_by_its_short_name() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("a folder name long enough to matter ".repeat(7).trim());
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("13.1 Notes.pdf");
        std::fs::write(&file, b"%PDF").unwrap();
        let full = file.to_string_lossy().into_owned();
        assert!(full.encode_utf16().count() >= 260);

        let short = shell_path(&full);
        // Drives without 8.3 names can't help; the path is passed as it is.
        if short != full {
            assert!(short.encode_utf16().count() < 260, "{short}");
            assert!(std::path::Path::new(short.as_ref()).exists(), "{short}");
        }
        // Short paths pass through untouched.
        assert_eq!(shell_path(r"C:\Courses\a.pdf"), r"C:\Courses\a.pdf");
    }
}
