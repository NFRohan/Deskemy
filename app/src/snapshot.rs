//! `--snapshot <file.png>`: render one frame of the UI offscreen with Slint's
//! software renderer and write it as a PNG — no window is ever created, so it
//! is safe to run anywhere (CI, a headless box, or while the desktop is busy).
//! Anything drawn through OpenGL (the video surface) is not captured.

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter};
use slint::{PhysicalSize, PlatformError, Rgb8Pixel};
use std::path::Path;
use std::rc::Rc;

struct SnapshotPlatform {
    window: Rc<MinimalSoftwareWindow>,
}

impl Platform for SnapshotPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.window.clone())
    }
}

/// Install the offscreen platform. Must run before any component is created.
pub fn install(width: u32, height: u32) -> Result<Rc<MinimalSoftwareWindow>, PlatformError> {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    window.set_size(PhysicalSize::new(width, height));
    slint::platform::set_platform(Box::new(SnapshotPlatform {
        window: window.clone(),
    }))
    .map_err(|e| PlatformError::Other(e.to_string()))?;
    Ok(window)
}

/// Put the player overlay on screen with plausible state, for layout checks.
pub fn sample_playback(ui: &crate::AppWindow, menu: &str, db: &crate::session::Db) {
    use slint::ComponentHandle;
    ui.set_playing(true);
    let playback = ui.global::<crate::Playback>();
    playback.set_title("IAM Introduction: Users, Groups, Policies".into());
    playback.set_subtitle("IAM & AWS CLI".into());
    playback.set_course_title("Ultimate AWS Certified Solutions Architect Associate 2025".into());
    playback.set_course_id("sample".into());
    playback.set_clock("20:14".into());
    // "exercise": the card autoplay stops at, with sample resources; "soon":
    // the same, offered ahead of the end, in a corner.
    if matches!(menu, "exercise" | "soon" | "mini-soon") {
        let item = |name: &str, done: bool| crate::ResourceItem {
            id: name.into(),
            name: name.into(),
            kind: "pdf".into(),
            path: "".into(),
            done,
        };
        playback.set_prompt_items(crate::course_panel::model(vec![
            item("1. NAT01 – Espressioni con i numeri naturali (1).pdf", true),
            item("1. NAT01 – Soluzioni.pdf", false),
        ]));
    }
    // "mini" / "mini-exercise": the mini player (with DESKEMY_SNAPSHOT_WIDTH
    // and _HEIGHT for its size, _POINTER over it for the controls), over a
    // mid-grey frame.
    if menu.starts_with("mini") {
        playback.set_mini(true);
        playback.set_has_next(true);
        let mut frame = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(480, 270);
        frame.make_mut_slice().fill(slint::Rgba8Pixel { r: 96, g: 104, b: 120, a: 255 });
        ui.set_video_frame(slint::Image::from_rgba8(frame));
    }
    // "light": a bright frame behind the controls, to check they read over it.
    if menu == "light" {
        let mut frame = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(1280, 720);
        frame.make_mut_slice().fill(slint::Rgba8Pixel { r: 236, g: 238, b: 242, a: 255 });
        ui.set_video_frame(slint::Image::from_rgba8(frame));
    }
    // "fullscreen": the player as it looks fullscreen (header over the picture).
    // (Always so on Android.)
    playback.set_fullscreen(menu == "fullscreen" || ui.global::<crate::Device>().get_android());
    // Playback info as it looks for a typical course lecture.
    let line = |label, value: &str| (label, value.to_string());
    let groups: crate::stats::Groups = vec![
        ("Video", vec![line("Codec", "H.264"), line("Resolution", "1920x1080"), line("FPS", "30.00"),
            line("Bitrate", "1.9 Mbps"), line("Decoder", "d3d11va-copy")]),
        ("Audio", vec![line("Codec", "AAC"), line("Sample rate", "48.0 kHz"), line("Channels", "2"),
            line("Bitrate", "128 kbps")]),
        ("Color", vec![line("Pixel format", "nv12"), line("HW format", "d3d11"), line("Matrix", "bt.709"),
            line("Primaries", "bt.709"), line("Transfer", "bt.1886")]),
        ("Performance", vec![line("Render FPS", "30.00"), line("A/V sync", "0ms"), line("Dropped", "0")]),
        ("Buffer", vec![line("Cached", "142.3s"), line("Speed", "3.1 MB/s")]),
        ("App", vec![line("Player", "mpv v0.40.0"), line("Renderer", "Slint · OpenGL")]),
    ];
    playback.set_stats(crate::course_panel::model(crate::stats::rows(groups)));
    playback.set_stats_open(menu == "stats");
    playback.set_clock("00:32".into());
    playback.set_ends_at("Ends at 00:35".into());
    playback.set_position(54.0);
    playback.set_duration(202.0);
    playback.set_paused(true);
    playback.set_volume(80.0);
    playback.set_has_next(true);
    playback.set_up_next("IAM Users & Groups Hands On".into());

    // A file with chapters and two subtitle tracks, a sleep countdown running.
    let t = crate::tracks::Tracks {
        subtitles: vec![
            crate::tracks::Track { id: 1, lang: Some("en".into()), filename: Some("1. IAM Introduction.en.srt".into()), ..Default::default() },
            crate::tracks::Track { id: 2, lang: Some("es".into()), filename: Some("1. IAM Introduction.es.srt".into()), ..Default::default() },
        ],
        chapters: ["Welcome", "Users and groups", "Policies", "Recap"]
            .iter()
            .enumerate()
            .map(|(i, title)| crate::tracks::Chapter { title: Some(title.to_string()), time: i as f64 * 48.0 })
            .collect(),
        sid: Some(1),
        chapter: 1,
        speed: 1.25,
        ..Default::default()
    };
    let model = |items: Vec<crate::MenuItem>| slint::ModelRc::new(slint::VecModel::from(items));
    playback.set_speed_label(crate::tracks::speed_label(t.speed).into());
    playback.set_subtitles_on(true);
    playback.set_speeds(model(crate::tracks::speed_menu(&t)));
    playback.set_subtitles(model(crate::tracks::subtitle_menu(&t)));
    playback.set_chapters(model(crate::tracks::chapter_menu(&t)));
    playback.set_sleep_mode("minutes".into());
    playback.set_sleep_badge("27m".into());
    playback.set_sleep_minutes(30);
    playback.set_in_library(true);
    playback.set_bookmark_time("0:54".into());
    let marks = [("0:18", "Root account warning", 18.0), ("1:41", "Policy JSON structure", 101.0)]
        .map(|(time, label, position)| crate::BookmarkRow {
            id: label.into(),
            time: time.into(),
            label: label.into(),
            position,
        });
    playback.set_bookmarks(slint::ModelRc::new(slint::VecModel::from(marks.to_vec())));
    match menu {
        // The course panel, filled from the most recently watched course.
        "content" | "resources" => {
            playback.set_panel_tab(menu.into());
            playback.set_panel_open(true);
            sample_panel(&playback, db);
        }
        "stats" | "mini" => {}
        "mini-exercise" => playback.set_open_menu("exercise".into()),
        "soon" | "mini-soon" => playback.set_resources_soon(true),
        // An A–B loop: its start only, or start and end.
        "loop-start" => playback.set_loop_a(40.0),
        "loop" => {
            playback.set_loop_a(40.0);
            playback.set_loop_b(75.0);
        }
        // The speed menu for a course with its own saved speed.
        "speed-saved" => {
            playback.set_speed_default("1×".into());
            playback.set_open_menu("speed".into());
        }
        _ => playback.set_open_menu(menu.into()),
    }
}

