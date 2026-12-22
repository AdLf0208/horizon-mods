//! The studio screen's layout and text: what each button is, where it goes and what it says.
//! Pure functions of what the game reports, so the screen's look is tested without a game.

use mod_api::{RecordingInfo, RecordingStatus, ReplayState, Text};

/// The most rows of recordings shown at once, on a tall screen.
pub const MAX_ROWS: usize = 8;
/// One row of the recordings list: a button and its gap.
const ROW: f32 = 22.0;
/// How far the seek buttons move the clock.
pub const SEEK_STEP_MS: u32 = 10_000;
/// The playback speeds the speed buttons step through.
pub const SPEEDS: [f64; 7] = [0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0];

/// What a button does when pressed.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Record,
    Stop,
    Open(String),
    PreviousPage,
    NextPage,
    Refresh,
    OpenFolder,
    Pause,
    Resume,
    Back,
    Forward,
    Slower,
    Faster,
    CloseReplay,
    Done,
}

/// One button of the screen.
#[derive(Clone, Debug, PartialEq)]
pub struct Slot {
    pub rect: [f32; 4],
    pub label: Text,
    pub active: bool,
    pub action: Action,
}

/// What the screen shows, read from the game each frame.
pub struct Input<'a> {
    pub width: f32,
    pub height: f32,
    pub replay: Option<&'a ReplayState>,
    pub recording: &'a RecordingStatus,
    pub recordings: &'a [RecordingInfo],
    pub page: usize,
}

fn tr(key: &str) -> Text {
    Text::translate(key, Vec::new())
}

/// `m:ss`, or `h:mm:ss` from an hour on.
pub fn clock(ms: u64) -> String {
    let s = ms / 1000;
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// A file size in KB, MB or GB (powers of 1024), one decimal from MB on.
pub fn size(bytes: u64) -> String {
    const KB: u64 = 1024;
    match bytes {
        b if b < KB * KB => format!("{} KB", b.div_ceil(KB)),
        b if b < KB * KB * KB => format!("{:.1} MB", b as f64 / (KB * KB) as f64),
        b => format!("{:.1} GB", b as f64 / (KB * KB * KB) as f64),
    }
}

/// The next listed speed above (`faster`) or below `speed`, if there is one.
pub fn step_speed(speed: f64, faster: bool) -> Option<f64> {
    if faster {
        SPEEDS.iter().copied().find(|s| *s > speed + 1e-9)
    } else {
        SPEEDS.iter().rev().copied().find(|s| *s < speed - 1e-9)
    }
}

/// Where a seek button moves the clock from `position_ms`, kept within the recording.
pub fn seek_target(position_ms: u32, duration_ms: u32, forward: bool) -> u32 {
    if forward {
        position_ms.saturating_add(SEEK_STEP_MS).min(duration_ms)
    } else {
        position_ms.saturating_sub(SEEK_STEP_MS)
    }
}

/// How many pages `count` recordings take at `rows` a page (one when there are none).
pub fn pages(count: usize, rows: usize) -> usize {
    count.div_ceil(rows.max(1)).max(1)
}

/// Where the bottom row of buttons sits on a screen `height` GUI pixels high.
pub fn footer_y(height: f32) -> f32 {
    (height - 28.0).floor()
}

/// Where the refusal line sits: just above the bottom row.
pub fn message_y(height: f32) -> f32 {
    footer_y(height) - 12.0
}

/// Where the recordings list starts: under the playback controls while a replay plays.
pub fn list_top(replay_open: bool) -> f32 {
    if replay_open { 110.0 } else { 70.0 }
}

/// How many recordings fit between the list's top and the refusal line (at least one).
pub fn page_rows(height: f32, replay_open: bool) -> usize {
    let room = message_y(height) - 2.0 - list_top(replay_open);
    ((room / ROW).floor().max(1.0) as usize).min(MAX_ROWS)
}

/// A translated line: its key and the values for its `%s` placeholders.
pub type Line = (&'static str, Vec<String>);

/// The line above the recordings: how the recording stands.
pub fn recording_line(status: &RecordingStatus) -> Line {
    if status.finalizing {
        ("replay_studio.recording.finalizing", Vec::new())
    } else if status.failed {
        ("replay_studio.recording.failed", Vec::new())
    } else if status.active {
        let args = vec![clock(status.elapsed_ms), size(status.bytes)];
        ("replay_studio.recording.active", args)
    } else {
        ("replay_studio.recording.idle", Vec::new())
    }
}

/// The line under the playback controls: the clock and the speed.
pub fn replay_line(state: &ReplayState) -> Line {
    let args = vec![
        clock(state.position_ms.into()),
        clock(state.duration_ms.into()),
        format!("{}", state.speed),
    ];
    ("replay_studio.replay.position", args)
}

/// The line under the list for the recording the pointer is over: when, where and on which
/// version it was recorded. The time is UTC: a wasm mod has no time zone.
pub fn details_line(info: &RecordingInfo) -> Line {
    let date = date_utc(info.date);
    if info.singleplayer {
        let args = vec![date, info.version.clone()];
        ("replay_studio.details.singleplayer", args)
    } else if info.server.is_empty() {
        ("replay_studio.details.unknown", vec![date])
    } else {
        let args = vec![date, info.server.clone(), info.version.clone()];
        ("replay_studio.details.server", args)
    }
}

/// `yyyy-mm-dd hh:mm` in UTC for a time in ms since the Unix epoch.
pub fn date_utc(ms: u64) -> String {
    let secs = ms / 1000;
    let (days, rest) = (secs / 86_400, secs % 86_400);
    // Days to a civil date (Howard Hinnant's `civil_from_days`), for days from 1970 on.
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}",
        rest / 3600,
        rest % 3600 / 60
    )
}

