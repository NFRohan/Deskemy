//! M1-IT: build a sample library on disk → scan + import → assert the full
//! course/section/lecture hierarchy, ordering, and resource association land in
//! SQLite. Uses the stub prober (no native media deps).

use deskemy_core::db;
use deskemy_core::importer::Importer;
use deskemy_core::media::stub::StubProber;
use std::fs;
use std::path::Path;

fn touch(path: &Path) {
    fs::write(path, b"x").unwrap();
}

#[test]
fn imports_hierarchy_ordering_and_resources() {
    let tmp = tempfile::tempdir().unwrap();
    let course = tmp.path().join("Awesome Course");

    // Section "02 - Basics": two lectures, one subtitle, one numbered resource.
    let s2 = course.join("02 - Basics");
    fs::create_dir_all(&s2).unwrap();
    touch(&s2.join("001 Welcome.mp4"));
    touch(&s2.join("001 Welcome.srt")); // subtitle, exact stem
    touch(&s2.join("002 Setup.mp4"));
    touch(&s2.join("002 setup-code.sql")); // resource by leading number 002

    // Section "01 - Intro": deliberately out-of-order files.
    let s1 = course.join("01 - Intro");
    fs::create_dir_all(&s1).unwrap();
    touch(&s1.join("002 Second.mp4"));
    touch(&s1.join("001 First.mp4"));

    // Loose root video → implicit "Introduction" section, sorted first.
    touch(&course.join("00 Promo.mp4"));

    let mut conn = db::open_in_memory().unwrap();
    let importer = Importer::new(Box::new(StubProber));
    let course_id = importer.import_course(&mut conn, None, &course).unwrap();

    let detail = db::queries::get_course_detail(&conn, &course_id)
        .unwrap()
        .unwrap();

    // Sections ordered: Introduction, Intro, Basics.
    let section_titles: Vec<&str> = detail.sections.iter().map(|s| s.title.as_str()).collect();
    assert_eq!(section_titles, vec!["Introduction", "Intro", "Basics"]);

    // Intro lectures ordered First, Second (natural sort by leading number).
    let intro = &detail.sections[1];
    let intro_lectures: Vec<&str> = intro.lectures.iter().map(|l| l.title.as_str()).collect();
    assert_eq!(intro_lectures, vec!["First", "Second"]);

    // Titles are cleaned (prefix + extension stripped).
    let basics = &detail.sections[2];
    let basics_lectures: Vec<&str> = basics.lectures.iter().map(|l| l.title.as_str()).collect();
    assert_eq!(basics_lectures, vec!["Welcome", "Setup"]);

    // 5 lectures total (1 promo + 2 intro + 2 basics).
    let total: usize = detail.sections.iter().map(|s| s.lectures.len()).sum();
    assert_eq!(total, 5);
    assert_eq!(detail.total_duration, None); // stub prober reports no durations

    // Exactly one subtitle, attached to "Welcome".
    let sub_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM subtitles", [], |r| r.get(0))
        .unwrap();
    assert_eq!(sub_count, 1);

    // The numbered .sql resource attached to a lecture (not just the section).
    let att_lecture: Option<String> = conn
        .query_row(
            "SELECT lecture_id FROM attachments WHERE name LIKE '%setup-code.sql'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(att_lecture.is_some(), "resource should bind to lecture 002");

    // FTS5 index is populated and queryable (validates bundled SQLite FTS5).
    let hits: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM search_index WHERE search_index MATCH 'Welcome'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(hits >= 1);
}

#[test]
fn reimport_preserves_user_data() {
    let tmp = tempfile::tempdir().unwrap();
    let course = tmp.path().join("Preserve Course");
    let s1 = course.join("01 - Intro");
    fs::create_dir_all(&s1).unwrap();
    touch(&s1.join("001 First.mp4"));
    touch(&s1.join("002 Second.mp4"));

    let mut conn = db::open_in_memory().unwrap();
    let importer = Importer::new(Box::new(StubProber));
    let cid1 = importer.import_course(&mut conn, None, &course).unwrap();

    // Attach user data to the "First" lecture.
    let detail = db::queries::get_course_detail(&conn, &cid1).unwrap().unwrap();
    let lec = detail
        .sections
        .iter()
        .flat_map(|s| &s.lectures)
        .find(|l| l.title == "First")
        .unwrap();
    let old_lec_id = lec.id.clone();
    let file_path = lec.file_path.clone();

    db::queries::save_progress(&conn, &old_lec_id, 123.5, true).unwrap();
    db::queries::add_bookmark(&conn, &old_lec_id, 42.0, Some("note")).unwrap();
    db::queries::add_tag(&conn, &cid1, "sql").unwrap();
    db::queries::set_favorite(&conn, &cid1, true).unwrap();
    // In two career tracks (second in one of them), with its own speed and
    // subtitle language.
    let other = tmp.path().join("Other");
    fs::create_dir_all(&other).unwrap();
    touch(&other.join("1 - Intro.mp4"));
    let other_id = importer.import_course(&mut conn, None, &other).unwrap();
    let (backend, devops) = (
        db::queries::create_track(&conn, "Backend", None).unwrap(),
        db::queries::create_track(&conn, "DevOps", None).unwrap(),
    );
    db::queries::add_course_to_track(&conn, &backend, &cid1).unwrap();
    db::queries::add_course_to_track(&conn, &devops, &other_id).unwrap();
    db::queries::add_course_to_track(&conn, &devops, &cid1).unwrap();
    db::queries::set_pref_speed(&conn, &cid1, 1.5).unwrap();
    let pick = db::queries::SubtitlePick { id: 2, lang: "en", title: None };
    db::queries::set_pref_subtitle(&conn, &cid1, Some(pick)).unwrap();
    db::queries::set_course_homepage(&conn, &cid1, Some("https://example.com/course")).unwrap();

    // Re-import the same folder (as a rescan does): new lecture ids, but the
    // course keeps its id and user data must survive.
    let cid2 = importer.import_course(&mut conn, None, &course).unwrap();
    assert_eq!(cid1, cid2, "a re-import keeps the course's id");

    let detail2 = db::queries::get_course_detail(&conn, &cid2).unwrap().unwrap();
    let lec2 = detail2
        .sections
        .iter()
        .flat_map(|s| &s.lectures)
        .find(|l| l.file_path == file_path)
        .unwrap();
    assert_ne!(lec2.id, old_lec_id, "new lecture id after re-import");

    // Progress remapped by file path.
    let (pos, completed, _) = db::queries::get_progress(&conn, &lec2.id).unwrap();
    assert!(completed);
    assert!((pos - 123.5).abs() < 0.01);
    assert!(lec2.completed);

    // Bookmark remapped.
    let bms = db::queries::list_bookmarks(&conn, &lec2.id).unwrap();
    assert_eq!(bms.len(), 1);
    assert_eq!(bms[0].label.as_deref(), Some("note"));

    // Tag + favorite preserved on the new course.
    assert_eq!(db::queries::tags_for_course(&conn, &cid2).unwrap(), vec!["sql".to_string()]);
    assert!(detail2.is_favorite);

    // Still in both tracks, in its place (GH #14), with its preferences.
    let in_track = |track: &str| -> Vec<String> {
        db::queries::get_track(&conn, track).unwrap().unwrap().courses.into_iter().map(|c| c.id).collect()
    };
    assert_eq!(in_track(&backend), vec![cid2.clone()]);
    assert_eq!(in_track(&devops), vec![other_id, cid2.clone()]);
    let prefs = db::queries::get_course_prefs(&conn, &cid2).unwrap().unwrap();
    assert_eq!(prefs.speed, Some(1.5));
    assert_eq!(prefs.subtitle_lang.as_deref(), Some("en"));
    assert!(prefs.subtitles_on);
    // And its website, entered by hand.
    assert_eq!(db::queries::course_homepage(&conn, &cid2).unwrap().as_deref(), Some("https://example.com/course"));
}

#[test]
fn imports_nested_folders_and_numbering_variants() {
    let tmp = tempfile::tempdir().unwrap();
    let course = tmp.path().join("Variants");

    // A section with a nested subfolder: deeper files collapse to the top-level
    // section, and numbering variants (`1 -`, `2.`, none) sort correctly.
    let adv = course.join("02 - Advanced");
    let nested = adv.join("Deep Dive");
    fs::create_dir_all(&nested).unwrap();
    touch(&adv.join("1 - Basics.mp4"));
    touch(&nested.join("2. Internals.mp4")); // nested → still "Advanced"
    touch(&adv.join("Wrapup.mp4")); // unnumbered → sorts after numbered
    fs::write(adv.join("cheatsheet.pdf"), b"pdf").unwrap(); // section-level resource

    let mut conn = db::open_in_memory().unwrap();
    let importer = Importer::new(Box::new(StubProber));
    let cid = importer.import_course(&mut conn, None, &course).unwrap();
    let detail = db::queries::get_course_detail(&conn, &cid).unwrap().unwrap();

    // Nested files collapse into the single top-level "Advanced" section.
    assert_eq!(detail.sections.len(), 1);
    let sec = &detail.sections[0];
    assert_eq!(sec.title, "Advanced");
    let titles: Vec<&str> = sec.lectures.iter().map(|l| l.title.as_str()).collect();
    assert_eq!(titles, vec!["Basics", "Internals", "Wrapup"]);

    // The .pdf is classified as a resource attachment.
    let att: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM attachments WHERE name LIKE '%cheatsheet.pdf'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(att, 1, "pdf classified as an attachment");
}

#[test]
fn reimport_keeps_progress_across_a_rename() {
    let tmp = tempfile::tempdir().unwrap();
    let course = tmp.path().join("Rename Course");
    let sec = course.join("01 - Intro");
    fs::create_dir_all(&sec).unwrap();
    // Distinct content → distinct content hashes (empty/identical files would
    // collide and defeat hash matching).
    let first = sec.join("001 Original Name.mp4");
    fs::write(&first, b"the-actual-video-bytes-of-lecture-one").unwrap();
    fs::write(sec.join("002 Second.mp4"), b"different-bytes-for-lecture-two").unwrap();

    let mut conn = db::open_in_memory().unwrap();
    let importer = Importer::new(Box::new(StubProber));
    let cid1 = importer.import_course(&mut conn, None, &course).unwrap();

    let detail = db::queries::get_course_detail(&conn, &cid1).unwrap().unwrap();
    let lec = detail
        .sections
        .iter()
        .flat_map(|s| &s.lectures)
        .find(|l| l.title == "Original Name")
        .unwrap();
    let old_id = lec.id.clone();
    db::queries::save_progress(&conn, &old_id, 200.0, true).unwrap();
    db::queries::add_bookmark(&conn, &old_id, 55.0, Some("bm")).unwrap();

    // Rename the file on disk (same content) — its path changes, hash doesn't.
    let renamed = sec.join("001 Renamed Lecture.mp4");
    fs::rename(&first, &renamed).unwrap();

    let cid2 = importer.import_course(&mut conn, None, &course).unwrap();
    let detail2 = db::queries::get_course_detail(&conn, &cid2).unwrap().unwrap();
    let lec2 = detail2
        .sections
        .iter()
        .flat_map(|s| &s.lectures)
        .find(|l| l.title == "Renamed Lecture")
        .expect("renamed lecture present under its new title");

    // Progress + bookmark carried over by content hash despite the new path/id.
    assert_ne!(lec2.id, old_id);
    let (pos, completed, _) = db::queries::get_progress(&conn, &lec2.id).unwrap();
    assert!(completed && (pos - 200.0).abs() < 0.01, "progress survived the rename");
    assert_eq!(
        db::queries::list_bookmarks(&conn, &lec2.id).unwrap().len(),
        1,
        "bookmark survived the rename"
    );
}

// Relocating a moved/renamed course rewrites the stored paths, keeps every id,
// and therefore preserves progress and bookmarks untouched.
#[test]
fn relocate_course_rewrites_paths_and_keeps_progress() {
    let tmp = tempfile::tempdir().unwrap();
    let course = tmp.path().join("Old Name");
    let s = course.join("01 - Intro");
    fs::create_dir_all(&s).unwrap();
    touch(&s.join("001 First.mp4"));
    touch(&s.join("001 First.en.srt"));
    touch(&s.join("002 Second.mp4"));

    let mut conn = db::open_in_memory().unwrap();
    let importer = Importer::new(Box::new(StubProber));
    let course_id = importer.import_course(&mut conn, None, &course).unwrap();

    let before = db::queries::get_course_detail(&conn, &course_id).unwrap().unwrap();
    let old_folder = before.folder_path.clone();
    let lec_id = before.sections[0].lectures[0].id.clone();
    let lec_path = before.sections[0].lectures[0].file_path.clone();
    db::queries::save_progress(&conn, &lec_id, 90.0, true).unwrap();
    db::queries::add_bookmark(&conn, &lec_id, 10.0, Some("bm")).unwrap();

    // Simulate the folder being renamed/moved.
    let new_folder = r"D:\Moved\New Name";
    db::queries::relocate_course(&conn, &course_id, &old_folder, new_folder).unwrap();

    let after = db::queries::get_course_detail(&conn, &course_id).unwrap().unwrap();
    assert_eq!(after.folder_path, new_folder, "course folder repointed");
    let lec_after = &after.sections[0].lectures[0];
    assert_eq!(lec_after.id, lec_id, "lecture id preserved");
    assert!(lec_after.file_path.starts_with(new_folder), "lecture path repointed");
    assert_eq!(
        lec_path.strip_prefix(old_folder.as_str()).unwrap(),
        lec_after.file_path.strip_prefix(new_folder).unwrap(),
        "relative suffix unchanged",
    );

    // Subtitle files too (search reindexes from them).
    let subtitle: String = conn
        .query_row("SELECT file_path FROM subtitles WHERE lecture_id = ?1", [lec_id.as_str()], |r| r.get(0))
        .unwrap();
    assert!(subtitle.starts_with(new_folder) && subtitle.ends_with("001 First.en.srt"), "{subtitle}");

    let (pos, completed, _) = db::queries::get_progress(&conn, &lec_id).unwrap();
    assert!(completed && (pos - 90.0).abs() < 0.01, "progress preserved");
    assert_eq!(
        db::queries::list_bookmarks(&conn, &lec_id).unwrap().len(),
        1,
        "bookmark preserved"
    );

    let status: String = conn
        .query_row(
            "SELECT scan_status FROM courses WHERE id = ?1",
            [course_id.as_str()],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(status, "Ready", "course marked Ready again");
}

#[test]
fn dotted_section_folders_keep_their_names() {
    // "NN. Title" folders (the usual Udemy layout) used to import as just "NN".
    let tmp = tempfile::tempdir().unwrap();
    let course = tmp.path().join("AWS Course");
    for section in ["03. Getting started with AWS", "04. IAM & AWS CLI"] {
        fs::create_dir_all(course.join(section)).unwrap();
        touch(&course.join(section).join("1. Lecture.mp4"));
    }

    let mut conn = db::open_in_memory().unwrap();
    let course_id = Importer::new(Box::new(StubProber))
        .import_course(&mut conn, None, &course)
        .unwrap();
    let detail = db::queries::get_course_detail(&conn, &course_id).unwrap().unwrap();

    let titles: Vec<&str> = detail.sections.iter().map(|s| s.title.as_str()).collect();
    assert_eq!(titles, vec!["Getting started with AWS", "IAM & AWS CLI"]);
    assert_eq!(detail.sections[1].lectures[0].title, "Lecture");
}

#[test]
fn repair_fixes_only_titles_the_old_cleaner_broke() {
    let tmp = tempfile::tempdir().unwrap();
    let course = tmp.path().join("AWS Course");
    for section in ["04. IAM & AWS CLI", "05. EC2 Fundamentals", "06 - Networking"] {
        fs::create_dir_all(course.join(section)).unwrap();
        touch(&course.join(section).join("1. Lecture.mp4"));
    }
    let mut conn = db::open_in_memory().unwrap();
    let course_id = Importer::new(Box::new(StubProber))
        .import_course(&mut conn, None, &course)
        .unwrap();
    let ids: Vec<String> = db::queries::get_course_detail(&conn, &course_id)
        .unwrap()
        .unwrap()
        .sections
        .into_iter()
        .map(|s| s.id)
        .collect();

    // As a library imported before the fix looks: "04" and "05"; plus one
    // section the user renamed to something that happens to look similar.
    db::queries::set_section_title(&conn, &ids[0], "04").unwrap();
    db::queries::set_section_title(&conn, &ids[1], "05").unwrap();
    db::queries::set_section_title(&conn, &ids[2], "06").unwrap();

    assert_eq!(deskemy_core::importer::repair_section_titles(&mut conn).unwrap(), 2);
    let titles: Vec<String> = db::queries::get_course_detail(&conn, &course_id)
        .unwrap()
        .unwrap()
        .sections
        .into_iter()
        .map(|s| s.title)
        .collect();
    // "06 - Networking" was never broken by the bug, so "06" is the user's.
    assert_eq!(titles, vec!["IAM & AWS CLI", "EC2 Fundamentals", "06"]);

    // Searchable under the repaired title, and a second run is a no-op.
    let hits = db::queries::search(&conn, "IAM", 10).unwrap();
    assert!(hits.iter().any(|h| h.title == "IAM & AWS CLI"));
    assert_eq!(deskemy_core::importer::repair_section_titles(&mut conn).unwrap(), 0);
}

#[test]
fn search_limits_each_kind_on_its_own() {
    let tmp = tempfile::tempdir().unwrap();
    let course = tmp.path().join("Course");
    let section = course.join("01 Pointers");
    fs::create_dir_all(&section).unwrap();
    for name in ["001 Pointers Intro.mp4", "002 Pointers Deep Dive.mp4", "003 Pointers Recap.mp4"] {
        touch(&section.join(name));
    }
    touch(&section.join("pointers-notes.pdf"));
    let mut conn = db::open_in_memory().unwrap();
    Importer::new(Box::new(StubProber)).import_course(&mut conn, None, &course).unwrap();

    // Three lectures match; one per kind still leaves room for the section
    // and the resource.
    let hits = db::queries::search(&conn, "pointers", 1).unwrap();
    let mut kinds: Vec<&str> = hits.iter().map(|h| h.kind.as_str()).collect();
    kinds.sort();
    assert_eq!(kinds, vec!["attachment", "lecture", "section"]);
    let hits = db::queries::search(&conn, "pointers", 10).unwrap();
    assert_eq!(hits.iter().filter(|h| h.kind == "lecture").count(), 3);

    // Lectures and resources say which section they're in; a section doesn't.
    for hit in &hits {
        let expected = (hit.kind != "section").then(|| "Pointers".to_string());
        assert_eq!(hit.section_title, expected, "{} {}", hit.kind, hit.title);
    }
}

#[test]
fn relocate_accepts_the_moved_folder_and_refuses_an_unrelated_one() {
    let tmp = tempfile::tempdir().unwrap();
    let course = tmp.path().join("Course");
    fs::create_dir_all(course.join("01 Intro")).unwrap();
    touch(&course.join("01 Intro").join("001 Welcome.mp4"));
    let mut conn = db::open_in_memory().unwrap();
    let course_id = Importer::new(Box::new(StubProber))
        .import_course(&mut conn, None, &course)
        .unwrap();

    let unrelated = tmp.path().join("Something else");
    fs::create_dir_all(&unrelated).unwrap();
    let err = deskemy_core::courses::relocate(&conn, &course_id, unrelated.to_str().unwrap());
    assert!(err.is_err(), "a folder without the course's files is refused");
    assert!(deskemy_core::courses::relocate(&conn, &course_id, "/does/not/exist").is_err());

    let moved = tmp.path().join("Course (moved)");
    fs::rename(&course, &moved).unwrap();
    // A trailing separator is tolerated.
    let target = format!("{}{}", moved.display(), std::path::MAIN_SEPARATOR);
    let stored = deskemy_core::courses::relocate(&conn, &course_id, &target).unwrap();
    assert_eq!(stored, moved.to_string_lossy());
    let lecture = db::queries::first_lecture_path(&conn, &course_id).unwrap().unwrap();
    assert!(std::path::Path::new(&lecture).exists(), "lectures follow the folder");
}

#[test]
fn delete_removes_the_course_and_nothing_on_disk() {
    let tmp = tempfile::tempdir().unwrap();
    let course = tmp.path().join("Course");
    fs::create_dir_all(&course).unwrap();
    touch(&course.join("001 Welcome.mp4"));
    let mut conn = db::open_in_memory().unwrap();
    let course_id = Importer::new(Box::new(StubProber))
        .import_course(&mut conn, None, &course)
        .unwrap();

    deskemy_core::courses::delete(&mut conn, &course_id).unwrap();
    assert!(db::queries::get_course_detail(&conn, &course_id).unwrap().is_none());
    assert!(db::queries::search(&conn, "Welcome", 10).unwrap().is_empty(), "search index cleaned");
    assert!(course.join("001 Welcome.mp4").exists(), "files stay on disk");
}

#[test]
fn preview_counts_what_an_import_would_create() {
    let tmp = tempfile::tempdir().unwrap();
    let course = tmp.path().join("Rust Course");
    let s1 = course.join("01 - Basics");
    fs::create_dir_all(&s1).unwrap();
    touch(&s1.join("001 Hello.mp4"));
    touch(&s1.join("001 Hello.srt"));
    touch(&s1.join("002 Types.mp4"));
    touch(&s1.join("notes.pdf"));

    let mut conn = db::open_in_memory().unwrap();
    let importer = Importer::new(Box::new(StubProber));
    let snap = importer.read_snapshot(&conn, &course).unwrap();
    let plan = importer.build(&course, &snap, true, |_, _| {}).unwrap();
    let p = plan.preview(&snap);
    assert_eq!(p.title, "Rust Course");
    assert!(!p.is_reimport);
    assert_eq!((p.sections, p.lectures, p.resources, p.subtitles, p.unplayable), (1, 2, 1, 1, 0));

    // Once imported, the same folder previews as a re-import.
    importer.persist(&mut conn, None, &snap, &plan).unwrap();
    let again = importer.read_snapshot(&conn, &course).unwrap();
    assert!(importer.build(&course, &again, true, |_, _| {}).unwrap().preview(&again).is_reimport);
}

#[test]
fn subtitle_search_marks_matched_words() {
    let tmp = tempfile::tempdir().unwrap();
    let course = tmp.path().join("K8s");
    fs::create_dir_all(&course).unwrap();
    touch(&course.join("001 Pods.mp4"));
    fs::write(
        course.join("001 Pods.srt"),
        "1\n00:00:05,000 --> 00:00:07,000\nA [Music] pod runs on a cluster node.\n",
    )
    .unwrap();

    let mut conn = db::open_in_memory().unwrap();
    Importer::new(Box::new(StubProber)).import_course(&mut conn, None, &course).unwrap();
    let db = std::sync::Mutex::new(conn);
    assert_eq!(deskemy_core::maintenance::reindex_subtitles(&db).unwrap(), 1);
    let conn = db.lock().unwrap();

    let hits = db::queries::subtitle_search_marked(&conn, "cluster", 10, ("\u{2}", "\u{3}")).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].start_ms, 5000);
    assert_eq!(hits[0].snippet, "A [Music] pod runs on a \u{2}cluster\u{3} node.");
    // The default markers are the brackets the Tauri page shows.
    let plain = db::queries::subtitle_search(&conn, "cluster", 10).unwrap();
    assert_eq!(plain[0].snippet, "A [Music] pod runs on a [cluster] node.");
}

