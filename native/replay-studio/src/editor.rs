//! The editor over a playing replay: the top bar (File, Camera, View, Pause Menu, Exit) and the
//! timeline (transport, clock, speed, free camera, keyframes, scenes, ruler, markers), with the
//! free camera and the camera path behind them.
//!
//! Its layout and behaviour follow Horizon's built-in Studio (`studio/topbar.rs` and
//! `studio/timeline_ui.rs`), merged there before Horizon moved from MIT to the LGPL, so they are
//! used here under the MIT licence: Copyright (c) 2026 Ludovic Marie and the Horizon contributors.

use crate::freecam::Freecam;
use crate::spline::{CameraKeyframe, CameraTrack};
use crate::values::{self, Point, Row};
use mod_api::{ClientHost, DrawContext, ReplayMarker, ReplayState, Text};
use serde::{Deserialize, Serialize};

pub const TOPBAR_H: f32 = 22.0;
pub const TIMELINE_H: f32 = 100.0;
/// The value rows under the sequence bar, from the panel's top, and their height.
const SPEED_Y: f32 = 69.0;
const TIME_Y: f32 = 84.0;
const ROW_H: f32 = 12.0;
/// GLFW's Control bit.
const CONTROL: u32 = 2;
/// The shortest stretch of time the timeline zooms to.
const MIN_VIEW_MS: f64 = 500.0;
const UNDO_STEPS: usize = 200;
const BTN_W: f32 = 18.0;
const BTN_H: f32 = 16.0;
const ITEM_H: f32 = 22.0;
/// The speeds the speed button cycles through.
pub const SPEED_CYCLE: [f64; 4] = [0.5, 1.0, 2.0, 5.0];
/// How far the step buttons move the clock.
pub const STEP_MS: u32 = 1000;
/// A cut this close to another one removes it instead.
const SPLIT_TOGGLE_MS: u32 = 250;

/// What the editor saves in the replay: the camera path (in the built-in Studio's JSON, so either
/// reads the other's) and the scene cuts.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Project {
    #[serde(flatten)]
    pub track: CameraTrack,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub splits: Vec<u32>,
    /// Playback speed over the replay's time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub speed: Vec<Point>,
    /// The sky's time of day over the replay's time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub time_of_day: Vec<Point>,
}

impl Project {
    /// The project in the replay's mod data: an empty one when it is absent, `None` when it
    /// can't be read. Keyframes and cuts come back in time order, one per time, and yaws within
    /// half a turn, whoever wrote them.
    pub fn read(data: Option<&[u8]>) -> Option<Self> {
        let Some(data) = data else {
            return Some(Self::default());
        };
        let mut project: Self = serde_json::from_slice(data).ok()?;
        let keys = &mut project.track.keyframes;
        keys.sort_by_key(|k| k.time_ms);
        keys.dedup_by_key(|k| k.time_ms);
        for k in keys.iter_mut() {
            k.yaw = if k.yaw.is_finite() {
                (k.yaw + 180.0).rem_euclid(360.0) - 180.0
            } else {
                0.0
            };
        }
        project.splits.sort_unstable();
        project.splits.dedup();
        values::tidy(&mut project.speed, Row::Speed);
        values::tidy(&mut project.time_of_day, Row::Time);
        Some(project)
    }

    pub fn bytes(&self) -> Vec<u8> {
        serde_json::to_vec_pretty(self).unwrap_or_default()
    }

    pub fn row(&self, row: Row) -> &Vec<Point> {
        match row {
            Row::Speed => &self.speed,
            Row::Time => &self.time_of_day,
        }
    }

    pub fn row_mut(&mut self, row: Row) -> &mut Vec<Point> {
        match row {
            Row::Speed => &mut self.speed,
            Row::Time => &mut self.time_of_day,
        }
    }
}

/// Something the editor asks of the game; the next client tick does it.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    Seek(u32),
    Pause,
    Resume,
    SetSpeed(f64),
    CloseReplay,
    OpenFolder,
    AddMarker,
    /// Turn the free camera on (from the view as it is) or off.
    ToggleFreecam,
    /// Put the free camera at the recorded player's eye.
    ResetToPlayer,
    /// Add a keyframe at the playhead, turning the free camera on first if needed.
    AddKeyframe,
    /// Write the project into the replay.
    Save,
    /// Grab or free the pointer, for mouse look.
    Grab(bool),
    /// Close the editor's screen, leaving the picture clear.
    Hide,
    /// Show the recordings browser.
    Browser,
    /// Tell the free camera's new speed, in blocks a second.
    ShowSpeed(f64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Menu {
    File,
    Camera,
    View,
}

/// A row of a menu: its label, its shortcut and what it does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Item {
    Recordings,
    OpenFolder,
    PauseMenu,
    Exit,
    ToggleFreecam,
    ResetToPlayer,
    LockToPath,
    AddKeyframe,
    AddMarker,
    ClearKeyframes,
    ToggleTimeline,
    Split,
    AddSpeed,
    AddTime,
    Undo,
    Redo,
}

impl Menu {
    fn items(self) -> &'static [Item] {
        match self {
            Menu::File => &[
                Item::Recordings,
                Item::OpenFolder,
                Item::PauseMenu,
                Item::Exit,
            ],
            Menu::Camera => &[
                Item::ToggleFreecam,
                Item::ResetToPlayer,
                Item::LockToPath,
                Item::AddKeyframe,
                Item::AddSpeed,
                Item::AddTime,
                Item::AddMarker,
                Item::Undo,
                Item::Redo,
                Item::ClearKeyframes,
            ],
            Menu::View => &[Item::ToggleTimeline, Item::Split],
        }
    }

    fn index(self) -> usize {
        match self {
            Menu::File => 0,
            Menu::Camera => 1,
            Menu::View => 2,
        }
    }
}

impl Item {
    fn label(self, locked: bool) -> &'static str {
        match self {
            Item::Recordings => "replay_studio.menu.recordings",
            Item::OpenFolder => "replay_studio.menu.open_folder",
            Item::PauseMenu => "replay_studio.menu.pause_menu",
            Item::Exit => "replay_studio.menu.exit",
            Item::ToggleFreecam => "replay_studio.menu.toggle_freecam",
            Item::ResetToPlayer => "replay_studio.menu.reset_to_player",
            Item::LockToPath if locked => "replay_studio.menu.unlock_path",
            Item::LockToPath => "replay_studio.menu.lock_path",
            Item::AddKeyframe => "replay_studio.menu.add_keyframe",
            Item::AddMarker => "replay_studio.menu.add_marker",
            Item::ClearKeyframes => "replay_studio.menu.clear_keyframes",
            Item::ToggleTimeline => "replay_studio.menu.timeline",
            Item::Split => "replay_studio.menu.split",
            Item::AddSpeed => "replay_studio.menu.add_speed",
            Item::AddTime => "replay_studio.menu.add_time",
            Item::Undo => "replay_studio.menu.undo",
            Item::Redo => "replay_studio.menu.redo",
        }
    }

    fn shortcut(self) -> &'static str {
        match self {
            Item::PauseMenu => "P",
            Item::AddSpeed => "J",
            Item::AddTime => "N",
            Item::Undo => "Ctrl+Z",
            Item::Redo => "Ctrl+Y",
            Item::Exit => "Esc",
            Item::ToggleFreecam => "F",
            Item::ResetToPlayer => "Home",
            Item::LockToPath => "L",
            Item::AddKeyframe => "K",
            Item::AddMarker => "M",
            Item::ToggleTimeline => "T",
            _ => "",
        }
    }
}

