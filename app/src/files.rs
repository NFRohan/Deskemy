//! Choosing a folder or file inside the app. Android's own picker gives no
//! path to what's picked, and a course is played, indexed and watched by its
//! path; with the permission to read the device's storage, the app shows it
//! itself. A folder that's opened (a resource, a course's own) is shown here
//! too: Android has no sure way to show one. Only Android opens this; it
//! builds everywhere, for the tests and the snapshots.
#![cfg_attr(not(target_os = "android"), allow(dead_code))]

use crate::course_panel::model;
use crate::dialogs::{Ask, Picked, IMAGES};
use crate::{AppWindow, Device, FileEntry, Files};
use deskemy_core::scanner::is_video;
use slint::ComponentHandle;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::{Duration, Instant};

/// The folders offered beside the storage itself, where courses tend to be.
const SHORTCUTS: [&str; 3] = ["Download", "Movies", "Documents"];
/// What a new backup is called.
const BACKUP: &str = "deskemy-backup";
/// How often the details found so far are shown.
const DETAILS_EVERY: Duration = Duration::from_millis(150);
/// A detail still being looked up: blank, but with a line's height, so the
/// name above it stays put when it comes.
const LOOKING: &str = " ";
/// Counts the folders shown, for the details of one that's been left to stop.
static VISIT: AtomicI32 = AtomicI32::new(0);

/// Something to show in a folder.
#[derive(Clone, Debug, PartialEq)]
struct Entry {
    path: PathBuf,
    name: String,
    detail: String,
    folder: bool,
    storage: bool,
    active: bool,
}

/// A name for sorting as people do: "Course 2" before "Course 10", whatever
/// the case.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Number(u64),
    Text(String),
}

fn natural(name: &str) -> Vec<Part> {
    let mut parts: Vec<Part> = Vec::new();
    for c in name.to_lowercase().chars() {
        match (c.to_digit(10), parts.last_mut()) {
            (Some(d), Some(Part::Number(n))) => *n = n.saturating_mul(10).saturating_add(d.into()),
            (Some(d), _) => parts.push(Part::Number(d.into())),
            (None, Some(Part::Text(text))) => text.push(c),
            (None, _) => parts.push(Part::Text(c.into())),
        }
    }
    parts
}

type Then = Box<dyn FnOnce(&AppWindow, Picked<PathBuf>)>;

/// The open browser.
struct Browser {
    /// What to pick; None just looks around, its files opened in other apps.
    ask: Option<Ask>,
    then: Then,
    /// The storage there is: each folder with its name. When just looking,
    /// the folder that was opened: there's no going above it.
    volumes: Vec<(PathBuf, String)>,
    /// The folder shown; None for the list of storage.
    at: Option<PathBuf>,
    entries: Vec<Entry>,
}

thread_local! {
    static OPEN: RefCell<Option<Browser>> = const { RefCell::new(None) };
    /// Where the last choice was made, to start there again.
    static LAST: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

fn extension_in(path: &Path, list: &[&str]) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| list.iter().any(|known| e.eq_ignore_ascii_case(known)))
}

fn plural(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

/// What's in a folder, in a few words.
fn folder_detail(dir: &Path) -> String {
    let Ok(entries) = std::fs::read_dir(dir) else { return "Can't be opened".into() };
    let (mut folders, mut videos, mut files) = (0, 0, 0);
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        match entry.file_type() {
            Ok(t) if t.is_dir() => folders += 1,
            // (Counted apart, to tell a course from other folders.)
            _ if is_video(&entry.path()) => videos += 1,
            _ => files += 1,
        }
    }
    let parts: Vec<String> = [(folders, "folder"), (videos, "video"), (files, "file")]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| plural(n, what))
        .collect();
    if parts.is_empty() { "Empty".into() } else { parts.join(" · ") }
}

/// An entry's second line: what's in a folder, or a file's size.
fn detail(entry: &Entry) -> String {
    if entry.folder {
        folder_detail(&entry.path)
    } else {
        std::fs::metadata(&entry.path).map(|m| crate::settings::bytes(m.len())).unwrap_or_default()
    }
}

