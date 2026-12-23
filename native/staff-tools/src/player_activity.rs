//! Observation only. Store bounded minute summaries for offline review. No positions,
//! chat content, targets or key bindings leave memory. No hook changes player behavior.
use crate::{perm, state, store};
use mod_api::{GameMode, PlayerRef, ServerHost};
use serde::Serialize;

#[derive(Default, Serialize)]
struct Minute {
    samples: u16,
    turns: u16,
    moving: u16,
    path_cm: u32,
    radius_cm: u32,
    vertical_cm: u32,
    held: u16,
    changes: u32,
    actions: u32,
    social: u32,
    overflow: bool,
    // Tick within the minute and action family. 0 release, 1 movement, 2 jump,
    // 3 sneak, 4 break, 5 use, 6 attack, 7 inventory. No directional data.
    events: Vec<(u16, u8)>,
}

pub const BREAK: u8 = 4;
pub const USE: u8 = 5;
pub const ATTACK: u8 = 6;
pub const INVENTORY: u8 = 7;

impl Minute {
    fn event(&mut self, tick: u64, kind: u8) {
        let edge = ((tick % 1200) as u16, kind);
        if self.events.last() == Some(&edge) {
            return;
        }
        if self.events.len() < 160 {
            self.events.push(edge);
        } else {
            self.overflow = true;
        }
    }
}

pub struct Track {
    session: i64,
    epoch: u64,
    dimension: mod_api::Identifier,
    origin: [f64; 3],
    last: [f64; 3],
    look: [f32; 2],
    flags: u8,
    minute: Minute,
}

fn cm(blocks: f64) -> u32 {
    (blocks * 100.0).round() as u32
}

impl Track {
    fn new(epoch: u64, dimension: mod_api::Identifier, at: [f64; 3], look: [f32; 2]) -> Self {
        Self {
            session: store::now_ms(),
            epoch,
            dimension,
            origin: at,
            last: at,
            look,
            flags: 0,
            minute: Minute::default(),
        }
    }

    fn pose(&mut self, epoch: u64, at: [f64; 3], look: [f32; 2]) {
        let m = &mut self.minute;
        if m.samples == 0 {
            self.origin = self.last;
        }
        let distance = |p: [f64; 3]| (p[0] - at[0]).hypot(p[2] - at[2]);
        let step = distance(self.last);
        let rise = (at[1] - self.last[1]).abs();
        m.samples += 1;
        m.held += u16::from(self.flags != 0);
        m.moving += u16::from(step > 0.05 || rise > 0.05);
        m.path_cm = m.path_cm.saturating_add(cm(step));
        m.vertical_cm = m.vertical_cm.saturating_add(cm(rise));
        m.radius_cm = m.radius_cm.max(cm(distance(self.origin)));
        let yaw = (look[0] - self.look[0]).rem_euclid(360.0);
        if yaw.min(360.0 - yaw) > 1.0 || (look[1] - self.look[1]).abs() > 1.0 {
            m.turns += 1;
        }
        self.look = look;
        self.last = at;
        self.epoch = epoch;
    }

    fn input(&mut self, tick: u64, flags: u8) {
        if self.flags == flags {
            return;
        }
        self.flags = flags;
        self.minute.changes += 1;
        let kind = if flags == 0 {
            0
        } else if flags & 16 != 0 {
            2
        } else if flags & 32 != 0 {
            3
        } else {
            1
        };
        self.minute.event(tick, kind);
    }
}

fn eligible(host: &mut dyn ServerHost, p: PlayerRef) -> bool {
    p.game_mode(host) == Some(GameMode::Survival) && !perm::has(host, p.uuid(), perm::VANISH)
}

fn excluded(s: &state::State, uuid: u128) -> bool {
    s.vanished(uuid) || s.in_mode.contains(&uuid) || s.frozen(uuid)
}

pub enum Event {
    Input(i32),
    Action(u8),
    Social,
}

pub fn record(host: &mut dyn ServerHost, uuid: u128, event: Event) {
    record_if(uuid, event, || {
        host.player(uuid).is_some_and(|p| eligible(host, p))
    });
}

fn record_if(uuid: u128, event: Event, eligible_now: impl FnOnce() -> bool) {
    // Skip host queries for untracked players and keep them outside the state lock.
    if state::with(|s| s.config.log_activity && s.activity.contains_key(&uuid)) != Some(true) {
        return;
    }
    let allowed = eligible_now();
    state::with(|s| {
        if !allowed || excluded(s, uuid) {
            s.activity.remove(&uuid);
            return;
        }
        let Some(t) = s.activity.get_mut(&uuid) else {
            return;
        };
        match event {
            Event::Input(flags) => t.input(s.ticks, (flags & 127) as u8),
            Event::Action(kind) => {
                t.minute.actions += 1;
                t.minute.event(s.ticks, kind);
            }
            Event::Social => t.minute.social += 1,
        }
    });
}

pub fn sample(host: &mut dyn ServerHost, p: PlayerRef, epoch: u64) {
    if state::with(|s| s.config.log_activity) != Some(true) {
        return;
    }
    let uuid = p.uuid();
    let pose = p
        .entity()
        .position(host)
        .zip(p.entity().rotation(host))
        .zip(p.dimension(host));
    let allowed = eligible(host, p);
    state::with(|s| {
        let Some(((at, look), dim)) = pose.filter(|_| allowed && !excluded(s, uuid)) else {
            s.activity.remove(&uuid);
            return;
        };
        let t = s
            .activity
            .entry(uuid)
            .or_insert_with(|| Track::new(epoch, dim.clone(), at, look));
        if dim != t.dimension || epoch > t.epoch + 1 {
            *t = Track::new(epoch, dim, at, look);
        }
        t.pose(epoch, at, look);
    });
}