#[test]
fn every_subtitle_language_is_searched_and_a_moment_shows_once() {
    let tmp = tempfile::tempdir().unwrap();
    let course = tmp.path().join("K8s");
    fs::create_dir_all(&course).unwrap();
    touch(&course.join("001 Pods.mp4"));
    let srt = |first: &str, second: &str| {
        format!("1\n00:00:05,000 --> 00:00:07,000\n{first}\n\n2\n00:00:40,000 --> 00:00:42,000\n{second}\n")
    };
    fs::write(course.join("001 Pods.en.srt"), srt("Kubernetes runs your pods.", "Kubernetes again, and a quokka.")).unwrap();
    fs::write(course.join("001 Pods.es.srt"), srt("Kubernetes ejecuta tus pods.", "Kubernetes otra vez, y un ornitorrinco.")).unwrap();

    let mut conn = db::open_in_memory().unwrap();
    Importer::new(Box::new(StubProber)).import_course(&mut conn, None, &course).unwrap();
    let db = std::sync::Mutex::new(conn);
    assert_eq!(deskemy_core::maintenance::reindex_subtitles(&db).unwrap(), 4, "both languages indexed");
    let conn = db.lock().unwrap();
    let at = |q: &str| -> Vec<i64> {
        let mut t: Vec<i64> = db::queries::subtitle_search(&conn, q, 10).unwrap().iter().map(|h| h.start_ms).collect();
        t.sort();
        t
    };

    // In both languages at both moments: each moment once.
    assert_eq!(at("kubernetes"), [5000, 40000]);
    // In one language only, either one.
    assert_eq!(at("quokka"), [40000]);
    assert_eq!(at("ornitorrinco"), [40000]);
}

