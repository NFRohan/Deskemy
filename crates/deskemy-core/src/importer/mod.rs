//! Turns a `ScannedTree` into a persisted course: detects sections, orders and
//! cleans titles, probes videos, and associates subtitles + resource files.
//!
//! Structuring rules are tuned against real Udemy downloads:
//! - immediate subfolders are sections; loose root videos form "Introduction"
//! - resources attach to the lecture sharing their leading number in the same
//!   section (Udemy names code files `011 foo.sql` next to `011 Lecture.mp4`)
//! - subtitles attach to the video whose name they start with, a language after
//!   it (`.en`, `_en`, ` English`), or else to the one with their number

pub mod folders;
mod language;
pub mod structure;

use crate::db::queries::{self, LectureInsert};
use crate::db::new_id;
use crate::error::{DeskemyError, Result};
use crate::hashing::content_hash;
use crate::media::MediaProber;
use crate::scanner::{FileKind, FilesystemScanner, ScannedFile, ScannedTree, Scanner};
use rusqlite::Connection;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use structure::{clean_folder_title, clean_title, course_title, leading_number, prefix_number, sort_key};

pub struct Importer {
    prober: Box<dyn MediaProber>,
}

/// User data snapshotted before a re-import so it survives the delete+reinsert,
/// remapped to the new lecture ids by file path.
struct Preserved {
    is_favorite: bool,
    last_opened_at: Option<i64>,
    last_lecture_file: Option<String>,
    thumbnail_path: Option<String>,
    resume_thumbnail_path: Option<String>,
    tags: Vec<String>,
    /// (file_path, content_hash, position_seconds, completed, last_watched_at)
    progress: Vec<queries::FileProgress>,
    /// (file_path, content_hash, position_seconds, label, created_at)
    bookmarks: Vec<(String, Option<String>, f64, Option<String>, i64)>,
    /// (file_path, completed_at) of resources marked done
    resources_done: Vec<(String, i64)>,
    /// (resource file_path, lecture file_path) of resources paired by hand
    pairings: Vec<(String, Option<String>)>,
}

/// Metadata carried over from a previous import so an unchanged file's video
/// doesn't have to be re-probed on rescan.
struct PriorMeta {
    size: Option<i64>,
    mtime: Option<i64>,
    duration: Option<f64>,
    container: Option<String>,
    video_codec: Option<String>,
    playable: bool,
    content_hash: Option<String>,
    chapters: Vec<crate::media::Chapter>,
}

struct PlannedLecture {
    id: String,
    title: String,
    position: i64,
    number: Option<i64>,
    stem: String,
    rel_dir: String,
    path: String,
    size: i64,
    mtime: i64,
    container: Option<String>,
    video_codec: Option<String>,
    playable: bool,
    duration: Option<f64>,
    content_hash: Option<String>,
    chapters: Vec<crate::media::Chapter>,
}

struct PlannedSection {
    id: String,
    key: String,
    title: String,
    position: i64,
    lectures: Vec<PlannedLecture>,
}

/// Phase-1 snapshot (the DB reads an import needs) carried from `read_snapshot`
/// to `build`/`persist`, so the slow probe between them holds no DB lock. Opaque
/// to callers.
pub struct ImportSnapshot {
    folder_path: String,
    title: String,
    prior: HashMap<String, PriorMeta>,
    preserved: Option<Preserved>,
}

/// Phase-2 output: the fully-probed, in-memory plan for a course, ready to
/// persist. Opaque to callers.
pub struct ImportPlan {
    scan: ScannedTree,
    sections: Vec<PlannedSection>,
}

impl ImportSnapshot {
    /// The course title (folder name).
    pub fn title(&self) -> &str {
        &self.title
    }
    /// Whether this folder already exists as a course (re-import keeps user data).
    pub fn is_reimport(&self) -> bool {
        self.preserved.is_some()
    }
}

impl ImportPlan {
    /// What importing this plan would create, for the confirmation dialog.
    pub fn preview(&self, snap: &ImportSnapshot) -> crate::domain::ImportPreview {
        crate::domain::ImportPreview {
            title: snap.title().to_string(),
            is_reimport: snap.is_reimport(),
            sections: self.section_count() as i64,
            lectures: self.lecture_count() as i64,
            resources: self.resource_count() as i64,
            subtitles: self.subtitle_count() as i64,
            unplayable: self.unplayable_count() as i64,
            total_duration: self.total_duration(),
        }
    }

