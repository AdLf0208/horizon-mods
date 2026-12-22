//! Staff mode's inventory: the real one is saved to `staffmode/<uuid>.json` before the kit takes
//! its place, and put back on leaving, or at the next join after a crash.
//!
//! The game saves players and the mod its file at different moments, so a join decides by what the
//! player's own file turned out to hold. Kit items there mean it was saved during staff mode: the
//! saved inventory goes back. Without them it was saved before entering or after leaving, and is
//! kept as it is. That is why the file outlives leaving staff mode: until a join has looked.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::store;

/// The slots saved and replaced: 0..36 the main inventory, 36..40 armour, 40 the off hand.
pub const SLOTS: usize = 41;
/// The `minecraft:custom_data` key that marks a kit item.
pub const MARK: &str = "staff_tools_kit";

/// A kit item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Vanish,
    Freeze,
    Invsee,
    Teleport,
}

impl Tool {
    pub const ALL: [Tool; 4] = [Tool::Vanish, Tool::Freeze, Tool::Invsee, Tool::Teleport];

    /// The mark's value, the end of the message keys.
    pub fn id(self) -> &'static str {
        match self {
            Tool::Vanish => "vanish",
            Tool::Freeze => "freeze",
            Tool::Invsee => "invsee",
            Tool::Teleport => "teleport",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.id() == id)
    }

    pub fn item(self) -> &'static str {
        match self {
            Tool::Vanish => "minecraft:lime_dye",
            Tool::Freeze => "minecraft:packed_ice",
            Tool::Invsee => "minecraft:book",
            Tool::Teleport => "minecraft:compass",
        }
    }
}

// Retire the old Eye of Ender on inventory recovery without granting it as loot.
pub fn is_kit_mark(id: &str) -> bool {
    id == "observer" || Tool::from_id(id).is_some()
}

/// A player's inventory as the game holds it.
pub trait Bag {
    type Stack: Clone + PartialEq;
    /// The [`SLOTS`] slots.
    fn read(&mut self) -> Result<Vec<Option<Self::Stack>>, String>;
    /// Sets all [`SLOTS`] slots, or none of them.
    fn write(&mut self, slots: &[Option<Self::Stack>]) -> Result<(), String>;
    fn encode(&mut self, stack: &Self::Stack) -> Option<String>;
    fn decode(&mut self, saved: &str) -> Option<Self::Stack>;
    fn kit(&mut self, tool: Tool) -> Option<Self::Stack>;
    /// Includes retired kit items that can still be present after a restart.
    fn is_kit(&self, stack: &Self::Stack) -> bool;
    /// A stack that isn't part of the kit or of the saved inventory: given to the player.
    fn give(&mut self, stack: Self::Stack);
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum State {
    /// In staff mode.
    #[default]
    Active,
    /// Left; kept until a join has seen the player's own file.
    Restored,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    pub name: String,
    pub at: i64,
    pub state: State,
    /// Staff mode vanished them, so leaving shows them again.
    pub vanished: bool,
    /// The filled slots: (slot, the stack's network NBT in hex).
    pub slots: Vec<(u32, String)>,
    /// They died in staff mode: their inventory then held only the kit (and what they were given
    /// meanwhile, dropped at death), so a join gives the saved one back whatever they hold.
    pub died: bool,
}

/// What a join did.
#[derive(Debug)]
pub enum Joined {
    /// Nothing was saved, or only a file no longer needed.
    Nothing,
    /// The saved inventory went back.
    Restored,
    /// The player's own file is from before staff mode: it stays, and the saved copy is set aside.
    Kept(Saved),
}

#[derive(Clone)]
pub struct Modes {
    dir: PathBuf,
}

impl Modes {
    pub fn new(dir: &Path) -> Self {
        Self {
            dir: dir.join("staffmode"),
        }
    }

    fn path(&self, uuid: u128) -> PathBuf {
        self.dir.join(format!("{}.json", store::uuid_string(uuid)))
    }

