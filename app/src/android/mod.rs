//! Android's side of the app: starting up, what Android does to it (leaving,
//! coming back, the back gesture), and what only Java can reach, through
//! DeskemyActivity (android/java). The desktop's counterpart is desktop.rs.

mod library;

pub use library::{mpv_options, volumes};

use crate::settings::{self, Config};
use crate::{importing, session, AppWindow, Back, Course, Device, Files, Import, Mode, Nav, Pdf, Playback, Prefs, Theme, Tracks};
use jni::objects::{JClass, JObject, JString, JValue};
use jni::refs::Global;
use jni::{jni_sig, jni_str, EnvUnowned, JavaVM};
use slint::android::android_activity::{MainEvent, PollEvent};
use slint::android::AndroidApp;
use slint::ComponentHandle;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// The activity, for calling Java, and the window, for hearing from it.
static ACTIVITY: OnceLock<Global<JObject<'static>>> = OnceLock::new();
static UI: OnceLock<slint::Weak<AppWindow>> = OnceLock::new();

#[no_mangle]
fn android_main(app: AndroidApp) {
    log_to_logcat();
    if let Err(e) = keep_activity(&app) {
        tracing::error!(error = %e, "no way to reach Java");
    }
    // Before anything looks for the data folder (or makes a temporary file:
    // Android has no folder for those but the app's own).
    let dir = app.internal_data_path().expect("Android gives every app a data folder");
    let cache = dir.parent().unwrap_or(&dir).join("cache");
    let _ = std::fs::create_dir_all(&cache);
    std::env::set_var("DESKEMY_DATA_DIR", &dir);
    std::env::set_var("TMPDIR", &cache);
    std::env::set_var("HOME", &dir);
    library::prepare(&app, &dir);

    let started = slint::android::init_with_event_listener(app, |event| {
        if let PollEvent::Main(event) = event {
            on_lifecycle(event);
        }
    })
    .map_err(|e| e.to_string())
    .and_then(|()| {
        slint::BackendSelector::new().renderer_name("skia-opengl".into()).require_opengl().select().or_else(|e| {
            // The backend is chosen already; Skia's OpenGL is its default.
            tracing::debug!(error = %e, "renderer");
            Ok::<(), slint::PlatformError>(())
        }).map_err(|e| e.to_string())
    })
    .and_then(|()| {
        crate::start(Mode::Window, None, |ui| {
            let _ = UI.set(ui.as_weak());
        })
        .map_err(|e| e.to_string())
    });
    match started {
        Ok(crate::After::Restart) => {
            tracing::info!("relaunching to apply the imported backup");
            call("restart", "").ok();
        }
        Ok(_) => tracing::info!("closed"),
        Err(e) => tracing::error!(error = %e, "Deskemy stopped"),
    }
    // Slint can start once in a process, and Android keeps the process for
    // the next launch: end it, so that one starts afresh.
    std::process::exit(0);
}

/// The log and panics go to logcat, as "Deskemy".
fn log_to_logcat() {
    use std::ffi::{c_char, c_int, CString};
    #[link(name = "log")]
    extern "C" {
        fn __android_log_write(priority: c_int, tag: *const c_char, text: *const c_char) -> c_int;
    }
    struct Logcat(Vec<u8>);
    impl std::io::Write for Logcat {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl Drop for Logcat {
        fn drop(&mut self) {
            self.0.retain(|&b| b != 0);
            if let Ok(text) = CString::new(std::mem::take(&mut self.0)) {
                // SAFETY: NUL-terminated strings, copied by the call. 4: INFO.
                unsafe { __android_log_write(4, c"Deskemy".as_ptr(), text.as_ptr()) };
            }
        }
    }
    let filter = tracing_subscriber::EnvFilter::new("deskemy_app=debug,deskemy_core=debug,info");
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .without_time()
        .with_writer(|| Logcat(Vec::new()))
        .try_init();
    std::panic::set_hook(Box::new(|info| tracing::error!(%info, "panic")));
}

fn keep_activity(app: &AndroidApp) -> Result<(), jni::errors::Error> {
    // SAFETY: the process's own Java VM, as android-activity gives it.
    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr() as *mut _) };
    vm.attach_current_thread(|env| {
        // SAFETY: android-activity holds this reference to the activity for
        // as long as the app runs; ours is made from it, not in its place.
        let raw = app.activity_as_ptr() as *mut _;
        let activity = unsafe { env.as_cast_raw::<Global<JObject>>(&raw)? };
        let _ = ACTIVITY.set(env.new_global_ref(activity.as_ref())?);
        Ok(())
    })
}