/// Fills a language template's placeholders as vanilla's `TranslatableContents` does: `%s` takes
/// the next value, `%1$s` the first, `%%` is a percent sign. A missing value is left empty.
pub fn fill(template: &str, args: &[String]) -> String {
    let mut out = String::new();
    let mut next = 0;
    let mut rest = template;
    while let Some(at) = rest.find('%') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        if let Some(tail) = rest.strip_prefix('%') {
            out.push('%');
            rest = tail;
        } else if let Some(tail) = rest.strip_prefix('s') {
            out.push_str(args.get(next).map_or("", String::as_str));
            next += 1;
            rest = tail;
        } else if let Some((digits, tail)) = rest.split_once("$s")
            && let Ok(n) = digits.parse::<usize>()
        {
            out.push_str(args.get(n.wrapping_sub(1)).map_or("", String::as_str));
            rest = tail;
        } else {
            out.push('%');
        }
    }
    out.push_str(rest);
    out
}

/// Every button, top to bottom, on a screen `width` by `height` GUI pixels. Rows start at y 40;
/// the bottom row stays on the screen however short it is.
pub fn slots(input: &Input<'_>) -> Vec<Slot> {
    let x = (input.width / 2.0 - 150.0).floor();
    let mut out = Vec::new();
    let mut push = |rect: [f32; 4], label: Text, active: bool, action: Action| {
        out.push(Slot {
            rect,
            label,
            active,
            action,
        })
    };
    // The recorder: one button, Stop while it runs (a failed one too, to end it).
    let running = input.recording.active || input.recording.failed;
    let (key, action) = if running {
        ("replay_studio.stop", Action::Stop)
    } else {
        ("replay_studio.record", Action::Record)
    };
    let can_record = running || (input.replay.is_none() && !input.recording.finalizing);
    push([x + 200.0, 40.0, 100.0, 20.0], tr(key), can_record, action);

    let mut y = list_top(false);
    if let Some(state) = input.replay {
        let w = 46.0;
        let (key, action) = if state.paused {
            ("replay_studio.resume", Action::Resume)
        } else {
            ("replay_studio.pause", Action::Pause)
        };
        let back = state.standalone && state.position_ms > 0;
        let forward = !state.ended;
        let slower = step_speed(state.speed, false).is_some();
        let faster = step_speed(state.speed, true).is_some();
        let row = [
            (tr("replay_studio.back"), back, Action::Back),
            (tr(key), true, action),
            (tr("replay_studio.forward"), forward, Action::Forward),
            (tr("replay_studio.slower"), slower, Action::Slower),
            (tr("replay_studio.faster"), faster, Action::Faster),
            (tr("replay_studio.close_replay"), true, Action::CloseReplay),
        ];
        for (i, (label, active, action)) in row.into_iter().enumerate() {
            push(
                [x + i as f32 * (w + 4.8), y, w, 20.0],
                label,
                active,
                action,
            );
        }
        y = list_top(true);
    }

    // The recordings, one page of them; opening one is refused during a recording.
    let rows = page_rows(input.height, input.replay.is_some());
    let first = input.page * rows;
    let can_open = !input.recording.active;
    for info in input.recordings.iter().skip(first).take(rows) {
        let label = Text::literal(format!(
            "{}  ({}, {})",
            info.name,
            clock(info.duration_ms.into()),
            size(info.size)
        ));
        push(
            [x, y, 300.0, 20.0],
            label,
            can_open,
            Action::Open(info.id.clone()),
        );
        y += ROW;
    }
    let y = footer_y(input.height);
    let last = pages(input.recordings.len(), rows) - 1;
    let foot = [
        (
            tr("replay_studio.previous"),
            input.page > 0,
            Action::PreviousPage,
        ),
        (
            tr("replay_studio.next"),
            input.page < last,
            Action::NextPage,
        ),
        (tr("replay_studio.refresh"), true, Action::Refresh),
        (tr("replay_studio.open_folder"), true, Action::OpenFolder),
        (tr("gui.done"), true, Action::Done),
    ];
    for (i, (label, active, action)) in foot.into_iter().enumerate() {
        push([x + i as f32 * 61.0, y, 56.0, 20.0], label, active, action);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_reads_minutes_then_hours() {
        assert_eq!(clock(0), "0:00");
        assert_eq!(clock(61_999), "1:01");
        assert_eq!(clock(3_723_000), "1:02:03");
    }

    #[test]
    fn size_picks_the_unit() {
        assert_eq!(size(1), "1 KB");
        assert_eq!(size(1_572_864), "1.5 MB");
        assert_eq!(size(3 * 1024 * 1024 * 1024), "3.0 GB");
    }

    #[test]
    fn speed_steps_stop_at_the_ends() {
        assert_eq!(step_speed(1.0, true), Some(2.0));
        assert_eq!(step_speed(1.0, false), Some(0.5));
        assert_eq!(step_speed(16.0, true), None);
        assert_eq!(step_speed(0.25, false), None);
        // A speed set elsewhere steps to its listed neighbours.
        assert_eq!(step_speed(3.0, true), Some(4.0));
        assert_eq!(step_speed(3.0, false), Some(2.0));
    }

    #[test]
    fn seeks_stay_within_the_recording() {
        assert_eq!(seek_target(5_000, 60_000, false), 0);
        assert_eq!(seek_target(55_000, 60_000, true), 60_000);
        assert_eq!(seek_target(20_000, 60_000, true), 30_000);
    }

    #[test]
    fn fill_takes_values_in_order_or_by_position() {
        let args = ["a".to_owned(), "b".to_owned()];
        assert_eq!(fill("%s / %s", &args), "a / b");
        assert_eq!(fill("%2$s then %1$s", &args), "b then a");
        assert_eq!(fill("100%% %s %s %s", &args), "100% a b ");
    }

    #[test]
    fn pages_round_up() {
        assert_eq!(pages(0, 6), 1);
        assert_eq!(pages(6, 6), 1);
        assert_eq!(pages(7, 6), 2);
    }

    #[test]
    fn dates_read_in_utc() {
        assert_eq!(date_utc(0), "1970-01-01 00:00");
        assert_eq!(date_utc(1_797_245_436_000), "2026-12-14 10:50");
        assert_eq!(date_utc(1_709_251_140_000), "2024-02-29 23:59");
    }

    #[test]
    fn the_list_fits_above_the_bottom_row() {
        // 240 is the GUI height of a 1280x720 window at GUI scale 3.
        for height in [240.0, 270.0, 360.0, 540.0] {
            for replay in [false, true] {
                let rows = page_rows(height, replay);
                let list_end = list_top(replay) + rows as f32 * ROW;
                assert!(
                    rows >= 1 && list_end <= message_y(height),
                    "{height} {replay}"
                );
                assert!(footer_y(height) + 20.0 <= height, "{height}");
            }
        }
    }
}
