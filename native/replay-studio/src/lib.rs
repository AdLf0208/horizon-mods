//! Replay Studio: the replay editor, as a sandboxed Horizon mod.
//!
//! Recording, `.mcpr` files and playback stay in the game; the mod drives them through the replay
//! calls of `horizon-mod-api` and draws the editor on top. F8 opens the recordings browser
//! (record and stop, open a replay); a replay opens the editor over it: the top bar, the timeline,
//! the free camera and camera paths, saved in the replay as the built-in Studio saves them.

mod commands;
mod editor;
mod freecam;
mod spline;
mod values;
mod view;

use editor::{Editor, Effect, Project};
use glam::DVec3;
use mod_api::client::widgets::{Button, Outcome, WidgetId, Widgets};
use mod_api::{
    CameraDetachedEvent, CameraPoseEvent, CameraRollEvent, ClientHost, ClientTickPreEvent,
    CommandEvent, ComputeFovEvent, Flow, Hooks, KeyConflictContext, KeyRegistration,
    PlayerTurnEvent, REPLAY_MAX_SPEED, REPLAY_MIN_SPEED, RecordingError, RecordingInfo,
    RegisterClientCommandsEvent, Registrar, RegistrationContext, RenderHandEvent,
    ReplayAdvancedEvent, ReplayClosedEvent, ReplayEditError, ReplayError, ReplayOpenFailedEvent, SkyEnvironmentEvent,
    ReplayOpenedEvent, ScreenKeyPressedPreEvent, ScreenMouseButtonPressedPreEvent,
    ScreenMouseButtonReleasedPreEvent, ScreenMouseDraggedPreEvent, ScreenMouseScrolledPreEvent,
    ScreenRenderPostEvent, ScreenTransparentBackgroundEvent, SubmitCustomGeometryEvent, Text,
    WorldDepth, WorldLine,
};
use std::sync::Mutex;
use view::{Action, Input, Slot};

/// The mod's id: its screen, its settings folder and its key's line in the game's key file.
pub const ID: &str = "replay_studio";
/// The key that opens the studio, its id within the mod.
pub const KEY_OPEN: &str = "open";
pub const DEFAULT_KEY_OPEN: &str = "key.keyboard.f8";

/// The screen's widgets and what each one does, rebuilt when the buttons change.
#[derive(Default)]
struct Screen {
    widgets: Widgets,
    actions: Vec<(WidgetId, Action, [f32; 4])>,
}

impl Screen {
    /// Puts `slots` on the screen: in place when the same buttons sit in the same places (so
    /// focus and hover stay), else from scratch.
    fn show(&mut self, slots: Vec<Slot>) {
        let same = self.actions.len() == slots.len()
            && self
                .actions
                .iter()
                .zip(&slots)
                .all(|((_, action, rect), slot)| *action == slot.action && *rect == slot.rect);
        if !same {
            *self = Self::default();
        }
        for (i, slot) in slots.into_iter().enumerate() {
            if same {
                if let Some(button) = self.widgets.button_mut(self.actions[i].0) {
                    button.label = slot.label;
                    button.active = slot.active;
                }
            } else {
                let mut button = Button::new(slot.rect, slot.label);
                button.active = slot.active;
                let id = self.widgets.add_button(button);
                self.actions.push((id, slot.action, slot.rect));
            }
        }
    }

    fn action(&self, id: WidgetId) -> Option<Action> {
        self.actions
            .iter()
            .find(|(w, _, _)| *w == id)
            .map(|(_, a, _)| a.clone())
    }
}

/// What the mod keeps between hooks.
#[derive(Default)]
struct State {
    screen: Screen,
    recordings: Vec<RecordingInfo>,
    page: usize,
    /// Read the recordings folder again on the next client tick.
    refresh: bool,
    /// Presses waiting for the next client tick, whose host can act.
    pending: Vec<Action>,
    /// The `replay_open` request this mod is waiting on.
    request: u32,
    /// The last thing that went wrong, as a translation key.
    message: Option<&'static str>,
    /// Recordings a page holds on the screen as last drawn.
    rows: usize,
    /// Whether the last tick saw a recording being finalized.
    finalizing: bool,
    /// The editor of the open replay.
    editor: Option<Editor>,
    /// What the editor asked, for the next client tick.
    effects: Vec<Effect>,
    /// The screen shows the recordings browser over the replay instead of the editor's bars.
    browsing: bool,
    /// Open the editor's screen as soon as no other screen is in the way.
    show_editor: bool,
    /// The player hid the editor (P or F8); otherwise it comes back whenever the game closes it,
    /// as a seek backwards does when it rebuilds the replay's world.
    hidden: bool,
    /// When the camera path last changed without being written into the replay.
    unsaved_since: Option<u64>,
    /// The replay's saved project could not be read: the editor never writes over it.
    unreadable_project: bool,
    /// The view the game placed this frame, before the free camera replaced it: the player's.
    view: Option<([f64; 3], f32, f32)>,
    /// The game's field of view this frame, before the free camera's.
    fov: f32,
    /// The screen's size in GUI pixels, as last drawn.
    size: [f32; 2],
    /// When the free camera last moved, for its flight.
    last_frame: Option<u64>,
    /// The grabbed pointer's summed motion as last read, for mouse look.
    motion: Option<[f64; 2]>,
}