#[derive(Serialize)]
struct Record {
    uuid: String,
    session: i64,
    #[serde(flatten)]
    minute: Minute,
}

// A global tick boundary across all regions. Move buffers out before serialization
// or I/O. Rotate 1440 private slots, independent of concurrent joins and world saves.
pub fn flush() {
    if state::with(|s| s.config.log_activity) != Some(true) {
        return;
    }
    let Some((dir, tick, rows)) = state::with(|s| {
        let rows: Vec<_> = s
            .activity
            .iter_mut()
            .filter_map(|(&uuid, t)| {
                let minute = std::mem::take(&mut t.minute);
                (minute.samples > 0).then(|| Record {
                    uuid: store::uuid_string(uuid),
                    session: t.session,
                    minute,
                })
            })
            .collect();
        (s.dir.join("activity"), s.ticks, rows)
    }) else {
        return;
    };
    let end = store::now_ms();
    let slot = (end / 60_000) % 1440;
    let path = dir.join(format!("{slot:04}.json"));
    let result = serde_json::to_vec(&(end, tick, rows))
        .map_err(std::io::Error::other)
        .and_then(|bytes| store::write_atomic_private(&path, &bytes));
    if let Err(err) = result {
        eprintln!("[staff-tools] activity observation skipped: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_opted_in_server_writes_activity_files() {
        let _serial = state::test_serial();
        let dir = store::scratch("activity");
        state::set(Some(state::State::open(
            &dir,
            None,
            Default::default(),
            Default::default(),
        )));
        flush();
        assert!(!dir.join("activity").exists());

        state::with(|s| {
            s.config.log_activity = true;
            let mut t = track();
            t.pose(1, [1., 0., 0.], [0., 0.]);
            s.activity.insert(1, t);
        });
        flush();
        state::set(None);
        let file = std::fs::read_dir(dir.join("activity"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
        let data: serde_json::Value =
            serde_json::from_slice(&std::fs::read(file.path()).unwrap()).unwrap();
        assert_eq!(data[2][0]["path_cm"], 100);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    #[test]
    fn exclusions_between_samples_discard_the_track_before_flush() {
        let _serial = state::test_serial();
        let dir = store::scratch("activity-exclusions");
        store::write_json(
            &dir.join("vanish.json"),
            &serde_json::json!({"vanished": {(store::uuid_string(5)): "Alex"}}),
        )
        .unwrap();
        state::set(Some(state::State::open(
            &dir,
            None,
            Default::default(),
            Default::default(),
        )));
        state::with(|s| {
            s.config.log_activity = true;
            for uuid in 1..=5 {
                let mut t = track();
                t.pose(1, [1., 0., 0.], [0., 0.]);
                s.activity.insert(uuid, t);
            }
            s.freeze
                .as_mut()
                .unwrap()
                .freeze(1, Default::default())
                .unwrap();
            s.in_mode.insert(2);
        });
        record_if(1, Event::Action(BREAK), || true);
        record_if(2, Event::Input(16), || true);
        record_if(3, Event::Social, || false);
        record_if(4, Event::Action(USE), || true);
        record_if(5, Event::Action(INVENTORY), || true);
        flush();
        state::set(None);
        let file = std::fs::read_dir(dir.join("activity"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap();
        let data: serde_json::Value =
            serde_json::from_slice(&std::fs::read(file.path()).unwrap()).unwrap();
        let rows = data[2].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["uuid"], store::uuid_string(4));
        assert_eq!(rows[0]["actions"], 1);
    }

    fn track() -> Track {
        Track::new(
            0,
            mod_api::Identifier::parse("minecraft:overworld").unwrap(),
            [0.; 3],
            [0.; 2],
        )
    }

    #[test]
    fn current_moves_without_presses_and_a_held_jump_is_one_edge() {
        let mut t = track();
        for second in 1..=60 {
            let angle = second as f64 * std::f64::consts::TAU / 12.;
            t.pose(
                second,
                [3. * angle.sin(), angle.cos(), 3. - 3. * angle.cos()],
                [0., 0.],
            );
        }
        assert!(t.minute.path_cm > 9000 && t.minute.radius_cm <= 600);
        assert!(t.minute.vertical_cm > 1000);
        assert_eq!(t.minute.changes, 0);
        for tick in 1200..2400 {
            t.input(tick, 16);
        }
        t.input(2400, 0);
        assert_eq!(t.minute.changes, 2);
        assert_eq!(t.minute.events, [(0, 2), (0, 0)]);
    }

    #[test]
    fn pulse_width_crosses_minute_and_excess_events_mark_incomplete_data() {
        let mut t = track();
        t.input(1198, 32);
        let first = std::mem::take(&mut t.minute);
        t.input(1200, 32);
        t.input(1202, 0);
        assert_eq!(first.events, [(1198, 3)]);
        assert_eq!(t.minute.events, [(2, 0)]);
        for tick in 1203..2400 {
            t.input(tick, (tick % 2) as u8);
        }
        assert!(t.minute.overflow);
        assert_eq!(t.minute.events.len(), 160);
    }
}
