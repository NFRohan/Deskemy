//! Career tracks: create → add → reorder → remove → delete, with completion
//! aggregated over the member courses. Uses the stub prober on a scratch
//! library.

use deskemy_core::db::{self, queries};
use deskemy_core::importer::Importer;
use deskemy_core::media::stub::StubProber;
use std::fs;

#[test]
fn track_lifecycle_and_completion() {
    let tmp = tempfile::tempdir().unwrap();
    let mut conn = db::open_in_memory().unwrap();
    let importer = Importer::new(Box::new(StubProber));
    let mut import = |name: &str, lectures: usize| {
        let dir = tmp.path().join(name);
        fs::create_dir_all(&dir).unwrap();
        for i in 1..=lectures {
            fs::write(dir.join(format!("{i:03} Lecture.mp4")), b"x").unwrap();
        }
        importer.import_course(&mut conn, None, &dir).unwrap()
    };
    let linux = import("Linux", 2);
    let docker = import("Docker", 3);
    let k8s = import("Kubernetes", 1);

    let id = queries::create_track(&conn, "Platform", Some("Linux → Docker → K8s")).unwrap();
    for course in [&linux, &docker, &k8s] {
        queries::add_course_to_track(&conn, &id, course).unwrap();
    }
    // Adding twice is a no-op.
    queries::add_course_to_track(&conn, &id, &docker).unwrap();

    // Finish Linux.
    let linux_lectures = queries::get_course_detail(&conn, &linux).unwrap().unwrap();
    for l in linux_lectures.sections.iter().flat_map(|s| &s.lectures) {
        queries::set_completed(&conn, &l.id, true).unwrap();
    }

    let order = |conn: &db::Connection| -> Vec<String> {
        let t = queries::get_track(conn, &id).unwrap().unwrap();
        t.courses.into_iter().map(|c| c.title).collect()
    };
    assert_eq!(order(&conn), ["Linux", "Docker", "Kubernetes"]);

    let list = queries::list_tracks(&conn).unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!((list[0].course_count, list[0].completed_lectures, list[0].total_lectures), (3, 2, 6));

    // Move Kubernetes up one.
    queries::reorder_track_courses(&conn, &id, &[linux.clone(), k8s.clone(), docker.clone()]).unwrap();
    assert_eq!(order(&conn), ["Linux", "Kubernetes", "Docker"]);

    queries::remove_course_from_track(&conn, &id, &k8s).unwrap();
    assert_eq!(order(&conn), ["Linux", "Docker"]);

    queries::update_track(&conn, &id, "Platform Engineering", None).unwrap();
    let t = queries::get_track(&conn, &id).unwrap().unwrap();
    assert_eq!((t.name.as_str(), t.description), ("Platform Engineering", None));

    // Deleting the track drops only the grouping.
    queries::delete_track(&conn, &id).unwrap();
    assert!(queries::get_track(&conn, &id).unwrap().is_none());
    assert!(queries::list_tracks(&conn).unwrap().is_empty());
    assert_eq!(queries::list_course_summaries(&conn).unwrap().len(), 3);
    let members: i64 = conn.query_row("SELECT COUNT(*) FROM track_courses", [], |r| r.get(0)).unwrap();
    assert_eq!(members, 0);
}

#[test]
fn tracks_are_listed_by_when_they_were_last_used() {
    let conn = db::open_in_memory().unwrap();
    let names = |conn: &db::Connection| -> Vec<String> {
        queries::list_tracks(conn).unwrap().into_iter().map(|t| t.name).collect()
    };
    let at = |id: &str, t: i64| {
        conn.execute("UPDATE tracks SET created_at = ?2, last_used_at = ?2 WHERE id = ?1", (id, t)).unwrap();
    };
    let backend = queries::create_track(&conn, "Backend", None).unwrap();
    let devops = queries::create_track(&conn, "DevOps", None).unwrap();
    let data = queries::create_track(&conn, "Data", None).unwrap();
    at(&backend, 100);
    at(&devops, 200);
    at(&data, 300);
    // The newest at the top, not the bottom.
    assert_eq!(names(&conn), ["Data", "DevOps", "Backend"]);

    // Opening one brings it up.
    queries::touch_track(&conn, &backend).unwrap();
    assert_eq!(names(&conn), ["Backend", "Data", "DevOps"]);
}

