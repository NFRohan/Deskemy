//! A career track's study plan: finish by a date, and what that asks of
//! today. The day is measured from its start (what was left of the track when
//! the day began, `TrackPlan::day_left`): today's share is that spread over
//! the days to the finish date, today's progress is that less what's left now.
//! Fall behind and tomorrow's share grows; get ahead and it shrinks.

use chrono::{Datelike, NaiveDate};
use deskemy_core::domain::{TrackLecture, TrackPlan};

/// More than this a day is a lot: the plan says so.
const HEAVY_DAY: f64 = 3.0 * 3600.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    /// Today's share isn't done yet.
    Today,
    /// Today's share is done.
    Done,
    /// Nothing's left of the track.
    Finished,
    /// The date has passed with some of the track left.
    Overdue,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::Today => "today",
            State::Done => "done",
            State::Finished => "finished",
            State::Overdue => "overdue",
        }
    }
}

/// Where a plan stands today.
#[derive(Clone, Debug, PartialEq)]
pub struct Day {
    pub state: State,
    /// Today through the finish date: 1 on the day itself.
    pub days_left: i64,
    /// Measured in time (the lectures' durations are known), else lectures.
    pub by_time: bool,
    /// Today's share and what's done of it: seconds, or lectures.
    pub share: f64,
    pub done: f64,
    /// What's left of the track now: seconds, or lectures.
    pub left: f64,
}

/// What `plan` asks of `today`, with `left` seconds and `lectures_left`
/// lectures of the track not done now.
pub fn day(plan: &TrackPlan, target: NaiveDate, today: NaiveDate, left: f64, lectures_left: i64) -> Day {
    // Some known duration (a minute or more): plan in time, else in lectures.
    // Lectures too once only ones of unknown length are left (time would
    // read as nothing left with lectures to go).
    let by_time = plan.day_left >= 60.0 && !(left < 1.0 && lectures_left > 0);
    let (start, now) =
        if by_time { (plan.day_left, left) } else { (plan.day_lectures as f64, lectures_left as f64) };
    let days_left = (target - today).num_days() + 1;
    let done = (start - now).max(0.0);
    let share = if days_left >= 1 {
        let share = start / days_left as f64;
        if by_time { share } else { share.ceil() }
    } else {
        start
    };
    let state = if lectures_left == 0 {
        State::Finished
    } else if days_left < 1 {
        State::Overdue
    } else if done + 0.5 >= share {
        State::Done
    } else {
        State::Today
    };
    Day { state, days_left, by_time, share, done, left: now }
}

/// "25 min", "1h 10m", or "2 lectures".
pub fn amount(by_time: bool, n: f64) -> String {
    if by_time {
        // Whole minutes, rounded up: "25 min", never "24m 30s".
        minutes((n / 60.0).ceil().max(1.0) as i64)
    } else {
        let n = n.ceil().max(0.0) as i64;
        format!("{n} {}", if n == 1 { "lecture" } else { "lectures" })
    }
}

/// "25 min", "1h", "1h 10m".
fn minutes(m: i64) -> String {
    match (m / 60, m % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h}h"),
        (h, m) => format!("{h}h {m}m"),
    }
}

/// "Sat 1 Mar", with the year when it isn't this one.
pub fn date_label(date: NaiveDate, today: NaiveDate) -> String {
    if date.year() == today.year() { date.format("%a %-d %b").to_string() } else { date.format("%a %-d %b %Y").to_string() }
}

/// What the plan card and the library's Today say about a day.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Words {
    /// "25 min to go today", "Done for today", "Finished", "Past its date".
    pub headline: String,
    /// "Finish by Sat 1 Mar · 42 days left".
    pub detail: String,
    /// "10 of 25 min today".
    pub progress: String,
    /// Of today's share, 0–100.
    pub percent: i32,
    /// "Tomorrow: about 24 min", a warning, or "".
    pub note: String,
}