/// The most recently opened course's page (read-only: no visit recorded).
pub fn sample_course(ui: &crate::AppWindow, db: &crate::session::Db, page: &crate::course_page::CoursePage) {
    let id = {
        let conn = db.lock().unwrap_or_else(|e| e.into_inner());
        // DESKEMY_SNAPSHOT_COURSE picks one by (part of) its title; otherwise
        // the most recently opened.
        let wanted = std::env::var("DESKEMY_SNAPSHOT_COURSE").ok();
        deskemy_core::db::queries::list_course_summaries(&conn)
            .ok()
            .and_then(|cs| {
                cs.into_iter().find(|c| match &wanted {
                    Some(w) => c.title.contains(w.as_str()),
                    None => c.last_opened_at.is_some(),
                })
            })
            .map(|c| c.id)
    };
    if let Some(id) = id {
        page.show(ui, &id);
    }
}

/// The sample course opened at its first section whose title contains
/// `title`, as a search hit opens it.
pub fn reveal_section(ui: &crate::AppWindow, db: &crate::session::Db, page: &crate::course_page::CoursePage, title: &str) {
    let Some(id) = page.id() else { return };
    let conn = db.lock().unwrap_or_else(|e| e.into_inner());
    let section = deskemy_core::db::queries::get_course_detail(&conn, &id)
        .ok()
        .flatten()
        .and_then(|c| c.sections.into_iter().find(|s| s.title.contains(title)));
    drop(conn);
    if let Some(s) = section {
        page.open_section(ui, &id, &s.id);
    }
}