    /// Total lectures across all sections (0 = nothing playable found).
    pub fn lecture_count(&self) -> usize {
        self.sections.iter().map(|s| s.lectures.len()).sum()
    }
    /// Sections that contain at least one lecture.
    pub fn section_count(&self) -> usize {
        self.sections.iter().filter(|s| !s.lectures.is_empty()).count()
    }
    /// Lectures mpv couldn't open (imported but flagged unplayable).
    pub fn unplayable_count(&self) -> usize {
        self.sections
            .iter()
            .flat_map(|s| &s.lectures)
            .filter(|l| !l.playable)
            .count()
    }
    /// Summed lecture duration, or None if nothing was probed for duration.
    pub fn total_duration(&self) -> Option<f64> {
        let mut any = false;
        let sum: f64 = self
            .sections
            .iter()
            .flat_map(|s| &s.lectures)
            .filter_map(|l| l.duration)
            .inspect(|_| any = true)
            .sum();
        any.then_some(sum)
    }
    /// Attachment (resource) files detected in the scan.
    pub fn resource_count(&self) -> usize {
        self.scan.files.iter().filter(|f| f.kind == FileKind::Attachment).count()
    }
    /// Sidecar subtitle files detected in the scan.
    pub fn subtitle_count(&self) -> usize {
        self.scan.files.iter().filter(|f| f.kind == FileKind::Subtitle).count()
    }
}

impl Importer {
    pub fn new(prober: Box<dyn MediaProber>) -> Self {
        Self { prober }
    }

    /// Import a single folder as one course, all three phases under the caller's
    /// lock. Commands instead call `read_snapshot` / `build` / `persist`
    /// separately so the slow probe in `build` runs without the DB lock; this
    /// wrapper is for tests and simple callers.
    pub fn import_course(
        &self,
        conn: &mut Connection,
        root_id: Option<&str>,
        course_dir: &Path,
    ) -> Result<String> {
        let snap = self.read_snapshot(conn, course_dir)?;
        let plan = self.build(course_dir, &snap, true, |_, _| {})?;
        self.persist(conn, root_id, &snap, &plan)
    }

    /// Phase 1 (brief lock): snapshot what the DB knows about this folder — prior
    /// media (to skip re-probing unchanged files) and user data (to survive the
    /// delete + reinsert in `persist`).
    pub fn read_snapshot(&self, conn: &Connection, course_dir: &Path) -> Result<ImportSnapshot> {
        let folder_path = course_dir.to_string_lossy().to_string();
        let title = course_dir
            .file_name()
            .map(|n| course_title(&n.to_string_lossy()))
            .unwrap_or_else(|| folder_path.clone());

        let existing = queries::find_course_by_path(conn, &folder_path)?;
        let prior = match &existing {
            Some(id) => Self::snapshot_prior(conn, id)?,
            None => HashMap::new(),
        };
        let preserved = match &existing {
            Some(id) => Some(Self::snapshot_preserved(conn, id)?),
            None => None,
        };
        Ok(ImportSnapshot {
            folder_path,
            title,
            prior,
            preserved,
        })
    }

    /// Phase 2 (no lock): scan the folder and build the fully-probed plan. This
    /// is the slow part (mpv probing) — deliberately holds no DB lock. `progress`
    /// is called `(done, total)` as each video is processed, for a live UI.
    pub fn build(
        &self,
        course_dir: &Path,
        snap: &ImportSnapshot,
        clean_titles: bool,
        progress: impl Fn(usize, usize),
    ) -> Result<ImportPlan> {
        let scan = FilesystemScanner.scan(course_dir)?;
        let sections = self.plan_sections(&scan, &snap.prior, clean_titles, &progress)?;
        Ok(ImportPlan { scan, sections })
    }

    /// Phase 3, as every import does it: persist the plan under a brief lock,
    /// then index the course's subtitle text (reading the files without the
    /// lock), so search finds it straight away. A failed index is logged; the
    /// import stands.
    pub fn persist_and_index(
        &self,
        db: &Mutex<Connection>,
        root_id: Option<&str>,
        snap: &ImportSnapshot,
        plan: &ImportPlan,
    ) -> Result<String> {
        // The guard ends with this statement: indexing locks again.
        let id = self.persist(&mut crate::db::lock(db), root_id, snap, plan)?;
        match crate::maintenance::index_course_subtitles(db, &id) {
            Ok(cues) => tracing::debug!(course = %id, cues, "indexed subtitles"),
            Err(e) => tracing::warn!(course = %id, error = %e, "index subtitles"),
        }
        Ok(id)
    }

