//! The database: SQLite in WAL mode, its schema, the batched writes and the lookups. Plain functions
//! over a `Connection`, so the tests run them on an in-memory database; `worker.rs` runs them on
//! their own threads.

use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension, params_from_iter, types::Value};

use crate::record::{Action, Actor, Record, TextKind};

/// The schema's version, in `meta`. A later version migrates from this one.
const SCHEMA_VERSION: i64 = 1;

/// Rows a purge deletes per statement, so the writer never holds the database for long.
const PURGE_CHUNK: i64 = 5_000;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
-- A player by UUID (32 hex digits), or a cause that is not a player by its `#` name.
CREATE TABLE IF NOT EXISTS users (id INTEGER PRIMARY KEY, key TEXT NOT NULL UNIQUE, name TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS users_name ON users (name COLLATE NOCASE);
CREATE TABLE IF NOT EXISTS worlds (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE);
CREATE TABLE IF NOT EXISTS materials (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE);
-- Block, container and entity changes (`record::Action`).
CREATE TABLE IF NOT EXISTS log (
    id INTEGER PRIMARY KEY,
    time INTEGER NOT NULL,
    user INTEGER NOT NULL REFERENCES users (id),
    world INTEGER NOT NULL REFERENCES worlds (id),
    x INTEGER NOT NULL, y INTEGER NOT NULL, z INTEGER NOT NULL,
    action INTEGER NOT NULL,
    material INTEGER NOT NULL REFERENCES materials (id),
    amount INTEGER NOT NULL,
    state TEXT,
    old TEXT,
    data BLOB,
    rolled_back INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS log_position ON log (world, x, z, y);
CREATE INDEX IF NOT EXISTS log_user ON log (user, time);
CREATE INDEX IF NOT EXISTS log_time ON log (time);
-- Chat, commands and sessions (`record::TextKind`).
CREATE TABLE IF NOT EXISTS text (
    id INTEGER PRIMARY KEY,
    time INTEGER NOT NULL,
    user INTEGER NOT NULL REFERENCES users (id),
    world INTEGER NOT NULL REFERENCES worlds (id),
    x INTEGER NOT NULL, y INTEGER NOT NULL, z INTEGER NOT NULL,
    kind INTEGER NOT NULL,
    message TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS text_user ON text (user, time);
CREATE INDEX IF NOT EXISTS text_time ON text (time);
";

/// Opens the database for writing: WAL, so lookups read while the writer writes.
pub fn open(conn: &Connection) -> rusqlite::Result<()> {
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.execute_batch(SCHEMA)?;
    let version: Option<i64> = conn
        .query_row("SELECT value FROM meta WHERE key = 'schema'", [], |r| {
            r.get::<_, String>(0)
        })
        .optional()?
        .and_then(|v| v.parse().ok());
    if version.is_none() {
        conn.execute(
            "INSERT INTO meta (key, value) VALUES ('schema', ?1)",
            [SCHEMA_VERSION.to_string()],
        )?;
    }
    Ok(())
}

/// The ids the writer has already looked up, so a batch rarely asks for them again.
#[derive(Default)]
pub struct Ids {
    users: HashMap<String, (i64, String)>,
    worlds: HashMap<String, i64>,
    materials: HashMap<String, i64>,
}

fn user_key(actor: &Actor) -> String {
    match actor {
        Actor::Player { uuid, .. } => format!("{uuid:032x}"),
        Actor::Other(name) => name.clone(),
    }
}

impl Ids {
    fn user(&mut self, conn: &Connection, actor: &Actor) -> rusqlite::Result<i64> {
        let key = user_key(actor);
        let name = actor.name();
        if let Some((id, known)) = self.users.get(&key)
            && known == name
        {
            return Ok(*id);
        }
        let id = conn
            .prepare_cached(
                "INSERT INTO users (key, name) VALUES (?1, ?2)
                 ON CONFLICT (key) DO UPDATE SET name = excluded.name RETURNING id",
            )?
            .query_row([&key, name], |r| r.get(0))?;
        self.users.insert(key, (id, name.to_owned()));
        Ok(id)
    }

    fn named(
        conn: &Connection,
        cache: &mut HashMap<String, i64>,
        table: &str,
        name: &str,
    ) -> rusqlite::Result<i64> {
        if let Some(id) = cache.get(name) {
            return Ok(*id);
        }
        let id = conn
            .prepare_cached(&format!(
                "INSERT INTO {table} (name) VALUES (?1)
                 ON CONFLICT (name) DO UPDATE SET name = name RETURNING id"
            ))?
            .query_row([name], |r| r.get(0))?;
        cache.insert(name.to_owned(), id);
        Ok(id)
    }

    fn world(&mut self, conn: &Connection, name: &str) -> rusqlite::Result<i64> {
        Self::named(conn, &mut self.worlds, "worlds", name)
    }

    fn material(&mut self, conn: &Connection, name: &str) -> rusqlite::Result<i64> {
        Self::named(conn, &mut self.materials, "materials", name)
    }
}

/// Writes `records` in one transaction.
pub fn insert(conn: &mut Connection, ids: &mut Ids, records: &[Record]) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    for record in records {
        match record {
            Record::Change(c) => {
                let user = ids.user(&tx, &c.actor)?;
                let world = ids.world(&tx, &c.place.world)?;
                let material = ids.material(&tx, &c.material)?;
                let [x, y, z] = c.place.pos;
                tx.prepare_cached(
                    "INSERT INTO log (time, user, world, x, y, z, action, material, amount, state, old, data)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                )?
                .execute(rusqlite::params![
                    c.time,
                    user,
                    world,
                    x,
                    y,
                    z,
                    c.action as i64,
                    material,
                    c.amount,
                    c.state,
                    c.old,
                    c.data
                ])?;
            }
            Record::Line(l) => {
                let user = ids.user(&tx, &l.actor)?;
                let world = ids.world(&tx, &l.place.world)?;
                let [x, y, z] = l.place.pos;
                tx.prepare_cached(
                    "INSERT INTO text (time, user, world, x, y, z, kind, message)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                )?
                .execute(rusqlite::params![
                    l.time,
                    user,
                    world,
                    x,
                    y,
                    z,
                    l.kind as i64,
                    l.message
                ])?;
            }
        }
    }
    tx.commit()
}

/// Deletes the rows older than `before` (Unix seconds; any age with None) of `users` (by name;
/// everyone's with none), a chunk at a time. Returns how many.
pub fn purge(conn: &Connection, before: Option<i64>, users: &[String]) -> Result<u64, LookupError> {
    let mut clause = Clause::new();
    if let Some(before) = before {
        clause.push("time < ?".into(), [Value::Integer(before)]);
    }
    if !users.is_empty() {
        let mut ids = Vec::new();
        for name in users {
            let found = ids_of(conn, "users", "name", std::slice::from_ref(name))?;
            if found.is_empty() {
                return Err(LookupError::UnknownUser(name.clone()));
            }
            ids.extend(found);
        }
        clause.ids("user", false, &ids);
    }
    let mut total = 0u64;
    for table in ["log", "text"] {
        let sql = format!(
            "DELETE FROM {table} WHERE id IN (SELECT id FROM {table} WHERE {} LIMIT {PURGE_CHUNK})",
            clause.text()
        );
        loop {
            let n = conn
                .prepare_cached(&sql)?
                .execute(params_from_iter(clause.values.iter()))?;
            total += n as u64;
            if (n as i64) < PURGE_CHUNK {
                break;
            }
        }
    }
    Ok(total)
}

/// Where a lookup searches.
#[derive(Clone, Debug, PartialEq)]
pub enum Area {
    Anywhere,
    World(String),
    /// A box, both corners included.
    Box {
        world: String,
        min: [i32; 3],
        max: [i32; 3],
    },
}

/// A lookup, its parameters resolved against the caller.
#[derive(Clone, Debug, PartialEq)]
pub struct Filter {
    pub users: Vec<String>,
    /// Users or materials to leave out (`e:`): a name a user has is that user, otherwise a material.
    pub exclude: Vec<String>,
    pub include: Vec<String>,
    /// Unix seconds, both included.
    pub since: Option<i64>,
    pub until: Option<i64>,
    pub area: Area,
    pub actions: Vec<Action>,
    pub texts: Vec<TextKind>,
}

/// One result line.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub time: i64,
    pub user: String,
    pub world: String,
    pub pos: [i32; 3],
    pub entry: Entry,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    Change {
        action: Action,
        material: String,
        amount: i64,
        rolled_back: bool,
    },
    Line {
        kind: TextKind,
        message: String,
    },
}

/// A page of results.
#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    pub rows: Vec<Row>,
    pub total: u64,
    /// 1-based.
    pub page: u32,
    pub pages: u32,
}

/// Why a lookup found nothing to search for.
#[derive(Clone, Debug, PartialEq)]
pub enum LookupError {
    UnknownUser(String),
    Database(String),
    /// A rollback or restore over more rows than it may take: how many it found.
    TooMany(u64),
}

impl From<rusqlite::Error> for LookupError {
    fn from(e: rusqlite::Error) -> Self {
        LookupError::Database(e.to_string())
    }
}

fn ids_of(
    conn: &Connection,
    table: &str,
    column: &str,
    names: &[String],
) -> rusqlite::Result<Vec<i64>> {
    let mut out = Vec::new();
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT id FROM {table} WHERE {column} = ?1 COLLATE NOCASE"
    ))?;
    for name in names {
        let rows = stmt.query_map([name], |r| r.get::<_, i64>(0))?;
        for id in rows {
            out.push(id?);
        }
    }
    Ok(out)
}