#[test]
fn a_course_s_subtitles_index_on_their_own() {
    let tmp = tempfile::tempdir().unwrap();
    let srt = |text: &str| format!("1\n00:00:02,000 --> 00:00:04,000\n{text}\n");
    let k8s = tmp.path().join("K8s");
    let git = tmp.path().join("Git");
    for (dir, word) in [(&k8s, "kubelet"), (&git, "rebase")] {
        fs::create_dir_all(dir).unwrap();
        touch(&dir.join("001 Intro.mp4"));
        fs::write(dir.join("001 Intro.srt"), srt(&format!("Today: {word}."))).unwrap();
    }
    let mut conn = db::open_in_memory().unwrap();
    let importer = Importer::new(Box::new(StubProber));
    let k8s_id = importer.import_course(&mut conn, None, &k8s).unwrap();
    let git_id = importer.import_course(&mut conn, None, &git).unwrap();
    let db = std::sync::Mutex::new(conn);
    let hits = |q: &str| db::queries::subtitle_search(&db.lock().unwrap(), q, 10).unwrap().len();

    assert_eq!(deskemy_core::maintenance::index_course_subtitles(&db, &k8s_id).unwrap(), 1);
    assert_eq!((hits("kubelet"), hits("rebase")), (1, 0), "only that course");
    assert_eq!(deskemy_core::maintenance::index_course_subtitles(&db, &git_id).unwrap(), 1);
    assert_eq!((hits("kubelet"), hits("rebase")), (1, 1));

    // Indexing again replaces the course's cues rather than adding to them.
    fs::write(k8s.join("001 Intro.srt"), srt("Today: etcd.")).unwrap();
    assert_eq!(deskemy_core::maintenance::index_course_subtitles(&db, &k8s_id).unwrap(), 1);
    assert_eq!((hits("kubelet"), hits("etcd"), hits("rebase")), (0, 1, 1));
}