/// How long an edit waits before it is written into the replay, so a run of edits writes once.
const SAVE_DELAY_MS: u64 = 2000;

#[derive(Default)]
struct ReplayStudio(Mutex<State>);

impl ReplayStudio {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Runs `input` on the open screen's widgets and queues what a pressed button does.
    fn input(&self, host: &dyn ClientHost, input: impl FnOnce(&mut Widgets) -> Outcome) -> Flow {
        if host.mod_screen() != Some(ID) {
            return Flow::Continue;
        }
        let mut guard = self.state();
        let state = &mut *guard;
        if state.editing() {
            return Flow::Continue;
        }
        let outcome = input(&mut state.screen.widgets);
        if let Outcome::Pressed(id) = outcome
            && let Some(action) = state.screen.action(id)
        {
            state.pending.push(action);
        }
        if outcome.handled() {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }

    /// Does what a button asked, with the tick's host.
    fn act(&self, host: &mut dyn ClientHost, state: &mut State, action: Action) {
        let replay = host.replay_state();
        let result: Result<(), &'static str> = match action {
            Action::Record => host
                .recording_start(None)
                .map(drop)
                .map_err(recording_error),
            Action::Stop => host.recording_stop().map(drop).map_err(recording_error),
            Action::Open(id) => match host.replay_open(&id) {
                Ok(request) => {
                    state.request = request;
                    host.mod_screen_close(ID);
                    Ok(())
                }
                Err(e) => Err(replay_error(e)),
            },
            Action::PreviousPage => {
                state.page = state.page.saturating_sub(1);
                Ok(())
            }
            Action::NextPage => {
                let last = view::pages(state.recordings.len(), state.rows) - 1;
                state.page = (state.page + 1).min(last);
                Ok(())
            }
            Action::Refresh => {
                state.refresh = true;
                Ok(())
            }
            Action::OpenFolder => {
                if host.open_recordings_folder() {
                    Ok(())
                } else {
                    Err("replay_studio.error.folder")
                }
            }
            Action::Pause => host.replay_pause().map_err(replay_error),
            Action::Resume => host.replay_resume().map_err(replay_error),
            Action::Back | Action::Forward => match replay {
                Some(r) => {
                    let to =
                        view::seek_target(r.position_ms, r.duration_ms, action == Action::Forward);
                    host.replay_seek(to).map_err(replay_error)
                }
                None => Err(replay_error(ReplayError::NotOpen)),
            },
            Action::Slower | Action::Faster => {
                match replay.and_then(|r| view::step_speed(r.speed, action == Action::Faster)) {
                    Some(speed) => host.replay_set_speed(speed).map_err(replay_error),
                    None => Ok(()),
                }
            }
            // Pending camera edits go into the replay first; a failed write keeps it open.
            Action::CloseReplay if !self.save(host, state) => {
                Err(state.message.unwrap_or("replay_studio.error.save"))
            }
            Action::CloseReplay => host.replay_close().map_err(replay_error),
            Action::Done => {
                if state.editor.is_some() {
                    state.browsing = false;
                } else {
                    host.mod_screen_close(ID);
                }
                Ok(())
            }
        };
        state.message = result.err();
    }

