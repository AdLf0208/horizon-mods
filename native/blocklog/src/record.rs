//! What the log keeps: one row per block, container or entity change, and one per chat line, command
//! or session. The numbers are written to the database: never renumber them.

/// A change to the world, kept in the `log` table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Action {
    /// A block was removed (`-block`).
    Break = 0,
    /// A block was placed (`+block`).
    Place = 1,
    /// A block or an entity was used: a door, a lever, an item frame turned (`click`).
    Click = 2,
    /// Items were taken out of a container, an item frame or an armor stand (`-container`).
    ContainerRemove = 3,
    /// Items were put into one (`+container`).
    ContainerAdd = 4,
    /// A living entity was killed (`kill`).
    Kill = 5,
}

impl Action {
    pub const ALL: [Action; 6] = [
        Action::Break,
        Action::Place,
        Action::Click,
        Action::ContainerRemove,
        Action::ContainerAdd,
        Action::Kill,
    ];

    pub fn from_code(code: i64) -> Option<Self> {
        Self::ALL.into_iter().find(|a| *a as i64 == code)
    }

    pub fn is_container(self) -> bool {
        matches!(self, Action::ContainerAdd | Action::ContainerRemove)
    }

    /// The message key of the verb a lookup line uses.
    pub fn verb_key(self) -> &'static str {
        match self {
            Action::Break => "verb-break",
            Action::Place => "verb-place",
            Action::Click => "verb-click",
            Action::ContainerRemove => "verb-remove",
            Action::ContainerAdd => "verb-add",
            Action::Kill => "verb-kill",
        }
    }
}

/// A line of text, kept in the `text` table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TextKind {
    Chat = 0,
    Command = 1,
    Login = 2,
    Logout = 3,
    /// A sign's new text, as its editor wrote it.
    Sign = 4,
}

impl TextKind {
    pub const ALL: [TextKind; 5] = [
        TextKind::Chat,
        TextKind::Command,
        TextKind::Login,
        TextKind::Logout,
        TextKind::Sign,
    ];

    pub fn from_code(code: i64) -> Option<Self> {
        Self::ALL.into_iter().find(|a| *a as i64 == code)
    }

    pub fn verb_key(self) -> &'static str {
        match self {
            TextKind::Chat => "verb-chat",
            TextKind::Command => "verb-command",
            TextKind::Login => "verb-login",
            TextKind::Logout => "verb-logout",
            TextKind::Sign => "verb-sign",
        }
    }

    /// Chat, commands and sessions: what `blocklog.lookup.chat` gates.
    pub fn is_private(self) -> bool {
        !matches!(self, TextKind::Sign)
    }
}

/// Who did it. A player is named by UUID; a cause that isn't a player by a `#` name (`#creeper`,
/// `#fire`), as CoreProtect names them.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Actor {
    Player {
        uuid: u128,
        name: String,
    },
    /// A cause that isn't a player (`causes.rs`).
    Other(String),
}

impl Actor {
    pub fn name(&self) -> &str {
        match self {
            Actor::Player { name, .. } => name,
            Actor::Other(name) => name,
        }
    }
}

/// Where it happened.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Place {
    pub world: String,
    pub pos: [i32; 3],
}

/// A world change.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    /// Unix seconds.
    pub time: i64,
    pub actor: Actor,
    pub place: Place,
    pub action: Action,
    /// The block, item or entity type (`minecraft:stone`).
    pub material: String,
    /// How many: 1 for a block, the item count for a container.
    pub amount: i64,
    /// The block state as text (`minecraft:oak_stairs[facing=north,...]`) for a block.
    pub state: Option<String>,
    /// What a placement replaced (water, grass), as a state.
    pub old: Option<String>,
    /// Network NBT: the block entity a change removed (a chest's items, a sign's text), an item's
    /// components, or a killed entity's data.
    pub data: Option<Vec<u8>>,
}

/// A chat line, a command or a session.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub time: i64,
    pub actor: Actor,
    pub place: Place,
    pub kind: TextKind,
    pub message: String,
}

/// One thing for the writer.
#[derive(Clone, Debug, PartialEq)]
pub enum Record {
    Change(Change),
    Line(Line),
}

/// Unix seconds now.
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}
