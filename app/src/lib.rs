//! Deskemy's app: the desktop program (main.rs) runs it with `run`, Android
//! loads it as a library.

mod ab_loop;
#[cfg(target_os = "android")]
mod android;
mod awake;
#[cfg(not(target_os = "android"))]
mod caption;
mod career;
mod course_page;
mod course_panel;
#[cfg(not(target_os = "android"))]
mod desktop;
mod dialogs;
mod files;
mod history;
mod importing;
#[cfg(not(target_os = "android"))]
mod instance;
mod library;
#[cfg_attr(target_os = "android", path = "android/mini.rs")]
mod mini;
mod pages;
mod pdf;
mod plan;
mod search;
mod seeking;
mod session;
mod settings;
mod signature;
#[cfg_attr(target_os = "android", allow(dead_code))]
mod snapshot;
mod stats;
mod stats_page;
#[cfg(test)]
mod testing;
mod tracks;
#[cfg_attr(target_os = "android", path = "android/updates.rs")]
mod updates;
mod video;

use deskemy_core::{db, paths};
use session::Db;
use slint::ComponentHandle;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// What differs between the desktop and Android: opening files and links,
/// window events, the pointer.
#[cfg(target_os = "android")]
use android as platform;
#[cfg(not(target_os = "android"))]
use desktop as platform;
#[cfg(not(target_os = "android"))]
pub use desktop::run;

slint::include_modules!();

#[cfg_attr(target_os = "android", allow(dead_code))]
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

/// What to do once the app has closed.
enum After {
    Quit,
    /// Start again: a backup import is applied by the next start.
    Restart,
    /// A verified update to install.
    #[cfg_attr(target_os = "android", allow(dead_code))]
    Install(PathBuf),
}

/// The app itself, on a Slint backend already set up: until its window
/// closes, or for a snapshot, until it's written. `opened` gets the window
/// before anything else does.
fn start(
    mode: Mode,
    offscreen: Option<std::rc::Rc<slint::platform::software_renderer::MinimalSoftwareWindow>>,
    opened: impl FnOnce(&AppWindow),
) -> Result<After, slint::PlatformError> {
    let ui = AppWindow::new()?;
    opened(&ui);
    let (db, config) = open_library(&ui);
    let prefs = std::rc::Rc::new(settings::SettingsPage::new(config.clone(), db.clone(), paths::data_dir()));
    // Theme, and what the player reads from config.
    prefs.show(&ui);
    ui.global::<Prefs>().set_version(settings::VERSION.into());
    wire_window(&ui);
    #[cfg(not(target_os = "android"))]
    caption::wire(&ui);
    let device = ui.global::<Device>();
    // DESKEMY_SNAPSHOT_TOUCH: the Android layout, offscreen on a computer.
    let android = cfg!(target_os = "android") || (offscreen.is_some() && std::env::var_os("DESKEMY_SNAPSHOT_TOUCH").is_some());
    device.set_android(android);
    device.set_touch(android);
    files::wire(&ui);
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
        // "pdf-pinch:<file>": the same, then two fingers twice as far apart
        // in the middle of the view.
        if let Some(file) = page.as_deref().and_then(|p| p.strip_prefix("pdf-pinch:")) {
            let viewer = pdf::Viewer::new(db.clone());
            wire_pdf(&ui, &viewer);
            pdf::sample_pinch(&ui, &viewer, file);
        }
        // "files:<folder>": the app's own file browser there (reading it only).
        if let Some(folder) = page.as_deref().and_then(|p| p.strip_prefix("files:")) {
            files::sample(&ui, std::path::Path::new(folder));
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
        return Ok(After::Quit);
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
    platform::wire_window_events(&ui, &importing, Back { db: db.clone(), course: course.clone(), tracks: tracks.clone() });
    let viewer = pdf::Viewer::new(db.clone());
    pdf::register(&viewer);
    wire_pdf(&ui, &viewer);
    let mini = mini::MiniPlayer::new(&ui, config.clone());
    #[cfg(target_os = "android")]
    android::wire(&ui, player.session(), &config);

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

    #[cfg(not(target_os = "android"))]
    desktop::log_launch_window(&ui);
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
    result?;
    Ok(match installer {
        Some(installer) => After::Install(installer),
        None if restart => After::Restart,
        None => After::Quit,
    })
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
    let (p, weak) = (page.clone(), ui.as_weak());
    course.on_pick_cover(move || {
        if let Some(ui) = weak.upgrade() {
            p.pick_cover(&ui, |ui| ui.invoke_refresh_library());
        }
    });
    action!(on_paste_cover, |p, ui| p.paste_cover(&ui));
    action!(on_clear_cover, |p, ui| p.clear_cover(&ui));
    let watch = importing.clone();
    let (p, weak) = (page.clone(), ui.as_weak());
    course.on_relocate(move || {
        let Some(ui) = weak.upgrade() else { return };
        let watch = watch.clone();
        p.relocate(&ui, move |ui| {
            // The course's new folder.
            watch.sync_watcher();
            ui.invoke_refresh_library();
        });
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
    pdf.on_zoom_toggle(move |x, y| {
        if let Some(ui) = weak.upgrade() {
            v.zoom_toggle(&ui, (x, y));
        }
    });
    let (v, weak) = (viewer.clone(), ui.as_weak());
    pdf.on_pinch_start(move |x, y| {
        if let Some(ui) = weak.upgrade() {
            v.pinch_start(&ui, (x, y));
        }
    });
    let (v, weak) = (viewer.clone(), ui.as_weak());
    pdf.on_pinch_move(move |scale, x, y| {
        if let Some(ui) = weak.upgrade() {
            v.pinch_move(&ui, scale, (x, y));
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
    pdf.on_viewport(move |top, page_width, width, height, margin| {
        if let Some(ui) = weak.upgrade() {
            v.viewport(&ui, top, page_width, pdf::Frame { width, height, margin });
        }
    });
}

/// What going back (the mouse's back button, Android's back) needs on the
/// pages: the places to go back to.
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