pub fn words(d: &Day, target: NaiveDate, today: NaiveDate) -> Words {
    let finish = date_label(target, today);
    let days = |n: i64| if n == 1 { "1 day".to_string() } else { format!("{n} days") };
    let percent = if d.share > 0.0 { ((d.done / d.share) * 100.0).clamp(0.0, 100.0).round() as i32 } else { 100 };
    let progress = if d.by_time {
        // What's done in whole minutes, rounded down ("0 of 25 min"); in the
        // share's own units once that's an hour or more ("10 min of 1h 10m").
        let done = (d.done / 60.0).floor() as i64;
        let share = amount(true, d.share);
        if share.ends_with(" min") {
            format!("{done} of {share} today")
        } else {
            format!("{} of {share} today", minutes(done))
        }
    } else {
        format!("{} of {} today", d.done.round() as i64, amount(false, d.share))
    };
    match d.state {
        State::Finished => Words {
            headline: "Finished".into(),
            detail: format!("Planned for {finish}"),
            percent: 100,
            ..Words::default()
        },
        State::Overdue => Words {
            headline: "Past its date".into(),
            detail: format!("{finish} has passed with {} to go", amount(d.by_time, d.left)),
            note: "Pick a new date to get a daily pace again.".into(),
            ..Words::default()
        },
        State::Done => {
            // Tomorrow: what's left, over the days after today.
            let note = if d.days_left > 1 {
                let tomorrow = d.left / (d.days_left - 1) as f64;
                format!("Tomorrow: about {}", amount(d.by_time, tomorrow))
            } else {
                String::new()
            };
            Words {
                headline: "Done for today".into(),
                detail: format!("Finish by {finish} · {} left", days(d.days_left)),
                // What was done, never less than the share it met.
                progress: format!("{} done today", amount(d.by_time, d.done.max(d.share))),
                percent: 100,
                note,
            }
        }
        State::Today => {
            let to_go = d.share - d.done;
            let note = if d.by_time && d.share > HEAVY_DAY {
                "That's a lot for one day: a later date would ease it.".into()
            } else {
                String::new()
            };
            Words {
                headline: format!("{} to go today", amount(d.by_time, to_go)),
                detail: format!("Finish by {finish} · {} left", days(d.days_left)),
                progress,
                percent,
                note,
            }
        }
    }
}

/// Today's lectures: from the next one on, enough to make up what's still
/// to go today (at least one).
pub fn todays_lectures<'a>(d: &Day, left: &'a [TrackLecture]) -> Vec<&'a TrackLecture> {
    if d.state != State::Today {
        return Vec::new();
    }
    let mut to_go = d.share - d.done;
    // A lecture of unknown length counts as the others' average, so the
    // list doesn't fill up with lectures that never make up the time.
    let known: Vec<f64> = left.iter().map(|l| l.duration).filter(|d| *d > 0.0).collect();
    let typical = if known.is_empty() { d.share.max(1.0) } else { known.iter().sum::<f64>() / known.len() as f64 };
    let mut out = Vec::new();
    for l in left {
        if to_go <= 0.0 && !out.is_empty() {
            break;
        }
        out.push(l);
        to_go -= if !d.by_time { 1.0 } else if l.duration > 0.0 { l.duration } else { typical };
    }
    out
}

/// A finish date as typed: "2027-03-01" (also with / or .).
pub fn parse_date(typed: &str) -> Option<NaiveDate> {
    let typed = typed.trim().replace(['/', '.'], "-");
    NaiveDate::parse_from_str(&typed, "%Y-%m-%d").ok()
}