#[test]
fn exercise_pdfs_pair_with_their_lessons() {
    // A real course layout (from a user): numbered lessons, some with a PDF of
    // exercises sharing the lesson's name.
    let tmp = tempfile::tempdir().unwrap();
    let course = tmp.path().join("Matematica");
    let s = course.join("DAI NUMERI NATURALI ALLE PRIME EQUAZIONI");
    fs::create_dir_all(&s).unwrap();
    for name in [
        "1. NAT01 – Espressioni con i numeri naturali (1).mp4",
        "1. NAT01 – Espressioni con i numeri naturali (1).pdf",
        "2. NAT02 – Espressioni con i numeri naturali (2).mp4",
        "4. NAT04 – Espressioni con i numeri naturali (4).mp4",
        "4. NAT04 – Espressioni con i numeri naturali (4).pdf",
        "9. POT01 – Proprietà delle potenze (1).mp4",
        "9. POT01 – Proprietà delle potenze (1).pdf",
        "10. POT02 – Proprietà delle potenze (2).mp4",
    ] {
        touch(&s.join(name));
    }
    let mut conn = db::open_in_memory().unwrap();
    let id = Importer::new(Box::new(StubProber)).import_course(&mut conn, None, &course).unwrap();
    let detail = db::queries::get_course_detail(&conn, &id).unwrap().unwrap();
    let lecture_title = |lid: &str| {
        detail.sections.iter().flat_map(|s| &s.lectures).find(|l| l.id == lid).map(|l| l.title.clone())
    };
    let mut pairs: Vec<(String, Option<String>)> = db::queries::list_course_attachments(&conn, &id)
        .unwrap()
        .into_iter()
        .map(|a| (a.name, a.lecture_id.as_deref().and_then(lecture_title)))
        .collect();
    pairs.sort();
    assert_eq!(
        pairs,
        vec![
            ("1. NAT01 – Espressioni con i numeri naturali (1).pdf".into(), Some("NAT01 – Espressioni con i numeri naturali (1)".into())),
            ("4. NAT04 – Espressioni con i numeri naturali (4).pdf".into(), Some("NAT04 – Espressioni con i numeri naturali (4)".into())),
            ("9. POT01 – Proprietà delle potenze (1).pdf".into(), Some("POT01 – Proprietà delle potenze (1)".into())),
        ]
    );
}