/// A folder's contents: folders first, each in natural order, hidden ones
/// left out. Files that can't be chosen are listed (they show one is in the
/// right place) but not active. Names only, which takes a moment even for a
/// thousand; `detail` looks into each.
fn list(dir: &Path, ask: Option<Ask>) -> std::io::Result<Vec<Entry>> {
    let mut entries: Vec<Entry> = std::fs::read_dir(dir)?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                return None;
            }
            let path = entry.path();
            let kind = entry.file_type().ok()?;
            // Through a link too.
            let folder = if kind.is_symlink() { std::fs::metadata(&path).ok()?.is_dir() } else { kind.is_dir() };
            let active = folder
                || match ask {
                    None => true,
                    Some(Ask::Folder | Ask::SaveBackup) => false,
                    Some(Ask::Image) => extension_in(&path, &IMAGES),
                    Some(Ask::Backup) => extension_in(&path, &["zip"]),
                };
            Some(Entry { path, name, detail: LOOKING.into(), folder, storage: false, active })
        })
        .collect();
    entries.sort_by_cached_key(|e| (!e.folder, !e.active, natural(&e.name)));
    Ok(entries)
}

/// The top: the storage there is, and the usual folders in it.
fn places(volumes: &[(PathBuf, String)]) -> Vec<Entry> {
    let mut places: Vec<Entry> = volumes
        .iter()
        .map(|(path, name)| Entry {
            path: path.clone(),
            name: name.clone(),
            detail: String::new(),
            folder: true,
            storage: true,
            active: true,
        })
        .collect();
    if let Some((first, _)) = volumes.first() {
        places.extend(SHORTCUTS.iter().map(|name| (name, first.join(name))).filter(|(_, p)| p.is_dir()).map(
            |(name, path)| Entry {
                detail: folder_detail(&path),
                path,
                name: name.to_string(),
                folder: true,
                storage: false,
                active: true,
            },
        ));
    }
    places
}

/// The way to `at`: the top, the storage it's in, and each folder down to it.
fn trail(at: Option<&Path>, volumes: &[(PathBuf, String)]) -> Vec<(Option<PathBuf>, String)> {
    let mut trail = vec![(None, "Storage".to_string())];
    let Some(at) = at else { return trail };
    let volume = volumes.iter().filter(|(root, _)| at.starts_with(root)).max_by_key(|(root, _)| root.as_os_str().len());
    let mut path = match volume {
        Some((root, name)) => {
            trail.push((Some(root.clone()), name.clone()));
            root.clone()
        }
        None => PathBuf::new(),
    };
    for part in at.strip_prefix(&path).unwrap_or(at).components() {
        path.push(part);
        trail.push((Some(path.clone()), part.as_os_str().to_string_lossy().into_owned()));
    }
    trail
}

impl Browser {
    /// The way to the folder shown (see `trail`).
    fn trail(&self) -> Vec<(Option<PathBuf>, String)> {
        let mut trail = trail(self.at.as_deref(), &self.volumes);
        if self.ask.is_none() {
            trail.remove(0);
        }
        trail
    }
}

/// A backup's file in `dir`, under a name not taken there.
fn new_backup(dir: &Path) -> PathBuf {
    (1..)
        .map(|n| if n == 1 { format!("{BACKUP}.zip") } else { format!("{BACKUP} ({n}).zip") })
        .map(|name| dir.join(name))
        .find(|p| !p.exists())
        .expect("a free name")
}

/// Ask for a file or folder; `then` gets the answer.
#[cfg(target_os = "android")]
pub fn browse(ui: &AppWindow, ask: Ask, title: &str, then: impl FnOnce(&AppWindow, Picked<PathBuf>) + 'static) {
    open(ui, ask, title, crate::platform::volumes(), Box::new(then));
}

pub fn open(ui: &AppWindow, ask: Ask, title: &str, volumes: Vec<(PathBuf, String)>, then: Then) {
    // Where the last choice was made, if it's still there.
    let at = LAST.with_borrow(|last| last.clone()).filter(|p| p.is_dir());
    OPEN.set(Some(Browser { ask: Some(ask), then, volumes, at, entries: Vec::new() }));
    let files = ui.global::<Files>();
    files.set_close_label("Cancel".into());
    files.set_title(title.into());
    files.set_hint(
        match ask {
            Ask::Folder => "Open the folder that holds the course (or several courses), then use it.",
            Ask::Image => "Pick an image.",
            Ask::Backup => "Pick a Deskemy backup (.zip).",
            Ask::SaveBackup => "Pick the folder to save the backup in.",
        }
        .into(),
    );
    files.set_choose_label(
        match ask {
            Ask::Folder => "Use this folder",
            Ask::SaveBackup => "Save here",
            Ask::Image | Ask::Backup => "",
        }
        .into(),
    );
    files.set_open(true);
    show(ui);
}