/// Where the top bar's parts go on a screen `width` wide.
#[derive(Clone, Copy, Debug)]
struct TopBarLayout {
    compact: bool,
    menu_x: [f32; 3],
    menu_w: [f32; 3],
    pause: [f32; 2],
    exit: [f32; 2],
}

impl TopBarLayout {
    fn new(width: f32) -> Self {
        let compact = width < 360.0;
        let menu_w = if width < 220.0 {
            [32.0, 30.0, 28.0]
        } else if width < 240.0 {
            [32.0, 48.0, 32.0]
        } else if compact {
            [34.0, 50.0, 36.0]
        } else {
            [36.0, 52.0, 40.0]
        };
        let first = if width < 240.0 {
            4.0
        } else if compact {
            8.0
        } else {
            76.0
        };
        let menu_x = [
            first,
            first + menu_w[0] + 4.0,
            first + menu_w[0] + menu_w[1] + 8.0,
        ];
        let exit_w = 46.0;
        let exit_x = (width - exit_w - 4.0).max(0.0);
        let pause_w = if width < 240.0 {
            40.0
        } else if compact {
            48.0
        } else {
            86.0
        };
        Self {
            compact,
            menu_x,
            menu_w,
            pause: [(exit_x - pause_w - 4.0).max(0.0), pause_w],
            exit: [exit_x, exit_w],
        }
    }

    fn dropdown(&self, width: f32, menu: Menu) -> [f32; 4] {
        let x = self.menu_x[menu.index()];
        let w = 175.0_f32.min((width - x - 2.0).max(1.0));
        let h = menu.items().len() as f32 * ITEM_H + 6.0;
        [x, TOPBAR_H, w, h]
    }
}

/// Where the timeline header's parts go on a screen `width` wide; the parts that don't fit are
/// left out, as the built-in Studio's are.
#[derive(Clone, Copy, Debug)]
struct HeaderLayout {
    transport_x: [f32; 5],
    time_x: f32,
    compact_time: bool,
    speed_x: Option<f32>,
    freecam_x: Option<f32>,
    freecam_w: f32,
    keyframe_x: Option<f32>,
}

impl HeaderLayout {
    fn new(width: f32) -> Self {
        let compact_time = width < 460.0;
        let time_x = 110.0;
        let mut next = time_x + if compact_time { 68.0 } else { 135.0 } + 6.0;
        let speed_x = (width >= 230.0).then_some(next);
        if speed_x.is_some() {
            next += 38.0;
        }
        let freecam_w = if width < 360.0 {
            42.0
        } else if width < 520.0 {
            78.0
        } else {
            100.0
        };
        let freecam_x = (width >= 280.0 && next + freecam_w <= width).then_some(next);
        if freecam_x.is_some() {
            next += freecam_w + 6.0;
        }
        let keyframe_x = (width >= 460.0 && next + 122.0 <= width).then_some(next);
        Self {
            transport_x: [6.0, 26.0, 46.0, 66.0, 86.0],
            time_x,
            compact_time,
            speed_x,
            freecam_x,
            freecam_w,
            keyframe_x,
        }
    }
}

/// The ruler's and the sequence bar's left edge and width on a screen `width` wide.
pub fn track_bounds(width: f32) -> (f32, f32) {
    let start = (width * 0.28).clamp(0.0, 90.0);
    let right = (width * 0.04).min(10.0);
    (start, (width - start - right).max(1.0))
}

fn inside(at: [f32; 2], rect: [f32; 4]) -> bool {
    at[0] >= rect[0] && at[0] < rect[0] + rect[2] && at[1] >= rect[1] && at[1] < rect[1] + rect[3]
}

/// `mm:ss.cc / mm:ss.cc`, or `m:ss/m:ss` on a narrow screen.
pub fn clock(position_ms: u32, duration_ms: u32, compact: bool) -> String {
    let part = |ms: u32| {
        if compact {
            format!("{}:{:02}", ms / 60_000, ms % 60_000 / 1000)
        } else {
            format!(
                "{:02}:{:02}.{:02}",
                ms / 60_000,
                ms % 60_000 / 1000,
                ms % 1000 / 10
            )
        }
    };
    let sep = if compact { "/" } else { " / " };
    format!("{}{sep}{}", part(position_ms), part(duration_ms))
}

/// The speed the speed button goes to from `speed`.
pub fn next_speed(speed: f64) -> f64 {
    SPEED_CYCLE
        .iter()
        .position(|s| (s - speed).abs() < 1e-6)
        .map_or(1.0, |i| SPEED_CYCLE[(i + 1) % SPEED_CYCLE.len()])
}

/// What a press is dragging.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Drag {
    Playhead,
    Keyframe(usize),
    Value(Row, usize),
}

/// What copy holds for paste.
#[derive(Clone, Debug)]
enum Copied {
    Camera(CameraKeyframe),
    Value(Row, f64),
}

/// The editor of one open replay.
#[derive(Clone, Debug)]
pub struct Editor {
    pub duration_ms: u32,
    pub standalone: bool,
    /// Where the playhead is drawn: the replay's clock, or a playhead drag's preview.
    pub position_ms: u32,
    /// The replay's own clock, which a drag doesn't move: a session replay never seeks before it.
    replay_ms: u32,
    pub playing: bool,
    pub speed: f64,
    pub freecam: Freecam,
    pub project: Project,
    pub markers: Vec<ReplayMarker>,
    pub timeline_visible: bool,
    pub selected_keyframe: Option<usize>,
    /// The selected point of a value row; never with a selected keyframe.
    pub selected_value: Option<(Row, usize)>,
    /// The sky's time now, which a new time-of-day point starts from.
    pub sky_time: i64,
    /// The stretch of time the timeline shows.
    view: [f64; 2],
    undo: Vec<Project>,
    redo: Vec<Project>,
    /// The project as last committed to the undo history.
    committed: Project,
    copied: Option<Copied>,
    pub selected_scene: usize,
    pub open_menu: Option<Menu>,
    /// The right button is held over the picture: the mouse turns the free camera.
    pub looking: bool,
    drag: Option<Drag>,
    /// Where a playhead drag will seek when let go.
    pending_seek: Option<u32>,
}

impl Editor {
    pub fn new(duration_ms: u32, standalone: bool, project: Project) -> Self {
        Self {
            duration_ms,
            standalone,
            position_ms: 0,
            replay_ms: 0,
            playing: true,
            speed: 1.0,
            freecam: Freecam::default(),
            committed: project.clone(),
            project,
            selected_value: None,
            sky_time: 6000,
            view: [0.0, f64::from(duration_ms.max(1))],
            undo: Vec::new(),
            redo: Vec::new(),
            copied: None,
            markers: Vec::new(),
            timeline_visible: true,
            selected_keyframe: None,
            selected_scene: 0,
            open_menu: None,
            looking: false,
            drag: None,
            pending_seek: None,
        }
    }

    /// Takes the replay's clock, unless the playhead is being dragged.
    pub fn sync(&mut self, state: &ReplayState) {
        if self.duration_ms != state.duration_ms {
            self.duration_ms = state.duration_ms;
            self.view = [0.0, f64::from(state.duration_ms.max(1))];
        }
        self.standalone = state.standalone;
        self.playing = !state.paused;
        self.speed = state.speed;
        self.replay_ms = state.position_ms;
        if self.drag != Some(Drag::Playhead) {
            self.position_ms = state.position_ms;
            self.selected_scene = self.scene_at(self.position_ms);
        }
    }

