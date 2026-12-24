//! The course page — header, curriculum and resources — as the Tauri app's
//! `routes/course/[id]/+page.svelte`.

use crate::course_panel::model;
use crate::dialogs::{self, Ask, Picked};
use crate::library::{format_duration, pct};
use crate::session::Db;
use crate::settings::{self, Config};
use crate::tracks::clock;
use crate::{AppWindow, Course, CurriculumLecture, CurriculumSection, Nav, PairRow, ResourceGroup, ResourceItem};
use deskemy_core::courses;
use deskemy_core::db::queries;
use deskemy_core::domain::{Attachment, CourseDetail, Lecture, Section};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;

/// The lecture "Resume" / "Start" opens: where the course was left off, else
/// the first unfinished playable one, else the first.
pub fn next_lecture(c: &CourseDetail) -> Option<&Lecture> {
    let all = || c.sections.iter().flat_map(|s| s.lectures.iter());
    c.last_lecture_id
        .as_deref()
        .and_then(|id| all().find(|l| l.id == id))
        .or_else(|| all().find(|l| !l.completed && l.playable))
        .or_else(|| all().next())
}

/// "3/12 · 1h 5m" — done / total, plus the known duration if any.
pub fn section_meta(s: &Section) -> String {
    let done = s.lectures.iter().filter(|l| l.completed).count();
    let known: Vec<f64> = s.lectures.iter().filter_map(|l| l.duration).collect();
    let mut meta = format!("{done}/{}", s.lectures.len());
    if !known.is_empty() {
        meta += &format!(" · {}", format_duration(Some(known.iter().sum())));
    }
    meta
}

/// Resources keyed by lecture id (or section id), for the curriculum.
pub type ResourceMap<'a> = HashMap<String, Vec<&'a Attachment>>;

/// The file name of `path`, or `fallback`.
fn file_name(path: &str, fallback: &str) -> String {
    std::path::Path::new(path).file_name().map_or_else(|| fallback.to_string(), |n| n.to_string_lossy().into_owned())
}

/// Where a section resource sits among the lectures by its number: a flat
/// `003 …` is its own item, so it follows the lecture before it (`Before(3)`);
/// a dotted `16.1 …` is Udemy's "lecture 16's first resource", so it goes
/// with lecture 16 (`With(16)`).
#[derive(Debug, PartialEq)]
enum Slot {
    Before(i64),
    With(i64),
}

/// The number a file name starts with, and whether `.digit` follows it.
/// Only a number at the very start counts — the same rule for lectures and
/// resources (`Python 3 basics.mp4` isn't lecture 3).
fn leading(path: &str, fallback: &str) -> Option<(i64, bool)> {
    let name = file_name(path, fallback);
    let t = name.trim_start();
    let digits = t.bytes().take_while(u8::is_ascii_digit).count();
    let n: i64 = t.get(..digits)?.parse().ok()?;
    let rest = &t.as_bytes()[digits..];
    Some((n, rest.first() == Some(&b'.') && rest.get(1).is_some_and(u8::is_ascii_digit)))
}

fn slot(path: &str, fallback: &str) -> Option<Slot> {
    leading(path, fallback).map(|(n, dotted)| if dotted { Slot::With(n) } else { Slot::Before(n) })
}

/// How far past a section's last lecture number a resource may be numbered
/// and still count as one of its items (an article after the last lecture);
/// beyond that it's some other number — a year, "100 Days of …".
const SLOT_REACH: i64 = 3;

/// Resources to show inside the curriculum: per lecture, and per section
/// for the section's resources that belong to no one lecture. Course-wide
/// resources stay in the Resources list.
///
/// A section resource numbered like the lectures sits in lecture order rather
/// than at the end of the section: Udemy's article pages (`003 Configuring
/// Git.html` between `002` and `004`) under the lecture before them, and its
/// per-lecture resources (`16.1 Processes and Jobs.html`) under lecture 16.
/// One numbered before every lecture, or unnumbered, stays at the end. One
/// paired by hand stays where it was put.
pub fn inline_resources<'a>(sections: &[Section], attachments: &'a [Attachment]) -> (ResourceMap<'a>, ResourceMap<'a>) {
    let (mut by_lecture, mut by_section): (ResourceMap, ResourceMap) = Default::default();
    let numbered: HashMap<&str, Vec<(i64, &str)>> = sections
        .iter()
        .map(|s| {
            let lectures = s
                .lectures
                .iter()
                .filter_map(|l| Some((leading(&l.file_path, &l.title)?.0, l.id.as_str())))
                .collect();
            (s.id.as_str(), lectures)
        })
        .collect();
    for a in attachments {
        match (a.lecture_id.as_deref(), a.section_id.as_deref()) {
            (Some(lecture), _) => by_lecture.entry(lecture.to_string()).or_default().push(a),
            (None, Some(section)) if a.paired => by_section.entry(section.to_string()).or_default().push(a),
            (None, Some(section)) => {
                let before = slot(&a.file_path, &a.name).and_then(|slot| {
                    let lectures = numbered.get(section)?;
                    let last = lectures.iter().map(|(m, _)| *m).max()?;
                    let (Slot::Before(n) | Slot::With(n)) = slot;
                    if n > last + SLOT_REACH {
                        return None;
                    }
                    let fits = |m: i64| match slot {
                        Slot::Before(n) => m < n,
                        Slot::With(n) => m <= n,
                    };
                    lectures.iter().filter(|(m, _)| fits(*m)).max_by_key(|(m, _)| *m).map(|(_, id)| *id)
                });
                match before {
                    Some(lecture) => by_lecture.entry(lecture.to_string()).or_default().push(a),
                    None => by_section.entry(section.to_string()).or_default().push(a),
                }
            }
            (None, None) => {}
        }
    }
    (by_lecture, by_section)
}