    /// Does what the editor asked, with the tick's host.
    fn apply(&self, host: &mut dyn ClientHost, state: &mut State, effect: Effect) {
        let now = host.millis();
        let player_view = state.view;
        let fov = state.fov;
        let Some(editor) = state.editor.as_mut() else {
            return;
        };
        let start_freecam = |editor: &mut Editor| {
            let (position, yaw, pitch) = player_view.unwrap_or(([0.0; 3], 0.0, 0.0));
            editor
                .freecam
                .activate(DVec3::from_array(position), yaw, pitch, fov);
        };
        let result: Result<(), &'static str> = match effect {
            Effect::Seek(to) => host.replay_seek(to).map_err(replay_error),
            Effect::Pause => host.replay_pause().map_err(replay_error),
            Effect::Resume => host.replay_resume().map_err(replay_error),
            Effect::SetSpeed(speed) => host.replay_set_speed(speed).map_err(replay_error),
            Effect::OpenFolder => {
                if host.open_recordings_folder() {
                    Ok(())
                } else {
                    Err("replay_studio.error.folder")
                }
            }
            Effect::AddMarker => {
                let template = translated(host, "replay_studio.timeline.marker");
                let label = view::fill(&template, &[(editor.markers.len() + 1).to_string()]);
                match host.replay_add_marker(&label) {
                    Ok(_) => {
                        editor.markers = host.replay_markers().unwrap_or_default();
                        Ok(())
                    }
                    Err(_) => Err("replay_studio.error.marker"),
                }
            }
            Effect::ToggleFreecam => {
                if editor.freecam.active {
                    editor.freecam.deactivate();
                    if editor.looking {
                        editor.looking = false;
                        host.mod_screen_grab_pointer(ID, false);
                    }
                } else {
                    start_freecam(editor);
                }
                Ok(())
            }
            Effect::ResetToPlayer => {
                start_freecam(editor);
                Ok(())
            }
            Effect::AddKeyframe => {
                if !editor.freecam.active {
                    start_freecam(editor);
                }
                let keyframe = editor.freecam.keyframe(editor.position_ms);
                let time = keyframe.time_ms;
                editor.end_point_drag();
                editor.project.track.insert(keyframe);
                editor.selected_keyframe = editor
                    .project
                    .track
                    .keyframes
                    .iter()
                    .position(|k| k.time_ms == time);
                state.unsaved_since.get_or_insert(now);
                Ok(())
            }
            Effect::Save => {
                state.unsaved_since.get_or_insert(now);
                Ok(())
            }
            Effect::Grab(grab) => {
                host.mod_screen_grab_pointer(ID, grab);
                state.motion = host.mod_screen_mouse_motion(ID);
                Ok(())
            }
            Effect::Hide => {
                state.hidden = true;
                self.save(host, state);
                host.mod_screen_close(ID);
                Ok(())
            }
            Effect::Browser => {
                state.browsing = true;
                state.refresh = true;
                Ok(())
            }
            Effect::ShowSpeed(speed) => {
                let template = translated(host, "replay_studio.freecam.speed");
                let text = view::fill(&template, &[format!("{speed:.1}")]);
                let _ = host.show_action_bar(Text::literal(text));
                Ok(())
            }
            // A failed write keeps the replay open, its message shown and the path unsaved.
            Effect::CloseReplay if !self.save(host, state) => Ok(()),
            Effect::CloseReplay => host.replay_close().map_err(replay_error),
        };
        if let Err(key) = result {
            state.message = Some(key);
        }
    }

    /// Runs a `/replaystudio` command; answers the chat line that says how it went.
    fn run(
        &self,
        host: &mut dyn ClientHost,
        state: &mut State,
        command: commands::Command,
    ) -> view::Line {
        use commands::Command as C;
        let none = Vec::new;
        // A camera command needs the editor of an open replay.
        let editing = matches!(
            command,
            C::Freecam(_) | C::AddKeyframe | C::RemoveKeyframe(_) | C::ClearKeyframes | C::Path(_)
        );
        if editing && state.editor.is_none() {
            return ("replay_studio.command.replay_required", none());
        }
        let now = host.millis();
        match command {
            C::Usage => ("replay_studio.command.usage", none()),
            C::RecordStart(name) => match host.recording_start(name.as_deref()) {
                Ok(id) => ("replay_studio.command.record.started", vec![id]),
                Err(e) => (recording_error(e), none()),
            },
            C::RecordStop => match host.recording_stop() {
                Ok(id) => ("replay_studio.command.record.stopped", vec![id]),
                Err(e) => (recording_error(e), none()),
            },
            C::RecordStatus => view::recording_line(&host.recording_status()),
            C::Open(id) => match host.replay_open(&id) {
                Ok(request) => {
                    state.request = request;
                    ("replay_studio.command.replay.opening", vec![id])
                }
                Err(e) => (replay_error(e), none()),
            },
            C::Pause => replied(host.replay_pause(), "replay_studio.command.replay.paused"),
            C::Resume => replied(host.replay_resume(), "replay_studio.command.replay.resumed"),
            C::Speed(speed) if !(REPLAY_MIN_SPEED..=REPLAY_MAX_SPEED).contains(&speed) => {
                let range = vec![REPLAY_MIN_SPEED.to_string(), REPLAY_MAX_SPEED.to_string()];
                ("replay_studio.command.replay.speed_invalid", range)
            }
            C::Speed(speed) => match host.replay_set_speed(speed) {
                Ok(()) => (
                    "replay_studio.command.replay.speed",
                    vec![speed.to_string()],
                ),
                Err(e) => (replay_error(e), none()),
            },
            C::Seek(ms) => match host.replay_seek(ms) {
                Ok(()) => (
                    "replay_studio.command.replay.seeked",
                    vec![view::clock(ms.into())],
                ),
                Err(e) => (replay_error(e), none()),
            },
            C::ReplayStatus => match host.replay_state() {
                Some(replay) => view::replay_line(&replay),
                None => ("replay_studio.error.not_open", none()),
            },
            C::CloseReplay if !self.save(host, state) => {
                (state.message.unwrap_or("replay_studio.error.save"), none())
            }
            C::CloseReplay => replied(host.replay_close(), "replay_studio.command.replay.closed"),
            C::Freecam(on) => {
                if state.freecam().is_some() != on {
                    self.apply(host, state, Effect::ToggleFreecam);
                }
                if on {
                    ("replay_studio.command.freecam.on", none())
                } else {
                    ("replay_studio.command.freecam.off", none())
                }
            }
            C::AddKeyframe => {
                self.apply(host, state, Effect::AddKeyframe);
                let at = state.editor.as_ref().map_or(0, |e| e.position_ms);
                (
                    "replay_studio.command.keyframe.added",
                    vec![view::clock(at.into())],
                )
            }
            C::RemoveKeyframe(index) => {
                if state
                    .editor
                    .as_mut()
                    .is_some_and(|e| e.remove_keyframe(index))
                {
                    state.unsaved_since.get_or_insert(now);
                    (
                        "replay_studio.command.keyframe.removed",
                        vec![index.to_string()],
                    )
                } else {
                    ("replay_studio.command.keyframe.index_invalid", none())
                }
            }
            C::ClearKeyframes => {
                if let Some(editor) = state.editor.as_mut() {
                    editor.end_point_drag();
                    editor.project.track.keyframes.clear();
                    editor.selected_keyframe = None;
                    editor.freecam.locked_to_path = false;
                }
                state.unsaved_since.get_or_insert(now);
                ("replay_studio.command.keyframe.cleared", none())
            }
            C::Path(lock) => {
                let Some(editor) = state.editor.as_mut() else {
                    return ("replay_studio.command.replay_required", none());
                };
                if lock && editor.project.track.keyframes.is_empty() {
                    ("replay_studio.command.path.needs_keyframes", none())
                } else {
                    if editor.freecam.locked_to_path != lock {
                        editor.toggle_lock();
                    }
                    if lock {
                        ("replay_studio.command.path.locked", none())
                    } else {
                        ("replay_studio.command.path.unlocked", none())
                    }
                }
            }
        }
    }

    /// Writes the camera path into the replay, if it changed since it was last written. Returns
    /// whether nothing is left unsaved: false when the write failed and the path waits to retry.
    fn save(&self, host: &mut dyn ClientHost, state: &mut State) -> bool {
        let (Some(editor), Some(_)) = (&state.editor, state.unsaved_since) else {
            return true;
        };
        if state.unreadable_project {
            // The replay holds a project this editor couldn't read: keep it, drop the edits.
            state.unsaved_since = None;
            state.message = Some("replay_studio.error.project_unreadable");
            return true;
        }
        let project = &editor.project;
        let data = (*project != Project::default()).then(|| project.bytes());
        state.unsaved_since = None;
        let key = match host.replay_write_mod_data(data) {
            // A replay that is gone has nothing to save into.
            Ok(()) | Err(ReplayEditError::NotOpen) => return true,
            Err(ReplayEditError::Stale) => "replay_studio.error.save_stale",
            Err(ReplayEditError::TooLarge) => "replay_studio.error.save_too_large",
            Err(_) => "replay_studio.error.save",
        };
        state.message = Some(key);
        // The path stays unsaved, and the next tick past the delay tries again.
        state.unsaved_since = Some(host.millis());
        false
    }
}

