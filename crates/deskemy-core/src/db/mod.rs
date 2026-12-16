//! Persistence layer. Owns the schema, migrations, and every SQL statement.
//! Maps rows into `crate::domain` types so no rusqlite detail leaks upward.

pub mod queries;

use crate::error::Result;
use std::path::Path;

/// The connection type every query takes — re-exported so frontends can hold
/// one without depending on (and version-matching) rusqlite themselves.
pub use rusqlite::Connection;
use std::time::{SystemTime, UNIX_EPOCH};

/// Current schema version. Bump + add a migration arm when the schema changes.
pub const SCHEMA_VERSION: i64 = 13;

const SCHEMA_V1: &str = r#"
CREATE TABLE library_roots (
    id       TEXT PRIMARY KEY,
    path     TEXT NOT NULL UNIQUE,
    added_at INTEGER NOT NULL
);

CREATE TABLE courses (
    id             TEXT PRIMARY KEY,
    root_id        TEXT REFERENCES library_roots(id) ON DELETE SET NULL,
    title          TEXT NOT NULL,
    folder_path    TEXT NOT NULL UNIQUE,
    thumbnail_path TEXT,
    total_duration REAL,
    lecture_count  INTEGER NOT NULL DEFAULT 0,
    is_favorite    INTEGER NOT NULL DEFAULT 0,
    scan_status    TEXT NOT NULL DEFAULT 'Ready',
    last_opened_at INTEGER,
    last_lecture_id TEXT,
    imported_at    INTEGER NOT NULL,
    last_scanned_at INTEGER
);

CREATE TABLE sections (
    id          TEXT PRIMARY KEY,
    course_id   TEXT NOT NULL REFERENCES courses(id) ON DELETE CASCADE,
    title       TEXT NOT NULL,
    position    INTEGER NOT NULL,
    folder_path TEXT
);
CREATE INDEX idx_sections_course ON sections(course_id);

CREATE TABLE lectures (
    id           TEXT PRIMARY KEY,
    course_id    TEXT NOT NULL REFERENCES courses(id) ON DELETE CASCADE,
    section_id   TEXT NOT NULL REFERENCES sections(id) ON DELETE CASCADE,
    title        TEXT NOT NULL,
    file_path    TEXT NOT NULL,
    position     INTEGER NOT NULL,
    duration     REAL,
    container    TEXT,
    video_codec  TEXT,
    playable     INTEGER NOT NULL DEFAULT 1,
    file_size    INTEGER,
    mtime        INTEGER,
    content_hash TEXT
);
CREATE INDEX idx_lectures_course ON lectures(course_id);
CREATE INDEX idx_lectures_section ON lectures(section_id);
CREATE INDEX idx_lectures_hash ON lectures(content_hash);

CREATE TABLE chapters (
    id         TEXT PRIMARY KEY,
    lecture_id TEXT NOT NULL REFERENCES lectures(id) ON DELETE CASCADE,
    idx        INTEGER NOT NULL,
    title      TEXT,
    start_time REAL NOT NULL
);
CREATE INDEX idx_chapters_lecture ON chapters(lecture_id);

CREATE TABLE subtitles (
    id         TEXT PRIMARY KEY,
    lecture_id TEXT NOT NULL REFERENCES lectures(id) ON DELETE CASCADE,
    lang       TEXT,
    label      TEXT,
    file_path  TEXT NOT NULL
);
CREATE INDEX idx_subtitles_lecture ON subtitles(lecture_id);

CREATE TABLE attachments (
    id         TEXT PRIMARY KEY,
    course_id  TEXT NOT NULL REFERENCES courses(id) ON DELETE CASCADE,
    section_id TEXT REFERENCES sections(id) ON DELETE CASCADE,
    lecture_id TEXT REFERENCES lectures(id) ON DELETE CASCADE,
    name       TEXT NOT NULL,
    file_path  TEXT NOT NULL,
    kind       TEXT
);
CREATE INDEX idx_attachments_course ON attachments(course_id);
CREATE INDEX idx_attachments_lecture ON attachments(lecture_id);

CREATE TABLE progress (
    lecture_id       TEXT PRIMARY KEY REFERENCES lectures(id) ON DELETE CASCADE,
    position_seconds REAL NOT NULL DEFAULT 0,
    completed        INTEGER NOT NULL DEFAULT 0,
    last_watched_at  INTEGER
);