/// "2 / 5 resources done", or "" for a course without resources.
pub fn resources_summary(attachments: &[Attachment]) -> String {
    if attachments.is_empty() {
        return String::new();
    }
    let done = attachments.iter().filter(|a| a.completed).count();
    let word = if attachments.len() == 1 { "resource" } else { "resources" };
    format!("{done} / {} {word} done", attachments.len())
}

/// A resource as a curriculum / Resources row.
pub fn resource_item(a: &Attachment) -> ResourceItem {
    ResourceItem {
        id: a.id.clone().into(),
        name: a.name.clone().into(),
        kind: a.kind.clone().unwrap_or_default().into(),
        path: a.file_path.clone().into(),
        done: a.completed,
    }
}

/// Resources grouped by section in curriculum order, then "Course-wide".
pub fn resource_groups<'a>(c: &CourseDetail, attachments: &'a [Attachment]) -> Vec<(String, Vec<&'a Attachment>)> {
    let mut groups: Vec<(String, Vec<&Attachment>)> = c
        .sections
        .iter()
        .map(|s| {
            let items = attachments.iter().filter(|a| a.section_id.as_deref() == Some(s.id.as_str())).collect();
            (s.title.clone(), items)
        })
        .filter(|(_, items): &(String, Vec<&Attachment>)| !items.is_empty())
        .collect();
    let loose: Vec<&Attachment> = attachments.iter().filter(|a| a.section_id.is_none()).collect();
    if !loose.is_empty() {
        groups.push(("Course-wide".into(), loose));
    }
    groups
}

/// Up to five of the library's tags (`all`, most used first) matching what's
/// typed, leaving out the course's own: those starting with it first, then
/// those containing it. Nothing typed, nothing offered.
pub fn tag_suggestions(typed: &str, all: &[String], mine: &[String]) -> Vec<String> {
    let typed = typed.trim().to_lowercase();
    if typed.is_empty() {
        return Vec::new();
    }
    let free = |t: &&String| !mine.iter().any(|m| m.eq_ignore_ascii_case(t));
    let (starts, contains): (Vec<&String>, Vec<&String>) = all
        .iter()
        .filter(free)
        .filter(|t| t.to_lowercase().contains(&typed))
        .partition(|t| t.to_lowercase().starts_with(&typed));
    starts.into_iter().chain(contains).take(5).cloned().collect()
}

/// A course's page on the web, from what was typed: a web address, given
/// https:// when it has no scheme. None when it isn't one (only http and
/// https open, never a file or a program).
pub fn homepage(typed: &str) -> Option<String> {
    let typed = typed.trim();
    let url = if typed.contains("://") { typed.to_string() } else { format!("https://{typed}") };
    let (scheme, rest) = url.split_once("://")?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    // A host name (a.b), maybe with a port: not a drive or a path.
    let (name, port) = host.split_once(':').unwrap_or((host, "0"));
    let named = name.contains('.') && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
    let web = matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https");
    (web && named && port.parse::<u16>().is_ok() && !typed.contains(char::is_whitespace)).then_some(url)
}

/// A homepage as shown: the site's name (its host, without "www.").
pub fn homepage_label(url: &str) -> String {
    let bare = url.split_once("://").map_or(url, |(_, rest)| rest);
    let host = bare.split(['/', '?', '#']).next().unwrap_or_default();
    host.strip_prefix("www.").unwrap_or(host).to_string()
}

/// How much of a section's ring is drawn: rounded down, so it closes only
/// once every lecture is done (199 of 200 is 99, not 100).
pub fn ring_percent(done: usize, total: usize) -> i32 {
    (done * 100).checked_div(total).unwrap_or(0) as i32
}

/// "4 lectures · 45m": how many, and how long when known.
pub fn section_summary(s: &Section) -> String {
    let n = s.lectures.len();
    let mut text = format!("{n} {}", if n == 1 { "lecture" } else { "lectures" });
    let known: Vec<f64> = s.lectures.iter().filter_map(|l| l.duration).collect();
    if !known.is_empty() {
        text += &format!(" · {}", format_duration(Some(known.iter().sum())));
    }
    text
}

/// A tag as typed, or as the library already spells it.
pub fn spelled_as_used(typed: &str, all: &[String]) -> String {
    let typed = typed.trim();
    all.iter().find(|t| t.eq_ignore_ascii_case(typed)).cloned().unwrap_or_else(|| typed.to_string())
}

/// The lecture a resource is shown with: where the curriculum puts it with
/// "keep videos and resources together", else its own (guessed or paired).
pub fn shown_with<'a>(c: &'a CourseDetail, attachments: &[Attachment], id: &str, inline: bool) -> Option<&'a Lecture> {
    let lecture_id = if inline {
        let (by_lecture, _) = inline_resources(&c.sections, attachments);
        by_lecture.into_iter().find(|(_, list)| list.iter().any(|a| a.id == id)).map(|(lecture, _)| lecture)
    } else {
        attachments.iter().find(|a| a.id == id)?.lecture_id.clone()
    }?;
    c.sections.iter().flat_map(|s| s.lectures.iter()).find(|l| l.id == lecture_id)
}

/// The pairing dialog's line on where a resource is now.
pub fn pair_where(paired: bool, lecture: Option<&Lecture>) -> String {
    let with = lecture.map_or_else(|| "no lecture".to_string(), |l| format!("“{}”", l.title));
    if paired {
        format!("Paired by you with {with}.")
    } else {
        format!("Placed automatically with {with}.")
    }
}