    /// Persist the plan (brief lock): replace any prior import of the same
    /// folder and restore preserved user data. Fast (writes only). Imports go
    /// through `persist_and_index`.
    pub fn persist(
        &self,
        conn: &mut Connection,
        root_id: Option<&str>,
        snap: &ImportSnapshot,
        plan: &ImportPlan,
    ) -> Result<String> {
        if plan.lecture_count() == 0 {
            return Err(DeskemyError::Import(format!(
                "no playable video files found in {}",
                snap.folder_path
            )));
        }
        let sections = &plan.sections;
        let scan = &plan.scan;

        let thumbnail = detect_thumbnail(scan);

        let tx = conn.transaction()?;
        // Replace any previous import of the same folder. Re-read inside the tx:
        // the DB was unlocked during the probe, and folder_path is UNIQUE, so
        // replace whatever occupies it now (atomic with the re-insert). The
        // course keeps its id, and the tracks it's in and its preferences.
        let existing = queries::find_course_by_path(&tx, &snap.folder_path)?;
        if let Some(existing) = &existing {
            queries::set_aside_kept_rows(&tx, existing)?;
            queries::delete_course(&tx, existing)?;
        }
        let course_id = existing.clone().unwrap_or_else(new_id);
        queries::insert_course(
            &tx,
            &course_id,
            root_id,
            &snap.title,
            &snap.folder_path,
            crate::domain::ScanStatus::Scanning.as_str(),
        )?;
        if existing.is_some() {
            queries::restore_kept_rows(&tx)?;
        }
        queries::fts_insert(&tx, "course", &course_id, &course_id, &snap.title)?;

        let mut lecture_count: i64 = 0;
        let mut total_secs: f64 = 0.0;
        let mut any_duration = false;

        for section in sections {
            queries::insert_section(
                &tx,
                &section.id,
                &course_id,
                &section.title,
                section.position,
                Some(&section.key),
            )?;
            queries::fts_insert(&tx, "section", &section.id, &course_id, &section.title)?;

            for lec in &section.lectures {
                queries::insert_lecture(
                    &tx,
                    &LectureInsert {
                        id: &lec.id,
                        course_id: &course_id,
                        section_id: &section.id,
                        title: &lec.title,
                        file_path: &lec.path,
                        position: lec.position,
                        duration: lec.duration,
                        container: lec.container.as_deref(),
                        video_codec: lec.video_codec.as_deref(),
                        playable: lec.playable,
                        file_size: Some(lec.size),
                        mtime: Some(lec.mtime),
                        content_hash: lec.content_hash.as_deref(),
                    },
                )?;
                queries::fts_insert(&tx, "lecture", &lec.id, &course_id, &lec.title)?;

                for ch in &lec.chapters {
                    queries::insert_chapter(
                        &tx,
                        &new_id(),
                        &lec.id,
                        ch.index as i64,
                        ch.title.as_deref(),
                        ch.start.as_secs_f64(),
                    )?;
                }

                lecture_count += 1;
                if let Some(d) = lec.duration {
                    total_secs += d;
                    any_duration = true;
                }
            }
        }

        // Second pass: subtitles + attachments, now that lecture ids exist.
        self.associate_resources(&tx, &course_id, scan, sections)?;

        queries::update_course_stats(
            &tx,
            &course_id,
            lecture_count,
            any_duration.then_some(total_secs),
            thumbnail.as_deref(),
            crate::domain::ScanStatus::Ready.as_str(),
        )?;

        // Restore preserved user data, remapped to new lecture ids by file path,
        // falling back to content hash so a renamed file keeps its data.
        if let Some(p) = &snap.preserved {
            let mut by_path: HashMap<&str, &str> = HashMap::new();
            let mut by_hash: HashMap<&str, &str> = HashMap::new();
            for s in sections {
                for l in &s.lectures {
                    by_path.insert(l.path.as_str(), l.id.as_str());
                    if let Some(h) = &l.content_hash {
                        by_hash.insert(h.as_str(), l.id.as_str());
                    }
                }
            }
            // Resolve an old (path, hash) to a new lecture id: exact path first,
            // then hash (the file was renamed/moved).
            let remap = |path: &str, hash: &Option<String>| -> Option<&str> {
                by_path
                    .get(path)
                    .copied()
                    .or_else(|| hash.as_deref().and_then(|h| by_hash.get(h).copied()))
            };

            // Only carry over thumbnails whose files still exist, so a dangling
            // path doesn't win over a freshly-detected cover.
            let thumb = p.thumbnail_path.as_deref().filter(|p| Path::new(p).exists());
            let resume = p
                .resume_thumbnail_path
                .as_deref()
                .filter(|p| Path::new(p).exists());
            queries::restore_course_fields(
                &tx,
                &course_id,
                p.is_favorite,
                p.last_opened_at,
                thumb,
                resume,
            )?;
            if let Some(f) = &p.last_lecture_file {
                if let Some(&nid) = by_path.get(f.as_str()) {
                    queries::set_last_lecture_id(&tx, &course_id, nid)?;
                }
            }
            for tag in &p.tags {
                queries::add_tag(&tx, &course_id, tag)?;
            }
            for row in &p.progress {
                if let Some(nid) = remap(&row.file_path, &row.content_hash) {
                    queries::restore_progress(&tx, nid, row)?;
                }
            }
            for (path, hash, pos, label, created) in &p.bookmarks {
                if let Some(nid) = remap(path, hash) {
                    queries::restore_bookmark(
                        &tx,
                        &new_id(),
                        nid,
                        &course_id,
                        *pos,
                        label.as_deref(),
                        *created,
                    )?;
                }
            }
            // Resources are re-created with new ids; match them by path.
            for (path, at) in &p.resources_done {
                queries::restore_attachment_progress(&tx, &course_id, path, *at)?;
            }
            // Dropped if the resource or its lecture is gone.
            for (resource, lecture) in &p.pairings {
                queries::restore_resource_pairing(&tx, &course_id, resource, lecture.as_deref())?;
            }
        }

        // delete_course let go of what was left of the course from planned
        // tracks' day; take in what's left of it now, with progress back.
        if existing.is_some() {
            queries::shift_course_plan_days(&tx, &course_id, 1.0)?;
        }
        tx.commit()?;
        Ok(course_id)
    }