/// Show what's in a folder; its files open in other apps.
pub fn look(ui: &AppWindow, dir: &Path) {
    let name = dir.file_name().unwrap_or(dir.as_os_str()).to_string_lossy().into_owned();
    let files = ui.global::<Files>();
    files.set_title(name.as_str().into());
    files.set_hint("Tap a file to open it in another app.".into());
    files.set_choose_label("".into());
    files.set_close_label("Close".into());
    let dir = dir.to_path_buf();
    let volumes = vec![(dir.clone(), name)];
    OPEN.set(Some(Browser { ask: None, then: Box::new(|_, _| {}), volumes, at: Some(dir), entries: Vec::new() }));
    files.set_open(true);
    show(ui);
}

/// Show the folder the browser is at.
fn show(ui: &AppWindow) {
    let Some((ask, at, volumes, trail)) =
        OPEN.with_borrow(|open| open.as_ref().map(|b| (b.ask, b.at.clone(), b.volumes.clone(), b.trail())))
    else {
        return;
    };
    let files = ui.global::<Files>();
    files.set_crumbs(model(trail.into_iter().map(|(_, name)| name.into()).collect()));
    // All of a device's storage is no course.
    let root = at.as_ref().is_none_or(|at| volumes.iter().any(|(root, _)| root == at));
    files.set_can_choose(match ask {
        Some(Ask::Folder) => !root,
        Some(Ask::SaveBackup) => at.is_some(),
        Some(Ask::Image | Ask::Backup) | None => false,
    });
    files.set_error("".into());
    files.set_loading(true);
    set_entries(ui, Vec::new());
    let visit = VISIT.fetch_add(1, Ordering::Relaxed) + 1;
    files.set_visit(visit);
    let (weak, dir) = (ui.as_weak(), at.clone());
    std::thread::spawn(move || {
        let tell = |found| {
            let dir = dir.clone();
            let _ = weak.upgrade_in_event_loop(move |ui| listed(&ui, dir, found));
        };
        let mut entries = match dir.as_deref().map(|dir| list(dir, ask)) {
            Some(Ok(entries)) => entries,
            Some(Err(e)) => return tell(Err(e)),
            None => return tell(Ok(places(&volumes))),
        };
        // The names first. Looking into hundreds of folders takes seconds:
        // that follows, from the top.
        tell(Ok(entries.clone()));
        let mut told = Instant::now();
        for i in 0..entries.len() {
            if VISIT.load(Ordering::Relaxed) != visit {
                return;
            }
            entries[i].detail = detail(&entries[i]);
            if told.elapsed() > DETAILS_EVERY {
                tell(Ok(entries.clone()));
                told = Instant::now();
            }
        }
        tell(Ok(entries));
    });
}

/// A folder's contents came in: shown, if it's still the one being looked at.
fn listed(ui: &AppWindow, dir: Option<PathBuf>, found: std::io::Result<Vec<Entry>>) {
    if !OPEN.with_borrow(|open| open.as_ref().is_some_and(|b| b.at == dir)) {
        return;
    }
    let files = ui.global::<Files>();
    files.set_loading(false);
    match found {
        Ok(entries) => set_entries(ui, entries),
        Err(e) => {
            tracing::warn!(error = %e, ?dir, "list folder");
            files.set_error("This folder can't be opened.".into());
        }
    }
}

fn set_entries(ui: &AppWindow, entries: Vec<Entry>) {
    let rows = entries
        .iter()
        .map(|e| FileEntry {
            name: e.name.as_str().into(),
            detail: e.detail.as_str().into(),
            folder: e.folder,
            storage: e.storage,
            active: e.active,
        })
        .collect();
    ui.global::<Files>().set_entries(model(rows));
    OPEN.with_borrow_mut(|open| {
        if let Some(b) = open {
            b.entries = entries;
        }
    });
}

fn go(ui: &AppWindow, at: Option<PathBuf>) {
    OPEN.with_borrow_mut(|open| {
        if let Some(b) = open {
            b.at = at;
        }
    });
    show(ui);
}