/// The recording whose row the pointer is over, in the browser.
fn hovered(state: &State, at: [f32; 2]) -> Option<&RecordingInfo> {
    let id = state
        .screen
        .actions
        .iter()
        .find_map(|(_, action, r)| match action {
            Action::Open(id)
                if at[0] >= r[0] && at[0] < r[0] + r[2] && at[1] >= r[1] && at[1] < r[1] + r[3] =>
            {
                Some(id)
            }
            _ => None,
        })?;
    state.recordings.iter().find(|info| &info.id == id)
}

impl State {
    /// The screen is the editor's, not the browser's.
    fn editing(&self) -> bool {
        self.editor.is_some() && !self.browsing
    }

    /// The free camera, when it is on.
    fn freecam(&self) -> Option<&freecam::Freecam> {
        self.editor
            .as_ref()
            .map(|e| &e.freecam)
            .filter(|f| f.active)
    }
}

/// The message for a recorder refusal.
fn recording_error(e: RecordingError) -> &'static str {
    match e {
        RecordingError::AlreadyRecording => "replay_studio.error.already_recording",
        RecordingError::NotConnected => "replay_studio.error.not_connected",
        RecordingError::NotRecording => "replay_studio.error.not_recording",
        RecordingError::Finalizing => "replay_studio.recording.finalizing",
        _ => "replay_studio.error.disk",
    }
}