    /// Snapshot user data (progress, bookmarks, tags, course fields) so it can
    /// be reattached to the new lecture ids after a re-import.
    fn snapshot_preserved(conn: &Connection, course_id: &str) -> Result<Preserved> {
        let (is_favorite, last_opened_at, last_lecture_id, thumbnail_path, resume_thumbnail_path) =
            queries::course_preserve(conn, course_id)?;
        let last_lecture_file = match last_lecture_id {
            Some(lid) => queries::lecture_file_path(conn, &lid)?,
            None => None,
        };
        Ok(Preserved {
            is_favorite,
            last_opened_at,
            last_lecture_file,
            thumbnail_path,
            resume_thumbnail_path,
            tags: queries::tags_for_course(conn, course_id)?,
            progress: queries::progress_with_files(conn, course_id)?,
            bookmarks: queries::bookmarks_with_files(conn, course_id)?,
            resources_done: queries::attachment_progress_with_files(conn, course_id)?,
            pairings: queries::resource_pairings(conn, course_id)?,
        })
    }

    /// Load a previous import's media keyed by file path, for reuse on rescan.
    fn snapshot_prior(conn: &Connection, course_id: &str) -> Result<HashMap<String, PriorMeta>> {
        let mut chapters_by_file: HashMap<String, Vec<crate::media::Chapter>> = HashMap::new();
        for (file_path, idx, title, start_time) in queries::course_chapters(conn, course_id)? {
            chapters_by_file
                .entry(file_path)
                .or_default()
                .push(crate::media::Chapter {
                    index: idx as usize,
                    title,
                    start: std::time::Duration::from_secs_f64(start_time.max(0.0)),
                });
        }

        let mut map = HashMap::new();
        for (file_path, size, mtime, duration, container, video_codec, playable, content_hash) in
            queries::course_lecture_media(conn, course_id)?
        {
            let chapters = chapters_by_file.remove(&file_path).unwrap_or_default();
            map.insert(
                file_path,
                PriorMeta {
                    size,
                    mtime,
                    duration,
                    container,
                    video_codec,
                    playable,
                    content_hash,
                    chapters,
                },
            );
        }
        Ok(map)
    }