/// Call DeskemyActivity: `op` is what to do (see its `run`). From any thread.
pub fn call(op: &str, arg: &str) -> Result<String, String> {
    let activity = ACTIVITY.get().ok_or("Android's side of the app isn't there")?;
    let answer = JavaVM::singleton()
        .and_then(|vm| {
            vm.attach_current_thread(|env| {
                let (op, arg) = (JString::new(env, op)?, JString::new(env, arg)?);
                let answer = env
                    .call_method(
                        activity,
                        jni_str!("call"),
                        jni_sig!("(Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;"),
                        &[JValue::Object(&op), JValue::Object(&arg)],
                    )?
                    .l()?;
                let answer = env.cast_local::<JString>(answer)?;
                Ok::<String, jni::errors::Error>(answer.to_string())
            })
        })
        .map_err(|e| e.to_string())?;
    match answer.strip_prefix("error:") {
        Some(why) => Err(why.to_string()),
        None => Ok(answer),
    }
}

/// `call`, where a failure is only worth a line in the log.
fn tell(op: &str, arg: &str) {
    if let Err(e) = call(op, arg) {
        tracing::warn!(error = %e, op, "Android");
    }
}

/// DeskemyActivity's `onEvent`: on Android's UI thread, so only passed on.
#[no_mangle]
extern "system" fn Java_com_spooksy_deskemy_DeskemyActivity_onEvent<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    name: JString<'local>,
    value: JString<'local>,
) {
    env.with_env(|_| {
        let (name, value) = (name.to_string(), value.to_string());
        if let Some(ui) = UI.get() {
            let _ = ui.upgrade_in_event_loop(move |ui| on_event(&ui, &name, &value));
        }
        Ok::<(), jni::errors::Error>(())
    })
    .resolve::<jni::errors::LogErrorAndDefault>()
}

fn on_event(ui: &AppWindow, name: &str, value: &str) {
    let playback = ui.global::<Playback>();
    match (name, value.split_once(' ').unwrap_or((value, ""))) {
        // From the notification, the lock screen, a headset or the floating
        // window. Asked to play what's playing, there's nothing to do.
        ("media", ("play", _)) if playback.get_paused() => playback.invoke_toggle_pause(),
        ("media", ("pause", _)) => playback.invoke_pause(),
        ("media", ("next", _)) => playback.invoke_next(),
        ("media", ("previous", _)) => playback.invoke_previous(),
        ("media", ("forward", _)) => playback.invoke_seek_by(10.0),
        ("media", ("rewind", _)) => playback.invoke_seek_by(-10.0),
        ("media", ("seek", ms)) => {
            if let Ok(ms) = ms.parse::<f32>() {
                playback.invoke_seek(ms / 1000.0);
            }
        }
        // In the floating window there's room for the picture only.
        ("pip", (on, _)) => {
            let on = on == "1";
            if on && playback.get_open_menu() != "exercise" {
                playback.set_open_menu("".into());
            }
            playback.set_mini(on);
            // (Coming back, the controls say where they go.)
            if on {
                playback.invoke_raise_subtitles(0);
            }
        }
        // Closed with its x, not opened up again: that's done with it.
        ("pip-closed", _) => playback.invoke_pause(),
        ("fetch", (received, total)) => crate::updates::on_progress(ui, received, total),
        _ => {}
    }
}

/// What the app needs when Android takes it out of sight, or brings it back.
struct Running {
    ui: slint::Weak<AppWindow>,
    session: Arc<session::Session>,
    config: Config,
}

thread_local! {
    static RUNNING: RefCell<Option<Running>> = const { RefCell::new(None) };
    /// Left without background play: nothing of the lecture stays in the
    /// notifications.
    static AWAY: Cell<bool> = const { Cell::new(false) };
    /// The player as chosen with its rotate button: upright, though the video
    /// is wide.
    static UPRIGHT: Cell<bool> = const { Cell::new(false) };
    /// What Android was last told of the screen (see `fit_screen`).
    static SCREEN: Cell<&'static str> = const { Cell::new("0") };
}