fn placeholders(n: usize) -> String {
    vec!["?"; n].join(", ")
}

/// The WHERE clause of one table and its values.
#[derive(Clone)]
struct Clause {
    sql: Vec<String>,
    values: Vec<Value>,
}

impl Clause {
    fn new() -> Self {
        Self {
            sql: Vec::new(),
            values: Vec::new(),
        }
    }
    fn push(&mut self, sql: String, values: impl IntoIterator<Item = Value>) {
        self.sql.push(sql);
        self.values.extend(values);
    }
    fn ids(&mut self, column: &str, not: bool, ids: &[i64]) {
        let op = if not { "NOT IN" } else { "IN" };
        self.push(
            format!("{column} {op} ({})", placeholders(ids.len())),
            ids.iter().map(|id| Value::Integer(*id)),
        );
    }
    fn text(&self) -> String {
        if self.sql.is_empty() {
            "1".into()
        } else {
            self.sql.join(" AND ")
        }
    }
}

/// A filter's names turned into ids: the clause both tables share, and the materials asked for
/// and left out.
struct Resolved {
    common: Clause,
    included: Vec<i64>,
    excluded: Vec<i64>,
}

fn resolve(conn: &Connection, filter: &Filter) -> Result<Resolved, LookupError> {
    let mut users = Vec::new();
    for name in &filter.users {
        let found = ids_of(conn, "users", "name", std::slice::from_ref(name))?;
        if found.is_empty() {
            return Err(LookupError::UnknownUser(name.clone()));
        }
        users.extend(found);
    }
    let mut excluded_users = Vec::new();
    let mut excluded_materials = Vec::new();
    for name in &filter.exclude {
        let found = ids_of(conn, "users", "name", std::slice::from_ref(name))?;
        if found.is_empty() {
            excluded_materials.push(crate::params::material_id(name));
        } else {
            excluded_users.extend(found);
        }
    }
    let included = ids_of(conn, "materials", "name", &filter.include)?;
    let excluded = ids_of(conn, "materials", "name", &excluded_materials)?;

    let mut common = Clause::new();
    if !filter.users.is_empty() {
        common.ids("user", false, &users);
    }
    if !excluded_users.is_empty() {
        common.ids("user", true, &excluded_users);
    }
    if let Some(since) = filter.since {
        common.push("time >= ?".into(), [Value::Integer(since)]);
    }
    if let Some(until) = filter.until {
        common.push("time <= ?".into(), [Value::Integer(until)]);
    }
    match &filter.area {
        Area::Anywhere => {}
        Area::World(world) => {
            let ids = ids_of(conn, "worlds", "name", std::slice::from_ref(world))?;
            common.ids("world", false, &ids);
        }
        Area::Box { world, min, max } => {
            let ids = ids_of(conn, "worlds", "name", std::slice::from_ref(world))?;
            common.ids("world", false, &ids);
            common.push(
                "x BETWEEN ? AND ? AND z BETWEEN ? AND ? AND y BETWEEN ? AND ?".into(),
                [min[0], max[0], min[2], max[2], min[1], max[1]].map(|v| Value::Integer(v.into())),
            );
        }
    }
    Ok(Resolved {
        common,
        included,
        excluded,
    })
}