    /// Build the in-memory section/lecture plan (ordered, cleaned, probed).
    /// Files whose path + size + mtime match `prior` reuse its metadata.
    /// `progress` is called `(done, total)` as each video is processed.
    /// Probe `paths` on a few threads, reporting each one done (after
    /// `already` that needed none) through `progress` on this thread.
    fn probe_all(
        &self,
        paths: &[&Path],
        already: usize,
        total: usize,
        progress: &impl Fn(usize, usize),
    ) -> HashMap<PathBuf, Result<crate::media::MediaMetadata>> {
        const WORKERS: usize = 4;
        progress(already, total);
        let next = std::sync::atomic::AtomicUsize::new(0);
        let results = Mutex::new(HashMap::new());
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        std::thread::scope(|scope| {
            for _ in 0..WORKERS.min(paths.len()) {
                let done_tx = done_tx.clone();
                let (next, results) = (&next, &results);
                scope.spawn(move || loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(path) = paths.get(i) else { break };
                    let meta = self.prober.probe(path);
                    results.lock().unwrap_or_else(|e| e.into_inner()).insert(path.to_path_buf(), meta);
                    let _ = done_tx.send(());
                });
            }
            drop(done_tx);
            for (n, ()) in done_rx.iter().enumerate() {
                progress(already + n + 1, total);
            }
        });
        results.into_inner().unwrap_or_else(|e| e.into_inner())
    }

    fn plan_sections(
        &self,
        scan: &ScannedTree,
        prior: &HashMap<String, PriorMeta>,
        clean_titles: bool,
        progress: &impl Fn(usize, usize),
    ) -> Result<Vec<PlannedSection>> {
        // Group video files by their top-level section key ("" = course root).
        let layout = Layout::of(scan);
        let mut videos_by_key: HashMap<String, Vec<&ScannedFile>> = HashMap::new();
        for f in &scan.files {
            if f.kind == FileKind::Video {
                videos_by_key.entry(section_key(f)).or_default().push(f);
            }
        }

        let total = scan.files.iter().filter(|f| f.kind == FileKind::Video).count();
        // An unchanged file (size + mtime) with a duration keeps what it had,
        // so files imported before mpv was available (no duration) get
        // probed again on a rescan.
        let reusable = |v: &ScannedFile| {
            prior
                .get(&v.path.to_string_lossy().to_string())
                .filter(|p| p.size == Some(v.size as i64) && p.mtime == Some(v.mtime) && p.duration.is_some())
        };
        // Probe the rest a few at a time: each probe mostly waits on mpv
        // loading the file (about 0.1 s), so they overlap well.
        let to_probe: Vec<&Path> = scan
            .files
            .iter()
            .filter(|f| f.kind == FileKind::Video && reusable(f).is_none())
            .map(|f| f.path.as_path())
            .collect();
        let mut probed = self.probe_all(&to_probe, total - to_probe.len(), total, progress);

        let mut keys: Vec<String> = videos_by_key.keys().cloned().collect();
        keys.sort_by_key(|k| section_sort_key(k));

        let mut sections = Vec::new();
        for (s_pos, key) in keys.into_iter().enumerate() {
            let mut vids = videos_by_key.remove(&key).unwrap();
            vids.sort_by_cached_key(|a| sort_key(layout.lecture_name(a).0));

            let title = if key.is_empty() {
                "Introduction".to_string()
            } else if clean_titles {
                clean_folder_title(&key)
            } else {
                key.clone()
            };

            let mut lectures = Vec::new();
            for (l_pos, v) in vids.into_iter().enumerate() {
                let path = v.path.to_string_lossy().to_string();
                let size = v.size as i64;

                let reuse = reusable(v);
                let (container, video_codec, playable, duration, chapters) = match reuse {
                    Some(p) => (
                        p.container.clone(),
                        p.video_codec.clone(),
                        p.playable,
                        p.duration,
                        p.chapters.clone(),
                    ),
                    None => {
                        let meta = probed
                            .remove(v.path.as_path())
                            .unwrap_or_else(|| self.prober.probe(&v.path))?;
                        (
                            (!meta.container.is_empty()).then(|| meta.container.clone()),
                            meta.video_codec.clone(),
                            meta.playable,
                            meta.duration.map(|d| d.as_secs_f64()),
                            meta.chapters,
                        )
                    }
                };

                // Content hash (size + bounded head) for move/rename detection:
                // reuse the stored one for an unchanged file, else compute once.
                let content_hash = match reuse {
                    Some(p) if p.content_hash.is_some() => p.content_hash.clone(),
                    _ => hash_lecture_file(&v.path, v.size),
                };

                let stem = Path::new(&v.name)
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| v.name.clone());
                lectures.push(PlannedLecture {
                    id: new_id(),
                    title: match (clean_titles, layout.lecture_name(v)) {
                        (false, (name, _)) => name.to_string(),
                        (true, (folder, true)) => clean_folder_title(folder),
                        (true, (file, false)) => clean_title(file),
                    },
                    position: l_pos as i64,
                    number: leading_number(layout.lecture_name(v).0),
                    stem,
                    rel_dir: v.rel_dir.to_string_lossy().to_string(),
                    path,
                    size,
                    mtime: v.mtime,
                    container,
                    video_codec,
                    playable,
                    duration,
                    content_hash,
                    chapters,
                });

            }

            sections.push(PlannedSection {
                id: new_id(),
                key,
                title,
                position: s_pos as i64,
                lectures,
            });
        }

        Ok(sections)
    }

    /// Attach subtitles and resource files to lectures/sections.
    fn associate_resources(
        &self,
        conn: &Connection,
        course_id: &str,
        scan: &ScannedTree,
        sections: &[PlannedSection],
    ) -> Result<()> {
        let layout = Layout::of(scan);
        let by_key: HashMap<&str, &PlannedSection> =
            sections.iter().map(|s| (s.key.as_str(), s)).collect();

        for f in &scan.files {
            match f.kind {
                FileKind::Video | FileKind::Image => continue,
                FileKind::Subtitle => {
                    let key = section_key(f);
                    if let Some(section) = by_key.get(key.as_str()) {
                        if let Some((lec, lang)) = match_subtitle(f, section) {
                            queries::insert_subtitle(
                                conn,
                                &new_id(),
                                &lec.id,
                                lang.as_ref().map(|(code, _)| code.as_str()),
                                lang.as_ref().map(|(_, label)| label.as_str()),
                                &f.path.to_string_lossy(),
                            )?;
                        }
                    }
                }
                FileKind::Attachment => {
                    let key = section_key(f);
                    let section = by_key.get(key.as_str()).copied();
                    let lecture_id = section.and_then(|s| match_attachment(f, s, &layout)).map(|l| l.id.clone());
                    let att_id = new_id();
                    queries::insert_attachment(
                        conn,
                        &att_id,
                        course_id,
                        section.map(|s| s.id.as_str()),
                        lecture_id.as_deref(),
                        &f.name,
                        &f.path.to_string_lossy(),
                        Some(attachment_kind(f)),
                    )?;
                    queries::fts_insert(conn, "attachment", &att_id, course_id, &f.name)?;
                }
            }
        }
        Ok(())
    }
}