    /// The scene `time_ms` falls in, counting from 0.
    pub fn scene_at(&self, time_ms: u32) -> usize {
        self.project
            .splits
            .iter()
            .take_while(|&&t| time_ms >= t)
            .count()
    }

    /// Cuts the sequence at `time_ms`, or removes a cut that close to it.
    pub fn split_at(&mut self, time_ms: u32) {
        if time_ms == 0 || time_ms >= self.duration_ms {
            return;
        }
        let splits = &mut self.project.splits;
        if let Some(i) = splits
            .iter()
            .position(|&t| t.abs_diff(time_ms) < SPLIT_TOGGLE_MS)
        {
            splits.remove(i);
        } else {
            splits.push(time_ms);
            splits.sort_unstable();
        }
        self.selected_scene = self.scene_at(self.position_ms);
    }

    /// Removes keyframe `index`.
    pub fn remove_keyframe(&mut self, index: usize) -> bool {
        self.selected_keyframe = None;
        if index < self.project.track.keyframes.len() {
            self.end_point_drag();
            self.project.track.keyframes.remove(index);
            true
        } else {
            false
        }
    }

    /// The camera follows the path, or flies free again.
    pub fn toggle_lock(&mut self) {
        if self.freecam.locked_to_path {
            self.freecam.locked_to_path = false;
        } else if !self.project.track.keyframes.is_empty() {
            self.freecam.active = true;
            self.freecam.locked_to_path = true;
        }
    }

    /// The path's pose at the playhead, onto a camera locked to it.
    pub fn follow_path(&mut self) {
        if self.freecam.active
            && self.freecam.locked_to_path
            && let Some(pose) = self.project.track.evaluate(f64::from(self.position_ms))
        {
            self.freecam.follow(pose);
        }
    }

    /// Records the project as it is now as one step to undo back from.
    pub fn commit(&mut self) {
        if self.project != self.committed {
            let before = std::mem::replace(&mut self.committed, self.project.clone());
            self.undo.push(before);
            if self.undo.len() > UNDO_STEPS {
                self.undo.remove(0);
            }
            self.redo.clear();
        }
    }

    /// Commits once an edit is whole: a drag is one step however far it goes.
    pub fn commit_idle(&mut self) {
        if self.drag.is_none() {
            self.commit();
        }
    }

    /// Lets go of a dragged point. A drag knows its point by index, so anything else that changes
    /// the points ends it first; a playhead drag goes on.
    pub fn end_point_drag(&mut self) {
        if self.drag != Some(Drag::Playhead) {
            self.drag = None;
        }
    }

    fn travel(&mut self, back: bool) -> bool {
        self.commit();
        let (from, to) = if back {
            (&mut self.undo, &mut self.redo)
        } else {
            (&mut self.redo, &mut self.undo)
        };
        let Some(project) = from.pop() else {
            return false;
        };
        to.push(std::mem::replace(&mut self.project, project));
        self.end_point_drag();
        self.committed = self.project.clone();
        self.selected_keyframe = None;
        self.selected_value = None;
        if self.project.track.keyframes.is_empty() {
            self.freecam.locked_to_path = false;
        }
        true
    }

    /// Adds a point at the playhead, at the value the row has there now.
    fn add_value(&mut self, row: Row) {
        self.end_point_drag();
        let value = values::evaluate(self.project.row(row), f64::from(self.position_ms)).unwrap_or(
            match row {
                Row::Speed => self.speed,
                Row::Time => self.sky_time as f64,
            },
        );
        let time_ms = self.position_ms;
        let value = row.clamp(value);
        let i = values::insert(self.project.row_mut(row), Point { time_ms, value });
        self.selected_value = Some((row, i));
        self.selected_keyframe = None;
    }

    fn remove_selected(&mut self) -> bool {
        if let Some((row, i)) = self.selected_value.take() {
            let points = self.project.row_mut(row);
            if i < points.len() {
                points.remove(i);
                self.end_point_drag();
                return true;
            }
            return false;
        }
        self.selected_keyframe
            .is_some_and(|i| self.remove_keyframe(i))
    }

    fn paste(&mut self) -> bool {
        // Nothing to paste changes no point, so a drag of one goes on.
        let Some(copied) = self.copied.clone() else {
            return false;
        };
        self.end_point_drag();
        match copied {
            Copied::Camera(mut key) => {
                key.time_ms = self.position_ms;
                self.project.track.insert(key);
                self.selected_value = None;
                let now = self.position_ms;
                let keys = &self.project.track.keyframes;
                self.selected_keyframe = keys.iter().position(|k| k.time_ms == now);
                true
            }
            Copied::Value(row, value) => {
                let time_ms = self.position_ms;
                let i = values::insert(self.project.row_mut(row), Point { time_ms, value });
                self.selected_value = Some((row, i));
                self.selected_keyframe = None;
                true
            }
        }
    }

    fn copy(&mut self) {
        if let Some((row, i)) = self.selected_value {
            if let Some(p) = self.project.row(row).get(i) {
                self.copied = Some(Copied::Value(row, p.value));
            }
        } else if let Some(key) = self
            .selected_keyframe
            .and_then(|i| self.project.track.keyframes.get(i))
        {
            self.copied = Some(Copied::Camera(key.clone()));
        }
    }

    /// Shows less (`by` under 1) or more of the timeline, the playhead staying where it is.
    fn zoom_timeline(&mut self, by: f64) {
        let whole = f64::from(self.duration_ms.max(1));
        let [a, b] = self.view;
        let span = ((b - a) * by).clamp(MIN_VIEW_MS.min(whole), whole);
        let head = f64::from(self.position_ms);
        let part = ((head - a) / (b - a)).clamp(0.0, 1.0);
        let from = (head - part * span).clamp(0.0, whole - span);
        self.view = [from, from + span];
    }

    fn row_y(row: Row, height: f32) -> f32 {
        height - TIMELINE_H + if row == Row::Speed { SPEED_Y } else { TIME_Y }
    }

    fn row_at(&self, at: [f32; 2], height: f32) -> Option<Row> {
        [Row::Speed, Row::Time].into_iter().find(|&row| {
            let y = Self::row_y(row, height);
            self.timeline_visible && at[1] >= y && at[1] < y + ROW_H
        })
    }

    fn value_at(&self, at: [f32; 2], width: f32, height: f32) -> Option<(Row, usize)> {
        let row = self.row_at(at, height)?;
        let i = self.project.row(row).iter().position(|p| {
            self.shown(p.time_ms) && (at[0] - self.x_at(p.time_ms, width)).abs() <= 6.0
        })?;
        Some((row, i))
    }

    /// The wheel over the timeline: on a value row the point under the pointer, else the
    /// selected one, changes; on the sequence bar the selected keyframe's field of view does.
    /// None when the pointer isn't over the timeline.
    pub fn scroll(
        &mut self,
        at: [f32; 2],
        steps: f64,
        width: f32,
        height: f32,
    ) -> Option<Vec<Effect>> {
        if !self.timeline_visible || at[1] < height - TIMELINE_H {
            return None;
        }
        if let Some(row) = self.row_at(at, height) {
            let hit = self
                .value_at(at, width, height)
                .or(self.selected_value.filter(|(r, _)| *r == row));
            if let Some((row, i)) = hit
                && let Some(p) = self.project.row_mut(row).get_mut(i)
            {
                p.value = row.step(p.value, steps);
                self.selected_value = Some((row, i));
                self.selected_keyframe = None;
                return Some(vec![Effect::Save]);
            }
        } else if at[1] >= height - TIMELINE_H + 42.0
            && let Some(key) = self
                .keyframe_at(at, width, height)
                .or(self.selected_keyframe)
                .and_then(|i| self.project.track.keyframes.get_mut(i))
        {
            key.fov = (key.fov - steps as f32 * 2.0).clamp(5.0, 130.0);
            return Some(vec![Effect::Save]);
        } else {
            self.zoom_timeline(0.8f64.powf(steps));
        }
        Some(Vec::new())
    }