/// The tracks list ("tracks"), or the first track's page ("track"), with
/// "track-<dialog>" opening that dialog ("tracks-create" for the list's).
pub fn sample_tracks(ui: &crate::AppWindow, page: &crate::career::TracksPage, which: &str) {
    use crate::{Nav, Tracks};
    use slint::ComponentHandle;
    let nav = ui.global::<Nav>();
    // "tracks-new": create a track, as the dialog's Create button does (and
    // land on its page) — it once deadlocked on the database lock.
    if which == "tracks-new" {
        page.create(ui, "Snapshot track", "Created by --snapshot");
        return;
    }
    if let Some(dialog) = which.strip_prefix("tracks") {
        nav.set_page("tracks".into());
        nav.set_crumbs(crate::course_panel::model(vec!["Career Tracks".into()]));
        page.show_list(ui);
        ui.global::<Tracks>().set_dialog(dialog.trim_start_matches('-').into());
        return;
    }
    page.show_list(ui);
    let tracks = ui.global::<Tracks>();
    let Some(first) = slint::Model::row_data(&tracks.get_tracks(), 0) else { return };
    page.open(ui, &first.id);
    let dialog = which.strip_prefix("track-").unwrap_or_default();
    // "track-header:<image file>": with that header image (UI only).
    if let Some(file) = dialog.strip_prefix("header:") {
        if let Ok(image) = slint::Image::load_from_path(std::path::Path::new(file)) {
            tracks.set_header(image);
            tracks.set_has_header(true);
        }
        return;
    }
    if dialog == "add" {
        page.filter(ui, "");
    }
    if dialog == "edit" {
        tracks.set_draft_name(tracks.get_name());
        tracks.set_draft_description(tracks.get_description());
    }
    // "track-plan": the plan dialog, from the track's date or "1 month".
    if dialog == "plan" {
        let plans = ui.global::<crate::Plans>();
        let mut date = plans.get_target_date();
        if date.is_empty() {
            date = slint::Model::row_data(&plans.get_choices(), 1).map(|c| c.date).unwrap_or_default();
        }
        plans.set_draft_date(date.clone());
        page.preview_plan(ui, &date);
    }
    tracks.set_dialog(dialog.into());
}

/// The import preview, filled with plausible figures.
pub fn sample_import_preview(ui: &crate::AppWindow) {
    use slint::ComponentHandle;
    let preview = deskemy_core::domain::ImportPreview {
        title: "Udemy - Rust Programming The Complete Developer's Guide (2025)".into(),
        is_reimport: true,
        sections: 18,
        lectures: 212,
        resources: 37,
        subtitles: 205,
        unplayable: 2,
        total_duration: Some(31.5 * 3600.0),
    };
    crate::importing::show_preview(&ui.global::<crate::Import>(), &preview);
}

/// The batch (a dropped folder of courses), before or while it imports.
pub fn sample_batch(ui: &crate::AppWindow, running: bool) {
    use slint::ComponentHandle;
    let row = |name: &str, in_library: bool, state: i32, status: &str| crate::BatchCourse {
        name: name.into(),
        in_library,
        selected: !in_library,
        state: if running { state } else { 0 },
        status: if running { status.into() } else { "".into() },
    };
    let rows = vec![
        row("01 Rust Programming The Complete Developer's Guide", false, 2, "Imported · 212 lectures"),
        row("02 Docker and Kubernetes", true, 0, ""),
        row("03 The Complete SQL Bootcamp", false, 3, "No playable video files found in D:\\Courses\\03 The Complete SQL Bootcamp."),
        row("04 Linux Command Line Basics", false, 1, "Probing 7/42"),
        row("05 Go - The Complete Guide", false, 0, ""),
    ];
    let import = ui.global::<crate::Import>();
    crate::importing::show_batch(&import, "Courses".into(), true, rows);
    if running {
        import.set_batch_running(true);
        import.set_progress(crate::importing::batch_label(4, 4).into());
    }
}

fn sample_panel(playback: &crate::Playback, db: &crate::session::Db) {
    use crate::course_panel;
    use deskemy_core::db::queries;
    let conn = db.lock().unwrap_or_else(|e| e.into_inner());
    let Some((course, lecture)) = queries::list_course_summaries(&conn)
        .ok()
        .and_then(|cs| cs.into_iter().find_map(|c| Some((c.id, c.last_lecture_id?))))
        .and_then(|(id, lecture)| Some((queries::get_course_detail(&conn, &id).ok()??, lecture)))
    else {
        return;
    };
    let attachments = queries::list_course_attachments(&conn, &course.id).unwrap_or_default();
    let expanded = course_panel::current_section(&course, Some(&lecture))
        .map(|s| std::iter::once(s.id.clone()).collect())
        .unwrap_or_default();
    playback.set_panel_sections(course_panel::model(course_panel::sections(
        &course,
        &attachments,
        true,
        Some(&lecture),
        &expanded,
    )));
    let resources = course_panel::resources(&course, &attachments, Some(&lecture));
    playback.set_resources_section(resources.section.into());
    playback.set_resources_count(resources.count as i32);
    playback.set_panel_resources(course_panel::model(resources.groups));
}