/// The `log` table's clause for `filter` and `actions`.
fn log_clause(resolved: &Resolved, filter: &Filter, actions: &[Action]) -> Clause {
    let mut log = resolved.common.clone();
    let codes: Vec<i64> = actions.iter().map(|a| *a as i64).collect();
    log.ids("action", false, &codes);
    if !filter.include.is_empty() {
        log.ids("material", false, &resolved.included);
    }
    if !resolved.excluded.is_empty() {
        log.ids("material", true, &resolved.excluded);
    }
    log
}

/// Runs `filter` and returns page `page` (1-based) of `per_page` rows, newest first.
pub fn lookup(
    conn: &Connection,
    filter: &Filter,
    page: u32,
    per_page: u32,
) -> Result<Page, LookupError> {
    let resolved = resolve(conn, filter)?;
    let common = &resolved.common;
    let mut parts = Vec::new();
    let mut values = Vec::new();
    if !filter.actions.is_empty() {
        let log = log_clause(&resolved, filter, &filter.actions);
        parts.push(format!(
            "SELECT time, id, user, world, x, y, z, 0 AS source, action AS what, material, amount, rolled_back, NULL AS message
             FROM log WHERE {}",
            log.text()
        ));
        values.extend(log.values);
    }
    if !filter.texts.is_empty() {
        let mut text = Clause {
            sql: common.sql.clone(),
            values: common.values.clone(),
        };
        let codes: Vec<i64> = filter.texts.iter().map(|k| *k as i64).collect();
        text.ids("kind", false, &codes);
        parts.push(format!(
            "SELECT time, id, user, world, x, y, z, 1 AS source, kind AS what, NULL AS material, 1 AS amount, 0 AS rolled_back, message
             FROM text WHERE {}",
            text.text()
        ));
        values.extend(text.values);
    }
    if parts.is_empty() {
        return Ok(Page {
            rows: Vec::new(),
            total: 0,
            page: 1,
            pages: 1,
        });
    }
    let union = parts.join(" UNION ALL ");
    let total: i64 = conn.query_row(
        &format!("SELECT COUNT(*) FROM ({union})"),
        params_from_iter(values.iter()),
        |r| r.get(0),
    )?;
    let per_page = per_page.max(1);
    let pages = (total as u64).div_ceil(per_page as u64).max(1) as u32;
    let page = page.clamp(1, pages);
    let offset = i64::from(page - 1) * i64::from(per_page);
    let sql = format!(
        "SELECT r.time, u.name, w.name, r.x, r.y, r.z, r.source, r.what, m.name, r.amount, r.rolled_back, r.message
         FROM ({union}) r
         JOIN users u ON u.id = r.user
         JOIN worlds w ON w.id = r.world
         LEFT JOIN materials m ON m.id = r.material
         ORDER BY r.time DESC, r.source, r.id DESC
         LIMIT {per_page} OFFSET {offset}"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt
        .query_map(params_from_iter(values.iter()), |r| {
            let source: i64 = r.get(6)?;
            let what: i64 = r.get(7)?;
            let entry = if source == 0 {
                Entry::Change {
                    action: Action::from_code(what).unwrap_or(Action::Click),
                    material: r.get::<_, Option<String>>(8)?.unwrap_or_default(),
                    amount: r.get(9)?,
                    rolled_back: r.get::<_, i64>(10)? != 0,
                }
            } else {
                Entry::Line {
                    kind: TextKind::from_code(what).unwrap_or(TextKind::Chat),
                    message: r.get::<_, Option<String>>(11)?.unwrap_or_default(),
                }
            };
            Ok(Row {
                time: r.get(0)?,
                user: r.get(1)?,
                world: r.get(2)?,
                pos: [r.get(3)?, r.get(4)?, r.get(5)?],
                entry,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Page {
        rows,
        total: total as u64,
        page,
        pages,
    })
}

// ---- rollback and restore ----

/// Which way an operation goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    /// Puts back what was there before the changes (`/co rollback`).
    Rollback,
    /// Makes the rolled back changes again (`/co restore`).
    Restore,
}

impl Op {
    pub fn opposite(self) -> Self {
        match self {
            Op::Rollback => Op::Restore,
            Op::Restore => Op::Rollback,
        }
    }
}

/// The actions a rollback undoes.
pub const UNDOABLE: [Action; 5] = [
    Action::Break,
    Action::Place,
    Action::ContainerAdd,
    Action::ContainerRemove,
    Action::Kill,
];

/// The rows an operation works on: a lookup's, or the ones an earlier operation changed.
#[derive(Clone, Debug, PartialEq)]
pub enum Selection {
    Filter(Filter),
    Ids(Vec<i64>),
    /// The rows an earlier operation changed, for `/co undo`: its blocks and entities are worked
    /// out from the rows again, its items are exactly `items` (what that operation really moved,
    /// reversed), as a container may have taken less than the rows say.
    Reverse {
        ids: Vec<i64>,
        items: Vec<ItemTarget>,
    },
}

/// A block to write: its state as text and the block entity data to load into it.
#[derive(Clone, Debug, PartialEq)]
pub struct BlockTarget {
    pub world: String,
    pub pos: [i32; 3],
    pub state: String,
    pub data: Option<Vec<u8>>,
}

/// Items to put into (`delta` above 0) or take out of the container at `pos`.
#[derive(Clone, Debug, PartialEq)]
pub struct ItemTarget {
    pub world: String,
    pub pos: [i32; 3],
    pub item: String,
    /// Network NBT of its components, empty for none.
    pub components: Vec<u8>,
    pub delta: i64,
}

/// A killed entity to bring back (`summon`), or one brought back to take away again.
#[derive(Clone, Debug, PartialEq)]
pub struct EntityTarget {
    pub world: String,
    pub pos: [i32; 3],
    pub kind: String,
    /// Network NBT as it was saved when it died.
    pub nbt: Vec<u8>,
    pub summon: bool,
}

/// What an operation writes, worked out from the log, and the rows it covers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    /// One per position: the state the oldest change found (rollback) or the newest one left
    /// (restore).
    pub blocks: Vec<BlockTarget>,
    pub items: Vec<ItemTarget>,
    pub entities: Vec<EntityTarget>,
    pub ids: Vec<i64>,
    /// Whether items go back too (`#items`): container changes, and the items in block entities'
    /// and killed mobs' data. Without it they are left out (`items.rs`).
    pub with_items: bool,
    /// What was left out for want of `#items`: container rows, and item stacks or loot tables
    /// taken out of the data written back.
    pub withheld: u64,
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }
}

/// One row of the log as a plan reads it.
struct PlanRow {
    id: i64,
    world: String,
    pos: [i32; 3],
    action: Action,
    material: String,
    amount: i64,
    state: Option<String>,
    old: Option<String>,
    data: Option<Vec<u8>>,
}

const AIR: &str = "minecraft:air";

/// The rows of `selection` that `op` works on (not yet rolled back for a rollback, rolled back
/// for a restore), oldest first, and what writing them back means.
pub fn plan(
    conn: &Connection,
    selection: &Selection,
    op: Op,
    with_items: bool,
    limit: Option<u64>,
) -> Result<Plan, LookupError> {
    let flag = match op {
        Op::Rollback => 0,
        Op::Restore => 1,
    };
    let columns =
        "SELECT l.id, w.name, l.x, l.y, l.z, l.action, m.name, l.amount, l.state, l.old, l.data
         FROM ({rows}) l JOIN worlds w ON w.id = l.world JOIN materials m ON m.id = l.material
         ORDER BY l.time, l.id";
    let read = |r: &rusqlite::Row<'_>| -> rusqlite::Result<PlanRow> {
        Ok(PlanRow {
            id: r.get(0)?,
            world: r.get(1)?,
            pos: [r.get(2)?, r.get(3)?, r.get(4)?],
            action: Action::from_code(r.get(5)?).unwrap_or(Action::Click),
            material: r.get(6)?,
            amount: r.get(7)?,
            state: r.get(8)?,
            old: r.get(9)?,
            data: r.get(10)?,
        })
    };
    let mut rows = Vec::new();
    match selection {
        Selection::Filter(filter) => {
            let resolved = resolve(conn, filter)?;
            let actions: Vec<Action> = filter
                .actions
                .iter()
                .copied()
                .filter(|a| UNDOABLE.contains(a))
                .collect();
            if actions.is_empty() {
                return Ok(Plan::default());
            }
            let mut clause = log_clause(&resolved, filter, &actions);
            clause.push("rolled_back = ?".into(), [Value::Integer(flag)]);
            // Counted before any row is read: every row (with its block entity's data) is held
            // in memory while the plan is made.
            if let Some(limit) = limit {
                let count: i64 = conn.query_row(
                    &format!("SELECT COUNT(*) FROM log WHERE {}", clause.text()),
                    params_from_iter(clause.values.iter()),
                    |r| r.get(0),
                )?;
                let count = count.max(0) as u64;
                if count > limit {
                    return Err(LookupError::TooMany(count));
                }
            }
            let sql = columns.replace(
                "{rows}",
                &format!("SELECT * FROM log WHERE {}", clause.text()),
            );
            let mut stmt = conn.prepare(&sql)?;
            for row in stmt.query_map(params_from_iter(clause.values.iter()), read)? {
                rows.push(row?);
            }
        }
        Selection::Ids(ids) | Selection::Reverse { ids, .. } => {
            // Bound parameters are capped (32766); read the ids a chunk at a time.
            for chunk in ids.chunks(10_000) {
                let sql = columns.replace(
                    "{rows}",
                    &format!(
                        "SELECT * FROM log WHERE id IN ({}) AND rolled_back = {flag}",
                        placeholders(chunk.len())
                    ),
                );
                let mut stmt = conn.prepare(&sql)?;
                for row in stmt.query_map(params_from_iter(chunk.iter()), read)? {
                    rows.push(row?);
                }
            }
            // Each chunk is in order; together they must be too.
            rows.sort_by_key(|r| r.id);
        }
    }
    let mut plan = plan_rows(rows, op, with_items);
    if let Selection::Reverse { items, .. } = selection
        && with_items
    {
        plan.items = items.clone();
        sort_items(&mut plan.items);
    }
    Ok(plan)
}