/// The pace a finish date would set, for the plan dialog: Ok("About 32 min a
/// day for 42 days, to Sat 1 Mar"), or Err(why it can't be).
pub fn preview(target: Option<NaiveDate>, today: NaiveDate, left: f64, lectures_left: i64) -> Result<String, String> {
    let target = target.ok_or("Type a date as 2027-03-01, or pick one above.")?;
    if target < today {
        return Err("That date has passed.".into());
    }
    if lectures_left == 0 {
        return Err("Everything in this track is done.".into());
    }
    let days = (target - today).num_days() + 1;
    let by_time = left >= 60.0;
    let share = if by_time { left / days as f64 } else { (lectures_left as f64 / days as f64).ceil() };
    let mut text = format!(
        "About {} a day for {}, to {}.",
        amount(by_time, share),
        if days == 1 { "1 day".to_string() } else { format!("{days} days") },
        date_label(target, today)
    );
    if by_time && share > HEAVY_DAY {
        text += " That's a lot for one day.";
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    fn plan(day_left: f64, day_lectures: i64) -> TrackPlan {
        TrackPlan { target_date: "2027-01-10".into(), day: Some("2027-01-01".into()), day_left, day_lectures }
    }

    fn lecture(title: &str, duration: f64) -> TrackLecture {
        TrackLecture { id: title.into(), title: title.into(), course_title: "c".into(), duration }
    }

    #[test]
    fn todays_share_spreads_the_days_start_over_the_days_left() {
        // 10 days to go (the 1st to the 10th), 10 hours left: an hour a day.
        let d = day(&plan(36_000.0, 40), date("2027-01-10"), date("2027-01-01"), 36_000.0, 40);
        assert_eq!((d.state, d.days_left, d.by_time, d.share, d.done), (State::Today, 10, true, 3600.0, 0.0));
        // 20 minutes watched since the day began: 40 to go.
        let d = day(&plan(36_000.0, 40), date("2027-01-10"), date("2027-01-01"), 34_800.0, 38);
        assert_eq!(d.done, 1200.0);
        assert_eq!(words(&d, date("2027-01-10"), date("2027-01-01")).headline, "40 min to go today");
        // The hour done: done for today, and tomorrow's share is what's left over 9 days.
        let d = day(&plan(36_000.0, 40), date("2027-01-10"), date("2027-01-01"), 32_400.0, 36);
        assert_eq!(d.state, State::Done);
        let w = words(&d, date("2027-01-10"), date("2027-01-01"));
        assert_eq!((w.note.as_str(), w.progress.as_str()), ("Tomorrow: about 1h", "1h done today"));
        // Nothing yet, in the share's units.
        let d = day(&plan(36_000.0, 40), date("2027-01-10"), date("2027-01-01"), 36_000.0, 40);
        assert_eq!(words(&d, date("2027-01-10"), date("2027-01-01")).progress, "0 min of 1h today");
        let d = day(&plan(12_000.0, 40), date("2027-01-10"), date("2027-01-01"), 12_000.0, 40);
        assert_eq!(words(&d, date("2027-01-10"), date("2027-01-01")).progress, "0 of 20 min today");
    }

    #[test]
    fn without_durations_it_counts_lectures() {
        let d = day(&plan(0.0, 7), date("2027-01-03"), date("2027-01-01"), 0.0, 7);
        // 7 lectures over 3 days: 3 today (rounded up).
        assert_eq!((d.by_time, d.share), (false, 3.0));
        let w = words(&d, date("2027-01-03"), date("2027-01-01"));
        assert_eq!((w.headline.as_str(), w.progress.as_str()), ("3 lectures to go today", "0 of 3 lectures today"));
    }

    #[test]
    fn a_plan_can_finish_or_run_past_its_date() {
        let d = day(&plan(600.0, 1), date("2027-01-10"), date("2027-01-05"), 0.0, 0);
        assert_eq!(d.state, State::Finished);
        let d = day(&plan(600.0, 1), date("2027-01-10"), date("2027-01-11"), 600.0, 1);
        assert_eq!(d.state, State::Overdue);
        let w = words(&d, date("2027-01-10"), date("2027-01-11"));
        assert_eq!(w.detail, "Sun 10 Jan has passed with 10 min to go");
        // The day itself is the last day, not past it.
        assert_eq!(day(&plan(600.0, 1), date("2027-01-10"), date("2027-01-10"), 600.0, 1).days_left, 1);
    }

    #[test]
    fn todays_lectures_make_up_whats_to_go() {
        let left = [lecture("a", 1200.0), lecture("b", 1200.0), lecture("c", 1200.0), lecture("d", 1200.0)];
        // 50 minutes to go: three lectures (the third crosses it).
        let d = Day { state: State::Today, days_left: 3, by_time: true, share: 3000.0, done: 0.0, left: 4800.0 };
        let titles: Vec<&str> = todays_lectures(&d, &left).iter().map(|l| l.title.as_str()).collect();
        assert_eq!(titles, ["a", "b", "c"]);
        // A share smaller than one lecture still names it.
        let d = Day { share: 60.0, ..d };
        assert_eq!(todays_lectures(&d, &left).len(), 1);
        // Done for today: none.
        assert!(todays_lectures(&Day { state: State::Done, ..d }, &left).is_empty());
        // Lectures of unknown length count as the others' average (20 min):
        // 50 minutes is still three of them, not the whole list.
        let mixed = [lecture("x", 0.0), lecture("y", 0.0), lecture("z", 0.0), lecture("a", 1200.0), lecture("b", 0.0)];
        let d = Day { share: 3000.0, ..d };
        assert_eq!(todays_lectures(&d, &mixed).len(), 3);
    }

    #[test]
    fn only_lectures_of_unknown_length_left_counts_lectures() {
        // Time was known at the day's start, but what's left has none.
        let d = day(&plan(1200.0, 3), date("2027-01-10"), date("2027-01-09"), 0.0, 2);
        assert_eq!((d.by_time, d.share, d.done), (false, 2.0, 1.0));
        let w = words(&d, date("2027-01-10"), date("2027-01-09"));
        assert_eq!(w.headline, "1 lecture to go today");
    }

    #[test]
    fn the_dialog_previews_the_pace_or_says_why_not() {
        let today = date("2027-01-01");
        assert_eq!(preview(parse_date("2027-01-10"), today, 36_000.0, 40), Ok("About 1h a day for 10 days, to Sun 10 Jan.".into()));
        assert_eq!(preview(parse_date("2027/01/01"), today, 600.0, 1), Ok("About 10 min a day for 1 day, to Fri 1 Jan.".into()));
        assert!(preview(parse_date("2026-12-31"), today, 600.0, 1).is_err());
        assert!(preview(parse_date("next tuesday"), today, 600.0, 1).is_err());
        assert!(preview(parse_date("2027-02-01"), today, 0.0, 0).is_err());
        assert!(preview(parse_date("2027-01-01"), today, 4.0 * 3600.0, 4).unwrap().ends_with("That's a lot for one day."));
        assert_eq!(date_label(date("2028-03-01"), today), "Wed 1 Mar 2028");
    }

    #[test]
    fn amounts_read_naturally() {
        assert_eq!(amount(true, 1450.0), "25 min");
        assert_eq!(amount(true, 4200.0), "1h 10m");
        assert_eq!(amount(true, 3600.0), "1h");
        assert_eq!(amount(true, 10.0), "1 min");
        assert_eq!(amount(false, 1.0), "1 lecture");
        assert_eq!(amount(false, 2.2), "3 lectures");
    }
}