#[test]
fn resources_marked_done_survive_a_reimport() {
    let tmp = tempfile::tempdir().unwrap();
    let course = tmp.path().join("Course");
    fs::create_dir_all(&course).unwrap();
    touch(&course.join("01 Lesson.mp4"));
    touch(&course.join("01 Lesson.pdf"));
    touch(&course.join("02 Next.mp4"));
    touch(&course.join("02 Next.pdf"));

    let mut conn = db::open_in_memory().unwrap();
    let importer = Importer::new(Box::new(StubProber));
    let id = importer.import_course(&mut conn, None, &course).unwrap();
    let attachments = db::queries::list_course_attachments(&conn, &id).unwrap();
    assert!(attachments.iter().all(|a| !a.completed));
    let first = attachments.iter().find(|a| a.name == "01 Lesson.pdf").unwrap();
    db::queries::set_attachment_completed(&conn, &first.id, true).unwrap();
    // Marking twice is harmless; unmarking works.
    db::queries::set_attachment_completed(&conn, &first.id, true).unwrap();

    // Re-import (new course / attachment ids): the tick follows the file.
    let id = importer.import_course(&mut conn, None, &course).unwrap();
    let done: Vec<(String, bool)> = db::queries::list_course_attachments(&conn, &id)
        .unwrap()
        .into_iter()
        .map(|a| (a.name, a.completed))
        .collect();
    assert_eq!(done, vec![("01 Lesson.pdf".to_string(), true), ("02 Next.pdf".to_string(), false)]);

    let first = db::queries::list_course_attachments(&conn, &id).unwrap().remove(0);
    db::queries::set_attachment_completed(&conn, &first.id, false).unwrap();
    assert!(!db::queries::list_course_attachments(&conn, &id).unwrap()[0].completed);
}