/// What writing `rows` (oldest first) back means for `op`.
///
/// Without `with_items`, container rows are left out (not even marked: a later `#items` run can
/// still take them), and item stacks are taken out of the data written back, so nothing that a
/// player already holds is made again.
fn plan_rows(rows: Vec<PlanRow>, op: Op, with_items: bool) -> Plan {
    let mut plan = Plan {
        with_items,
        ..Plan::default()
    };
    let strip = |data: Option<Vec<u8>>, withheld: &mut u64| -> Option<Vec<u8>> {
        let data = data?;
        if with_items {
            return Some(data);
        }
        match crate::items::strip_bytes(&data) {
            Some((data, taken)) => {
                *withheld += taken;
                Some(data)
            }
            // Data that doesn't read can't be checked for items: it isn't written back.
            None => {
                *withheld += 1;
                None
            }
        }
    };
    let mut blocks: HashMap<(String, [i32; 3]), usize> = HashMap::new();
    let mut items: HashMap<(String, [i32; 3], String, Vec<u8>), i64> = HashMap::new();
    for row in rows {
        if row.action.is_container() && !with_items {
            plan.withheld += 1;
            continue;
        }
        plan.ids.push(row.id);
        match row.action {
            Action::Break | Action::Place => {
                // A hanging entity's break has no state: there is no block to put back.
                let Some(state) = row.state else { continue };
                let target = match (op, row.action) {
                    // Before a break: the block, with its block entity.
                    (Op::Rollback, Action::Break) => (state, strip(row.data, &mut plan.withheld)),
                    // Before a placement: what it replaced, with its block entity.
                    (Op::Rollback, _) => (
                        row.old.unwrap_or_else(|| AIR.into()),
                        strip(row.data, &mut plan.withheld),
                    ),
                    (Op::Restore, Action::Break) => (AIR.into(), None),
                    (Op::Restore, _) => (state, None),
                };
                let key = (row.world.clone(), row.pos);
                let block = BlockTarget {
                    world: row.world,
                    pos: row.pos,
                    state: target.0,
                    data: target.1,
                };
                match blocks.get(&key) {
                    // A rollback keeps the oldest change's state, a restore the newest.
                    Some(_) if op == Op::Rollback => {}
                    Some(&i) => plan.blocks[i] = block,
                    None => {
                        blocks.insert(key, plan.blocks.len());
                        plan.blocks.push(block);
                    }
                }
            }
            Action::ContainerAdd | Action::ContainerRemove => {
                let added = row.action == Action::ContainerAdd;
                let delta = if added == (op == Op::Rollback) {
                    -row.amount
                } else {
                    row.amount
                };
                let key = (
                    row.world,
                    row.pos,
                    row.material,
                    row.data.unwrap_or_default(),
                );
                *items.entry(key).or_default() += delta;
            }
            // A player isn't brought back, nor taken away by a restore.
            Action::Kill if row.material == "minecraft:player" => {}
            Action::Kill => {
                // Kills logged before the entity's data was kept can't be brought back.
                let data = if op == Op::Rollback {
                    strip(row.data, &mut plan.withheld)
                } else {
                    // A restore only reads the UUID to take the mob away again.
                    row.data
                };
                if let Some(nbt) = data {
                    plan.entities.push(EntityTarget {
                        world: row.world,
                        pos: row.pos,
                        kind: row.material,
                        nbt,
                        summon: op == Op::Rollback,
                    });
                }
            }
            // Never undone (`UNDOABLE`).
            Action::Click | Action::Drop | Action::Pickup | Action::Ignite => {}
        }
    }
    let mut items: Vec<ItemTarget> = items
        .into_iter()
        .filter(|(_, delta)| *delta != 0)
        .map(|((world, pos, item, components), delta)| ItemTarget {
            world,
            pos,
            item,
            components,
            delta,
        })
        .collect();
    sort_items(&mut items);
    plan.items = items;
    plan
}