#[test]
fn a_study_plan_measures_the_day_from_its_start() {
    let tmp = tempfile::tempdir().unwrap();
    let mut conn = db::open_in_memory().unwrap();
    let importer = Importer::new(Box::new(StubProber));
    let mut import = |name: &str, lectures: usize| {
        let dir = tmp.path().join(name);
        fs::create_dir_all(&dir).unwrap();
        for i in 1..=lectures {
            fs::write(dir.join(format!("{i:03} {name} {i}.mp4")), b"x").unwrap();
        }
        importer.import_course(&mut conn, None, &dir).unwrap()
    };
    let linux = import("Linux", 3);
    let docker = import("Docker", 2);
    let k8s = import("Kubernetes", 1);
    // Ten minutes a lecture.
    conn.execute("UPDATE lectures SET duration = 600", []).unwrap();
    let id = queries::create_track(&conn, "Platform", None).unwrap();
    queries::add_course_to_track(&conn, &id, &linux).unwrap();
    queries::add_course_to_track(&conn, &id, &docker).unwrap();
    let today: String = conn.query_row("SELECT date('now','localtime')", [], |r| r.get(0)).unwrap();
    let plan = |conn: &db::Connection| queries::get_track(conn, &id).unwrap().unwrap().plan;
    let lectures = |course: &str| -> Vec<String> {
        let c = queries::get_course_detail(&conn, course).unwrap().unwrap();
        c.sections.iter().flat_map(|s| &s.lectures).map(|l| l.id.clone()).collect()
    };

    // No plan, nothing noted.
    assert_eq!(plan(&conn), None);
    queries::note_plan_day(&conn).unwrap();
    assert_eq!(plan(&conn), None);

    // A plan starts its day now: 5 lectures, 50 minutes left.
    queries::set_track_target(&conn, &id, Some("2099-01-01")).unwrap();
    let p = plan(&conn).unwrap();
    assert_eq!((p.target_date.as_str(), p.day.as_deref(), p.day_left, p.day_lectures), ("2099-01-01", Some(today.as_str()), 3000.0, 5));
    assert!(queries::list_tracks(&conn).unwrap()[0].plan.is_some());

    // Ticking one off leaves the day's start alone: that's what today is
    // measured against.
    queries::set_completed(&conn, &lectures(&linux)[0], true).unwrap();
    assert_eq!(plan(&conn).unwrap().day_left, 3000.0);

    // A new day starts from what's left then.
    conn.execute("UPDATE tracks SET plan_day = '2000-01-01'", []).unwrap();
    queries::save_progress(&conn, &lectures(&linux)[1], 30.0, false).unwrap();
    let p = plan(&conn).unwrap();
    assert_eq!((p.day.as_deref(), p.day_left, p.day_lectures), (Some(today.as_str()), 2400.0, 4));

    // A course added today joins the day's start; taken out, it leaves it.
    queries::add_course_to_track(&conn, &id, &k8s).unwrap();
    assert_eq!((plan(&conn).unwrap().day_left, plan(&conn).unwrap().day_lectures), (3000.0, 5));
    queries::remove_course_from_track(&conn, &id, &k8s).unwrap();
    assert_eq!((plan(&conn).unwrap().day_left, plan(&conn).unwrap().day_lectures), (2400.0, 4));

    // A new date keeps the day's start: what was watched today still counts.
    queries::set_completed(&conn, &lectures(&linux)[1], true).unwrap();
    queries::set_track_target(&conn, &id, Some("2099-06-01")).unwrap();
    let p = plan(&conn).unwrap();
    assert_eq!((p.target_date.as_str(), p.day_left), ("2099-06-01", 2400.0));

    // The lectures left, in the track's order.
    let left: Vec<String> = queries::track_lectures_left(&conn, &id, 10).unwrap().into_iter().map(|l| l.title).collect();
    assert_eq!(left.len(), 3);
    assert!(left[0].contains("Linux 3") && left[1].contains("Docker 1") && left[2].contains("Docker 2"), "{left:?}");
    assert_eq!(queries::track_lectures_left(&conn, &id, 1).unwrap().len(), 1);

    // The days a lecture of it was finished: today's.
    assert_eq!(queries::track_done_days(&conn, &id, 0).unwrap(), [today.clone()]);
    assert!(queries::track_done_days(&conn, &id, i64::MAX).unwrap().is_empty());

    // No plan: nothing kept.
    queries::set_track_target(&conn, &id, None).unwrap();
    assert_eq!(plan(&conn), None);
    let day: Option<String> = conn.query_row("SELECT plan_day FROM tracks", [], |r| r.get(0)).unwrap();
    assert_eq!(day, None);
}

