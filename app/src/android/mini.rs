//! The mini player on Android: its picture-in-picture window. Android opens
//! and moves it; the app draws only the picture meanwhile (`Playback.mini`,
//! set as Android says it's in or out; see mod.rs).

use crate::settings::Config;
use crate::{AppWindow, Playback};
use slint::ComponentHandle;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};

/// The playing video's display aspect (width / height) as f32 bits, 0 when
/// unknown; the event thread keeps it current.
static VIDEO_ASPECT: AtomicU32 = AtomicU32::new(0);

/// Called by the event thread with mpv's `video-params/aspect`. None (between
/// files, or audio) keeps the last one.
pub fn set_video_aspect(aspect: Option<f64>) {
    if let Some(a) = aspect.filter(|a| (0.2..=5.0).contains(a)) {
        VIDEO_ASPECT.store((a as f32).to_bits(), Ordering::Relaxed);
    }
}

/// The video's aspect, or 16:9 before one is known (or for audio).
pub fn video_aspect() -> f32 {
    match f32::from_bits(VIDEO_ASPECT.load(Ordering::Relaxed)) {
        a if a > 0.0 => a,
        _ => 16.0 / 9.0,
    }
}

/// Whether the video should be stretched to fill the window: never here, as
/// Android rounds the window's shape and resizes it with a pinch.
pub fn active() -> bool {
    false
}

pub struct MiniPlayer;

impl MiniPlayer {
    pub fn new(ui: &AppWindow, _: Config) -> Rc<Self> {
        ui.global::<Playback>().on_toggle_mini(|| {
            if let Err(e) = super::platform::call("pip", "") {
                tracing::warn!(error = %e, "picture-in-picture");
            }
        });
        Rc::new(MiniPlayer)
    }

    /// Where it sat is Android's to remember.
    pub fn remember(&self, _: &AppWindow) {}
}