#[test]
fn resources_paired_by_hand_stay_paired() {
    let tmp = tempfile::tempdir().unwrap();
    let course = tmp.path().join("Course");
    let (s1, s2) = (course.join("01 Basics"), course.join("02 More"));
    fs::create_dir_all(&s1).unwrap();
    fs::create_dir_all(&s2).unwrap();
    touch(&s1.join("01 Lesson.mp4"));
    touch(&s1.join("01 Lesson.pdf"));
    touch(&s1.join("cheatsheet.pdf"));
    touch(&s2.join("02 Next.mp4"));

    let mut conn = db::open_in_memory().unwrap();
    let importer = Importer::new(Box::new(StubProber));
    let id = importer.import_course(&mut conn, None, &course).unwrap();
    let detail = |conn: &db::Connection, id: &str| db::queries::get_course_detail(conn, id).unwrap().unwrap();
    let find = |conn: &db::Connection, id: &str, name: &str| {
        db::queries::list_course_attachments(conn, id).unwrap().into_iter().find(|a| a.name == name).unwrap()
    };
    let d = detail(&conn, &id);
    let (lesson, next) = (&d.sections[0].lectures[0], &d.sections[1].lectures[0]);
    let sheet = find(&conn, &id, "cheatsheet.pdf");
    assert!(!sheet.paired && sheet.lecture_id.is_none());
    assert_eq!(find(&conn, &id, "01 Lesson.pdf").lecture_id.as_deref(), Some(lesson.id.as_str()));

    // With a lecture of another section: it moves there, section and all.
    db::queries::pair_resource(&conn, &sheet.id, Some(&next.id)).unwrap();
    let sheet = find(&conn, &id, "cheatsheet.pdf");
    assert!(sheet.paired);
    assert_eq!(sheet.lecture_id.as_deref(), Some(next.id.as_str()));
    assert_eq!(sheet.section_id.as_deref(), Some(d.sections[1].id.as_str()));
    // With no lecture: off its guessed lecture, in its own section.
    let pdf = find(&conn, &id, "01 Lesson.pdf");
    db::queries::pair_resource(&conn, &pdf.id, None).unwrap();
    let pdf = find(&conn, &id, "01 Lesson.pdf");
    assert!(pdf.paired && pdf.lecture_id.is_none());
    assert_eq!(pdf.section_id.as_deref(), Some(d.sections[0].id.as_str()));
    // A lecture of another course is refused.
    assert!(db::queries::pair_resource(&conn, &pdf.id, Some("not-a-lecture")).is_err());

    // A re-import (new ids) keeps both.
    let stale = pdf.id.clone();
    let id = importer.import_course(&mut conn, None, &course).unwrap();
    // The old ids are gone: pairing them says so rather than doing nothing.
    assert!(db::queries::pair_resource(&conn, &stale, None).is_err());
    assert!(db::queries::unpair_resource(&conn, &stale).is_err());
    assert_eq!(db::queries::attachment_completed(&conn, &stale).unwrap(), None);
    let current = find(&conn, &id, "01 Lesson.pdf").id;
    assert_eq!(db::queries::attachment_completed(&conn, &current).unwrap(), Some(false));
    db::queries::set_attachment_completed(&conn, &current, true).unwrap();
    assert_eq!(db::queries::attachment_completed(&conn, &current).unwrap(), Some(true));
    let next_id = detail(&conn, &id).sections[1].lectures[0].id.clone();
    assert_eq!(find(&conn, &id, "cheatsheet.pdf").lecture_id, Some(next_id));
    assert!(find(&conn, &id, "01 Lesson.pdf").paired);

    // So does moving the folder.
    let moved = tmp.path().join("Moved");
    fs::rename(&course, &moved).unwrap();
    db::queries::relocate_course(&conn, &id, &course.to_string_lossy(), &moved.to_string_lossy()).unwrap();
    assert!(find(&conn, &id, "cheatsheet.pdf").paired);
    assert!(find(&conn, &id, "01 Lesson.pdf").paired);

    // Its lecture gone: back to the importer's guess.
    fs::remove_file(moved.join("02 More").join("02 Next.mp4")).unwrap();
    touch(&moved.join("02 More").join("03 Other.mp4"));
    let id = importer.import_course(&mut conn, None, &moved).unwrap();
    let sheet = find(&conn, &id, "cheatsheet.pdf");
    assert!(!sheet.paired && sheet.lecture_id.is_none());

    // Back to automatic.
    let pdf = find(&conn, &id, "01 Lesson.pdf");
    db::queries::unpair_resource(&conn, &pdf.id).unwrap();
    let pdf = find(&conn, &id, "01 Lesson.pdf");
    let lesson_id = detail(&conn, &id).sections[0].lectures[0].id.clone();
    assert!(!pdf.paired);
    assert_eq!(pdf.lecture_id, Some(lesson_id));
}