/// The pairing dialog's lecture list: each section's heading, then its
/// lectures. A filter keeps the lectures whose title has it, or every lecture
/// of a section whose title has it.
pub fn pair_rows(c: &CourseDetail, query: &str, current: Option<&str>) -> Vec<PairRow> {
    let query = query.trim().to_lowercase();
    let has = |title: &str| title.to_lowercase().contains(&query);
    let mut rows = Vec::new();
    for s in &c.sections {
        let lectures: Vec<&Lecture> = s.lectures.iter().filter(|l| has(&s.title) || has(&l.title)).collect();
        if lectures.is_empty() {
            continue;
        }
        rows.push(PairRow { id: "".into(), title: s.title.clone().into(), heading: true, current: false });
        rows.extend(lectures.into_iter().map(|l| PairRow {
            id: l.id.clone().into(),
            title: l.title.clone().into(),
            heading: false,
            current: current == Some(l.id.as_str()),
        }));
    }
    rows
}

/// The open course's state (UI thread only).
pub struct CoursePage {
    db: Db,
    config: Config,
    /// Where covers are stored (None without a data directory).
    thumbs_dir: Option<PathBuf>,
    id: RefCell<Option<String>>,
    expanded: RefCell<HashSet<String>>,
    image: RefCell<Option<(String, slint::Image)>>,
    pairing: RefCell<Option<Pairing>>,
}

/// The pairing dialog's resource, the lecture it's with now, and the course
/// it lists (loaded once; the filter narrows it as you type).
struct Pairing {
    resource: String,
    current: Option<String>,
    course: CourseDetail,
}