    pub fn load(&self, uuid: u128) -> Result<Option<Saved>, String> {
        let path = self.path(uuid);
        if !path.exists() {
            return Ok(None);
        }
        let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Whether `uuid`'s inventory is (or may be) a staff kit, their real one saved away.
    pub fn holds(&self, uuid: u128) -> bool {
        !matches!(
            self.load(uuid),
            Ok(None
                | Some(Saved {
                    state: State::Restored,
                    ..
                }))
        )
    }

    /// Saves the inventory, then puts the kit in its place.
    pub fn enter<B: Bag>(
        &self,
        uuid: u128,
        name: &str,
        vanished: bool,
        bag: &mut B,
    ) -> Result<(), String> {
        if self.holds(uuid) {
            return Err("an inventory is saved already".into());
        }
        let mut slots = Vec::new();
        for (slot, stack) in bag.read()?.into_iter().enumerate() {
            let Some(stack) = stack else { continue };
            // Saved only if it reads back as the same stack: nothing is cleared otherwise.
            let saved = bag.encode(&stack).filter(|s| bag.decode(s) == Some(stack));
            let Some(saved) = saved else {
                return Err(format!("the stack in slot {slot} can't be saved"));
            };
            slots.push((slot as u32, saved));
        }
        let saved = Saved {
            name: name.to_owned(),
            at: store::now_ms(),
            state: State::Active,
            vanished,
            slots,
            died: false,
        };
        store::write_json(&self.path(uuid), &saved)?;
        let mut kit = vec![None; SLOTS];
        for (slot, tool) in Tool::ALL.into_iter().enumerate() {
            kit[slot] = bag.kit(tool);
        }
        if let Err(e) = bag.write(&kit) {
            let _ = std::fs::remove_file(self.path(uuid));
            return Err(e);
        }
        Ok(())
    }

    /// Notes that the player died in staff mode (see [`Saved::died`]).
    pub fn died(&self, uuid: u128) -> Result<(), String> {
        let Some(mut saved) = self.load(uuid)? else {
            return Ok(());
        };
        if saved.state != State::Active || saved.died {
            return Ok(());
        }
        saved.died = true;
        store::write_json(&self.path(uuid), &saved)
    }

    /// Puts the saved inventory back. Anything else the player was given meanwhile stays theirs.
    /// A saved stack that no longer reads (an item gone from the game) is kept aside in
    /// `<uuid>.<at>.unreadable.json`, so the rest still comes back. On an error nothing changed
    /// and the saved copy is kept.
    pub fn leave<B: Bag>(&self, uuid: u128, bag: &mut B) -> Result<Saved, String> {
        let mut saved = self.load(uuid)?.ok_or("no inventory is saved")?;
        let mut slots = vec![None; SLOTS];
        let mut unreadable = Vec::new();
        for (slot, text) in &saved.slots {
            let cell = slots.get_mut(*slot as usize);
            match (cell, bag.decode(text)) {
                (Some(cell), Some(stack)) => *cell = Some(stack),
                _ => unreadable.push((*slot, text.clone())),
            }
        }
        if !unreadable.is_empty() {
            let aside = Saved {
                slots: unreadable,
                ..saved.clone()
            };
            let path = self
                .path(uuid)
                .with_extension(format!("{}.unreadable.json", saved.at));
            store::write_json(&path, &aside)?;
            eprintln!(
                "[staff-tools] !! {} saved stack(s) of {} can't be read any more: kept in {}",
                aside.slots.len(),
                saved.name,
                path.display()
            );
        }
        let extra: Vec<B::Stack> = bag
            .read()?
            .into_iter()
            .flatten()
            .filter(|s| !bag.is_kit(s))
            .collect();
        bag.write(&slots)?;
        saved.state = State::Restored;
        if let Err(e) = store::write_json(&self.path(uuid), &saved) {
            eprintln!("[staff-tools] {e}");
        }
        for stack in extra {
            bag.give(stack);
        }
        Ok(saved)
    }

    /// A player joined: restores after a crash or a restart.
    pub fn join<B: Bag>(&self, uuid: u128, bag: &mut B) -> Result<Joined, String> {
        let Some(saved) = self.load(uuid)? else {
            return Ok(Joined::Nothing);
        };
        let slots = bag.read()?;
        let kit = slots.iter().flatten().any(|s| bag.is_kit(s));
        let cleared =
            saved.state == State::Active && (saved.died || slots.iter().all(Option::is_none));
        if kit || cleared {
            return self.leave(uuid, bag).map(|_| Joined::Restored);
        }
        let path = self.path(uuid);
        if saved.state == State::Restored {
            let _ = std::fs::remove_file(path);
            return Ok(Joined::Nothing);
        }
        let aside = path.with_extension(format!("{}.bak", saved.at));
        std::fs::rename(&path, &aside).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Joined::Kept(saved))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stack is its text; a kit item starts with `kit:`.
    #[derive(Default)]
    struct Fake {
        slots: Vec<Option<String>>,
        given: Vec<String>,
    }

    impl Fake {
        fn with(items: &[(usize, &str)]) -> Self {
            let mut slots = vec![None; SLOTS];
            for (slot, item) in items {
                slots[*slot] = Some((*item).to_owned());
            }
            Self {
                slots,
                given: Vec::new(),
            }
        }
        fn items(&self) -> Vec<(usize, &str)> {
            self.slots
                .iter()
                .enumerate()
                .filter_map(|(i, s)| Some((i, s.as_deref()?)))
                .collect()
        }
    }

    impl Bag for Fake {
        type Stack = String;
        fn read(&mut self) -> Result<Vec<Option<String>>, String> {
            Ok(self.slots.clone())
        }
        fn write(&mut self, slots: &[Option<String>]) -> Result<(), String> {
            self.slots = slots.to_vec();
            Ok(())
        }
        fn encode(&mut self, stack: &String) -> Option<String> {
            Some(stack.clone())
        }
        fn decode(&mut self, saved: &str) -> Option<String> {
            (saved != "gone").then(|| saved.to_owned())
        }
        fn kit(&mut self, tool: Tool) -> Option<String> {
            Some(format!("kit:{}", tool.id()))
        }
        fn is_kit(&self, stack: &String) -> bool {
            stack.strip_prefix("kit:").is_some_and(is_kit_mark)
        }
        fn give(&mut self, stack: String) {
            self.given.push(stack);
        }
    }

    const REAL: [(usize, &str); 3] = [(0, "sword"), (9, "diamond 64"), (39, "helmet")];

    #[test]
    fn a_crash_in_staff_mode_gives_the_inventory_back_at_the_next_join() {
        let dir = store::scratch("mode-crash");
        let mut bag = Fake::with(&REAL);
        Modes::new(&dir).enter(1, "Alex", false, &mut bag).unwrap();
        assert_eq!(bag.items()[0], (0, "kit:vanish"));
        assert_eq!(bag.items().len(), 4);
        // Simulate a saved kit from the previous release.
        bag.slots[4] = Some("kit:observer".into());
        // The server dies. The game had saved the player mid-mode, with a /give on top.
        let mut bag = Fake {
            slots: bag.slots,
            given: Vec::new(),
        };
        bag.slots[5] = Some("apple".into());
        let after = Modes::new(&dir);
        assert!(after.holds(1));
        assert!(matches!(after.join(1, &mut bag), Ok(Joined::Restored)));
        assert_eq!(bag.items(), REAL);
        assert_eq!(bag.given, ["apple"]);
        assert!(!after.holds(1));
        // The next join sees the real inventory and drops the copy.
        assert!(matches!(after.join(1, &mut bag), Ok(Joined::Nothing)));
        assert_eq!(bag.items(), REAL);
        assert!(after.load(1).unwrap().is_none());
    }

    #[test]
    fn a_player_file_without_the_kit_is_kept_and_not_doubled() {
        let dir = store::scratch("mode-old");
        let modes = Modes::new(&dir);
        modes
            .enter(1, "Alex", false, &mut Fake::with(&REAL))
            .unwrap();
        // The crash lost the entry: the game's save is from before it.
        let mut old = Fake::with(&[(0, "sword")]);
        assert!(matches!(modes.join(1, &mut old), Ok(Joined::Kept(_))));
        assert_eq!(old.items(), [(0, "sword")]);
        assert!(old.given.is_empty() && !modes.holds(1));
    }

    #[test]
    fn leaving_restores_and_a_crash_before_the_game_saves_it_restores_again() {
        let dir = store::scratch("mode-leave");
        let modes = Modes::new(&dir);
        let mut bag = Fake::with(&REAL);
        modes.enter(1, "Alex", false, &mut bag).unwrap();
        let mid_mode = bag.slots.clone();
        assert!(
            modes.enter(1, "Alex", false, &mut bag).is_err(),
            "never saves the kit"
        );
        modes.leave(1, &mut bag).unwrap();
        assert_eq!(bag.items(), REAL);
        let mut bag = Fake {
            slots: mid_mode,
            given: Vec::new(),
        };
        assert!(matches!(modes.join(1, &mut bag), Ok(Joined::Restored)));
        assert_eq!(bag.items(), REAL);
    }

    #[test]
    fn a_death_in_staff_mode_gives_the_inventory_back_whatever_is_held_at_the_join() {
        let dir = store::scratch("mode-died");
        let modes = Modes::new(&dir);
        modes
            .enter(1, "Alex", false, &mut Fake::with(&REAL))
            .unwrap();
        modes.died(1).unwrap();
        // They left at the death screen, respawned with no kit and picked up an apple at once.
        let mut bag = Fake::with(&[(3, "apple")]);
        assert!(matches!(modes.join(1, &mut bag), Ok(Joined::Restored)));
        assert_eq!(bag.items(), REAL);
        assert_eq!(bag.given, ["apple"]);
    }

    #[test]
    fn a_saved_stack_that_no_longer_reads_is_kept_aside_and_the_rest_comes_back() {
        let dir = store::scratch("mode-unreadable");
        let modes = Modes::new(&dir);
        let mut bag = Fake::with(&REAL);
        modes.enter(1, "Alex", false, &mut bag).unwrap();
        // The diamonds' item left the game meanwhile.
        let mut saved = modes.load(1).unwrap().unwrap();
        saved.slots[1].1 = "gone".into();
        store::write_json(&modes.path(1), &saved).unwrap();
        let back = modes.leave(1, &mut bag).unwrap();
        assert_eq!(bag.items(), [(0, "sword"), (39, "helmet")]);
        let aside = modes
            .path(1)
            .with_extension(format!("{}.unreadable.json", back.at));
        let kept: Saved = serde_json::from_slice(&std::fs::read(aside).unwrap()).unwrap();
        assert_eq!(kept.slots, [(9, "gone".to_owned())]);
        assert!(!modes.holds(1));
    }
}