#[test]
fn a_long_subtitle_line_is_cut_round_its_first_match() {
    let tmp = tempfile::tempdir().unwrap();
    let course = tmp.path().join("K8s");
    fs::create_dir_all(&course).unwrap();
    touch(&course.join("001 Pods.mp4"));
    fs::write(
        course.join("001 Pods.srt"),
        "1\n00:00:05,000 --> 00:00:07,000\none two three four five six seven, Clusters: nine ten eleven twelve thirteen fourteen\n",
    )
    .unwrap();
    let mut conn = db::open_in_memory().unwrap();
    Importer::new(Box::new(StubProber)).import_course(&mut conn, None, &course).unwrap();
    let db = std::sync::Mutex::new(conn);
    deskemy_core::maintenance::reindex_subtitles(&db).unwrap();
    let conn = db.lock().unwrap();
    let hits = db::queries::subtitle_search(&conn, "clust", 10).unwrap();
    assert_eq!(hits[0].snippet, "…five six seven, [Clusters]: nine ten eleven twelve thirteen fourteen");
    let hits = db::queries::subtitle_search(&conn, "one fourt", 10).unwrap();
    assert_eq!(hits[0].snippet, "[one] two three four five six seven, Clusters: nine ten…");
}

#[test]
fn a_course_s_subtitle_cues_clear_without_touching_another_s() {
    let tmp = tempfile::tempdir().unwrap();
    let mut conn = db::open_in_memory().unwrap();
    let importer = Importer::new(Box::new(StubProber));
    let mut course = |name: &str, word: &str| {
        let dir = tmp.path().join(name);
        fs::create_dir_all(&dir).unwrap();
        touch(&dir.join("001 One.mp4"));
        fs::write(dir.join("001 One.srt"), format!("1\n00:00:01,000 --> 00:00:02,000\n{word} here\n\n2\n00:00:03,000 --> 00:00:04,000\n{word} again\n")).unwrap();
        importer.import_course(&mut conn, None, &dir).unwrap()
    };
    let a = course("A", "pangolin");
    let b = course("B", "quokka");
    let db = std::sync::Mutex::new(conn);
    assert_eq!(deskemy_core::maintenance::reindex_subtitles(&db).unwrap(), 4);
    let conn = db.lock().unwrap();
    assert_eq!(db::queries::subtitle_index_count(&conn).unwrap(), 4);
    db::queries::clear_course_subtitle_index(&conn, &a).unwrap();
    assert_eq!(db::queries::subtitle_index_count(&conn).unwrap(), 2);
    assert!(db::queries::subtitle_search(&conn, "pangolin", 10).unwrap().is_empty());
    assert_eq!(db::queries::subtitle_search(&conn, "quokka", 10).unwrap().len(), 2);
    // Deleting the other course clears its cues too.
    db::queries::delete_course(&conn, &b).unwrap();
    assert_eq!(db::queries::subtitle_index_count(&conn).unwrap(), 0);
    let left: i64 = conn.query_row("SELECT COUNT(*) FROM subtitle_cue_course", [], |r| r.get(0)).unwrap();
    assert_eq!(left, 0);
}

