//! Getting at the user's courses and the app's native libraries on Android:
//! the permission to read them, the device's storage, and mpv's needs.

use super::{call, tell};
use crate::{AppWindow, Device};
use slint::android::AndroidApp;
use slint::ComponentHandle;
use std::ffi::{c_int, c_void};
use std::path::{Path, PathBuf};

/// The folder of fonts mpv draws subtitles with, in the data folder.
const FONTS: &str = "subtitle-fonts";
/// Which of Android's fonts those are: its own Latin one first, then other
/// scripts'. Not the whole folder: mpv reads each one into memory.
const SCRIPTS: [&str; 12] = [
    "Roboto-Regular.ttf",
    "NotoSansCJK-Regular.ttc",
    "NotoNaskhArabic-Regular.ttf",
    "NotoSansHebrew-Regular.ttf",
    "NotoSansThai-Regular.ttf",
    "NotoSansDevanagari-Regular.otf",
    "NotoSansDevanagari-VF.ttf",
    "NotoSansBengali-Regular.otf",
    "NotoSansBengali-VF.ttf",
    "NotoSansTamil-Regular.otf",
    "NotoSansTamil-VF.ttf",
    "NotoSansSymbols-Regular-Subsetted.ttf",
];

/// Before mpv starts: tell FFmpeg of the Java VM, which Android's video
/// decoders are reached through, and gather the subtitle fonts.
pub fn prepare(app: &AndroidApp, dir: &Path) {
    // SAFETY: FFmpeg's documented function, with this process's VM; the
    // library stays loaded, as mpv uses the same one.
    let told = unsafe {
        libloading::Library::new("libavcodec.so").and_then(|lib| {
            let set = *lib.get::<unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int>(b"av_jni_set_java_vm\0")?;
            std::mem::forget(lib);
            Ok(set(app.vm_as_ptr(), std::ptr::null_mut()))
        })
    };
    match told {
        Ok(0) => {}
        Ok(code) => tracing::warn!(code, "FFmpeg won't use Android's decoders"),
        Err(e) => tracing::warn!(error = %e, "libavcodec"),
    }
    let fonts = dir.join(FONTS);
    let _ = std::fs::create_dir_all(&fonts);
    for name in SCRIPTS {
        let (from, to) = (Path::new("/system/fonts").join(name), fonts.join(name));
        if from.is_file() && !to.exists() {
            let _ = std::fs::remove_file(&to);
            if let Err(e) = std::os::unix::fs::symlink(&from, &to) {
                tracing::warn!(error = %e, name, "subtitle font");
            }
        }
    }
}

/// The mpv options this platform needs, over the shared ones.
pub fn mpv_options() -> Vec<(&'static str, String)> {
    let fonts = deskemy_core::paths::data_dir().map(|d| d.join(FONTS).to_string_lossy().into_owned());
    [
        Some(("ao", "audiotrack,opensles".to_string())),
        Some(("sub-font", "Roboto".to_string())),
        fonts.map(|dir| ("sub-fonts-dir", dir)),
        // Its own temporary files, and no writing beside the user's videos.
        Some(("gpu-shader-cache", "no".to_string())),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// Whether the app may read the device's storage.
pub fn granted() -> bool {
    call("storage-granted", "").is_ok_and(|answer| answer == "1")
}

/// Android's storage, each with its name ("Internal shared storage").
pub fn volumes() -> Vec<(PathBuf, String)> {
    let lines = call("volumes", "").unwrap_or_default();
    lines.lines().filter_map(|l| l.split_once('\t')).map(|(dir, name)| (dir.into(), name.to_string())).collect()
}

pub fn wire(ui: &AppWindow) {
    let device = ui.global::<Device>();
    device.set_storage_granted(granted());
    device.on_ask_for_storage(|| tell("storage-ask", ""));
}

/// Back in sight: maybe from Android's settings, with the permission given.
pub fn came_back(ui: &AppWindow) {
    let device = ui.global::<Device>();
    let (before, now) = (device.get_storage_granted(), granted());
    device.set_storage_granted(now);
    if now != before {
        tracing::info!(granted = now, "access to the device's storage");
        ui.invoke_refresh_library();
        crate::files::access_changed(ui);
    }
}
