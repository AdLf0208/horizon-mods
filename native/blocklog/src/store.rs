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

/// Deletes every row older than `before` (Unix seconds), a chunk at a time. Returns how many.
pub fn purge(conn: &Connection, before: i64) -> rusqlite::Result<u64> {
    let mut total = 0u64;
    for table in ["log", "text"] {
        let sql = format!(
            "DELETE FROM {table} WHERE id IN (SELECT id FROM {table} WHERE time < ?1 LIMIT ?2)"
        );
        loop {
            let n = conn.prepare_cached(&sql)?.execute([before, PURGE_CHUNK])?;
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

/// Runs `filter` and returns page `page` (1-based) of `per_page` rows, newest first.
pub fn lookup(
    conn: &Connection,
    filter: &Filter,
    page: u32,
    per_page: u32,
) -> Result<Page, LookupError> {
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

    let mut parts = Vec::new();
    let mut values = Vec::new();
    if !filter.actions.is_empty() {
        let mut log = Clause {
            sql: common.sql.clone(),
            values: common.values.clone(),
        };
        let codes: Vec<i64> = filter.actions.iter().map(|a| *a as i64).collect();
        log.ids("action", false, &codes);
        if !filter.include.is_empty() {
            log.ids("material", false, &included);
        }
        if !excluded.is_empty() {
            log.ids("material", true, &excluded);
        }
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
        assert_eq!(purge(&conn, 260).unwrap(), 3);
        let mut left = everything();
        left.texts = vec![TextKind::Chat];
        assert_eq!(
            materials(&lookup(&conn, &left, 1, 10).unwrap()),
            ["minecraft:apple", "minecraft:diamond_ore"]
        );
    }
}