    fn shown(&self, time_ms: u32) -> bool {
        let t = f64::from(time_ms);
        t >= self.view[0] && t <= self.view[1]
    }

    fn time_at(&self, x: f32, width: f32) -> u32 {
        let (start, w) = track_bounds(width);
        let norm = ((x - start) / w).clamp(0.0, 1.0);
        let [a, b] = self.view;
        (a + f64::from(norm) * (b - a)).round() as u32
    }

    fn x_at(&self, time_ms: u32, width: f32) -> f32 {
        let (start, w) = track_bounds(width);
        let [a, b] = self.view;
        start + ((f64::from(time_ms) - a) / (b - a)).clamp(0.0, 1.0) as f32 * w
    }

    fn keyframe_at(&self, at: [f32; 2], width: f32, height: f32) -> Option<usize> {
        let bar_y = height - TIMELINE_H + 24.0 + 18.0;
        self.project.track.keyframes.iter().position(|k| {
            self.shown(k.time_ms)
                && (at[0] - self.x_at(k.time_ms, width)).abs() <= 8.0
                && (at[1] - (bar_y + 12.0)).abs() <= 10.0
        })
    }

    /// Whether `at` is over the editor's bars rather than the picture.
    pub fn over_bars(&self, at: [f32; 2], width: f32, height: f32) -> bool {
        at[1] < TOPBAR_H
            || (self.timeline_visible && at[1] >= height - TIMELINE_H)
            || self
                .open_menu
                .is_some_and(|m| inside(at, TopBarLayout::new(width).dropdown(width, m)))
    }

    /// What a menu row does.
    fn choose(&mut self, item: Item, out: &mut Vec<Effect>) {
        match item {
            Item::Recordings => out.push(Effect::Browser),
            Item::OpenFolder => out.push(Effect::OpenFolder),
            Item::PauseMenu => out.push(Effect::Hide),
            Item::Exit => out.push(Effect::CloseReplay),
            Item::ToggleFreecam => out.push(Effect::ToggleFreecam),
            Item::ResetToPlayer => out.push(Effect::ResetToPlayer),
            Item::LockToPath => self.toggle_lock(),
            Item::AddKeyframe => out.push(Effect::AddKeyframe),
            Item::AddMarker => out.push(Effect::AddMarker),
            Item::ClearKeyframes => {
                self.end_point_drag();
                self.project.track.keyframes.clear();
                self.selected_keyframe = None;
                out.push(Effect::Save);
            }
            Item::ToggleTimeline => self.timeline_visible = !self.timeline_visible,
            Item::Split => {
                self.split_at(self.position_ms);
                out.push(Effect::Save);
            }
            Item::AddSpeed | Item::AddTime => {
                self.add_value(if item == Item::AddSpeed {
                    Row::Speed
                } else {
                    Row::Time
                });
                out.push(Effect::Save);
            }
            Item::Undo | Item::Redo => {
                if self.travel(item == Item::Undo) {
                    out.push(Effect::Save);
                }
            }
        }
    }

    /// A key pressed over the editor (vanilla's key name). None when the editor doesn't use it.
    pub fn key(&mut self, key: &str, modifiers: u32) -> Option<Vec<Effect>> {
        let mut out = Vec::new();
        if modifiers & CONTROL != 0 {
            let changed = match key {
                "key.keyboard.z" => self.travel(true),
                "key.keyboard.y" => self.travel(false),
                "key.keyboard.v" => self.paste(),
                "key.keyboard.c" => {
                    self.copy();
                    false
                }
                // Control is also the free camera's boost.
                _ => return None,
            };
            if changed {
                out.push(Effect::Save);
            }
            return Some(out);
        }
        let tilt = |freecam: &mut Freecam, fov: f32, roll: f32| {
            if freecam.active && !freecam.locked_to_path {
                freecam.fov = (freecam.fov + fov).clamp(5.0, 130.0);
                freecam.roll = (freecam.roll + roll).clamp(-180.0, 180.0);
            }
        };
        match key {
            "key.keyboard.equal" => {
                self.zoom_timeline(0.8);
                return Some(out);
            }
            "key.keyboard.minus" => {
                self.zoom_timeline(1.25);
                return Some(out);
            }
            "key.keyboard.left.bracket" => {
                tilt(&mut self.freecam, -5.0, 0.0);
                return Some(out);
            }
            "key.keyboard.right.bracket" => {
                tilt(&mut self.freecam, 5.0, 0.0);
                return Some(out);
            }
            "key.keyboard.comma" => {
                tilt(&mut self.freecam, 0.0, -2.5);
                return Some(out);
            }
            "key.keyboard.period" => {
                tilt(&mut self.freecam, 0.0, 2.5);
                return Some(out);
            }
            _ => {}
        }
        let item = match key {
            "key.keyboard.escape" => Item::Exit,
            "key.keyboard.p" => Item::PauseMenu,
            "key.keyboard.j" => Item::AddSpeed,
            "key.keyboard.n" => Item::AddTime,
            "key.keyboard.f" => Item::ToggleFreecam,
            "key.keyboard.t" => Item::ToggleTimeline,
            "key.keyboard.m" => Item::AddMarker,
            "key.keyboard.home" => Item::ResetToPlayer,
            "key.keyboard.l" => Item::LockToPath,
            "key.keyboard.k" => Item::AddKeyframe,
            "key.keyboard.delete" => {
                if self.remove_selected() {
                    out.push(Effect::Save);
                }
                return Some(out);
            }
            _ => return None,
        };
        self.open_menu = None;
        self.choose(item, &mut out);
        Some(out)
    }

    /// A button went down at `at`. Returns whether the editor took it, and what it asks.
    pub fn mouse_pressed(
        &mut self,
        at: [f32; 2],
        button: i32,
        width: f32,
        height: f32,
    ) -> (bool, Vec<Effect>) {
        let mut out = Vec::new();
        if button == 1 {
            // Right button: over a keyframe it deletes it, over the picture it looks around.
            if self.timeline_visible && at[1] >= height - TIMELINE_H {
                if let Some(hit) = self.value_at(at, width, height) {
                    self.selected_value = Some(hit);
                    self.remove_selected();
                    out.push(Effect::Save);
                } else if let Some(i) = self.keyframe_at(at, width, height)
                    && self.remove_keyframe(i)
                {
                    out.push(Effect::Save);
                }
                return (true, out);
            }
            if self.freecam.active && !self.over_bars(at, width, height) {
                self.open_menu = None;
                self.looking = true;
                out.push(Effect::Grab(true));
                return (true, out);
            }
            return (false, out);
        }
        if button != 0 {
            return (false, out);
        }
        let bar = TopBarLayout::new(width);
        if let Some(menu) = self.open_menu.take() {
            let rect = bar.dropdown(width, menu);
            if inside(at, rect) {
                let row = ((at[1] - rect[1] - 3.0) / ITEM_H).floor().max(0.0) as usize;
                if let Some(&item) = menu.items().get(row) {
                    self.choose(item, &mut out);
                }
                return (true, out);
            }
        }
        if at[1] < TOPBAR_H {
            for menu in [Menu::File, Menu::Camera, Menu::View] {
                let i = menu.index();
                if inside(at, [bar.menu_x[i], 2.0, bar.menu_w[i], TOPBAR_H - 4.0]) {
                    self.open_menu = Some(menu);
                }
            }
            if inside(at, [bar.pause[0], 2.0, bar.pause[1], TOPBAR_H - 4.0]) {
                out.push(Effect::Hide);
            }
            if inside(at, [bar.exit[0], 2.0, bar.exit[1], TOPBAR_H - 4.0]) {
                out.push(Effect::CloseReplay);
            }
            return (true, out);
        }
        if !self.timeline_visible || at[1] < height - TIMELINE_H {
            return (false, out);
        }
        self.timeline_press(at, width, height, &mut out);
        (true, out)
    }