/// Close with an answer.
fn finish(ui: &AppWindow, picked: Picked<PathBuf>) {
    ui.global::<Files>().set_open(false);
    VISIT.fetch_add(1, Ordering::Relaxed);
    let Some(browser) = OPEN.take() else { return };
    if let (Picked::Chosen(_), Some(at)) = (&picked, &browser.at) {
        // A course's folder: its neighbours are likely next.
        let near = if browser.ask == Some(Ask::Folder) { at.parent().unwrap_or(at) } else { at };
        LAST.set(Some(near.to_path_buf()));
    }
    (browser.then)(ui, picked);
}

/// The permission to read the storage was given (or taken away) meanwhile.
pub fn access_changed(ui: &AppWindow) {
    if ui.global::<Files>().get_open() {
        show(ui);
    }
}

pub fn wire(ui: &AppWindow) {
    let files = ui.global::<Files>();
    let weak = ui.as_weak();
    files.on_enter(move |i| {
        let Some(ui) = weak.upgrade() else { return };
        let entry = OPEN.with_borrow(|open| {
            open.as_ref().and_then(|b| Some((b.ask, b.entries.get(i as usize).cloned()?)))
        });
        match entry {
            Some((_, e)) if e.folder => go(&ui, Some(e.path)),
            Some((None, e)) => crate::platform::open_file(&e.path.to_string_lossy()),
            Some((_, e)) if e.active => finish(&ui, Picked::Chosen(e.path)),
            _ => {}
        }
    });
    let weak = ui.as_weak();
    files.on_crumb(move |i| {
        let Some(ui) = weak.upgrade() else { return };
        let to = OPEN.with_borrow(|open| open.as_ref().and_then(|b| b.trail().into_iter().nth(i as usize)));
        if let Some((at, _)) = to {
            go(&ui, at);
        }
    });
    let weak = ui.as_weak();
    files.on_back(move || {
        let Some(ui) = weak.upgrade() else { return };
        let mut trail = OPEN.with_borrow(|open| open.as_ref().map(Browser::trail).unwrap_or_default());
        trail.pop();
        // From the top, or with nothing to see yet: closed.
        match trail.pop() {
            Some((at, _)) if ui.global::<Device>().get_storage_granted() => go(&ui, at),
            _ => finish(&ui, Picked::Cancelled),
        }
    });
    let weak = ui.as_weak();
    files.on_choose(move || {
        let Some(ui) = weak.upgrade() else { return };
        let chosen = OPEN.with_borrow(|open| {
            let b = open.as_ref()?;
            let at = b.at.clone()?;
            Some(if b.ask == Some(Ask::SaveBackup) { new_backup(&at) } else { at })
        });
        if let Some(path) = chosen {
            finish(&ui, Picked::Chosen(path));
        }
    });
    let weak = ui.as_weak();
    files.on_cancel(move || {
        if let Some(ui) = weak.upgrade() {
            finish(&ui, Picked::Cancelled);
        }
    });
}