/// Optionally record a content hash for a lecture file (bounded blake3). Used by
/// re-scan to detect moved files; computed lazily to keep import fast.
pub fn hash_lecture_file(path: &Path, size: u64) -> Option<String> {
    content_hash(path, size).ok()
}

/// How a course's folders hold its lectures. Mostly a section's videos are
/// files in it, but some courses give each lecture a folder of its own, one
/// video in it: below sections (`2-AWS/1. Why Terraform/Why Terraform.mp4`),
/// or at the top (`01 - Intro/lecture.mp4`, `02 - Setup/lecture.mp4`), each
/// then a section of one lecture, as the folders are.
struct Layout {
    /// The folders that are a lecture each.
    lecture_dirs: HashSet<PathBuf>,
}

impl Layout {
    fn of(scan: &ScannedTree) -> Self {
        // Per folder: videos directly in it, and whether any are deeper.
        let mut direct: HashMap<&Path, usize> = HashMap::new();
        let mut deeper: HashSet<&Path> = HashSet::new();
        let mut numbered: HashSet<&Path> = HashSet::new();
        for f in scan.files.iter().filter(|f| f.kind == FileKind::Video) {
            *direct.entry(f.rel_dir.as_path()).or_default() += 1;
            deeper.extend(f.rel_dir.ancestors().skip(1));
            if prefix_number(&f.name).is_some() {
                numbered.insert(f.rel_dir.as_path());
            }
        }
        let single = |dir: &Path| direct.get(dir) == Some(&1) && !deeper.contains(dir);
        let tops: HashSet<&Path> = direct
            .keys()
            .filter_map(|dir| dir.components().next().map(|c| Path::new(c.as_os_str())))
            .collect();
        // At the top, only when the folders name the lectures and their
        // videos don't: not a course of one-lecture sections
        // (`01 Intro/001 Welcome.mp4`).
        let top_lectures = tops.len() >= 2 && tops.iter().all(|top| single(top) && !numbered.contains(top));
        let lecture_dirs = direct
            .keys()
            .filter(|dir| single(dir) && (dir.components().count() >= 2 || top_lectures))
            .map(|dir| dir.to_path_buf())
            .collect();
        Layout { lecture_dirs }
    }

