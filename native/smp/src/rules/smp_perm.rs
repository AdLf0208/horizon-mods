// What a player may do past everyone's commands: one permission node each. Without a permission handler
// operators of `LEVEL` hold them all; a handler (a roles mod) grants them one by one. The glue asks the game
// (`perm_glue`); the rules only read the answers. No game types. Added to the game as `game::smp_perm`.

/// The operator level that holds every node without a permission handler, and that each node's command
/// usages keep.
pub const LEVEL: u8 = 3;

/// One thing a permission node allows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum May {
    /// `/eco give` and `/eco take`.
    Eco,
    /// `/ledger`.
    Ledger,
    /// `/smp` and its switches.
    Switch,
    /// `/nick <player> <nick>`.
    NickOthers,
    /// Past `ops_only`, the playtime a first nickname needs and the cooldown.
    NickBypass,
    /// `/smpadmin claims`.
    AdminClaims,
    /// `/smpadmin homes`.
    AdminHomes,
    /// `/ah cancel` on another player's listing.
    AdminAuction,
    /// `/setspawn`.
    SetSpawn,
    /// `/setwarp` and `/delwarp`.
    WarpManage,
    /// Acting inside others' claims, and `/unclaim` on them.
    ClaimsOverride,
    /// No limit on how fast the SMP's commands run.
    SpamBypass,
    /// `/teamspy`: reading every team's chat.
    TeamSpy,
    /// `/smpadmin team`.
    AdminTeams,
}

impl May {
    pub const ALL: [May; 14] = [
        May::Eco,
        May::Ledger,
        May::Switch,
        May::NickOthers,
        May::NickBypass,
        May::AdminClaims,
        May::AdminHomes,
        May::AdminAuction,
        May::SetSpawn,
        May::WarpManage,
        May::ClaimsOverride,
        May::SpamBypass,
        May::TeamSpy,
        May::AdminTeams,
    ];

    /// The permission node's name.
    pub fn node(self) -> &'static str {
        match self {
            May::Eco => "smp.eco",
            May::Ledger => "smp.ledger",
            May::Switch => "smp.switch",
            May::NickOthers => "smp.nick.others",
            May::NickBypass => "smp.nick.bypass",
            May::AdminClaims => "smp.admin.claims",
            May::AdminHomes => "smp.admin.homes",
            May::AdminAuction => "smp.admin.auction",
            May::SetSpawn => "smp.setspawn",
            May::WarpManage => "smp.warp.manage",
            May::ClaimsOverride => "smp.claims.override",
            May::SpamBypass => "smp.spam.bypass",
            May::TeamSpy => "smp.teams.spy",
            May::AdminTeams => "smp.admin.teams",
        }
    }
}

/// The nodes a player holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Grants(u16);

impl Grants {
    pub const NONE: Grants = Grants(0);

    /// The nodes `holds` says yes to.
    pub fn of(mut holds: impl FnMut(May) -> bool) -> Self {
        May::ALL
            .into_iter()
            .filter(|&m| holds(m))
            .fold(Self::NONE, Self::with)
    }

    #[must_use]
    pub fn with(self, may: May) -> Self {
        Self(self.0 | 1 << may as u16)
    }

    pub fn has(self, may: May) -> bool {
        self.0 & (1 << may as u16) != 0
    }

    /// What an operator or non-player source of `level` holds without a permission handler.
    pub fn at_level(level: u8) -> Self {
        Self::of(|_| level >= LEVEL)
    }
}
