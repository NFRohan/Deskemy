//! In-app updates on Android, as the desktop's (updates.rs) in everything
//! the user sees: a quiet check on launch, a banner, a download only when
//! asked. The release's `latest-android.json` names the APK and carries its
//! signature, made with the same key as the desktop's installers. The APK is
//! verified here, then Android's own installer takes over (and checks that
//! it's signed as the installed one is).
//!
//! It isn't in `latest.json`: the desktop versions out there don't know the
//! format, and would fail to read the whole file.

use crate::signature;
use crate::{platform, AppWindow, Updates};
use slint::ComponentHandle;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

pub const ENDPOINT: &str = "https://github.com/NFRohan/Deskemy/releases/latest/download/latest-android.json";

/// The manifest: which version, and where.
#[derive(Clone, Debug, serde::Deserialize)]
struct Release {
    version: String,
    url: String,
    signature: String,
}

fn download_dir() -> PathBuf {
    std::env::temp_dir().join("deskemy-update")
}

/// Delete the APK a previous update left behind.
pub fn sweep() {
    let _ = std::fs::remove_dir_all(download_dir());
}

fn check() -> Result<Option<Release>, String> {
    let text = match platform::call("fetch", &format!("{ENDPOINT}\n")) {
        Ok(text) => text,
        // A release without an Android build: nothing to update to.
        Err(e) if e.contains("404") => return Ok(None),
        Err(e) => return Err(format!("Couldn't reach GitHub: {e}")),
    };
    let release: Release = serde_json::from_str(&text).map_err(|e| format!("the update's details: {e}"))?;
    Ok(signature::newer(&release.version, env!("CARGO_PKG_VERSION")).then_some(release))
}

fn download(release: &Release) -> Result<PathBuf, String> {
    if !release.url.starts_with("https://") {
        return Err("the update isn't on a secure address".into());
    }
    let dir = download_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let apk = dir.join("Deskemy.apk");
    let _ = std::fs::remove_file(&apk);
    platform::call("fetch", &format!("{}\n{}", release.url, apk.display()))?;
    verified(&apk, &release.signature).inspect_err(|_| {
        let _ = std::fs::remove_file(&apk);
    })?;
    Ok(apk)
}

fn verified(apk: &Path, sig: &str) -> Result<(), String> {
    let data = std::fs::read(apk).map_err(|e| e.to_string())?;
    signature::verify(&data, sig, signature::PUBKEY)
}

/// How far a download is ("fetch" events).
pub fn on_progress(ui: &AppWindow, received: &str, total: &str) {
    let (Ok(received), Ok(total)) = (received.parse::<u64>(), total.parse::<i64>()) else { return };
    let updates = ui.global::<Updates>();
    if updates.get_status() == "downloading" && total > 0 {
        updates.set_progress((received * 100 / total as u64).min(100) as i32);
    }
}

pub struct Updater {
    found: Arc<Mutex<Option<Release>>>,
}

impl Updater {
    pub fn new() -> Rc<Self> {
        Rc::new(Updater { found: Default::default() })
    }

    /// Android installs it while the app runs, not after.
    pub fn pending_installer(&self) -> Option<PathBuf> {
        None
    }

    /// Check in the background. `quiet` (the launch check) only speaks up
    /// when there's an update.
    pub fn check(&self, ui: &AppWindow, quiet: bool) {
        let updates = ui.global::<Updates>();
        if matches!(updates.get_status().as_str(), "checking" | "downloading") {
            return;
        }
        if !quiet {
            updates.set_status("checking".into());
        }
        let (found, weak) = (self.found.clone(), ui.as_weak());
        std::thread::spawn(move || {
            let result = check();
            let _ = weak.upgrade_in_event_loop(move |ui| {
                let updates = ui.global::<Updates>();
                match result {
                    Ok(Some(release)) => {
                        tracing::info!(version = %release.version, "update available");
                        updates.set_version(release.version.as_str().into());
                        updates.set_status("available".into());
                        *found.lock().unwrap_or_else(|e| e.into_inner()) = Some(release);
                    }
                    Ok(None) => updates.set_status(if quiet { "" } else { "latest" }.into()),
                    Err(e) => {
                        tracing::info!(error = %e, quiet, "update check");
                        if !quiet {
                            updates.set_error(e.as_str().into());
                        }
                        updates.set_status(if quiet { "" } else { "error" }.into());
                    }
                }
            });
        });
    }

    /// Download and verify the update, then hand it to Android's installer.
    pub fn install(&self, ui: &AppWindow) {
        let Some(release) = self.found.lock().unwrap_or_else(|e| e.into_inner()).clone() else { return };
        let updates = ui.global::<Updates>();
        updates.set_status("downloading".into());
        updates.set_progress(0);
        let weak = ui.as_weak();
        std::thread::spawn(move || {
            let result = download(&release).and_then(|apk| platform::call("install", &apk.to_string_lossy()));
            let _ = weak.upgrade_in_event_loop(move |ui| {
                let updates = ui.global::<Updates>();
                match result {
                    // Android asks from here. Turned down there, it can be
                    // started again.
                    Ok(_) => updates.set_status("available".into()),
                    Err(e) => {
                        tracing::warn!(error = %e, "update");
                        updates.set_error(e.as_str().into());
                        updates.set_status("error".into());
                    }
                }
            });
        });
    }
}