CREATE TABLE bookmarks (
    id               TEXT PRIMARY KEY,
    lecture_id       TEXT NOT NULL REFERENCES lectures(id) ON DELETE CASCADE,
    course_id        TEXT NOT NULL REFERENCES courses(id) ON DELETE CASCADE,
    position_seconds REAL NOT NULL,
    label            TEXT,
    created_at       INTEGER NOT NULL
);
CREATE INDEX idx_bookmarks_lecture ON bookmarks(lecture_id);

CREATE VIRTUAL TABLE search_index USING fts5(
    kind,
    entity_id UNINDEXED,
    course_id UNINDEXED,
    title,
    tokenize = 'unicode61'
);
"#;

/// Unix seconds now.
pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// A fresh UUIDv7 as a string (time-ordered, index-friendly).
pub fn new_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

/// Open a connection at `path`, apply pragmas, and run migrations.
/// The shared connection, even if a thread panicked holding it (SQLite's
/// own transactions keep the data whole).
pub(crate) fn lock(db: &std::sync::Mutex<Connection>) -> std::sync::MutexGuard<'_, Connection> {
    db.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn open(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let conn = Connection::open(path)?;
    configure(&conn)?;
    migrate(&conn)?;
    Ok(conn)
}

/// Open an in-memory database (used by tests).
pub fn open_in_memory() -> Result<Connection> {
    let conn = Connection::open_in_memory()?;
    configure(&conn)?;
    migrate(&conn)?;
    Ok(conn)
}

fn configure(conn: &Connection) -> Result<()> {
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    Ok(())
}