fn on_lifecycle(event: &MainEvent<'_>) {
    let running = RUNNING.with_borrow(|r| r.as_ref().map(|r| (r.ui.clone(), r.session.clone(), r.config.clone())));
    let Some((ui, session, config)) = running else { return };
    match event {
        // Android may end the app any time from here on, without a word.
        MainEvent::Pause => session.save_now(),
        // Out of sight altogether: the screen off, or another app where the
        // floating window couldn't open.
        MainEvent::Stop => {
            session.save_now();
            if !settings::lock(&config).background_play {
                AWAY.set(true);
                if let Some(ui) = ui.upgrade() {
                    ui.global::<Playback>().invoke_pause();
                }
            }
        }
        MainEvent::Start => AWAY.set(false),
        MainEvent::Resume { .. } => {
            if let Some(ui) = ui.upgrade() {
                library::came_back(&ui);
            }
        }
        _ => {}
    }
}

/// Everything Android-only that needs the running app.
pub fn wire(ui: &AppWindow, session: &Arc<session::Session>, config: &Config) {
    RUNNING.set(Some(Running { ui: ui.as_weak(), session: session.clone(), config: config.clone() }));
    library::wire(ui);
    let weak = ui.as_weak();
    ui.global::<Device>().on_show_licenses(move || {
        let Some(ui) = weak.upgrade() else { return };
        match call("licenses", "") {
            Ok(dir) => crate::files::look(&ui, std::path::Path::new(&dir)),
            Err(e) => tracing::warn!(error = %e, "licenses"),
        }
    });
    // The player always has the whole screen here: there's no window for it to
    // be in, and a bar at the top would only take room.
    let playback = ui.global::<Playback>();
    playback.set_fullscreen(true);
    let weak = ui.as_weak();
    playback.on_toggle_fullscreen(move || {
        if let Some(ui) = weak.upgrade() {
            UPRIGHT.set(!UPRIGHT.get());
            fit_screen(&ui);
        }
    });
    let weak = ui.as_weak();
    ui.global::<Device>().on_player_shown(move || {
        if let Some(ui) = weak.upgrade() {
            fit_screen(&ui);
        }
    });
    watch_player(ui, config);
}

/// The screen as what's on it wants it: the player without Android's bars, and
/// sideways for a wide video unless it was turned upright.
fn fit_screen(ui: &AppWindow) {
    // The floating window has a shape of its own.
    if ui.global::<Playback>().get_mini() {
        return;
    }
    let want = if !ui.get_playing() || ui.global::<Pdf>().get_open() {
        "0"
    } else if crate::mini::video_aspect() <= 1.0 {
        "1"
    } else if UPRIGHT.get() {
        "1 portrait"
    } else {
        "1 landscape"
    };
    if SCREEN.replace(want) != want {
        ui.window().set_fullscreen(want != "0");
        tell("fullscreen", want);
    }
}

/// Keep Android told what's playing: for the notification and the lock
/// screen, and for the floating window it opens by itself on leaving.
fn watch_player(ui: &AppWindow, config: &Config) {
    let timer = Box::leak(Box::new(slint::Timer::default()));
    let (weak, config) = (ui.as_weak(), config.clone());
    let pip = RefCell::new(String::new());
    let shown = RefCell::new(String::new());
    let light = Cell::new(None);
    // The position last told, and when.
    let told = Cell::new((0.0_f32, Instant::now()));
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(250), move || {
        let Some(ui) = weak.upgrade() else { return };
        // The bars' icons: dark on the light theme, but light at the bottom of
        // the player, over the picture.
        let top = !ui.global::<Theme>().get_dark();
        let bars = (top, top && !ui.get_playing());
        if light.replace(Some(bars)) != Some(bars) {
            tell("light-bars", &format!("{}{}", bars.0 as i32, bars.1 as i32));
        }

        // (The video's shape is known a moment after it opens.)
        fit_screen(&ui);

        let playback = ui.global::<Playback>();
        let playing = ui.get_playing();
        let auto = playing
            && !playback.get_paused()
            && !ui.global::<Pdf>().get_open()
            && settings::lock(&config).background_play;
        let scale = ui.window().scale_factor();
        let aspect = crate::mini::video_aspect();
        // The picture itself, without the bars beside or above it.
        let (w, h) = (ui.get_video_width() * scale, ui.get_video_height() * scale);
        let (pw, ph) = if w / h.max(1.0) > aspect { (h * aspect, h) } else { (w, w / aspect) };
        let (x, y) = (ui.get_video_x() * scale + (w - pw) / 2.0, ui.get_video_y() * scale + (h - ph) / 2.0);
        if !playback.get_mini() {
            let params = format!(
                "{} {:.0} 1000 {x:.0} {y:.0} {:.0} {:.0}",
                auto as i32,
                aspect * 1000.0,
                x + pw,
                y + ph
            );
            if pip.replace(params.clone()) != params {
                tell("pip-params", &params);
            }
        }

        let state = if playing && playback.get_duration() > 0.0 && !AWAY.get() {
            let one_line = |s: slint::SharedString| s.replace('\n', " ");
            format!(
                "\n{:.0}\n{}\n{}\n{}\n{}\n{}",
                playback.get_duration() * 1000.0,
                playback.get_rate(),
                playback.get_has_next() as i32,
                playback.get_has_previous() as i32,
                one_line(playback.get_title()),
                one_line(playback.get_course_title()),
            )
        } else {
            String::new()
        };
        let paused = playback.get_paused();
        let key = format!("{paused}{state}");
        // Android counts the position on by itself: only a seek is news.
        let position = playback.get_position();
        let (then, at) = told.get();
        let expected = if paused { then } else { then + at.elapsed().as_secs_f32() * playback.get_rate() };
        let moved = playing && (position - expected).abs() > 1.5;
        if shown.replace(key.clone()) != key || moved {
            told.set((position, Instant::now()));
            let arg = if state.is_empty() {
                String::new()
            } else {
                format!("{}\n{:.0}{state}", !paused as i32, position * 1000.0)
            };
            tell("playing", &arg);
        }
    });
}