    fn timeline_press(&mut self, at: [f32; 2], width: f32, height: f32, out: &mut Vec<Effect>) {
        let panel_y = height - TIMELINE_H;
        let y = panel_y + 3.0;
        let header = HeaderLayout::new(width);
        let hit = |x: f32, w: f32| inside(at, [x, y, w, BTN_H]);
        let transport = header.transport_x;
        if hit(transport[0], BTN_W) {
            out.push(self.seek_to(0));
        } else if hit(transport[1], BTN_W) {
            out.push(self.seek_to(self.position_ms.saturating_sub(STEP_MS)));
        } else if hit(transport[2], BTN_W) {
            out.push(if self.playing {
                Effect::Pause
            } else {
                Effect::Resume
            });
        } else if hit(transport[3], BTN_W) {
            let to = self
                .position_ms
                .saturating_add(STEP_MS)
                .min(self.duration_ms);
            out.push(self.seek_to(to));
        } else if hit(transport[4], BTN_W) {
            out.push(self.seek_to(self.duration_ms));
        } else if header.speed_x.is_some_and(|x| hit(x, 32.0)) {
            out.push(Effect::SetSpeed(next_speed(self.speed)));
        } else if header.freecam_x.is_some_and(|x| hit(x, header.freecam_w)) {
            out.push(Effect::ToggleFreecam);
        } else if let Some(x) = header
            .keyframe_x
            .filter(|&x| at[1] < y + BTN_H && at[0] >= x)
        {
            if hit(x, 40.0) {
                out.push(Effect::AddKeyframe);
            } else if hit(x + 43.0, 38.0) {
                if self.remove_selected() {
                    out.push(Effect::Save);
                }
            } else if hit(x + 84.0, 38.0) {
                self.split_at(self.position_ms);
                out.push(Effect::Save);
            }
        } else if let Some(i) = self.keyframe_at(at, width, height) {
            self.selected_keyframe = Some(i);
            self.selected_value = None;
            self.drag = Some(Drag::Keyframe(i));
        } else if let Some((row, i)) = self.value_at(at, width, height) {
            self.selected_value = Some((row, i));
            self.selected_keyframe = None;
            self.drag = Some(Drag::Value(row, i));
        } else if let Some(row) = self
            .row_at(at, height)
            .filter(|_| at[0] < track_bounds(width).0)
        {
            // The row's name is its button.
            self.add_value(row);
            out.push(Effect::Save);
        } else {
            let (start, w) = track_bounds(width);
            if at[0] >= start && at[0] <= start + w && at[1] >= panel_y + 24.0 {
                // The ruler or the sequence bar: the playhead goes there, paused, and the replay
                // seeks when the button is let go.
                let t = self.time_at(at[0], width);
                self.position_ms = t;
                self.selected_scene = self.scene_at(t);
                self.drag = Some(Drag::Playhead);
                self.pending_seek = Some(t);
                out.push(Effect::Pause);
            }
        }
    }

    /// A seek the replay can do: a replay that doesn't own its session only goes forward.
    fn seek_to(&self, to: u32) -> Effect {
        Effect::Seek(if self.standalone {
            to
        } else {
            to.max(self.replay_ms)
        })
    }

    /// The pointer moved with a button held. Returns whether a drag of the editor's took it.
    pub fn mouse_dragged(&mut self, at: [f32; 2], width: f32) -> bool {
        let t = self.time_at(at[0], width);
        match self.drag {
            Some(Drag::Playhead) => {
                self.position_ms = t;
                self.selected_scene = self.scene_at(t);
                self.pending_seek = Some(t);
                true
            }
            Some(Drag::Keyframe(i)) if i < self.project.track.keyframes.len() => {
                let keys = &mut self.project.track.keyframes;
                // Another keyframe's time is taken: this one waits where it is, so the two never
                // merge and the drag keeps moving the same keyframe.
                if keys
                    .iter()
                    .enumerate()
                    .any(|(j, k)| j != i && k.time_ms == t)
                {
                    return true;
                }
                let mut key = keys.remove(i);
                key.time_ms = t;
                let i = keys.partition_point(|k| k.time_ms < t);
                keys.insert(i, key);
                self.selected_keyframe = Some(i);
                self.drag = Some(Drag::Keyframe(i));
                true
            }
            Some(Drag::Value(row, i)) if i < self.project.row(row).len() => {
                let points = self.project.row_mut(row);
                if points
                    .iter()
                    .enumerate()
                    .any(|(j, p)| j != i && p.time_ms == t)
                {
                    return true;
                }
                let mut point = points.remove(i);
                point.time_ms = t;
                let i = values::insert(points, point);
                self.selected_value = Some((row, i));
                self.drag = Some(Drag::Value(row, i));
                true
            }
            _ => false,
        }
    }

    /// A button went up: a drag ends (a playhead drag seeks, a moved keyframe saves).
    pub fn mouse_released(&mut self, button: i32) -> Vec<Effect> {
        let mut out = Vec::new();
        if button == 1 && self.looking {
            self.looking = false;
            out.push(Effect::Grab(false));
        }
        if button == 0 {
            match self.drag.take() {
                Some(Drag::Playhead) => {
                    if let Some(t) = self.pending_seek.take() {
                        out.push(self.seek_to(t));
                    }
                }
                Some(Drag::Keyframe(_) | Drag::Value(..)) => out.push(Effect::Save),
                None => {}
            }
        }
        out
    }

    /// Draws the bars on a screen `width` by `height`, `mouse` where the pointer is.
    pub fn draw(&self, host: &dyn ClientHost, draw: &mut dyn DrawContext, mouse: [f32; 2]) {
        let [width, height] = draw.size();
        self.draw_topbar(host, draw, mouse, width);
        if self.timeline_visible {
            self.draw_timeline(host, draw, mouse, width, height);
        }
        if let Some(menu) = self.open_menu {
            self.draw_dropdown(host, draw, mouse, width, menu);
        }
    }