/// The message for a playback refusal or failed open.
fn replay_error(e: ReplayError) -> &'static str {
    match e {
        ReplayError::NotFound => "replay_studio.error.not_found",
        ReplayError::Unreadable => "replay_studio.error.unreadable",
        ReplayError::NotOpen => "replay_studio.error.not_open",
        ReplayError::BackwardSeek => "replay_studio.error.backward_seek",
        ReplayError::WorldBusy => "replay_studio.error.world_busy",
        ReplayError::Superseded => "replay_studio.error.superseded",
        _ => "replay_studio.error.unavailable",
    }
}

fn translated(host: &dyn ClientHost, key: &str) -> String {
    host.translate(key).unwrap_or_else(|| key.to_owned())
}

/// A line in the selected language, its placeholders filled.
fn line(host: &dyn ClientHost, (key, args): view::Line) -> String {
    view::fill(&translated(host, key), &args)
}

#[mod_api::horizon_mod]
impl Hooks for ReplayStudio {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        r.register_key_mapping(
            KeyRegistration::new(KEY_OPEN, DEFAULT_KEY_OPEN)
                .label("key.replay_studio.open")
                .context(KeyConflictContext::InGame),
        );
    }

    fn register_client_commands(
        &self,
        _: &mut dyn ClientHost,
        event: &mut RegisterClientCommandsEvent<'_>,
    ) {
        event.commands.extend(
            commands::USAGES
                .iter()
                .map(|&usage| mod_api::Command::new(usage)),
        );
    }

    fn command(&self, host: &mut dyn ClientHost, event: &mut CommandEvent<'_>) -> Flow {
        let Some(command) = commands::parse(event.command) else {
            return Flow::Continue;
        };
        let mut guard = self.state();
        let (key, args) = self.run(host, &mut guard, command);
        let args = args.into_iter().map(Text::literal).collect();
        let _ = host.chat_line(Text::translate(key, args));
        Flow::Cancel
    }

    fn client_tick_pre(&self, host: &mut dyn ClientHost, _: &mut ClientTickPreEvent) {
        let mut guard = self.state();
        let state = &mut *guard;
        if host.consume_click(ID, KEY_OPEN) {
            if state.editor.is_some() {
                state.show_editor = true;
                state.hidden = false;
            } else if host.mod_screen_open(ID) {
                state.refresh = true;
                state.message = None;
            }
        }
        if state.editor.is_some()
            && !state.hidden
            && host.mod_screen().is_none()
            && host.current_screen().is_none()
        {
            state.show_editor = true;
        }
        // A replay's editor opens once its world is in place, and again on the open key.
        if state.show_editor && state.editor.is_some() && host.mod_screen_open(ID) {
            state.show_editor = false;
            state.browsing = false;
            state.message = None;
        }
        if let (Some(editor), Some(replay)) = (state.editor.as_mut(), host.replay_state()) {
            editor.sync(&replay);
        }
        for effect in std::mem::take(&mut state.effects) {
            self.apply(host, state, effect);
        }
        if let Some(editor) = state.editor.as_mut() {
            editor.commit_idle();
        }
        if state
            .unsaved_since
            .is_some_and(|t| host.millis().saturating_sub(t) >= SAVE_DELAY_MS)
        {
            self.save(host, state);
        }
        // A finished recording appears in the folder once its archive is written.
        let finalizing = host.recording_status().finalizing;
        if state.finalizing && !finalizing {
            state.refresh = true;
        }
        state.finalizing = finalizing;
        for action in std::mem::take(&mut state.pending) {
            self.act(host, state, action);
        }
        if state.refresh {
            state.refresh = false;
            state.recordings = host.recordings();
            state.page = state
                .page
                .min(view::pages(state.recordings.len(), state.rows) - 1);
        }
    }

    fn replay_opened(&self, host: &mut dyn ClientHost, event: &mut ReplayOpenedEvent<'_>) {
        let mut guard = self.state();
        let state = &mut *guard;
        if event.request == state.request {
            state.request = 0;
        }
        // A failed read or a project this editor can't decode is not an empty one: the editor
        // starts empty but never writes over what the replay holds.
        let project = host
            .replay_read_mod_data()
            .ok()
            .and_then(|data| Project::read(data.as_deref()));
        state.unreadable_project = project.is_none();
        let mut editor = Editor::new(
            event.duration_ms,
            event.standalone,
            project.unwrap_or_default(),
        );
        editor.markers = host.replay_markers().unwrap_or_default();
        state.editor = Some(editor);
        state.unsaved_since = None;
        state.browsing = false;
        state.show_editor = true;
        state.hidden = false;
    }

    fn replay_advanced(&self, host: &mut dyn ClientHost, _: &mut ReplayAdvancedEvent) {
        let mut guard = self.state();
        let state = &mut *guard;
        let (Some(editor), Some(replay)) = (state.editor.as_mut(), host.replay_state()) else {
            return;
        };
        editor.sync(&replay);
        // Speed keyframes set how fast the replay plays.
        if let Some(speed) =
            values::evaluate(&editor.project.speed, f64::from(replay.position_ms))
        {
            let speed = speed.clamp(REPLAY_MIN_SPEED, REPLAY_MAX_SPEED);
            if (speed - replay.speed).abs() > 1e-3 {
                let _ = host.replay_set_speed(speed);
            }
        }
    }

    fn sky_environment(&self, _: &dyn ClientHost, event: &mut SkyEnvironmentEvent) {
        let mut guard = self.state();
        if let Some(editor) = guard.editor.as_mut() {
            let at = f64::from(editor.position_ms);
            if let Some(time) = values::evaluate(&editor.project.time_of_day, at) {
                event.day_time = time.round() as i64;
            }
            editor.sky_time = event.day_time;
        }
    }

    fn replay_open_failed(&self, _: &mut dyn ClientHost, event: &mut ReplayOpenFailedEvent<'_>) {
        let mut guard = self.state();
        let state = &mut *guard;
        if event.request == state.request {
            state.request = 0;
            state.message = Some(replay_error(event.error));
        }
    }

    fn replay_closed(&self, _: &mut dyn ClientHost, _: &mut ReplayClosedEvent<'_>) {
        let mut guard = self.state();
        let state = &mut *guard;
        state.refresh = true;
        state.editor = None;
        state.effects.clear();
        state.browsing = false;
        state.show_editor = false;
        state.hidden = false;
        state.unsaved_since = None;
        state.unreadable_project = false;
        state.last_frame = None;
    }

    fn screen_render_post(&self, host: &dyn ClientHost, event: &mut ScreenRenderPostEvent<'_>) {
        if host.mod_screen() != Some(ID) {
            return;
        }
        let [width, height] = event.draw.size();
        let mut guard = self.state();
        let state = &mut *guard;
        state.size = [width, height];
        if state.editing() {
            if let Some(editor) = &state.editor {
                editor.draw(host, &mut *event.draw, event.screen.mouse);
            }
            if let Some(key) = state.message {
                let text = translated(host, key);
                let y = height - editor::TIMELINE_H - 12.0;
                event.draw.text(&text, [6.0, y], 0xFFFF_6060, true);
            }
            return;
        }
        let replay = host.replay_state();
        let recording = host.recording_status();
        state.rows = view::page_rows(height, replay.is_some());
        state.page = state
            .page
            .min(view::pages(state.recordings.len(), state.rows) - 1);
        let slots = view::slots(&Input {
            width,
            height,
            replay: replay.as_ref(),
            recording: &recording,
            recordings: &state.recordings,
            page: state.page,
        });
        state.screen.show(slots);

        let x = (width / 2.0 - 150.0).floor();
        event
            .draw
            .fill([x - 6.0, 14.0, 312.0, height - 28.0], 0xA000_0000);
        let title = translated(host, "replay_studio.title");
        let title_x = (width - event.draw.text_width(&title)) / 2.0;
        event.draw.text(&title, [title_x, 22.0], 0xFFFF_FFFF, true);
        let status = line(host, view::recording_line(&recording));
        event.draw.text(&status, [x, 46.0], 0xFFE0_E0E0, true);
        if let Some(r) = &replay {
            let clock = line(host, view::replay_line(r));
            event.draw.text(&clock, [x, 96.0], 0xFFE0_E0E0, true);
        }
        if state.recordings.is_empty() {
            let empty = translated(host, "replay_studio.empty");
            let y = view::list_top(replay.is_some()) + 6.0;
            event.draw.text(&empty, [x, y], 0xFFA0_A0A0, true);
        }
        if let Some(key) = state.message {
            let text = translated(host, key);
            event
                .draw
                .text(&text, [x, view::message_y(height)], 0xFFFF_6060, true);
        } else if let Some(info) = hovered(state, event.screen.mouse) {
            let text = line(host, view::details_line(info));
            event
                .draw
                .text(&text, [x, view::message_y(height)], 0xFFA0_A0A0, true);
        }
        // A refused label is not drawn; the buttons still take clicks.
        let _ = state
            .screen
            .widgets
            .draw(&mut *event.draw, host, event.screen.mouse);
    }

    fn screen_mouse_button_pressed_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseButtonPressedPreEvent<'_>,
    ) -> Flow {
        let (at, button, modifiers) = (event.screen.mouse, event.button, event.modifiers);
        if host.mod_screen() == Some(ID) {
            let mut guard = self.state();
            let state = &mut *guard;
            if state.editing() {
                let [w, h] = state.size;
                let Some(editor) = state.editor.as_mut() else {
                    return Flow::Continue;
                };
                let (taken, effects) = editor.mouse_pressed(at, button, w, h);
                state.message = None;
                state.effects.extend(effects);
                return if taken { Flow::Cancel } else { Flow::Continue };
            }
        }
        self.input(host, |w| w.mouse_pressed(host, at, button, modifiers))
    }

    fn screen_mouse_button_released_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseButtonReleasedPreEvent<'_>,
    ) -> Flow {
        let button = event.button;
        if host.mod_screen() == Some(ID) {
            let mut guard = self.state();
            let state = &mut *guard;
            let browsing = state.browsing;
            if let Some(editor) = state.editor.as_mut().filter(|_| !browsing) {
                let effects = editor.mouse_released(button);
                state.effects.extend(effects);
                return Flow::Cancel;
            }
        }
        self.input(host, |w| w.mouse_released(button))
    }

    fn screen_mouse_dragged_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseDraggedPreEvent<'_>,
    ) -> Flow {
        if host.mod_screen() != Some(ID) {
            return Flow::Continue;
        }
        let mut guard = self.state();
        let state = &mut *guard;
        let (width, browsing) = (state.size[0], state.browsing);
        let taken = state
            .editor
            .as_mut()
            .filter(|_| !browsing)
            .is_some_and(|editor| editor.mouse_dragged(event.screen.mouse, width));
        if taken { Flow::Cancel } else { Flow::Continue }
    }

    fn screen_mouse_scrolled_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseScrolledPreEvent<'_>,
    ) -> Flow {
        if host.mod_screen() != Some(ID) {
            return Flow::Continue;
        }
        let mut guard = self.state();
        let state = &mut *guard;
        if !state.editing() {
            return Flow::Continue;
        }
        let [w, h] = state.size;
        if let Some(effects) = state
            .editor
            .as_mut()
            .and_then(|e| e.scroll(event.screen.mouse, event.scroll[1].signum(), w, h))
        {
            state.effects.extend(effects);
            return Flow::Cancel;
        }
        if let Some(editor) = state.editor.as_mut().filter(|e| e.freecam.active) {
            let steps = event.scroll[1].signum() as i32;
            editor.freecam.adjust_speed(steps);
            let speed = editor.freecam.speed;
            state.effects.push(Effect::ShowSpeed(speed));
        }
        Flow::Cancel
    }

    fn screen_transparent_background(
        &self,
        host: &dyn ClientHost,
        _: &mut ScreenTransparentBackgroundEvent<'_>,
    ) -> Flow {
        // The editor leaves the picture clear: no dark veil over the replay.
        if host.mod_screen() == Some(ID) && self.state().editing() {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }

    fn camera_pose(&self, host: &dyn ClientHost, event: &mut CameraPoseEvent<'_>) {
        let mut guard = self.state();
        let state = &mut *guard;
        state.view = Some((*event.position, event.yaw, event.pitch));
        let now = host.millis();
        let seconds = state
            .last_frame
            .map_or(0.0, |t| now.saturating_sub(t) as f64 / 1000.0)
            .min(0.1);
        state.last_frame = Some(now);
        let looking = state.editor.as_ref().is_some_and(|e| e.looking);
        let turn = if looking {
            let motion = host.mod_screen_mouse_motion(ID);
            let turn = match (state.motion, motion) {
                (Some(a), Some(b)) => [b[0] - a[0], b[1] - a[1]],
                _ => [0.0; 2],
            };
            state.motion = motion;
            turn
        } else {
            [0.0; 2]
        };
        // The keys fly the camera over the editor or with no screen open, not under a menu.
        let flying = match host.mod_screen() {
            Some(id) => id == ID && state.editing(),
            None => host.current_screen().is_none(),
        };
        let replay = host.replay_state();
        let Some(editor) = state.editor.as_mut().filter(|e| e.freecam.active) else {
            return;
        };
        if editor.freecam.locked_to_path {
            if let Some(replay) = &replay {
                editor.position_ms = replay.position_ms;
            }
            editor.follow_path();
        } else {
            let degrees = freecam::DEGREES_PER_MOTION as f32;
            editor
                .freecam
                .turn(turn[0] as f32 * degrees, turn[1] as f32 * degrees);
            if flying {
                let key = |name: &str| host.is_key_down(name);
                let axis = |plus: bool, minus: bool| f64::from(plus as u8) - f64::from(minus as u8);
                let forward = axis(key("key.keyboard.w"), key("key.keyboard.s"));
                let strafe = axis(key("key.keyboard.d"), key("key.keyboard.a"));
                let vertical = axis(
                    key("key.keyboard.space") || key("key.keyboard.e"),
                    key("key.keyboard.left.shift") || key("key.keyboard.q"),
                );
                let boost = key("key.keyboard.left.control") || key("key.keyboard.right.control");
                editor
                    .freecam
                    .fly(forward, strafe, vertical, boost, seconds);
            }
        }
        *event.position = editor.freecam.position.to_array();
        event.yaw = editor.freecam.yaw;
        event.pitch = editor.freecam.pitch;
    }

    fn camera_roll(&self, _: &dyn ClientHost, event: &mut CameraRollEvent) {
        if let Some(freecam) = self.state().freecam() {
            event.roll = freecam.roll;
        }
    }

    fn compute_fov(&self, _: &dyn ClientHost, event: &mut ComputeFovEvent) {
        let mut guard = self.state();
        let state = &mut *guard;
        state.fov = event.degrees;
        if let Some(freecam) = state.freecam() {
            event.degrees = freecam.fov;
        }
    }

    fn render_hand(&self, _: &dyn ClientHost, _: &mut RenderHandEvent<'_, '_>) -> Flow {
        if self.state().freecam().is_some() {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }

    fn camera_detached(&self, _: &dyn ClientHost, _: &mut CameraDetachedEvent) -> Option<bool> {
        // The recorded player is drawn while the camera flies away from them.
        self.state().freecam().map(|_| true)
    }

    fn player_turn(&self, _: &dyn ClientHost, event: &mut PlayerTurnEvent) -> Flow {
        let mut guard = self.state();
        let state = &mut *guard;
        let Some(editor) = state.editor.as_mut().filter(|e| e.freecam.active) else {
            return Flow::Continue;
        };
        let degrees = freecam::DEGREES_PER_MOTION;
        editor
            .freecam
            .turn((event.xo * degrees) as f32, (event.yo * degrees) as f32);
        Flow::Cancel
    }

    fn submit_custom_geometry(
        &self,
        host: &dyn ClientHost,
        event: &mut SubmitCustomGeometryEvent<'_>,
    ) {
        // The path shows while the editor is on screen; a hidden editor leaves the picture clean.
        if host.mod_screen() != Some(ID) {
            return;
        }
        let state = self.state();
        let Some(editor) = state.editor.as_ref().filter(|_| !state.browsing) else {
            return;
        };
        let lines = path_lines(editor);
        if !lines.is_empty() {
            let _ = event.draw.lines(&lines);
        }
    }

    fn screen_key_pressed_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenKeyPressedPreEvent<'_>,
    ) -> Flow {
        // The open key closes the screen again.
        if host.mod_screen() == Some(ID)
            && host
                .mod_key(ID, KEY_OPEN)
                .is_some_and(|(key, _)| key == event.key)
        {
            let mut guard = self.state();
            let state = &mut *guard;
            if state.editing() {
                state.effects.push(Effect::Hide);
            } else {
                state.pending.push(Action::Done);
            }
            return Flow::Cancel;
        }
        if host.mod_screen() == Some(ID) {
            let mut guard = self.state();
            let state = &mut *guard;
            if state.editing() {
                if event.repeat {
                    return Flow::Cancel;
                }
                let Some(editor) = state.editor.as_mut() else {
                    return Flow::Continue;
                };
                // Escape closes an open menu before it exits.
                if event.key == "key.keyboard.escape" && editor.open_menu.take().is_some() {
                    return Flow::Cancel;
                }
                if let Some(effects) = editor.key(event.key, event.modifiers) {
                    state.effects.extend(effects);
                    return Flow::Cancel;
                }
                return Flow::Continue;
            }
        }
        let (key, modifiers) = (event.key, event.modifiers);
        self.input(host, |w| w.key_pressed(host, key, modifiers))
    }
}