impl CoursePage {
    pub fn new(db: Db, config: Config, thumbs_dir: Option<PathBuf>) -> Rc<Self> {
        Rc::new(CoursePage {
            db,
            config,
            thumbs_dir,
            id: RefCell::new(None),
            expanded: RefCell::new(HashSet::new()),
            image: RefCell::new(None),
            pairing: RefCell::new(None),
        })
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, deskemy_core::db::Connection> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn id(&self) -> Option<String> {
        self.id.borrow().clone()
    }

    /// Open a course's page, recording the visit (it counts as recently
    /// opened, as in the Tauri app).
    pub fn open(&self, ui: &AppWindow, course_id: &str) {
        if let Err(e) = queries::touch_opened(&self.conn(), course_id) {
            tracing::warn!(error = %e, "touch opened");
        }
        self.show_at(ui, course_id, None);
    }

    /// Open a course's page at one of its sections (a search hit): expanded
    /// and scrolled into view.
    pub fn open_section(&self, ui: &AppWindow, course_id: &str, section_id: &str) {
        if let Err(e) = queries::touch_opened(&self.conn(), course_id) {
            tracing::warn!(error = %e, "touch opened");
        }
        self.show_at(ui, course_id, Some(section_id));
        ui.global::<Course>().set_reveal(section_id.into());
    }

    /// Show a course, with the section holding its next lecture expanded,
    /// without recording a visit.
    pub fn show(&self, ui: &AppWindow, course_id: &str) {
        self.show_at(ui, course_id, None);
    }

    /// Show a course with `section` expanded, or else the one holding its
    /// next lecture.
    fn show_at(&self, ui: &AppWindow, course_id: &str, section: Option<&str>) {
        crate::history::visit(crate::history::Place::Course(course_id.to_string()));
        *self.id.borrow_mut() = Some(course_id.to_string());
        *self.pairing.borrow_mut() = None;
        let detail = queries::get_course_detail(&self.conn(), course_id).ok().flatten();
        let open = section.map(str::to_string).or_else(|| {
            let c = detail.as_ref()?;
            let next = next_lecture(c)?.id.clone();
            c.sections.iter().find(|s| s.lectures.iter().any(|l| l.id == next)).map(|s| s.id.clone())
        });
        *self.expanded.borrow_mut() = open.into_iter().collect();

        let title = detail.as_ref().map_or_else(|| "Course".into(), |c| c.title.clone());
        ui.global::<Course>().set_scroll_y(0.0);
        ui.global::<Course>().set_tag_suggestions(model(Vec::new()));
        let nav = ui.global::<Nav>();
        nav.set_page("course".into());
        nav.set_crumbs(model(vec!["Library".into(), title.into()]));
        nav.set_crumb_targets(model(vec!["library".into(), "".into()]));
        self.render(ui, detail);
    }

    /// Re-read and redraw the open course (after watching, or an edit).
    pub fn refresh(&self, ui: &AppWindow) {
        let Some(id) = self.id() else { return };
        let detail = queries::get_course_detail(&self.conn(), &id).ok().flatten();
        self.render(ui, detail);
    }

    fn render(&self, ui: &AppWindow, detail: Option<CourseDetail>) {
        let page = ui.global::<Course>();
        let Some(c) = detail else {
            page.set_found(false);
            return;
        };
        let (attachments, tags, site) = {
            let conn = self.conn();
            (
                queries::list_course_attachments(&conn, &c.id).unwrap_or_default(),
                queries::tags_for_course(&conn, &c.id).unwrap_or_default(),
                queries::course_homepage(&conn, &c.id).ok().flatten().unwrap_or_default(),
            )
        };
        let lectures: Vec<&Lecture> = c.sections.iter().flat_map(|s| s.lectures.iter()).collect();
        let done = lectures.iter().filter(|l| l.completed).count() as i64;
        let next = next_lecture(&c).map(|l| l.id.clone());
        let expanded = self.expanded.borrow();

        page.set_found(true);
        page.set_id(c.id.clone().into());
        page.set_title(c.title.clone().into());
        page.set_favorite(c.is_favorite);
        page.set_missing(c.scan_status == "Missing" || c.scan_status == "Error");
        page.set_tags(model(tags.into_iter().map(Into::into).collect()));
        page.set_homepage_label(homepage_label(&site).into());
        page.set_homepage(site.into());
        page.set_done(done as i32);
        page.set_total(lectures.len() as i32);
        page.set_percent(pct(done, lectures.len() as i64));
        page.set_duration(c.total_duration.map(|d| format!("{} total", format_duration(Some(d)))).unwrap_or_default().into());
        page.set_next(next.clone().unwrap_or_default().into());
        page.set_next_title(next_lecture(&c).map(|l| l.title.clone()).unwrap_or_default().into());
        page.set_next_label(if done > 0 { "Resume Lecture" } else { "Start Course" }.into());
        page.set_resources_summary(resources_summary(&attachments).into());
        let inline = settings::lock(&self.config).resources_inline;
        let (by_lecture, by_section) =
            if inline { inline_resources(&c.sections, &attachments) } else { (HashMap::new(), HashMap::new()) };
        let items = |list: Option<&Vec<&Attachment>>| {
            model(list.map(|l| l.iter().map(|a| resource_item(a)).collect()).unwrap_or_default())
        };

        let (image, has) = self.thumbnail(c.thumbnail_path.as_deref());
        page.set_thumbnail(image);
        page.set_has_thumbnail(has);

        page.set_sections(model(
            c.sections
                .iter()
                .enumerate()
                .map(|(i, s)| CurriculumSection {
                    id: s.id.clone().into(),
                    title: s.title.clone().into(),
                    meta: section_meta(s).into(),
                    number: i as i32 + 1,
                    done: s.lectures.iter().filter(|l| l.completed).count() as i32,
                    count: s.lectures.len() as i32,
                    summary: section_summary(s).into(),
                    ring: crate::stats_page::arc(
                        ring_percent(s.lectures.iter().filter(|l| l.completed).count(), s.lectures.len()),
                        24.0,
                        21.0,
                    )
                    .into(),
                    expanded: expanded.contains(&s.id),
                    loose: items(by_section.get(s.id.as_str())),
                    lectures: model(
                        s.lectures
                            .iter()
                            .map(|l| CurriculumLecture {
                                id: l.id.clone().into(),
                                title: l.title.clone().into(),
                                duration: l.duration.map(clock).unwrap_or_default().into(),
                                completed: l.completed,
                                playable: l.playable,
                                next: next.as_deref() == Some(l.id.as_str()),
                                resources: items(by_lecture.get(l.id.as_str())),
                            })
                            .collect(),
                    ),
                })
                .collect(),
        ));
        page.set_resources(model(
            resource_groups(&c, &attachments)
                .into_iter()
                .map(|(title, items)| ResourceGroup {
                    title: title.into(),
                    items: model(
                        items
                            .into_iter()
                            .map(resource_item)
                            .collect(),
                    ),
                })
                .collect(),
        ));
    }

    fn thumbnail(&self, path: Option<&str>) -> (slint::Image, bool) {
        let Some(path) = path else { return (slint::Image::default(), false) };
        let mut cached = self.image.borrow_mut();
        if let Some((p, image)) = cached.as_ref() {
            if p == path {
                return (image.clone(), true);
            }
        }
        let image = crate::library::load_image(path);
        *cached = Some((path.to_string(), image.clone()));
        (image, true)
    }

    pub fn toggle_section(&self, ui: &AppWindow, id: &str) {
        {
            let mut expanded = self.expanded.borrow_mut();
            if !expanded.remove(id) {
                expanded.insert(id.to_string());
            }
        }
        self.refresh(ui);
    }

    /// The course's folder, in the file manager.
    pub fn open_folder(&self) {
        let Some(id) = self.id() else { return };
        match queries::course_folder(&self.conn(), &id) {
            Ok(Some(folder)) => crate::platform::open_file(&folder),
            Ok(None) => {}
            Err(e) => tracing::warn!(error = %e, "course folder"),
        }
    }

    pub fn toggle_favorite(&self, ui: &AppWindow) {
        let Some(id) = self.id() else { return };
        let favorite = !ui.global::<Course>().get_favorite();
        if let Err(e) = queries::set_favorite(&self.conn(), &id, favorite) {
            tracing::warn!(error = %e, "set favorite");
        }
        self.refresh(ui);
    }

    pub fn add_tag(&self, ui: &AppWindow, tag: &str) {
        let Some(id) = self.id() else { return };
        let conn = self.conn();
        // A tag already in use keeps its spelling: "devops" adds "DevOps".
        let tag = spelled_as_used(tag, &queries::all_tags(&conn).unwrap_or_default());
        if let Err(e) = queries::add_tag(&conn, &id, &tag) {
            tracing::warn!(error = %e, "add tag");
        }
        drop(conn);
        self.refresh(ui);
    }

    /// Set the course's page on the web from what was typed ("" clears it).
    /// False when it isn't a web address: the field keeps the text.
    pub fn set_homepage(&self, ui: &AppWindow, typed: &str) -> bool {
        let Some(id) = self.id() else { return false };
        let url = match typed.trim() {
            "" => None,
            typed => match homepage(typed) {
                Some(url) => Some(url),
                None => return false,
            },
        };
        if let Err(e) = queries::set_course_homepage(&self.conn(), &id, url.as_deref()) {
            tracing::warn!(error = %e, "set homepage");
            return false;
        }
        self.refresh(ui);
        true
    }

    /// The course's page on the web, in the browser.
    pub fn open_homepage(&self) {
        let Some(id) = self.id() else { return };
        let url = queries::course_homepage(&self.conn(), &id).ok().flatten();
        if let Some(url) = url.as_deref().and_then(homepage) {
            crate::platform::open_url(&url);
        }
    }

    /// The tag field changed: offer the library's tags that match.
    pub fn type_tag(&self, ui: &AppWindow, typed: &str) {
        let Some(id) = self.id() else { return };
        let suggestions = {
            let conn = self.conn();
            let all = queries::all_tags(&conn).unwrap_or_default();
            let mine = queries::tags_for_course(&conn, &id).unwrap_or_default();
            tag_suggestions(typed, &all, &mine)
        };
        ui.global::<Course>().set_tag_suggestions(model(suggestions.into_iter().map(Into::into).collect()));
    }

    pub fn remove_tag(&self, ui: &AppWindow, tag: &str) {
        let Some(id) = self.id() else { return };
        if let Err(e) = queries::remove_tag(&self.conn(), &id, tag) {
            tracing::warn!(error = %e, "remove tag");
        }
        self.refresh(ui);
    }

    /// Upload a cover from an image file.
    /// `changed` runs once a file was chosen.
    pub fn pick_cover(self: &Rc<Self>, ui: &AppWindow, changed: impl FnOnce(&AppWindow) + 'static) {
        let page = self.clone();
        dialogs::ask(ui, Ask::Image, "Choose a course cover", move |ui, picked| match picked {
            Picked::Chosen(file) => {
                page.cover_from(ui, &file);
                changed(ui);
            }
            Picked::Cancelled => {}
            Picked::Unavailable(why) => ui.global::<Course>().set_cover_error(why.into()),
        });
    }

    fn cover_from(&self, ui: &AppWindow, file: &std::path::Path) {
        let ext = file.extension().and_then(|e| e.to_str()).map(str::to_owned);
        let stored = std::fs::read(file)
            .map_err(|e| format!("{}: {e}", file.display()))
            .and_then(|bytes| self.store_cover(&bytes, ext.as_deref()));
        self.cover_done(ui, stored);
    }

    /// Use the image on the clipboard as the cover (Ctrl+V in the editor).
    pub fn paste_cover(&self, ui: &AppWindow) {
        let stored = clipboard_png().and_then(|png| self.store_cover(&png, Some("png")));
        self.cover_done(ui, stored);
    }

    pub fn clear_cover(&self, ui: &AppWindow) {
        let Some(id) = self.id() else { return };
        if let Err(e) = queries::set_thumbnail(&self.conn(), &id, None) {
            ui.global::<Course>().set_cover_error(e.to_string().into());
        }
        self.refresh(ui);
    }

    fn store_cover(&self, bytes: &[u8], ext: Option<&str>) -> Result<String, String> {
        let id = self.id().ok_or("no course is open")?;
        let dir = self.thumbs_dir.as_ref().ok_or("no data directory to store covers in")?;
        courses::set_cover(&self.conn(), dir, &id, bytes, ext).map_err(|e| e.to_string())
    }

    fn cover_done(&self, ui: &AppWindow, stored: Result<String, String>) {
        let page = ui.global::<Course>();
        match stored {
            Ok(_) => page.set_cover_error("".into()),
            Err(e) => {
                tracing::warn!(error = %e, "set cover");
                page.set_cover_error(e.into());
            }
        }
        self.refresh(ui);
    }

    /// Point a Missing course at the folder it moved to.
    /// `moved` runs once it has been.
    pub fn relocate(self: &Rc<Self>, ui: &AppWindow, moved: impl FnOnce(&AppWindow) + 'static) {
        let Some(id) = self.id() else { return };
        let page = self.clone();
        dialogs::ask(ui, Ask::Folder, "Where is this course now?", move |ui, picked| match picked {
            Picked::Chosen(folder) => {
                page.relocate_to(ui, &id, &folder);
                moved(ui);
            }
            Picked::Cancelled => {}
            Picked::Unavailable(why) => ui.global::<Course>().set_relocate_error(why.into()),
        });
    }

    fn relocate_to(&self, ui: &AppWindow, id: &str, folder: &std::path::Path) {
        let result = courses::relocate(&self.conn(), id, &folder.to_string_lossy());
        let page = ui.global::<Course>();
        match result {
            Ok(_) => page.set_relocate_error("".into()),
            Err(e) => page.set_relocate_error(e.to_string().into()),
        }
        self.refresh(ui);
    }

    /// Remove the course from the library (its files stay on disk); returns
    /// whether it went, so the caller can leave the page.
    pub fn delete(&self, ui: &AppWindow) -> bool {
        let Some(id) = self.id() else { return false };
        let result = courses::delete(&mut self.conn(), &id);
        match result {
            Ok(()) => {
                *self.id.borrow_mut() = None;
                true
            }
            Err(e) => {
                ui.global::<Course>().set_delete_error(e.to_string().into());
                false
            }
        }
    }

    /// Mark a resource done / not done.
    pub fn set_resource_done(&self, ui: &AppWindow, id: &str, done: bool) {
        if let Err(e) = queries::set_attachment_completed(&self.conn(), id, done) {
            tracing::warn!(error = %e, "mark resource");
        }
        self.refresh(ui);
    }

    /// Open the pairing dialog for a resource of the open course.
    pub fn pair_open(&self, ui: &AppWindow, resource: &str) {
        let Some(course) = self.id() else { return };
        let (detail, attachments) = {
            let conn = self.conn();
            (
                queries::get_course_detail(&conn, &course).ok().flatten(),
                queries::list_course_attachments(&conn, &course).unwrap_or_default(),
            )
        };
        let (Some(c), Some(a)) = (detail, attachments.iter().find(|a| a.id == resource)) else { return };
        let inline = settings::lock(&self.config).resources_inline;
        let lecture = shown_with(&c, &attachments, resource, inline);
        let current = lecture.map(|l| l.id.clone());
        let page = ui.global::<Course>();
        page.set_pair_name(a.name.clone().into());
        page.set_pair_where(pair_where(a.paired, lecture).into());
        page.set_pair_manual(a.paired);
        page.set_pair_none(a.paired && a.lecture_id.is_none());
        page.set_pair_query("".into());
        page.set_pair_error("".into());
        page.set_pair_rows(model(pair_rows(&c, "", current.as_deref())));
        *self.pairing.borrow_mut() = Some(Pairing { resource: resource.to_string(), current, course: c });
        page.set_dialog("pair".into());
    }

    pub fn pair_filter(&self, ui: &AppWindow, query: &str) {
        let pairing = self.pairing.borrow();
        let Some(p) = pairing.as_ref() else { return };
        ui.global::<Course>().set_pair_rows(model(pair_rows(&p.course, query, p.current.as_deref())));
    }

    /// The dialog's resource, while the dialog is up (closing it doesn't
    /// tell us; a pick from it can only come while it is).
    fn pairing_resource(&self, ui: &AppWindow) -> Option<String> {
        if ui.global::<Course>().get_dialog() != "pair" {
            *self.pairing.borrow_mut() = None;
            return None;
        }
        self.pairing.borrow().as_ref().map(|p| p.resource.clone())
    }

    /// Pair the dialog's resource with a lecture, or (None) with none.
    pub fn pair_with(&self, ui: &AppWindow, lecture: Option<&str>) {
        let Some(resource) = self.pairing_resource(ui) else { return };
        let paired = queries::pair_resource(&self.conn(), &resource, lecture);
        self.pair_done(ui, paired);
    }

    /// Back to the importer's placement.
    pub fn pair_reset(&self, ui: &AppWindow) {
        let Some(resource) = self.pairing_resource(ui) else { return };
        let reset = queries::unpair_resource(&self.conn(), &resource);
        self.pair_done(ui, reset);
    }

    fn pair_done(&self, ui: &AppWindow, result: deskemy_core::error::Result<()>) {
        let page = ui.global::<Course>();
        match result {
            Ok(()) => {
                *self.pairing.borrow_mut() = None;
                page.set_dialog("".into());
                self.refresh(ui);
            }
            Err(e) => {
                tracing::warn!(error = %e, "pair resource");
                let message = match e {
                    // Rescanned while the dialog was open: new ids.
                    deskemy_core::error::DeskemyError::NotFound(_) => {
                        "The course changed on disk meanwhile. Close this and try again.".to_string()
                    }
                    e => format!("Couldn't pair it: {e}"),
                };
                page.set_pair_error(message.into());
            }
        }
    }

    /// Mark a lecture done / not done by hand.
    pub fn toggle_complete(&self, ui: &AppWindow, lecture: &str) {
        let done = {
            let conn = self.conn();
            let (_, completed, _) = queries::get_progress(&conn, lecture).unwrap_or((0.0, false, None));
            if let Err(e) = queries::set_completed(&conn, lecture, !completed) {
                tracing::warn!(error = %e, "set completed");
            }
            !completed
        };
        tracing::debug!(lecture, done, "marked");
        self.refresh(ui);
    }
}

/// The clipboard's image, as image file bytes.
#[cfg(target_os = "android")]
fn clipboard_png() -> Result<Vec<u8>, String> {
    crate::platform::clipboard_image().ok_or_else(|| "There's no image on the clipboard.".to_string())
}

/// The clipboard's image, as PNG bytes.
#[cfg(not(target_os = "android"))]
fn clipboard_png() -> Result<Vec<u8>, String> {
    let image = arboard::Clipboard::new()
        .and_then(|mut clipboard| clipboard.get_image())
        .map_err(|_| "There's no image on the clipboard.".to_string())?;
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, image.width as u32, image.height as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .and_then(|mut writer| writer.write_image_data(&image.bytes))
        .map_err(|e| e.to_string())?;
    Ok(png)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_in_use_are_suggested_while_typing() {
        let all: Vec<String> = ["DevOps", "AWS", "Docker", "dev tools", "Kubernetes"].map(String::from).to_vec();
        let mine = vec!["AWS".to_string()];
        // Starting with it first, then containing it; the course's own left out.
        assert_eq!(tag_suggestions("dev", &all, &mine), ["DevOps", "dev tools"]);
        assert_eq!(tag_suggestions("o", &all, &mine), ["DevOps", "Docker", "dev tools"]);
        assert_eq!(tag_suggestions("aws", &all, &mine), Vec::<String>::new(), "already on it");
        assert_eq!(tag_suggestions("  ", &all, &mine), Vec::<String>::new());
        // Typed in another case, a tag in use keeps its spelling.
        assert_eq!(spelled_as_used(" devops ", &all), "DevOps");
        assert_eq!(spelled_as_used("Terraform", &all), "Terraform");
    }

    #[test]
    fn a_homepage_is_a_web_address() {
        assert_eq!(homepage("udemy.com/course/docker").as_deref(), Some("https://udemy.com/course/docker"));
        assert_eq!(homepage(" https://www.udemy.com/x ").as_deref(), Some("https://www.udemy.com/x"));
        assert_eq!(homepage("http://example.org").as_deref(), Some("http://example.org"));
        for no in ["", "docker", "file:///C:/x.exe", r"C:\x.exe", "javascript:alert(1)", "ftp://a.b", "two words.com"] {
            assert_eq!(homepage(no), None, "{no}");
        }
        assert_eq!(homepage_label("https://www.udemy.com/course/docker/"), "udemy.com");
        assert_eq!(homepage_label("https://learn.example.org:8080?x=1"), "learn.example.org:8080");
    }

    fn lecture(id: &str, completed: bool, playable: bool, duration: Option<f64>) -> Lecture {
        Lecture {
            id: id.into(),
            section_id: String::new(),
            title: id.into(),
            file_path: String::new(),
            position: 0,
            duration,
            container: None,
            video_codec: None,
            playable,
            position_seconds: 0.0,
            completed,
        }
    }

    fn course(last: Option<&str>, sections: Vec<(&str, Vec<Lecture>)>) -> CourseDetail {
        CourseDetail {
            id: "c".into(),
            title: "Course".into(),
            folder_path: String::new(),
            thumbnail_path: None,
            total_duration: None,
            is_favorite: false,
            scan_status: "Ready".into(),
            last_opened_at: None,
            last_lecture_id: last.map(Into::into),
            sections: sections
                .into_iter()
                .map(|(id, lectures)| Section { id: id.into(), title: id.into(), position: 0, lectures })
                .collect(),
        }
    }

    #[test]
    fn next_lecture_prefers_the_resume_point_then_the_first_unfinished() {
        let lectures = || {
            vec![
                ("s1", vec![lecture("a", true, true, None), lecture("broken", false, false, None)]),
                ("s2", vec![lecture("b", false, true, None)]),
            ]
        };
        assert_eq!(next_lecture(&course(Some("a"), lectures())).unwrap().id, "a");
        // Skips done and unplayable lectures.
        assert_eq!(next_lecture(&course(None, lectures())).unwrap().id, "b");
        // A resume point that vanished falls through.
        assert_eq!(next_lecture(&course(Some("gone"), lectures())).unwrap().id, "b");
    }

    #[test]
    fn a_resource_paired_by_hand_stays_where_it_was_put() {
        let lec = |id: &str, file: &str| Lecture { id: id.into(), file_path: format!("C:/c/s1/{file}"), ..lecture(id, false, true, None) };
        let c = course(None, vec![("s1", vec![lec("l2", "002 What is Git.mp4"), lec("l4", "004 Branches.mp4")])]);
        let att = |name: &str, lecture: Option<&str>, paired: bool| Attachment {
            id: name.into(),
            name: name.into(),
            file_path: format!("C:/c/s1/{name}"),
            kind: None,
            section_id: Some("s1".into()),
            lecture_id: lecture.map(Into::into),
            completed: false,
            paired,
        };
        // Numbered after 002, but paired with no lecture: the section's end.
        let atts = vec![att("003 Configuring Git.html", None, true), att("005 Notes.pdf", None, false)];
        let (by_lecture, by_section) = inline_resources(&c.sections, &atts);
        assert_eq!(by_section["s1"].iter().map(|a| a.id.as_str()).collect::<Vec<_>>(), ["003 Configuring Git.html"]);
        assert_eq!(by_lecture["l4"][0].id, "005 Notes.pdf");

        // Where the dialog says it is, with and without "keep together".
        assert_eq!(shown_with(&c, &atts, "005 Notes.pdf", true).map(|l| l.id.as_str()), Some("l4"));
        assert!(shown_with(&c, &atts, "005 Notes.pdf", false).is_none());
        assert_eq!(pair_where(false, shown_with(&c, &atts, "005 Notes.pdf", true)), "Placed automatically with “l4”.");
        assert_eq!(pair_where(true, None), "Paired by you with no lecture.");
    }

    #[test]
    fn the_pairing_list_filters_by_lecture_or_section() {
        let c = course(None, vec![("Intro", vec![lecture("Welcome", false, true, None)]), ("Git", vec![lecture("Branches", false, true, None), lecture("Merging", false, true, None)])]);
        let rows = |query: &str| pair_rows(&c, query, Some("Merging")).iter().map(|r| (r.title.to_string(), r.heading, r.current)).collect::<Vec<_>>();
        let (h, l) = (true, false);
        assert_eq!(rows("").len(), 5);
        assert_eq!(rows("merg"), [("Git".into(), h, false), ("Merging".into(), l, true)]);
        assert_eq!(rows("GIT"), [("Git".into(), h, false), ("Branches".into(), l, false), ("Merging".into(), l, true)]);
        assert!(rows("nothing").is_empty());
    }

    #[test]
    fn section_meta_counts_done_and_sums_known_durations() {
        let s = Section {
            id: "s".into(),
            title: "s".into(),
            position: 0,
            lectures: vec![
                lecture("a", true, true, Some(1800.0)),
                lecture("b", false, true, Some(2100.0)),
                lecture("c", false, true, None),
            ],
        };
        assert_eq!(section_meta(&s), "1/3 · 1h 5m");
        let unknown = Section { lectures: vec![lecture("x", false, true, None)], ..s };
        assert_eq!(section_meta(&unknown), "0/1");
    }

    #[test]
    fn a_section_ring_closes_only_when_every_lecture_is_done() {
        assert_eq!(ring_percent(199, 200), 99);
        assert_eq!(ring_percent(200, 200), 100);
        assert_eq!(ring_percent(0, 0), 0);
    }

    #[test]
    fn section_summary_counts_lectures_and_sums_known_durations() {
        let s = Section {
            id: "s".into(),
            title: "s".into(),
            position: 0,
            lectures: vec![lecture("a", true, true, Some(1800.0)), lecture("b", false, true, Some(2100.0))],
        };
        assert_eq!(section_summary(&s), "2 lectures · 1h 5m");
        let one = Section { lectures: vec![lecture("x", false, true, None)], ..s };
        assert_eq!(section_summary(&one), "1 lecture");
    }

    #[test]
    fn numbered_section_resources_sit_in_lecture_order() {
        let lec = |id: &str, file: &str| Lecture { id: id.into(), file_path: format!("C:/c/s1/{file}"), ..lecture(id, false, true, None) };
        let s1 = Section {
            id: "s1".into(),
            title: "Git".into(),
            position: 1,
            lectures: vec![lec("l2", "002 What is Git.mp4"), lec("l4", "004 Branches.mp4")],
        };
        let att = |name: &str| Attachment {
            id: name.into(),
            name: name.into(),
            file_path: format!("C:/c/s1/{name}"),
            kind: Some("html".into()),
            section_id: Some("s1".into()),
            lecture_id: None,
            completed: false,
            paired: false,
        };
        let atts = vec![att("003 Configuring Git.html"), att("005 Cheatsheet.html"), att("001 Welcome.html"), att("notes.pdf")];
        let (by_lecture, by_section) = inline_resources(std::slice::from_ref(&s1), &atts);
        let names = |v: Option<&Vec<&Attachment>>| v.map(|v| v.iter().map(|a| a.name.clone()).collect::<Vec<_>>());
        // Between 002 and 004 -> under 002; after 004 -> under 004.
        assert_eq!(names(by_lecture.get("l2")), Some(vec!["003 Configuring Git.html".to_string()]));
        assert_eq!(names(by_lecture.get("l4")), Some(vec!["005 Cheatsheet.html".to_string()]));
        // Dotted: Udemy's "lecture N's resource" goes with lecture N.
        let dotted = [att("4.1 Branch cheatsheet.html")];
        let (by_lecture, _) = inline_resources(std::slice::from_ref(&s1), &dotted);
        assert_eq!(names(by_lecture.get("l4")), Some(vec!["4.1 Branch cheatsheet.html".to_string()]));
        assert_eq!(slot("x/1. Intro.html", ""), Some(Slot::Before(1)), "\"1. \" is a flat number");
        assert_eq!(slot("x/16.1 Jobs.html", ""), Some(Slot::With(16)));
        assert_eq!(slot("x/notes.pdf", ""), None);
        // Numbers far past the section's lectures aren't its items.
        let far = [att("2024 Syllabus.pdf"), att("100 Days of Git.pdf")];
        let (far_lecture, far_section) = inline_resources(std::slice::from_ref(&s1), &far);
        assert!(far_lecture.is_empty());
        assert_eq!(names(far_section.get("s1")).map(|v| v.len()), Some(2));
        // A number later in a lecture's name isn't its number.
        assert_eq!(leading("x/Python 3 basics.mp4", ""), None);
        // Before every lecture, or unnumbered: the end of the section, as before.
        assert_eq!(names(by_section.get("s1")), Some(vec!["001 Welcome.html".to_string(), "notes.pdf".into()]));
    }

    #[test]
    fn inline_resources_split_by_lecture_then_section() {
        let att = |name: &str, section: Option<&str>, lecture: Option<&str>, completed: bool| Attachment {
            id: name.into(),
            name: name.into(),
            file_path: String::new(),
            kind: Some("pdf".into()),
            section_id: section.map(Into::into),
            lecture_id: lecture.map(Into::into),
            completed,
            paired: false,
        };
        let atts = vec![
            att("ex1.pdf", Some("s1"), Some("l1"), true),
            att("ex1b.pdf", Some("s1"), Some("l1"), false),
            att("notes.pdf", Some("s1"), None, false),
            att("syllabus.pdf", None, None, false),
        ];
        let (by_lecture, by_section) = inline_resources(&[], &atts);
        let names = |v: Option<&Vec<&Attachment>>| v.map(|v| v.iter().map(|a| a.name.clone()).collect::<Vec<_>>());
        assert_eq!(names(by_lecture.get("l1")), Some(vec!["ex1.pdf".to_string(), "ex1b.pdf".into()]));
        assert_eq!(names(by_section.get("s1")), Some(vec!["notes.pdf".to_string()]));
        // Course-wide ones stay out of the curriculum.
        assert_eq!(by_lecture.values().chain(by_section.values()).map(Vec::len).sum::<usize>(), 3);
        assert_eq!(resources_summary(&atts), "1 / 4 resources done");
        assert_eq!(resources_summary(&atts[..1]), "1 / 1 resource done");
        assert_eq!(resources_summary(&[]), "");
    }

    #[test]
    fn resources_follow_the_curriculum_then_course_wide() {
        let c = course(None, vec![("s1", vec![]), ("s2", vec![])]);
        let att = |name: &str, section: Option<&str>| Attachment {
            id: name.into(),
            name: name.into(),
            file_path: String::new(),
            kind: None,
            section_id: section.map(Into::into),
            lecture_id: None,
            completed: false,
            paired: false,
        };
        let atts = vec![att("loose.pdf", None), att("two.pdf", Some("s2")), att("one.pdf", Some("s1"))];
        let groups: Vec<(String, Vec<&str>)> = resource_groups(&c, &atts)
            .into_iter()
            .map(|(t, items)| (t, items.into_iter().map(|a| a.name.as_str()).collect()))
            .collect();
        assert_eq!(
            groups,
            vec![
                ("s1".into(), vec!["one.pdf"]),
                ("s2".into(), vec!["two.pdf"]),
                ("Course-wide".into(), vec!["loose.pdf"]),
            ]
        );
    }
}