    fn draw_topbar(&self, host: &dyn ClientHost, d: &mut dyn DrawContext, at: [f32; 2], w: f32) {
        let bar = TopBarLayout::new(w);
        d.fill([0.0, 0.0, w, TOPBAR_H], 0xEE11_1218);
        d.fill([0.0, TOPBAR_H - 1.0, w, 1.0], 0x442C_2E40);
        if !bar.compact {
            d.text(
                &tr(host, "replay_studio.topbar.title"),
                [8.0, 6.0],
                WHITE,
                true,
            );
        }
        let menus = [
            (Menu::File, "replay_studio.topbar.file"),
            (Menu::Camera, "replay_studio.topbar.camera"),
            (Menu::View, "replay_studio.topbar.view"),
        ];
        for (menu, key) in menus {
            let i = menu.index();
            let rect = [bar.menu_x[i], 2.0, bar.menu_w[i], TOPBAR_H - 4.0];
            let open = self.open_menu == Some(menu);
            let hover = inside(at, rect);
            if open || hover {
                d.fill(rect, if open { 0x446B_5BFF } else { 0x22FF_FFFF });
            }
            let color = if open {
                ACCENT
            } else if hover {
                WHITE
            } else {
                GREY
            };
            d.text(&tr(host, key), [rect[0] + 6.0, 6.0], color, true);
        }
        let pause = [bar.pause[0], 2.0, bar.pause[1], TOPBAR_H - 4.0];
        let hover = inside(at, pause);
        if hover {
            d.fill(pause, 0x28FF_FFFF);
        }
        let key = if bar.compact {
            "replay_studio.topbar.pause_short"
        } else {
            "replay_studio.topbar.pause"
        };
        d.text(
            &tr(host, key),
            [pause[0] + 6.0, 6.0],
            if hover { WHITE } else { MUTED },
            true,
        );
        let exit = [bar.exit[0], 2.0, bar.exit[1], TOPBAR_H - 4.0];
        let hover = inside(at, exit);
        d.fill(exit, if hover { 0xCC7A_2424 } else { 0x6644_1818 });
        d.text(
            &tr(host, "replay_studio.topbar.exit"),
            [exit[0] + 4.0, 6.0],
            WHITE,
            true,
        );
    }

    fn draw_dropdown(
        &self,
        host: &dyn ClientHost,
        d: &mut dyn DrawContext,
        at: [f32; 2],
        w: f32,
        menu: Menu,
    ) {
        let rect = TopBarLayout::new(w).dropdown(w, menu);
        d.fill(
            [rect[0] + 2.0, rect[1] + 2.0, rect[2], rect[3]],
            0x8800_0000,
        );
        d.fill(rect, 0xF814_151E);
        for (i, item) in menu.items().iter().enumerate() {
            let y = rect[1] + 3.0 + i as f32 * ITEM_H;
            let row = [rect[0] + 3.0, y, rect[2] - 6.0, ITEM_H];
            let hover = inside(at, row);
            if hover {
                d.fill(row, 0x336B_5BFF);
            }
            let label = tr(host, item.label(self.freecam.locked_to_path));
            d.text(
                &label,
                [rect[0] + 8.0, y + 6.0],
                if hover { WHITE } else { MUTED },
                true,
            );
            let shortcut = item.shortcut();
            if !shortcut.is_empty() {
                let x = rect[0] + rect[2] - d.text_width(shortcut) - 8.0;
                d.text(shortcut, [x, y + 6.0], SOFT, true);
            }
        }
    }

    fn draw_timeline(
        &self,
        host: &dyn ClientHost,
        d: &mut dyn DrawContext,
        at: [f32; 2],
        w: f32,
        h: f32,
    ) {
        let panel_y = h - TIMELINE_H;
        d.fill([0.0, panel_y, w, TIMELINE_H], 0xCC10_1118);
        d.fill([0.0, panel_y, w, 1.0], 0x442C_2E40);

        // Header: transport, clock, speed, free camera, keyframe buttons.
        let y = panel_y + 3.0;
        let header = HeaderLayout::new(w);
        let play = if self.playing { "||" } else { ">" };
        for (i, label) in ["|<<", "<<", play, ">>", ">>|"].into_iter().enumerate() {
            let rect = [header.transport_x[i], y, BTN_W, BTN_H];
            button(d, rect, Text::literal(label), true, inside(at, rect));
        }
        let time = clock(self.position_ms, self.duration_ms, header.compact_time);
        d.text(&time, [header.time_x, y + 4.0], WHITE, true);
        if let Some(x) = header.speed_x {
            let rect = [x, y, 32.0, BTN_H];
            let label = Text::literal(format!("{:.1}x", self.speed));
            button(d, rect, label, true, inside(at, rect));
        }
        if let Some(x) = header.freecam_x {
            let key = match (w < 520.0, self.freecam.active) {
                (true, true) => "replay_studio.timeline.freecam_active_short",
                (true, false) => "replay_studio.timeline.freecam_short",
                (false, true) => "replay_studio.timeline.freecam_on",
                (false, false) => "replay_studio.timeline.freecam_off",
            };
            let rect = [x, y, header.freecam_w, BTN_H];
            button(d, rect, tr_text(key), true, inside(at, rect));
        }
        if let Some(x) = header.keyframe_x {
            let add = [x, y, 40.0, BTN_H];
            let del = [x + 43.0, y, 38.0, BTN_H];
            let split = [x + 84.0, y, 38.0, BTN_H];
            let selected = self.selected_keyframe.is_some() || self.selected_value.is_some();
            let add_label = tr_text("replay_studio.timeline.add_keyframe");
            button(d, add, add_label, true, inside(at, add));
            let del_label = tr_text("replay_studio.timeline.delete_keyframe");
            button(d, del, del_label, selected, inside(at, del));
            let split_label = tr_text("replay_studio.timeline.split");
            button(d, split, split_label, true, inside(at, split));
        }

        // Ruler: a tick every second, labelled every 2, 5 or 10 seconds.
        let (start, tw) = track_bounds(w);
        let ruler_y = panel_y + 24.0;
        d.fill([start, ruler_y, tw, 16.0], 0x6600_0000);
        let [from, to] = self.view.map(|v| v / 1000.0);
        let secs = (to - from).max(0.1);
        let template = tr(host, "replay_studio.timeline.seconds");
        // At most one tick per four pixels and a label per forty, so any zoom stays readable.
        let nice = |pixels: f64| {
            let least = pixels * secs / f64::from(tw);
            [0.1, 0.5, 1.0, 2.0, 5.0, 10.0, 30.0, 60.0, 300.0, 600.0]
                .into_iter()
                .find(|&s| s >= least)
                .unwrap_or(3600.0)
        };
        let (tick, label_every) = (nice(4.0), nice(40.0));
        let x_of = |s: f64| start + ((s - from) / secs) as f32 * tw;
        for i in (from / tick).ceil() as i64..=(to / tick).floor() as i64 {
            d.fill([x_of(i as f64 * tick), ruler_y + 8.0, 1.0, 8.0], 0x6680_8090);
        }
        for i in (from / label_every).ceil() as i64..=(to / label_every).floor() as i64 {
            let s = i as f64 * label_every;
            let label = crate::view::fill(&template, &[((s * 10.0).round() / 10.0).to_string()]);
            d.text(&label, [x_of(s) + 2.0, ruler_y + 1.0], SOFT, true);
        }

        // The sequence bar: its scenes, the cuts between them, keyframes and markers.
        let bar_y = ruler_y + 18.0;
        let bar_h = 24.0;
        let scenes = self.project.splits.len() + 1;
        let label = if scenes > 1 {
            crate::view::fill(
                &tr(host, "replay_studio.timeline.scene_count"),
                &[scenes.to_string()],
            )
        } else {
            tr(host, "replay_studio.timeline.sequence")
        };
        d.text(&label, [6.0, bar_y + 8.0], WHITE, true);
        d.fill([start, bar_y, tw, bar_h], 0x6600_0000);
        let mut bounds = vec![0];
        bounds.extend(self.project.splits.iter().copied());
        bounds.push(self.duration_ms);
        let scene_label = tr(host, "replay_studio.timeline.scene_title");
        for (i, pair) in bounds.windows(2).enumerate() {
            let (x0, x1) = (self.x_at(pair[0], w), self.x_at(pair[1], w));
            let shade = if i % 2 == 0 { 0x5532_2A3A } else { 0x5528_2232 };
            d.fill(
                [x0 + 1.0, bar_y + 1.0, (x1 - x0 - 2.0).max(0.0), bar_h - 2.0],
                shade,
            );
            if i == self.selected_scene {
                outline(d, [x0, bar_y, x1 - x0, bar_h], 0xFF4F_C3F7);
            }
            let name = crate::view::fill(&scene_label, &[(i + 1).to_string()]);
            if x1 - x0 > d.text_width(&name) + 8.0 {
                d.text(&name, [x0 + 4.0, bar_y + 3.0], MUTED, true);
            }
            if i > 0 {
                d.fill([x0 - 1.0, bar_y - 2.0, 2.0, bar_h + 4.0], 0xFFE0_6060);
            }
        }
        for (i, k) in self.project.track.keyframes.iter().enumerate() {
            if !self.shown(k.time_ms) {
                continue;
            }
            let color = if self.selected_keyframe == Some(i) {
                0xFFFF_C83B
            } else {
                0xFF9E_7BFF
            };
            diamond(d, self.x_at(k.time_ms, w), bar_y + bar_h * 0.5, 10.0, color);
        }
        for m in self.markers.iter().filter(|m| self.shown(m.time_ms)) {
            diamond(
                d,
                self.x_at(m.time_ms, w),
                bar_y + bar_h - 5.0,
                7.0,
                0xFFFF_C83B,
            );
        }

        // The value rows.
        for row in [Row::Speed, Row::Time] {
            let y = Self::row_y(row, h);
            let key = match row {
                Row::Speed => "replay_studio.timeline.speed",
                Row::Time => "replay_studio.timeline.time",
            };
            let label = [0.0, y, start, ROW_H];
            let color = if inside(at, label) { WHITE } else { MUTED };
            d.text(&tr(host, key), [6.0, y + 2.0], color, true);
            d.fill([start, y, tw, ROW_H], 0x4400_0000);
            for (i, p) in self.project.row(row).iter().enumerate() {
                if !self.shown(p.time_ms) {
                    continue;
                }
                let color = match (self.selected_value == Some((row, i)), row) {
                    (true, _) => 0xFFFF_C83B,
                    (_, Row::Speed) => 0xFF4F_C3F7,
                    (_, Row::Time) => 0xFFFF_9F5A,
                };
                let x = self.x_at(p.time_ms, w);
                diamond(d, x, y + ROW_H * 0.5, 8.0, color);
                d.text(&row.label(p.value), [x + 6.0, y + 2.0], color, true);
            }
        }

        // The playhead, from the ruler down.
        if !self.shown(self.position_ms) {
            return;
        }
        let px = self.x_at(self.position_ms, w);
        d.fill([px - 1.0, ruler_y, 2.0, h - ruler_y - 3.0], ACCENT);
        for i in 0..5 {
            let tw = ((5 - i) * 2 - 1) as f32;
            d.fill([px - tw * 0.5, ruler_y + i as f32, tw, 1.0], WHITE);
        }
    }
}

