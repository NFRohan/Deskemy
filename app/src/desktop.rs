//! The desktop side of the app: starting up (arguments, one copy per data
//! folder, the log file, the renderer), and what needs the windowing system
//! or the shell. Android's counterpart is android/mod.rs.

use crate::{importing, instance, snapshot, updates};
#[cfg(windows)]
use crate::mini;
use crate::{After, AppWindow, Back, Import, Mode, Pdf, Playback};
use deskemy_core::paths;
use slint::ComponentHandle;
use std::path::PathBuf;
use std::sync::Mutex;
use tracing_subscriber::EnvFilter;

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

/// The desktop program.
pub fn run() -> Result<(), slint::PlatformError> {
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

    let after = crate::start(mode, offscreen, |ui| {
        #[cfg(unix)]
        if let Some(instance) = &instance {
            let ui = ui.as_weak();
            instance.listen(move || {
                let _ = ui.upgrade_in_event_loop(|ui| show_window(&ui));
            });
        }
        #[cfg(not(unix))]
        let _ = ui;
    })?;
    match after {
        After::Quit => {}
        // A downloaded, verified update: its installer replaces this build
        // and relaunches it.
        After::Install(installer) => match updates::run_installer(&installer) {
            Ok(()) => tracing::info!(installer = %installer.display(), "installing the update"),
            Err(e) => tracing::error!(error = %e, "run the update installer"),
        },
        After::Restart => {
            // Let go of the data folder first: the new run claims it.
            drop(instance);
            match std::env::current_exe().and_then(|exe| std::process::Command::new(exe).spawn()) {
                Ok(_) => tracing::info!("relaunching to apply the imported backup"),
                Err(e) => tracing::error!(error = %e, "relaunch after import"),
            }
        }
    }
    Ok(())
}

/// Open a file or folder in its default app. The shell can't take a path of 260+
/// characters, nor the `\\?\` form mpv gets, so a long one goes by its short
/// (8.3) name, on drives that have them.
pub fn open_file(path: &str) {
    let target = shell_path(path);
    if let Err(e) = open::that_detached(target.as_ref()) {
        tracing::warn!(error = %e, %path, "open file");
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
pub fn log_launch_window(ui: &AppWindow) {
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
pub fn bring_to_front(hwnd: windows_sys::Win32::Foundation::HWND) -> bool {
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
pub fn log_launch_window(_: &AppWindow) {}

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

/// Open a web page in the browser.
pub fn open_url(url: &str) {
    if let Err(e) = open::that_detached(url) {
        tracing::warn!(error = %e, %url, "open link");
    }
}

/// Fullscreen on or off.
pub fn set_fullscreen(ui: &AppWindow, on: bool) {
    ui.window().set_fullscreen(on);
}

/// Show or hide the pointer over the window.
pub fn set_cursor_visible(ui: &AppWindow, visible: bool) {
    use slint::winit_030::WinitWindowAccessor;
    ui.window().with_winit_window(|w| w.set_cursor_visible(visible));
}

/// A folder can be dropped now: on the library or a page, nothing open over it.
fn accepts_drop(ui: &AppWindow, importing: &importing::Importing) -> bool {
    !ui.get_playing() && !ui.get_page_dialog() && !ui.global::<Pdf>().get_open() && importing.ready(ui)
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
pub fn wire_window_events(ui: &AppWindow, importing: &std::rc::Rc<importing::Importing>, back: Back) {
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