/// The camera path in the world: the spline through the keyframes, and each keyframe's view.
fn path_lines(editor: &Editor) -> Vec<WorldLine> {
    const PATH: u32 = 0xFFFF_D700;
    const VIEW: u32 = 0xFF40_E0D0;
    const SELECTED: u32 = 0xFFFF_4500;
    const NOTCH: u32 = 0xFFFF_FFFF;
    const MAX_LINES: usize = 4096;
    let keys = &editor.project.track.keyframes;
    let mut lines = Vec::new();
    if keys.len() >= 2 {
        let span = keys[keys.len() - 1].time_ms - keys[0].time_ms;
        // Enough samples for a smooth curve, few enough to leave room for every view.
        let step = (span / 2000).max(50);
        let points = editor.project.track.sample_path(step);
        for pair in points.windows(2) {
            lines.push(world_line(pair[0], pair[1], PATH));
        }
    }
    for (i, k) in keys.iter().enumerate() {
        let color = if editor.selected_keyframe == Some(i) {
            SELECTED
        } else {
            VIEW
        };
        for (from, to, notch) in spline::frustum_lines(k) {
            lines.push(world_line(from, to, if notch { NOTCH } else { color }));
        }
    }
    lines.truncate(MAX_LINES);
    lines
}

fn world_line(from: DVec3, to: DVec3, color: u32) -> WorldLine {
    WorldLine::new(
        from.to_array(),
        to.to_array(),
        color,
        2.0,
        WorldDepth::Tested,
    )
}

/// The answer to a playback call: `done` when it went through, else why not.
fn replied(result: Result<(), ReplayError>, done: &'static str) -> view::Line {
    match result {
        Ok(()) => (done, Vec::new()),
        Err(e) => (replay_error(e), Vec::new()),
    }
}