/// The browser on a real folder (read only), for a snapshot.
pub fn sample(ui: &AppWindow, dir: &Path) {
    let root = dir.parent().unwrap_or(dir).to_path_buf();
    let volumes = vec![(root, "Internal shared storage".to_string())];
    LAST.set(Some(dir.to_path_buf()));
    open(ui, Ask::Folder, "Add a course folder", volumes, Box::new(|_, _| {}));
    let found = list(dir, Some(Ask::Folder)).map(|mut entries| {
        entries.iter_mut().for_each(|e| e.detail = detail(e));
        entries
    });
    listed(ui, Some(dir.to_path_buf()), found);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for dir in ["Download/Course 10/01 Intro", "Download/Course 2", "Download/.cache", "Movies"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        for file in [
            "Download/Course 2/1.mp4",
            "Download/Course 2/2.MKV",
            "Download/Course 2/notes.pdf",
            "Download/cover.PNG",
            "Download/backup.zip",
            "Download/.hidden",
        ] {
            std::fs::write(root.join(file), b"x").unwrap();
        }
        tmp
    }

    fn names(entries: &[Entry]) -> Vec<(&str, bool)> {
        entries.iter().map(|e| (e.name.as_str(), e.active)).collect()
    }

    #[test]
    fn a_folder_lists_folders_first_in_natural_order_without_hidden_ones() {
        let tmp = tree();
        let download = tmp.path().join("Download");
        let entries = list(&download, Some(Ask::Folder)).unwrap();
        assert_eq!(
            names(&entries),
            [("Course 2", true), ("Course 10", true), ("backup.zip", false), ("cover.PNG", false)]
        );
        assert!(entries.iter().all(|e| e.detail == LOOKING), "names first");
        assert_eq!(detail(&entries[0]), "2 videos · 1 file");
        assert_eq!(detail(&entries[1]), "1 folder");
        assert_eq!(detail(&entries[2]), "1 B");
        assert_eq!(folder_detail(&tmp.path().join("Movies")), "Empty");
        std::fs::write(tmp.path().join("Movies/app.ts"), b"let x = 1;").unwrap();
        assert_eq!(folder_detail(&tmp.path().join("Movies")), "1 file", "TypeScript, not a video");
    }

    #[test]
    fn names_sort_as_people_do() {
        let mut names = ["Season 04", "alarms", "Course 10", "10 Things", "UE4Game", "course 2", "2 Things", "第2章"];
        names.sort_by_cached_key(|n| natural(n));
        assert_eq!(names, ["2 Things", "10 Things", "alarms", "course 2", "Course 10", "Season 04", "UE4Game", "第2章"]);
    }

    #[test]
    fn a_folder_looked_at_is_its_own_top() {
        let tmp = tree();
        let dir = tmp.path().join("Download");
        let mut browser = Browser {
            ask: None,
            then: Box::new(|_, _| {}),
            volumes: vec![(dir.clone(), "Download".into())],
            at: Some(dir.join("Course 2")),
            entries: Vec::new(),
        };
        let shown = |b: &Browser| b.trail().into_iter().map(|(_, name)| name).collect::<Vec<_>>();
        assert_eq!(shown(&browser), ["Download", "Course 2"]);
        browser.at = Some(dir);
        assert_eq!(shown(&browser), ["Download"]);
    }

    #[test]
    fn only_what_was_asked_for_can_be_chosen() {
        let tmp = tree();
        let download = tmp.path().join("Download");
        let active = |ask| {
            let entries = list(&download, ask).unwrap();
            entries.into_iter().filter(|e| e.active && !e.folder).map(|e| e.name).collect::<Vec<_>>()
        };
        assert_eq!(active(Some(Ask::Image)), ["cover.PNG"]);
        assert_eq!(active(Some(Ask::Backup)), ["backup.zip"]);
        assert_eq!(active(None), ["backup.zip", "cover.PNG"], "just looking opens anything");
        assert!(active(Some(Ask::SaveBackup)).is_empty());
    }

    #[test]
    fn the_top_offers_the_storage_and_the_usual_folders_in_it() {
        let tmp = tree();
        let volumes = [(tmp.path().to_path_buf(), "Internal".to_string()), ("/storage/SD".into(), "SD card".into())];
        let places = places(&volumes);
        let shown: Vec<_> = places.iter().map(|e| (e.name.as_str(), e.storage)).collect();
        assert_eq!(shown, [("Internal", true), ("SD card", true), ("Download", false), ("Movies", false)]);
    }

    #[test]
    fn the_trail_leads_back_through_every_folder() {
        let volumes = [
            (PathBuf::from("/storage/emulated/0"), "Internal".to_string()),
            (PathBuf::from("/storage/1234-ABCD"), "SD card".to_string()),
        ];
        assert_eq!(trail(None, &volumes), [(None, "Storage".to_string())]);
        let to = trail(Some(Path::new("/storage/1234-ABCD/Courses/Rust")), &volumes);
        let shown: Vec<_> = to.iter().map(|(_, name)| name.as_str()).collect();
        assert_eq!(shown, ["Storage", "SD card", "Courses", "Rust"]);
        assert_eq!(to[2].0.as_deref(), Some(Path::new("/storage/1234-ABCD/Courses")));
    }

    #[test]
    fn a_backup_never_takes_the_name_of_one_there() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(new_backup(tmp.path()), tmp.path().join("deskemy-backup.zip"));
        std::fs::write(tmp.path().join("deskemy-backup.zip"), b"x").unwrap();
        assert_eq!(new_backup(tmp.path()), tmp.path().join("deskemy-backup (2).zip"));
    }
}
