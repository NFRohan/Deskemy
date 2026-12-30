//! Typed application config, persisted as `config.json` in the app-data dir.
//! Replaces a loose key-value settings table.

use crate::error::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// "dark" | "light"
    pub theme: String,
    /// Default playback speed applied when opening a lecture.
    pub default_speed: f64,
    /// Auto-advance to the next lecture when one ends.
    pub autoplay_next: bool,
    /// Daily watch-time goal in minutes (stats page).
    pub daily_goal_minutes: i64,
    /// Auto re-import a course when its folder changes on disk. Off by default:
    /// re-importing probes new files while holding the DB lock, which can briefly
    /// block the UI, and it must not run against a course being watched.
    pub auto_rescan: bool,
    /// Clean up lecture/section titles on import (strip leading numbers and file
    /// extensions). On by default; off keeps the raw file/folder names.
    pub clean_titles: bool,
    /// Auto-hide the player controls (and cursor) in fullscreen after a few
    /// seconds of no mouse movement, VLC-style. Off by default (controls stay).
    pub autohide_controls: bool,
    /// A click on the video pauses or resumes it. Off by default (a click does
    /// nothing; a double-click is fullscreen either way).
    pub click_to_pause: bool,
    /// Show each lecture's resources (exercise PDFs, notes) right under it in
    /// the curriculum, rather than only in a separate list. On by default.
    pub resources_inline: bool,
    /// Autoplay stops when a lecture that has resources ends, offering to
    /// open them before moving on. Off by default: many courses attach slides
    /// to every lecture.
    pub pause_at_resources: bool,
    /// With `pause_at_resources`: how many seconds before a lecture's end its
    /// resources are offered, while it plays on (never before halfway). 0:
    /// only at the end.
    pub resources_lead_secs: u32,
    /// Leaving the mini player opens the full window on the monitor the mini
    /// player is on. Off: back where the window was before it went mini.
    pub mini_return_here: bool,
    /// The library leaves finished courses out (but under "Finished").
    pub hide_finished: bool,
    /// Android: a playing lecture goes on when the app leaves the screen: in a
    /// floating window over other apps, its sound alone with the screen off.
    pub background_play: bool,
    /// Last library root the user registered (convenience).
    pub last_root: Option<String>,
    /// Where the mini player last sat: [x, y, width, height] in physical
    /// pixels. None until it's first used (it opens bottom-right).
    pub mini_player: Option<[i32; 4]>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            theme: "dark".to_string(),
            default_speed: 1.0,
            autoplay_next: true,
            daily_goal_minutes: 30,
            auto_rescan: false,
            clean_titles: true,
            autohide_controls: false,
            click_to_pause: false,
            resources_inline: true,
            pause_at_resources: false,
            resources_lead_secs: 0,
            mini_return_here: true,
            hide_finished: false,
            background_play: true,
            last_root: None,
            mini_player: None,
        }
    }
}

impl AppConfig {
    /// Load from disk, falling back to defaults when the file is absent.
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(contents) => Ok(serde_json::from_str(&contents)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    /// Persist to disk (creating parent dirs as needed).
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, serde_json::to_string_pretty(self)?)?;
        Ok(())
    }
}