    /// The lecture folder a file is in, if any.
    fn lecture_dir<'a>(&self, rel_dir: &'a Path) -> Option<&'a Path> {
        rel_dir.ancestors().find(|dir| self.lecture_dirs.contains(*dir))
    }

    /// What a video's lecture is named after: its folder, when that's a
    /// lecture folder with a number and the video's own name has none
    /// (`1. Why Terraform`, not `Why Terraform.mp4`; `01 - Intro`, not
    /// `lecture.mp4`); else the video.
    fn lecture_name<'a>(&self, v: &'a ScannedFile) -> (&'a str, bool) {
        let folder = v.rel_dir.file_name().map(|n| n.to_str().unwrap_or_default()).unwrap_or_default();
        if self.lecture_dirs.contains(&v.rel_dir) && prefix_number(&v.name).is_none() && prefix_number(folder).is_some() {
            (folder, true)
        } else {
            (&v.name, false)
        }
    }
}

/// Introduction (root, empty key) first; then numbered sections ascending;
/// then unnumbered named sections alphabetically.
fn section_sort_key(key: &str) -> (u8, i64, String) {
    if key.is_empty() {
        (0, 0, String::new())
    } else {
        (1, leading_number(key).unwrap_or(i64::MAX), key.to_lowercase())
    }
}

fn detect_thumbnail(scan: &ScannedTree) -> Option<String> {
    let root_images: Vec<&ScannedFile> = scan
        .files
        .iter()
        .filter(|f| f.kind == FileKind::Image && f.rel_dir.as_os_str().is_empty())
        .collect();

    // Prefer a conventionally named cover.
    for f in &root_images {
        let stem = f.name.rsplit_once('.').map(|(s, _)| s).unwrap_or(&f.name);
        let low = stem.to_lowercase();
        if matches!(low.as_str(), "cover" | "thumbnail" | "poster" | "folder" | "course") {
            return Some(f.path.to_string_lossy().to_string());
        }
    }
    root_images
        .first()
        .map(|f| f.path.to_string_lossy().to_string())
}

/// A subtitle's language: its code and how to show it (`("en", "English")`).
type Language = (String, String);

/// Match a subtitle file to a lecture in its folder, and read its language.
/// It's named after the video (`Intro.srt`), with a language after
/// (`Intro.en.srt`, `Intro_en.srt`, `Intro English.vtt`); or spelled
/// differently, with the video's number (`10-Linux_vs._Unix RUS.srt` for
/// `10-Linux Vs. Unix.mp4`), when one lecture there has it.
fn match_subtitle<'a>(f: &ScannedFile, section: &'a PlannedSection) -> Option<(&'a PlannedLecture, Option<Language>)> {
    let sub_stem = Path::new(&f.name)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())?;
    let sub_rel = f.rel_dir.to_string_lossy().to_string();
    let here = || section.lectures.iter().filter(|l| l.rel_dir == sub_rel);

    // The longest video name it starts with: the most specific.
    let mut best: Option<(&PlannedLecture, Option<Language>)> = None;
    for lec in here() {
        let Some(rest) = sub_stem.strip_prefix(&lec.stem) else { continue };
        if rest.is_empty() {
            return Some((lec, None));
        }
        let token = rest.trim_start_matches(['.', '_', '-', ' ']);
        let lang = match (rest.chars().next(), language::parse(token)) {
            (Some('.' | '_' | '-' | ' '), Some(lang)) => lang,
            // `Intro.en.forced`: kept as written.
            (Some('.'), None) if !token.is_empty() => (token.to_string(), token.to_string()),
            // `Intro Part 2.srt` is another lecture's.
            _ => continue,
        };
        if best.as_ref().is_none_or(|(b, _)| lec.stem.len() > b.stem.len()) {
            best = Some((lec, Some(lang)));
        }
    }
    if best.is_some() {
        return best;
    }

    let n = prefix_number(&sub_stem)?;
    let mut numbered = here().filter(|l| prefix_number(&l.stem) == Some(n));
    let lec = numbered.next()?;
    if numbered.next().is_some() {
        return None;
    }
    // `9. RDS  Security.en_US`: a code after a dot; `10-Linux_vs._Unix RUS`:
    // a language as the last word, when it can't be a short word instead.
    let dotted = sub_stem.rsplit_once('.').and_then(|(_, code)| language::parse(code));
    let last = sub_stem.rsplit([' ', '_', '-', '.']).next().unwrap_or_default();
    Some((lec, dotted.or_else(|| language::parse_unambiguous(last))))
}