const WHITE: u32 = 0xFFFF_FFFF;
const GREY: u32 = 0xFFA0_A0A0;
const MUTED: u32 = 0xFFC8_C8D0;
const SOFT: u32 = 0xFF90_90A0;
const ACCENT: u32 = 0xFF9E_7BFF;

fn tr(host: &dyn ClientHost, key: &str) -> String {
    host.translate(key).unwrap_or_else(|| key.to_owned())
}

fn tr_text(key: &str) -> Text {
    Text::translate(key, Vec::new())
}

fn button(d: &mut dyn DrawContext, rect: [f32; 4], label: Text, active: bool, hover: bool) {
    // A label the text boundary refuses is not drawn; the button still takes clicks.
    let _ = d.widget_button(rect, &label, active, active && hover);
}

fn outline(d: &mut dyn DrawContext, r: [f32; 4], color: u32) {
    d.fill([r[0], r[1], r[2], 1.0], color);
    d.fill([r[0], r[1] + r[3] - 1.0, r[2], 1.0], color);
    d.fill([r[0], r[1], 1.0, r[3]], color);
    d.fill([r[0] + r[2] - 1.0, r[1], 1.0, r[3]], color);
}

/// A diamond `size` across centred on (`cx`, `cy`), one row of pixels at a time.
fn diamond(d: &mut dyn DrawContext, cx: f32, cy: f32, size: f32, color: u32) {
    let half = (size * 0.5).round() as i32;
    for row in -half..=half {
        let w = ((half - row.abs()) * 2 + 1) as f32;
        d.fill([cx - w * 0.5, cy + row as f32, w, 1.0], color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor(duration_ms: u32) -> Editor {
        Editor::new(duration_ms, true, Project::default())
    }

    #[test]
    fn a_cut_near_another_removes_it() {
        let mut e = editor(30_000);
        e.split_at(5000);
        e.split_at(12_000);
        assert_eq!(e.project.splits, [5000, 12_000]);
        e.split_at(5100);
        assert_eq!(e.project.splits, [12_000]);
        // Nothing is cut at either end.
        e.split_at(0);
        e.split_at(30_000);
        assert_eq!(e.project.splits, [12_000]);
    }

    #[test]
    fn scenes_count_the_cuts_before_a_time() {
        let mut e = editor(30_000);
        e.split_at(5000);
        e.split_at(12_000);
        assert_eq!(
            [e.scene_at(0), e.scene_at(5000), e.scene_at(20_000)],
            [0, 1, 2]
        );
    }

    #[test]
    fn the_speed_button_cycles() {
        assert_eq!(next_speed(0.5), 1.0);
        assert_eq!(next_speed(2.0), 5.0);
        assert_eq!(next_speed(5.0), 0.5);
        assert_eq!(next_speed(3.0), 1.0);
    }

    #[test]
    fn the_clock_reads_centiseconds() {
        assert_eq!(clock(61_230, 90_000, false), "01:01.23 / 01:30.00");
        assert_eq!(clock(61_230, 90_000, true), "1:01/1:30");
    }

    #[test]
    fn a_session_replay_never_seeks_back() {
        let (w, h) = (640.0, 360.0);
        let mut e = editor(30_000);
        e.replay_ms = 10_000;
        e.standalone = false;
        // A playhead dragged back previews there, but the replay stays where it is.
        e.position_ms = 2000;
        assert_eq!(e.seek_to(2000), Effect::Seek(10_000));
        let start = [
            HeaderLayout::new(w).transport_x[0] + 2.0,
            h - TIMELINE_H + 6.0,
        ];
        assert_eq!(e.mouse_pressed(start, 0, w, h).1, [Effect::Seek(10_000)]);
        e.standalone = true;
        assert_eq!(e.seek_to(2000), Effect::Seek(2000));
        assert_eq!(e.mouse_pressed(start, 0, w, h).1, [Effect::Seek(0)]);
    }

    #[test]
    fn a_dragged_keyframe_stays_itself_over_another() {
        use crate::spline::CameraKeyframe;
        let key = |time_ms, x| CameraKeyframe {
            time_ms,
            position: [x, 0.0, 0.0],
            yaw: 0.0,
            pitch: 0.0,
            roll: 0.0,
            fov: 70.0,
        };
        let (w, h) = (640.0, 360.0);
        let (start, tw) = track_bounds(w);
        let mut e = editor(10_000);
        e.project.track.keyframes = vec![key(1000, 1.0), key(2000, 2.0)];
        let bar_y = h - TIMELINE_H + 24.0 + 18.0 + 12.0;
        let (_, effects) = e.mouse_pressed([start + tw * 0.2, bar_y], 0, w, h);
        assert!(effects.is_empty());
        // Onto the other keyframe's time, then past it: the same keyframe moves all the way.
        assert!(e.mouse_dragged([start + tw * 0.1, bar_y], w));
        assert!(e.mouse_dragged([start + tw * 0.05, bar_y], w));
        assert_eq!(e.mouse_released(0), [Effect::Save]);
        let keys: Vec<(u32, f64)> = e
            .project
            .track
            .keyframes
            .iter()
            .map(|k| (k.time_ms, k.position[0]))
            .collect();
        assert_eq!(keys, [(500, 2.0), (1000, 1.0)]);
        assert_eq!(e.selected_keyframe, Some(0));
    }

    #[test]
    fn changing_the_points_ends_a_drag_of_one() {
        let (w, h) = (640.0, 360.0);
        let (start, tw) = track_bounds(w);
        let y = Editor::row_y(Row::Speed, h) + ROW_H / 2.0;
        let point = |time_ms, value| Point { time_ms, value };
        // Undo, delete, paste and a new point can each leave another point at the drag's index.
        for (key, modifiers) in [
            ("key.keyboard.z", CONTROL),
            ("key.keyboard.delete", 0),
            ("key.keyboard.v", CONTROL),
            ("key.keyboard.j", 0),
        ] {
            let mut e = editor(10_000);
            *e.project.row_mut(Row::Speed) = vec![point(4000, 2.0), point(6000, 3.0)];
            e.commit();
            e.copied = Some(Copied::Value(Row::Speed, 1.5));
            e.position_ms = 1000;
            e.mouse_pressed([start + tw * 0.4, y], 0, w, h);
            assert_eq!(e.drag, Some(Drag::Value(Row::Speed, 0)));
            assert!(e.mouse_dragged([start + tw * 0.5, y], w));
            e.key(key, modifiers);
            let after = e.project.clone();
            assert!(!e.mouse_dragged([start + tw * 0.8, y], w), "{key}");
            assert!(e.mouse_released(0).is_empty(), "{key}");
            assert!(e.project == after, "{key}");
        }
    }

    #[test]
    fn a_key_that_changes_no_point_keeps_the_drag() {
        let (w, h) = (640.0, 360.0);
        let (start, tw) = track_bounds(w);
        let y = Editor::row_y(Row::Speed, h) + ROW_H / 2.0;
        // Paste with nothing copied, and delete with nothing selected.
        for (key, modifiers) in [("key.keyboard.v", CONTROL), ("key.keyboard.delete", 0)] {
            let mut e = editor(10_000);
            *e.project.row_mut(Row::Speed) = vec![Point { time_ms: 4000, value: 2.0 }];
            e.commit();
            e.mouse_pressed([start + tw * 0.4, y], 0, w, h);
            assert!(e.mouse_dragged([start + tw * 0.5, y], w));
            if key.ends_with("delete") {
                e.selected_value = None;
            }
            e.key(key, modifiers);
            assert!(e.mouse_dragged([start + tw * 0.6, y], w), "{key}");
            assert_eq!(e.mouse_released(0), [Effect::Save], "{key}");
            assert_eq!(e.project.row(Row::Speed)[0].time_ms, 6000, "{key}");
        }
    }

    #[test]
    fn a_project_reads_in_time_order() {
        let json = br#"{"keyframes":[
            {"time_ms":5000,"position":[0,0,0],"yaw":540.0,"pitch":0,"fov":70},
            {"time_ms":1000,"position":[0,0,0],"yaw":-90.0,"pitch":0,"fov":70}
        ],"splits":[9000,3000]}"#;
        let p = Project::read(Some(json)).unwrap();
        let keys: Vec<(u32, f32)> = p
            .track
            .keyframes
            .iter()
            .map(|k| (k.time_ms, k.yaw))
            .collect();
        assert_eq!(keys, [(1000, -90.0), (5000, -180.0)]);
        assert_eq!(p.splits, [3000, 9000]);
        // Absent data is an empty project; data that isn't one is unreadable, not empty.
        assert_eq!(Project::read(None), Some(Project::default()));
        assert_eq!(Project::read(Some(b"not json")), None);
    }

    #[test]
    fn dragging_the_playhead_seeks_on_release() {
        let mut e = editor(10_000);
        let (w, h) = (640.0, 360.0);
        let (start, tw) = track_bounds(w);
        let ruler = [start + tw * 0.5, h - TIMELINE_H + 30.0];
        let (taken, effects) = e.mouse_pressed(ruler, 0, w, h);
        assert!(taken);
        assert_eq!(effects, [Effect::Pause]);
        assert!(e.mouse_dragged([start + tw * 0.25, ruler[1]], w));
        assert_eq!(e.mouse_released(0), [Effect::Seek(2500)]);
    }

    #[test]
    fn the_project_keeps_the_built_in_path_format() {
        let mut p = Project::default();
        p.splits.push(4000);
        let json: serde_json::Value = serde_json::from_slice(&p.bytes()).unwrap();
        assert!(json["keyframes"].is_array());
        assert_eq!(json["splits"][0], 4000);
        // The built-in Studio's own JSON, with no cuts, reads as a project.
        let p = Project::read(Some(br#"{"keyframes":[]}"#)).unwrap();
        assert!(p.splits.is_empty());
    }

    #[test]
    fn undo_and_redo_walk_the_edits() {
        let mut e = editor(10_000);
        e.position_ms = 1000;
        e.key("key.keyboard.j", 0);
        e.commit();
        e.position_ms = 2000;
        e.key("key.keyboard.n", 0);
        e.commit();
        assert_eq!(e.project.time_of_day.len(), 1);
        e.key("key.keyboard.z", CONTROL);
        assert_eq!((e.project.speed.len(), e.project.time_of_day.len()), (1, 0));
        e.key("key.keyboard.z", CONTROL);
        assert!(e.project.speed.is_empty());
        e.key("key.keyboard.y", CONTROL);
        e.key("key.keyboard.y", CONTROL);
        assert_eq!(e.project.time_of_day[0].time_ms, 2000);
    }

    #[test]
    fn copies_paste_at_the_playhead() {
        let mut e = editor(10_000);
        e.speed = 0.5;
        e.key("key.keyboard.j", 0);
        e.key("key.keyboard.c", CONTROL);
        e.position_ms = 3000;
        assert_eq!(e.key("key.keyboard.v", CONTROL), Some(vec![Effect::Save]));
        assert_eq!(e.project.speed[1], Point { time_ms: 3000, value: 0.5 });
    }

    #[test]
    fn the_zoomed_timeline_still_maps_both_ways() {
        let mut e = editor(60_000);
        e.position_ms = 30_000;
        for _ in 0..10 {
            e.key("key.keyboard.equal", 0);
        }
        let x = e.x_at(30_000, 640.0);
        assert!(e.time_at(x, 640.0).abs_diff(30_000) < 20);
        assert!(!e.shown(0));
        for _ in 0..20 {
            e.key("key.keyboard.minus", 0);
        }
        assert_eq!(e.view, [0.0, 60_000.0]);
    }
}