#[test]
fn import_progress_counts_up_to_every_video() {
    let tmp = tempfile::tempdir().unwrap();
    let course = tmp.path().join("Big");
    fs::create_dir_all(&course).unwrap();
    for i in 1..=9 {
        touch(&course.join(format!("{i:03} Lecture.mp4")));
    }
    let conn = db::open_in_memory().unwrap();
    let importer = Importer::new(Box::new(StubProber));
    let snap = importer.read_snapshot(&conn, &course).unwrap();
    let seen = std::sync::Mutex::new(Vec::new());
    let plan = importer.build(&course, &snap, true, |done, total| seen.lock().unwrap().push((done, total))).unwrap();
    assert_eq!(plan.lecture_count(), 9);
    let seen = seen.into_inner().unwrap();
    assert_eq!(seen.last(), Some(&(9, 9)));
    assert!(seen.windows(2).all(|w| w[0].0 <= w[1].0), "never goes back: {seen:?}");
}

#[test]
fn the_search_index_knows_when_it_is_out_of_step() {
    let tmp = tempfile::tempdir().unwrap();
    let course = tmp.path().join("K8s");
    fs::create_dir_all(&course).unwrap();
    touch(&course.join("001 Pods.mp4"));
    let mut conn = db::open_in_memory().unwrap();
    Importer::new(Box::new(StubProber)).import_course(&mut conn, None, &course).unwrap();
    assert!(db::queries::search_index_in_step(&conn).unwrap());
    conn.execute("DELETE FROM search_index WHERE kind = 'lecture'", []).unwrap();
    assert!(!db::queries::search_index_in_step(&conn).unwrap());
    db::queries::rebuild_search_index(&conn).unwrap();
    assert!(db::queries::search_index_in_step(&conn).unwrap());
}