/// Going back: Android's gesture or button, or a mouse's back button. The
/// topmost thing closes; at the library, the app steps aside.
pub fn wire_window_events(ui: &AppWindow, _: &Rc<importing::Importing>, back: Back) {
    let weak = ui.as_weak();
    i_slint_backend_android_activity::set_back_handler(move || {
        if let Some(ui) = weak.upgrade() {
            go_back(&ui, &back);
        }
    });
}

fn go_back(ui: &AppWindow, back: &Back) {
    let (files, import, prefs) = (ui.global::<Files>(), ui.global::<Import>(), ui.global::<Prefs>());
    if files.get_open() {
        files.invoke_back();
    } else if ui.global::<Pdf>().get_open() {
        ui.global::<Pdf>().invoke_close();
    } else if ui.get_playing() {
        let playback = ui.global::<Playback>();
        match playback.get_open_menu().as_str() {
            "bookmark" => playback.invoke_close_bookmark(),
            "" if playback.get_panel_open() => playback.set_panel_open(false),
            "" => playback.invoke_back(),
            _ => playback.set_open_menu("".into()),
        }
    } else if import.get_batch_open() {
        import.invoke_batch_close();
    } else if import.get_open() {
        import.invoke_cancel();
    } else if prefs.get_import_confirm() {
        prefs.set_import_confirm(false);
    } else if ui.global::<Course>().get_dialog() != ""
        || ui.global::<Tracks>().get_dialog() != ""
        || ui.global::<Nav>().get_page() != "library"
    {
        back.go(ui);
    } else {
        tell("home", "");
    }
}

/// Open a file in another app; a folder in the app's own browser.
pub fn open_file(path: &str) {
    let dir = std::path::Path::new(path);
    if dir.is_dir() {
        if let Some(ui) = UI.get().and_then(|ui| ui.upgrade()) {
            crate::files::look(&ui, dir);
        }
        return;
    }
    if let Err(e) = call("open-file", path) {
        tracing::warn!(error = %e, %path, "open file");
        tell("toast", "No app here can open that file.");
    }
}

/// Open a web page in the browser.
pub fn open_url(url: &str) {
    if let Err(e) = call("open-url", url) {
        tracing::warn!(error = %e, %url, "open link");
        tell("toast", "No app here can open that link.");
    }
}

/// The clipboard's image, as the bytes of an image file.
pub fn clipboard_image() -> Option<Vec<u8>> {
    let file = std::env::temp_dir().join("clipboard-image");
    let found = call("clipboard-image", &file.to_string_lossy()).is_ok_and(|answer| answer == "1");
    let bytes = found.then(|| std::fs::read(&file).ok()).flatten();
    let _ = std::fs::remove_file(&file);
    bytes
}

/// Keep the screen on (while a lecture plays).
pub fn keep_awake(on: bool) {
    tell("awake", if on { "1" } else { "0" });
}

/// (Decided by `fit_screen`.)
pub fn set_fullscreen(_: &AppWindow, _: bool) {}

/// A mouse's pointer stays: it's rare here, and Android's own.
pub fn set_cursor_visible(_: &AppWindow, _: bool) {}