#[test]
fn a_plan_s_day_survives_deleting_or_reimporting_a_course_and_rewatching() {
    let tmp = tempfile::tempdir().unwrap();
    let mut conn = db::open_in_memory().unwrap();
    let importer = Importer::new(Box::new(StubProber));
    let dir = |name: &str, lectures: usize| {
        let dir = tmp.path().join(name);
        fs::create_dir_all(&dir).unwrap();
        for i in 1..=lectures {
            fs::write(dir.join(format!("{i:03} {name} {i}.mp4")), b"x").unwrap();
        }
        dir
    };
    let linux_dir = dir("Linux", 3);
    let linux = importer.import_course(&mut conn, None, &linux_dir).unwrap();
    let docker = importer.import_course(&mut conn, None, &dir("Docker", 2)).unwrap();
    conn.execute("UPDATE lectures SET duration = 600", []).unwrap();
    let id = queries::create_track(&conn, "Platform", None).unwrap();
    queries::add_course_to_track(&conn, &id, &linux).unwrap();
    queries::add_course_to_track(&conn, &id, &docker).unwrap();
    queries::set_track_target(&conn, &id, Some("2099-01-01")).unwrap();
    let plan = |conn: &db::Connection| {
        let p = queries::get_track(conn, &id).unwrap().unwrap().plan.unwrap();
        (p.day_left, p.day_lectures)
    };
    assert_eq!(plan(&conn), (3000.0, 5));

    // One lecture watched: the day's start stays, what's left drops.
    let first = queries::get_course_detail(&conn, &linux).unwrap().unwrap().sections[0].lectures[0].id.clone();
    queries::set_completed(&conn, &first, true).unwrap();
    assert_eq!(plan(&conn), (3000.0, 5));

    // Re-importing the course (same lectures, its progress kept) leaves the
    // day's start alone: what was watched still counts.
    importer.import_course(&mut conn, None, &linux_dir).unwrap();
    conn.execute("UPDATE lectures SET duration = 600 WHERE duration IS NULL", []).unwrap();
    let left: f64 = queries::get_track(&conn, &id).unwrap().unwrap().courses.iter().map(|c| c.remaining_seconds).sum();
    let (start, _) = plan(&conn);
    assert_eq!(start - left, 600.0, "watched today: one lecture");

    // Deleting a course from the library takes what was left of it out of
    // the day's start: it isn't counted as watched.
    queries::delete_course(&conn, &docker).unwrap();
    let left: f64 = queries::get_track(&conn, &id).unwrap().unwrap().courses.iter().map(|c| c.remaining_seconds).sum();
    let (start, lectures) = plan(&conn);
    assert_eq!((start - left, lectures), (600.0, 3));

    // A finished lecture keeps the day it was finished on when it's
    // watched again (or ticked again).
    conn.execute("UPDATE progress SET completed_at = 86400", []).unwrap();
    let lecture = queries::get_course_detail(&conn, &linux).unwrap().unwrap().sections[0].lectures[0].id.clone();
    queries::save_progress(&conn, &lecture, 42.0, false).unwrap();
    queries::save_progress(&conn, &lecture, 600.0, true).unwrap();
    queries::set_completed(&conn, &lecture, true).unwrap();
    let at: Option<i64> = conn.query_row("SELECT completed_at FROM progress WHERE lecture_id = ?1", [&lecture], |r| r.get(0)).unwrap();
    assert_eq!(at, Some(86400));
    // Its day: one day into 1970, in local time.
    let day: String = conn.query_row("SELECT date(86400, 'unixepoch', 'localtime')", [], |r| r.get(0)).unwrap();
    assert_eq!(queries::track_done_days(&conn, &id, 0).unwrap(), [day]);
    // Unticked, it's no longer finished on any day.
    queries::set_completed(&conn, &lecture, false).unwrap();
    assert!(queries::track_done_days(&conn, &id, 0).unwrap().is_empty());
}

#[test]
fn resume_lecture_picks_as_the_course_page_does() {
    let tmp = tempfile::tempdir().unwrap();
    let mut conn = db::open_in_memory().unwrap();
    let dir = tmp.path().join("Linux");
    fs::create_dir_all(&dir).unwrap();
    for i in 1..=3 {
        fs::write(dir.join(format!("{i:03} Linux {i}.mp4")), b"x").unwrap();
    }
    let course = Importer::new(Box::new(StubProber)).import_course(&mut conn, None, &dir).unwrap();
    let ids: Vec<String> = queries::get_course_detail(&conn, &course).unwrap().unwrap().sections[0]
        .lectures
        .iter()
        .map(|l| l.id.clone())
        .collect();
    let pick = |conn: &db::Connection| queries::resume_lecture(conn, &course).unwrap().map(|(id, _, left_off)| (id, left_off));
    // Nothing yet: the first.
    assert_eq!(pick(&conn), Some((ids[0].clone(), false)));
    // The first done: the first unfinished.
    queries::set_completed(&conn, &ids[0], true).unwrap();
    assert_eq!(pick(&conn), Some((ids[1].clone(), false)));
    // Left off somewhere: there.
    queries::set_last_lecture(&conn, &course, &ids[2]).unwrap();
    assert_eq!(pick(&conn), Some((ids[2].clone(), true)));
    // All done and nowhere left off: the first.
    conn.execute("UPDATE courses SET last_lecture_id = NULL", []).unwrap();
    for id in &ids {
        queries::set_completed(&conn, id, true).unwrap();
    }
    assert_eq!(pick(&conn), Some((ids[0].clone(), false)));
}