/// Takings first, so a container that is full makes room for what goes back.
fn sort_items(items: &mut [ItemTarget]) {
    items.sort_by(|a, b| {
        (a.delta, &a.world, a.pos, &a.item).cmp(&(b.delta, &b.world, b.pos, &b.item))
    });
}

/// Marks `ids` as rolled back (or not), a chunk at a time, in one transaction.
pub fn mark(conn: &mut Connection, ids: &[i64], rolled_back: bool) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    for chunk in ids.chunks(10_000) {
        let sql = format!(
            "UPDATE log SET rolled_back = {} WHERE id IN ({})",
            i64::from(rolled_back),
            placeholders(chunk.len())
        );
        tx.execute(&sql, params_from_iter(chunk.iter()))?;
    }
    tx.commit()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::{Change, Line, Place};

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        open(&conn).unwrap();
        conn
    }

    fn player(name: &str, uuid: u128) -> Actor {
        Actor::Player {
            uuid,
            name: name.into(),
        }
    }

    fn change(time: i64, actor: &Actor, pos: [i32; 3], action: Action, material: &str) -> Record {
        Record::Change(Change {
            time,
            actor: actor.clone(),
            place: Place {
                world: "minecraft:overworld".into(),
                pos,
            },
            action,
            material: material.into(),
            amount: 1,
            state: Some(material.into()),
            old: None,
            data: None,
        })
    }

    fn everything() -> Filter {
        Filter {
            users: vec![],
            exclude: vec![],
            include: vec![],
            since: None,
            until: None,
            area: Area::Anywhere,
            actions: Action::ALL.to_vec(),
            texts: vec![],
        }
    }

    fn materials(page: &Page) -> Vec<String> {
        page.rows
            .iter()
            .map(|r| match &r.entry {
                Entry::Change { material, .. } => material.clone(),
                Entry::Line { message, .. } => message.clone(),
            })
            .collect()
    }

    fn seeded() -> Connection {
        let mut conn = db();
        let (alex, steve) = (player("Alex", 1), player("Steve", 2));
        insert(
            &mut conn,
            &mut Ids::default(),
            &[
                change(100, &alex, [0, 64, 0], Action::Place, "minecraft:stone"),
                change(200, &steve, [5, 64, 5], Action::Break, "minecraft:dirt"),
                change(
                    300,
                    &alex,
                    [50, 64, 50],
                    Action::Break,
                    "minecraft:diamond_ore",
                ),
                change(
                    400,
                    &steve,
                    [1, 70, 1],
                    Action::ContainerAdd,
                    "minecraft:apple",
                ),
                Record::Line(Line {
                    time: 250,
                    actor: alex.clone(),
                    place: Place {
                        world: "minecraft:overworld".into(),
                        pos: [0, 64, 0],
                    },
                    kind: TextKind::Chat,
                    message: "hello".into(),
                }),
            ],
        )
        .unwrap();
        conn
    }

    #[test]
    fn lookups_filter_by_user_time_area_action_and_block() {
        let conn = seeded();
        let all = lookup(&conn, &everything(), 1, 10).unwrap();
        assert_eq!(
            materials(&all),
            [
                "minecraft:apple",
                "minecraft:diamond_ore",
                "minecraft:dirt",
                "minecraft:stone"
            ]
        );

        let alex = Filter {
            users: vec!["alex".into()],
            ..everything()
        };
        assert_eq!(
            materials(&lookup(&conn, &alex, 1, 10).unwrap()),
            ["minecraft:diamond_ore", "minecraft:stone"]
        );

        let near = Filter {
            area: Area::Box {
                world: "minecraft:overworld".into(),
                min: [-10, -64, -10],
                max: [10, 320, 10],
            },
            ..everything()
        };
        assert_eq!(
            materials(&lookup(&conn, &near, 1, 10).unwrap()),
            ["minecraft:apple", "minecraft:dirt", "minecraft:stone"]
        );

        let window = Filter {
            since: Some(150),
            until: Some(350),
            actions: vec![Action::Break],
            ..everything()
        };
        assert_eq!(
            materials(&lookup(&conn, &window, 1, 10).unwrap()),
            ["minecraft:diamond_ore", "minecraft:dirt"]
        );

        let blocks = Filter {
            include: vec!["minecraft:dirt".into(), "minecraft:stone".into()],
            exclude: vec!["Steve".into()],
            ..everything()
        };
        assert_eq!(
            materials(&lookup(&conn, &blocks, 1, 10).unwrap()),
            ["minecraft:stone"]
        );
    }

    #[test]
    fn chat_mixes_in_by_time_and_pages_count_it() {
        let conn = seeded();
        let filter = Filter {
            texts: vec![TextKind::Chat],
            ..everything()
        };
        let first = lookup(&conn, &filter, 1, 2).unwrap();
        assert_eq!((first.total, first.pages), (5, 3));
        assert_eq!(
            materials(&first),
            ["minecraft:apple", "minecraft:diamond_ore"]
        );
        let second = lookup(&conn, &filter, 2, 2).unwrap();
        assert_eq!(materials(&second), ["hello", "minecraft:dirt"]);
        // A page past the end shows the last one.
        assert_eq!(
            materials(&lookup(&conn, &filter, 9, 2).unwrap()),
            ["minecraft:stone"]
        );
    }

    #[test]
    fn an_unknown_user_is_named() {
        let conn = seeded();
        let filter = Filter {
            users: vec!["Herobrine".into()],
            ..everything()
        };
        assert_eq!(
            lookup(&conn, &filter, 1, 10),
            Err(LookupError::UnknownUser("Herobrine".into()))
        );
    }

    #[test]
    fn a_renamed_player_keeps_their_rows() {
        let mut conn = db();
        let mut ids = Ids::default();
        insert(
            &mut conn,
            &mut ids,
            &[change(
                1,
                &player("Old", 7),
                [0, 0, 0],
                Action::Place,
                "minecraft:stone",
            )],
        )
        .unwrap();
        insert(
            &mut conn,
            &mut ids,
            &[change(
                2,
                &player("New", 7),
                [0, 0, 0],
                Action::Break,
                "minecraft:stone",
            )],
        )
        .unwrap();
        let filter = Filter {
            users: vec!["New".into()],
            ..everything()
        };
        assert_eq!(lookup(&conn, &filter, 1, 10).unwrap().total, 2);
    }

    #[test]
    fn purge_removes_what_is_older_and_keeps_the_rest() {
        let conn = seeded();
        assert_eq!(purge(&conn, Some(260), &[]).unwrap(), 3);
        let mut left = everything();
        left.texts = vec![TextKind::Chat];
        assert_eq!(
            materials(&lookup(&conn, &left, 1, 10).unwrap()),
            ["minecraft:apple", "minecraft:diamond_ore"]
        );
    }

    #[test]
    fn purge_of_a_player_takes_all_their_rows() {
        let conn = seeded();
        // Alex's place, break and chat line, whatever their age.
        assert_eq!(purge(&conn, None, &["alex".into()]).unwrap(), 3);
        let mut left = everything();
        left.texts = vec![TextKind::Chat];
        assert_eq!(
            materials(&lookup(&conn, &left, 1, 10).unwrap()),
            ["minecraft:apple", "minecraft:dirt"]
        );
        assert_eq!(
            purge(&conn, None, &["Nobody".into()]),
            Err(LookupError::UnknownUser("Nobody".into()))
        );
    }

    fn nbt(key: &str, value: &str) -> Vec<u8> {
        let mut c = mod_api::Compound::new();
        c.insert(key.into(), mod_api::Tag::String(value.into()));
        mod_api::Tag::Compound(c).to_network_bytes().unwrap()
    }

    fn block_row(
        time: i64,
        actor: &Actor,
        pos: [i32; 3],
        action: Action,
        state: &str,
        old: Option<&str>,
        data: Option<Vec<u8>>,
    ) -> Record {
        Record::Change(Change {
            time,
            actor: actor.clone(),
            place: Place {
                world: "minecraft:overworld".into(),
                pos,
            },
            action,
            material: state.split('[').next().unwrap().into(),
            amount: 1,
            state: Some(state.into()),
            old: old.map(Into::into),
            data,
        })
    }

    fn item_row(
        time: i64,
        actor: &Actor,
        pos: [i32; 3],
        action: Action,
        item: &str,
        amount: i64,
    ) -> Record {
        Record::Change(Change {
            time,
            actor: actor.clone(),
            place: Place {
                world: "minecraft:overworld".into(),
                pos,
            },
            action,
            material: item.into(),
            amount,
            state: None,
            old: None,
            data: None,
        })
    }

    fn since(time: i64) -> Selection {
        Selection::Filter(Filter {
            since: Some(time),
            actions: UNDOABLE.to_vec(),
            ..everything()
        })
    }

    #[test]
    fn without_items_a_rollback_puts_back_an_empty_chest_and_leaves_container_rows_alone() {
        let mut conn = db();
        let alex = player("Alex", 1);
        let chest = "minecraft:chest[facing=north,type=single,waterlogged=false]";
        let at = [1, 64, 0];
        let mut slot = mod_api::Compound::new();
        slot.insert(
            "id".into(),
            mod_api::Tag::String("minecraft:diamond".into()),
        );
        slot.insert("count".into(), mod_api::Tag::Int(64));
        let mut held = mod_api::Compound::new();
        held.insert(
            "Items".into(),
            mod_api::Tag::List(vec![mod_api::Tag::Compound(slot)]),
        );
        held.insert("CustomName".into(), mod_api::Tag::String("Stash".into()));
        let held = mod_api::Tag::Compound(held).to_network_bytes().unwrap();
        insert(
            &mut conn,
            &mut Ids::default(),
            &[
                item_row(
                    105,
                    &alex,
                    at,
                    Action::ContainerRemove,
                    "minecraft:gold_ingot",
                    9,
                ),
                block_row(110, &alex, at, Action::Break, chest, None, Some(held)),
            ],
        )
        .unwrap();
        let plan = plan(&conn, &since(100), Op::Rollback, false, None).unwrap();
        assert_eq!(
            super::plan(&conn, &since(100), Op::Rollback, false, Some(1)),
            Err(LookupError::TooMany(2))
        );
        // The chest comes back with its name and without the 64 diamonds Alex picked up; the 9
        // gold ingots he took aren't put back, and their row isn't marked, for an `#items` run.
        assert_eq!(plan.blocks.len(), 1);
        let data = plan.blocks[0].data.as_deref().unwrap();
        let mod_api::Tag::Compound(data) = mod_api::Tag::from_network_bytes(data, None).unwrap().0
        else {
            panic!("a compound");
        };
        assert!(!crate::items::holds(&data));
        assert!(data.contains_key(&"CustomName".into()));
        assert!(plan.items.is_empty());
        assert_eq!(plan.ids.len(), 1);
        assert_eq!(plan.withheld, 2);
        assert!(!plan.with_items);
    }

    #[test]
    fn an_undo_puts_back_the_items_that_really_moved() {
        let mut conn = db();
        let alex = player("Alex", 1);
        let chest = [1, 64, 0];
        insert(
            &mut conn,
            &mut Ids::default(),
            &[item_row(
                105,
                &alex,
                chest,
                Action::ContainerAdd,
                "minecraft:apple",
                10,
            )],
        )
        .unwrap();
        let rolled = plan(&conn, &since(100), Op::Rollback, true, None).unwrap();
        mark(&mut conn, &rolled.ids, true).unwrap();
        // The rollback took out 4 of the 10 apples (6 were gone): the undo puts back 4.
        let moved = ItemTarget {
            delta: 4,
            ..rolled.items[0].clone()
        };
        let undo = Selection::Reverse {
            ids: rolled.ids.clone(),
            items: vec![moved.clone()],
        };
        let undone = plan(&conn, &undo, Op::Restore, true, None).unwrap();
        assert_eq!((undone.ids, undone.items), (rolled.ids, vec![moved]));
    }

    #[test]
    fn a_mixed_area_rolls_back_to_before_its_changes_and_restores() {
        let mut conn = db();
        let alex = player("Alex", 1);
        let creeper = Actor::Other("#creeper".into());
        let chest = "minecraft:chest[facing=north,type=single,waterlogged=false]";
        let sign = "minecraft:oak_sign[rotation=0,waterlogged=false]";
        let (a, b, c, d) = ([0, 64, 0], [1, 64, 0], [2, 64, 0], [3, 64, 0]);
        insert(
            &mut conn,
            &mut Ids::default(),
            &[
                // Before the window: Alex's own stone at A stays out of it.
                block_row(
                    50,
                    &alex,
                    d,
                    Action::Place,
                    "minecraft:stone",
                    Some("minecraft:air"),
                    None,
                ),
                // Alex places stone over grass at A, then breaks it.
                block_row(
                    100,
                    &alex,
                    a,
                    Action::Place,
                    "minecraft:stone",
                    Some("minecraft:short_grass"),
                    None,
                ),
                block_row(130, &alex, a, Action::Break, "minecraft:stone", None, None),
                // Alex puts 5 apples in the chest at B and takes 2 diamonds out, then breaks it.
                item_row(105, &alex, b, Action::ContainerAdd, "minecraft:apple", 5),
                item_row(
                    106,
                    &alex,
                    b,
                    Action::ContainerRemove,
                    "minecraft:diamond",
                    2,
                ),
                block_row(
                    110,
                    &alex,
                    b,
                    Action::Break,
                    chest,
                    None,
                    Some(nbt("Items", "chest")),
                ),
                // A creeper blows up the sign at C.
                block_row(
                    120,
                    &creeper,
                    c,
                    Action::Break,
                    sign,
                    None,
                    Some(nbt("front_text", "hello")),
                ),
            ],
        )
        .unwrap();

        let rollback = plan(&conn, &since(100), Op::Rollback, true, None).unwrap();
        let target = |pos, state: &str, data| BlockTarget {
            world: "minecraft:overworld".into(),
            pos,
            state: state.into(),
            data,
        };
        assert_eq!(
            rollback.blocks,
            [
                // Before Alex's first change at A: the grass.
                target(a, "minecraft:short_grass", None),
                // The chest and the sign, with what they held.
                target(b, chest, Some(nbt("Items", "chest"))),
                target(c, sign, Some(nbt("front_text", "hello"))),
            ]
        );
        let items: Vec<(&str, i64)> = rollback
            .items
            .iter()
            .map(|t| (t.item.as_str(), t.delta))
            .collect();
        assert_eq!(items, [("minecraft:apple", -5), ("minecraft:diamond", 2)]);
        assert_eq!(rollback.ids.len(), 6);

        mark(&mut conn, &rollback.ids, true).unwrap();
        // A second rollback finds nothing left to do.
        assert!(
            plan(&conn, &since(100), Op::Rollback, true, None)
                .unwrap()
                .is_empty()
        );

        let restore = plan(
            &conn,
            &Selection::Ids(rollback.ids.clone()),
            Op::Restore,
            true,
            None,
        )
        .unwrap();
        let blocks: Vec<([i32; 3], &str)> = restore
            .blocks
            .iter()
            .map(|t| (t.pos, t.state.as_str()))
            .collect();
        // The newest change at each place: everything was broken.
        assert_eq!(
            blocks,
            [
                (a, "minecraft:air"),
                (b, "minecraft:air"),
                (c, "minecraft:air")
            ]
        );
        let items: Vec<(&str, i64)> = restore
            .items
            .iter()
            .map(|t| (t.item.as_str(), t.delta))
            .collect();
        assert_eq!(items, [("minecraft:diamond", -2), ("minecraft:apple", 5)]);
    }
}