/// Match a resource file to a lecture: one named like it, then one with its
/// number, in its folder; the lecture whose folder it's in, when lectures
/// have folders of their own; or, in a numbered folder beside the lectures
/// (`39-Resources/39-Resources.7z`), the lecture with that folder's number.
fn match_attachment<'a>(f: &ScannedFile, section: &'a PlannedSection, layout: &Layout) -> Option<&'a PlannedLecture> {
    let stem = Path::new(&f.name)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let in_dir = |dir: &Path| {
        let dir = dir.to_string_lossy().to_string();
        section.lectures.iter().filter(move |l| l.rel_dir == dir)
    };

    if let Some(l) = in_dir(&f.rel_dir).find(|l| l.stem == stem) {
        return Some(l);
    }
    if let Some(l) = leading_number(&f.name).and_then(|n| in_dir(&f.rel_dir).find(|l| l.number == Some(n))) {
        return Some(l);
    }
    if let Some(dir) = layout.lecture_dir(&f.rel_dir) {
        return in_dir(dir).next();
    }
    let n = prefix_number(&f.rel_dir.file_name()?.to_string_lossy())?;
    in_dir(f.rel_dir.parent()?).find(|l| l.number == Some(n))
}

fn attachment_kind(f: &ScannedFile) -> &'static str {
    // A code project, listed as one resource (opens in the file manager).
    if f.is_dir {
        return "folder";
    }
    let ext = Path::new(&f.name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    match ext.as_str() {
        "pdf" => "pdf",
        "zip" | "rar" | "7z" | "tar" | "gz" => "archive",
        "html" | "htm" => "html",
        "sql" | "js" | "ts" | "py" | "json" | "dbml" | "java" | "rb" | "go" | "rs" | "css"
        | "c" | "cpp" | "h" | "sh" | "yml" | "yaml" | "xml" | "md" => "code",
        "txt" => "text",
        "url" | "webloc" => "link",
        _ => "other",
    }
}

/// One-off repair for libraries imported before [`clean_folder_title`]: the
/// old code cleaned section folder names as if they were files, so
/// `"04. IAM & AWS CLI"` came out as `"04"`. Only a title that is exactly what
/// that produced from its folder name is rewritten — renamed titles, and ones
/// imported with title cleaning off, are left alone — so it is safe to run on
/// every start. Returns how many titles were fixed.
pub fn repair_section_titles(conn: &mut Connection) -> Result<usize> {
    let fixes: Vec<(String, String)> = queries::section_titles(conn)?
        .into_iter()
        .filter_map(|(id, title, folder)| {
            let folder = folder.filter(|f| !f.is_empty())?;
            let fixed = clean_folder_title(&folder);
            (title == clean_title(&folder) && fixed != title && !fixed.is_empty())
                .then_some((id, fixed))
        })
        .collect();
    if fixes.is_empty() {
        return Ok(0);
    }
    let tx = conn.transaction()?;
    for (id, title) in &fixes {
        queries::set_section_title(&tx, id, title)?;
    }
    // Section titles are searchable too.
    queries::rebuild_search_index(&tx)?;
    tx.commit()?;
    Ok(fixes.len())
}

/// The section a file is in: its top folder ("" for the course's own).
fn section_key(f: &ScannedFile) -> String {
    f.rel_dir
        .components()
        .next()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .unwrap_or_default()
}