fn migrate(conn: &Connection) -> Result<()> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if version >= SCHEMA_VERSION {
        return Ok(());
    }
    // Run every step + the version bump in one transaction so an interrupted
    // upgrade rolls back cleanly instead of leaving a half-migrated (and
    // possibly unopenable) database. DDL and user_version are transactional.
    let tx = conn.unchecked_transaction()?;
    if version < 1 {
        tx.execute_batch(SCHEMA_V1)?;
    }
    if version < 2 {
        // A frame grabbed from the player at the resume point, shown on the
        // library's Continue Watching entry.
        tx.execute_batch("ALTER TABLE courses ADD COLUMN resume_thumbnail_path TEXT;")?;
    }
    if version < 3 {
        tx.execute_batch(
            "CREATE TABLE course_tags (
                 course_id TEXT NOT NULL REFERENCES courses(id) ON DELETE CASCADE,
                 tag       TEXT NOT NULL,
                 PRIMARY KEY (course_id, tag)
             );
             CREATE INDEX idx_course_tags_tag ON course_tags(tag);",
        )?;
    }
    if version < 4 {
        // Full-text index over sidecar subtitle text, one row per cue.
        tx.execute_batch(
            "CREATE VIRTUAL TABLE IF NOT EXISTS subtitle_index USING fts5(
                 lecture_id UNINDEXED,
                 course_id  UNINDEXED,
                 start_ms   UNINDEXED,
                 text,
                 tokenize = 'unicode61'
             );",
        )?;
    }
    if version < 5 {
        // Per-day watch telemetry for the stats page (heatmap, streaks, etc.).
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS daily_activity (
                 day                TEXT PRIMARY KEY,
                 watch_seconds      REAL NOT NULL DEFAULT 0,
                 lectures_completed INTEGER NOT NULL DEFAULT 0
             );",
        )?;
    }
    if version < 6 {
        // Per-course playback preferences (speed / subtitle / audio).
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS course_prefs (
                 course_id    TEXT PRIMARY KEY REFERENCES courses(id) ON DELETE CASCADE,
                 speed        REAL,
                 subtitle_id  INTEGER,
                 subtitles_on INTEGER NOT NULL DEFAULT 0,
                 audio_id     INTEGER
             );",
        )?;
    }
    if version < 7 {
        // Career tracks: user-created ordered groupings of courses. Purely an
        // organizational layer — playback is unchanged. FK cascades so removing a
        // course from the library drops it from any track.
        tx.execute_batch(
            "CREATE TABLE tracks (
                 id          TEXT PRIMARY KEY,
                 name        TEXT NOT NULL,
                 description TEXT,
                 position    INTEGER NOT NULL,
                 created_at  INTEGER NOT NULL
             );
             CREATE TABLE track_courses (
                 track_id  TEXT NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
                 course_id TEXT NOT NULL REFERENCES courses(id) ON DELETE CASCADE,
                 position  INTEGER NOT NULL,
                 PRIMARY KEY (track_id, course_id)
             );
             CREATE INDEX idx_track_courses_track ON track_courses(track_id);",
        )?;
    }
    if version < 8 {
        // Resources (exercise PDFs, notes, code) marked done, like lectures.
        // Keyed by attachment; re-import carries it over by file path.
        tx.execute_batch(
            "CREATE TABLE attachment_progress (
                 attachment_id TEXT PRIMARY KEY REFERENCES attachments(id) ON DELETE CASCADE,
                 completed_at  INTEGER NOT NULL
             );",
        )?;
    }
    if version < 9 {
        // Resources paired with a lecture by hand, over the importer's guess.
        // By file path: a re-import makes new ids, the files keep their
        // paths. A NULL lecture_path pairs it with no lecture.
        tx.execute_batch(
            "CREATE TABLE resource_pairings (
                 course_id     TEXT NOT NULL REFERENCES courses(id) ON DELETE CASCADE,
                 resource_path TEXT NOT NULL,
                 lecture_path  TEXT,
                 PRIMARY KEY (course_id, resource_path)
             );",
        )?;
    }
    if version < 10 {
        // The subtitle choice by language (and title): a track's number
        // differs from one lecture's file to the next (GH #11). '' is a track
        // with no language; NULL, a choice recorded by number only (before).
        tx.execute_batch(
            "ALTER TABLE course_prefs ADD COLUMN subtitle_lang TEXT;
             ALTER TABLE course_prefs ADD COLUMN subtitle_title TEXT;",
        )?;
    }
    if version < 11 {
        // Career tracks listed by when they were last used (opened, or
        // created), the latest first; until then, by when they were made.
        tx.execute_batch(
            "ALTER TABLE tracks ADD COLUMN last_used_at INTEGER;
             UPDATE tracks SET last_used_at = created_at;
             ALTER TABLE tracks ADD COLUMN header_path TEXT;",
        )?;
        // What's entered by hand about a course: its page on the web. Kept
        // through a re-import (queries::KEPT_ON_REIMPORT).
        tx.execute_batch(
            "CREATE TABLE course_info (
                 course_id TEXT PRIMARY KEY REFERENCES courses(id) ON DELETE CASCADE,
                 homepage  TEXT
             );",
        )?;
    }
    if version < 12 {
        // A career track's study plan: a date to finish it by (local,
        // YYYY-MM-DD). Each day, before anything's ticked off, what's left
        // of the track is noted (plan_day, and its seconds and lectures);
        // the day's progress is measured against it (queries::note_plan_day).
        tx.execute_batch(
            "ALTER TABLE tracks ADD COLUMN target_date TEXT;
             ALTER TABLE tracks ADD COLUMN plan_day TEXT;
             ALTER TABLE tracks ADD COLUMN plan_day_left REAL;
             ALTER TABLE tracks ADD COLUMN plan_day_lectures INTEGER;",
        )?;
    }
    if version < 13 {
        tx.execute_batch(
            // When a lecture was first finished: last_watched_at moves on
            // whenever it's watched again. Until now that was the best guess.
            "ALTER TABLE progress ADD COLUMN completed_at INTEGER;
             UPDATE progress SET completed_at = last_watched_at WHERE completed = 1;
             -- History, and the stats' recent focus, by when.
             CREATE INDEX IF NOT EXISTS idx_progress_watched ON progress(last_watched_at);
             -- Which course each subtitle cue belongs to: the index's
             -- course_id can't be looked up (FTS5 UNINDEXED), so clearing a
             -- course's cues scanned every cue in the library.
             CREATE TABLE subtitle_cue_course (
                 cue       INTEGER PRIMARY KEY,
                 course_id TEXT NOT NULL
             );
             INSERT INTO subtitle_cue_course (cue, course_id) SELECT rowid, course_id FROM subtitle_index;
             CREATE INDEX idx_subtitle_cue_course ON subtitle_cue_course(course_id);",
        )?;
    }
    tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    tx.commit()?;
    Ok(())
}