/// Draw the current frame of `window` and save it to `path`.
pub fn save(window: &MinimalSoftwareWindow, path: &Path) -> Result<(), String> {
    // DESKEMY_SNAPSHOT_POINTER="x,y": rest the pointer there first, to see
    // hover states (tooltips, highlights).
    if let Some((x, y)) = std::env::var("DESKEMY_SNAPSHOT_POINTER")
        .ok()
        .and_then(|p| p.split_once(',').and_then(|(x, y)| Some((x.trim().parse().ok()?, y.trim().parse().ok()?))))
    {
        slint::platform::update_timers_and_animations();
        window.dispatch_event(slint::platform::WindowEvent::PointerMoved { position: slint::LogicalPosition::new(x, y) });
        // Hover can open elements (a tooltip) that lay out on the next pass.
        slint::platform::update_timers_and_animations();
    }
    slint::platform::update_timers_and_animations();
    let size = window.size();
    let (w, h) = (size.width as usize, size.height as usize);
    let mut pixels = vec![Rgb8Pixel::new(0, 0, 0); w * h];
    // A first pass lays the page out, creating its elements; their timers
    // (a section scrolling into view) then run before the frame that's kept.
    window.request_redraw();
    window.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, w);
    });
    std::thread::sleep(std::time::Duration::from_millis(5));
    slint::platform::update_timers_and_animations();
    window.request_redraw();
    window.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, w);
    });

    let file = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let bytes: Vec<u8> = pixels.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
    encoder
        .write_header()
        .and_then(|mut writer| writer.write_image_data(&bytes))
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AppWindow, Playback};
    use slint::platform::{PointerEventButton, WindowEvent};
    use slint::ComponentHandle;
    use std::cell::Cell;
    use std::time::Duration;

    /// Clicks on the video, in a real (offscreen) window: with the setting on,
    /// one pauses; a double-click, quick or slow, only goes fullscreen.
    #[test]
    fn a_click_pauses_and_a_double_click_does_not() {
        let window = install(1280, 720).unwrap();
        let ui = AppWindow::new().unwrap();
        ui.show().unwrap();
        ui.set_playing(true);
        let playback = ui.global::<Playback>();
        let count = |on: fn(&Playback, Rc<Cell<i32>>)| {
            let n = Rc::new(Cell::new(0));
            on(&playback, n.clone());
            n
        };
        let pauses = count(|p, n| p.on_toggle_pause(move || n.set(n.get() + 1)));
        let fullscreens = count(|p, n| p.on_toggle_fullscreen(move || n.set(n.get() + 1)));
        let wait = |ms: u64| {
            let end = std::time::Instant::now() + Duration::from_millis(ms);
            while std::time::Instant::now() < end {
                std::thread::sleep(Duration::from_millis(5));
                slint::platform::update_timers_and_animations();
            }
        };
        let click = || {
            let position = slint::LogicalPosition::new(640.0, 300.0);
            let button = PointerEventButton::Left;
            window.dispatch_event(WindowEvent::PointerMoved { position });
            window.dispatch_event(WindowEvent::PointerPressed { position, button });
            window.dispatch_event(WindowEvent::PointerReleased { position, button });
        };
        // (how often it paused or resumed, how often it went fullscreen), once settled.
        let seen = || {
            wait(600);
            (pauses.take(), fullscreens.take())
        };
        wait(50);

        click();
        assert_eq!(seen(), (0, 0), "off: a click does nothing");
        click();
        click();
        assert_eq!(seen(), (0, 1), "off: a double-click is fullscreen");

        playback.set_click_to_pause(true);
        click();
        assert_eq!(seen(), (1, 0), "a click pauses");
        click();
        wait(60);
        click();
        assert_eq!(seen(), (0, 1), "a quick double-click doesn't");
        click();
        wait(350);
        assert_eq!(pauses.get(), 1);
        click();
        assert_eq!(seen(), (2, 1), "a slow one takes its pause back");

        playback.set_open_menu("speed".into());
        wait(20);
        click();
        assert_eq!(playback.get_open_menu(), "", "a click closes an open menu");
        assert_eq!(seen(), (0, 0), "and does nothing else");
    }
}
