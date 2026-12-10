//! Rollback and restore on the game thread: a plan from the log (`store::plan`) written back into
//! the world a batch of chunks at a time. Chunks that aren't loaded are loaded for the batch under a
//! ticket of the mod's own that is never saved, and let go after it. The blocks go in through
//! `edit_blocks` while their level ticks; then the block entities' data, the containers' items and
//! the killed entities.
//!
//! A preview shows the plan's blocks to its caller only (`show_block`), until `/co apply` or
//! `/co cancel`.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use mod_api::{
    BlockEdit, BlockRun, BlockState, Compound, EntityUuid, HostTransaction, ItemResource,
    ItemStack, LevelRef, STORAGE, ServerHost, Tag, TicketController,
};

use crate::store::{BlockTarget, EntityTarget, ItemTarget, Op, Plan};
use crate::worker::Asker;

/// The ticket controller rollbacks load chunks with (registered at startup).
pub static TICKETS: OnceLock<TicketController> = OnceLock::new();

/// Chunks written together, in one `edit_blocks`.
const BATCH_CHUNKS: usize = 8;
/// Ticks a batch waits for its chunks before it is written without the ones still missing.
const LOAD_TIMEOUT_TICKS: u32 = 200;

/// What an operation did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub blocks: u64,
    pub items: u64,
    pub entities: u64,
    /// Blocks, item stacks and entities that couldn't be written back.
    pub skipped: u64,
}

/// The targets of up to `BATCH_CHUNKS` chunks of one world.
#[derive(Debug, Default)]
struct Batch {
    world: String,
    chunks: Vec<[i32; 2]>,
    blocks: Vec<BlockTarget>,
    items: Vec<ItemTarget>,
    entities: Vec<EntityTarget>,
}

/// A batch whose chunks are being loaded.
struct Waiting {
    batch: Batch,
    /// The chunks this job's ticket holds.
    held: Vec<[i32; 2]>,
    ticks: u32,
}

/// A running rollback or restore.
struct Job {
    to: Asker,
    op: Op,
    ids: Vec<i64>,
    batches: VecDeque<Batch>,
    waiting: Option<Waiting>,
    /// The ticket's operation id.
    operation: u128,
    stats: Stats,
    /// The items really moved, as targets with the signed amounts that moved.
    moved: Vec<ItemTarget>,
    started: Instant,
    /// `#items`: blocks holding items may be written over, and items are written back.
    with_items: bool,
}

/// An operation that has ended, for its caller and for `/co undo`.
#[derive(Debug)]
pub struct Finished {
    pub to: Asker,
    pub op: Op,
    pub ids: Vec<i64>,
    pub stats: Stats,
    /// The items really moved (a container may hold fewer than the log says, or have no room):
    /// `/co undo` puts back exactly these.
    pub moved: Vec<ItemTarget>,
    pub seconds: f64,
    pub with_items: bool,
}

static JOB: Mutex<Option<Job>> = Mutex::new(None);
/// A plan is being worked out on the writer: no other may start until it comes back, or two
/// operations could both take the same rows (they're marked only when one ends).
static PLANNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static PREVIEWS: Mutex<Option<HashMap<u128, Preview>>> = Mutex::new(None);
/// Each caller's last operation, for `/co undo`.
static DONE: Mutex<Option<HashMap<Asker, Done>>> = Mutex::new(None);

static NEXT_OPERATION: Mutex<u128> = Mutex::new(0);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Forgets everything: the world closed (its tickets went with it).
pub fn reset() {
    *lock(&JOB) = None;
    set_planning(false);
    *lock(&PREVIEWS) = None;
    *lock(&DONE) = None;
    lock(&HIDING).clear();
}

pub fn busy() -> bool {
    PLANNING.load(std::sync::atomic::Ordering::SeqCst) || lock(&JOB).is_some()
}

/// A plan was sent to the writer (true) or came back (false).
pub fn set_planning(on: bool) {
    PLANNING.store(on, std::sync::atomic::Ordering::SeqCst);
}

fn chunk_of(pos: [i32; 3]) -> [i32; 2] {
    [pos[0] >> 4, pos[2] >> 4]
}

/// The plan split into batches: by world, then chunk, `BATCH_CHUNKS` chunks each.
fn batches(plan: Plan) -> VecDeque<Batch> {
    type Targets = (Vec<BlockTarget>, Vec<ItemTarget>, Vec<EntityTarget>);
    let mut by_chunk: BTreeMap<(String, [i32; 2]), Targets> = BTreeMap::new();
    for b in plan.blocks {
        by_chunk
            .entry((b.world.clone(), chunk_of(b.pos)))
            .or_default()
            .0
            .push(b);
    }
    for i in plan.items {
        by_chunk
            .entry((i.world.clone(), chunk_of(i.pos)))
            .or_default()
            .1
            .push(i);
    }
    for e in plan.entities {
        by_chunk
            .entry((e.world.clone(), chunk_of(e.pos)))
            .or_default()
            .2
            .push(e);
    }
    let mut out: VecDeque<Batch> = VecDeque::new();
    for ((world, chunk), (blocks, items, entities)) in by_chunk {
        let fits = out
            .back()
            .is_some_and(|b| b.world == world && b.chunks.len() < BATCH_CHUNKS);
        if !fits {
            out.push_back(Batch {
                world,
                ..Batch::default()
            });
        }
        let batch = out.back_mut().expect("pushed above");
        batch.chunks.push(chunk);
        batch.blocks.extend(blocks);
        batch.items.extend(items);
        batch.entities.extend(entities);
    }
    out
}

/// Starts writing `plan` back. False when another operation is running.
pub fn start(to: Asker, op: Op, plan: Plan) -> bool {
    let mut job = lock(&JOB);
    if job.is_some() {
        return false;
    }
    let operation = {
        let mut next = lock(&NEXT_OPERATION);
        *next += 1;
        *next
    };
    *job = Some(Job {
        to,
        op,
        ids: plan.ids.clone(),
        with_items: plan.with_items,
        batches: batches(plan),
        waiting: None,
        operation,
        stats: Stats::default(),
        moved: Vec::new(),
        started: Instant::now(),
    });
    true
}

fn level_of(host: &dyn ServerHost, world: &str) -> Option<LevelRef> {
    host.level(world)
}

/// Holds `batch`'s chunks under the job's ticket: the ones whose ticket changed.
fn hold(host: &mut dyn ServerHost, batch: &Batch, operation: u128) -> Vec<[i32; 2]> {
    let (Some(controller), Some(level)) = (TICKETS.get().copied(), level_of(&*host, &batch.world))
    else {
        return Vec::new();
    };
    let mut held = Vec::new();
    for &c in &batch.chunks {
        if let Some(chunk) = level.chunk_ref(&*host, c)
            && chunk.set_transient_forced(host, controller, operation, true, false)
        {
            held.push(c);
        }
    }
    held
}

fn release(host: &mut dyn ServerHost, world: &str, held: &[[i32; 2]], operation: u128) {
    let (Some(controller), Some(level)) = (TICKETS.get().copied(), level_of(&*host, world)) else {
        return;
    };
    for &c in held {
        if let Some(chunk) = level.chunk_ref(&*host, c) {
            chunk.set_transient_forced(host, controller, operation, false, false);
        }
    }
}

fn all_loaded(host: &dyn ServerHost, batch: &Batch) -> bool {
    let Some(level) = level_of(host, &batch.world) else {
        return false;
    };
    batch.chunks.iter().all(|&c| {
        level
            .chunk_ref(host, c)
            .is_some_and(|chunk| chunk.loaded(host))
    })
}

/// The server tick's end: the next batch's chunks are asked for, and a finished operation is
/// handed back.
pub fn tick(host: &mut dyn ServerHost) -> Option<Finished> {
    let mut job = lock(&JOB).take()?;
    if let Some(waiting) = &mut job.waiting {
        waiting.ticks += 1;
        // Its level never ticked to write it (a level that closed): it is left out.
        if waiting.ticks > 2 * LOAD_TIMEOUT_TICKS {
            let waiting = job.waiting.take().expect("matched above");
            release(host, &waiting.batch.world, &waiting.held, job.operation);
            let b = &waiting.batch;
            job.stats.skipped += (b.blocks.len() + b.items.len() + b.entities.len()) as u64;
        }
    } else {
        match job.batches.pop_front() {
            Some(batch) => {
                if level_of(&*host, &batch.world).is_none() {
                    job.stats.skipped +=
                        (batch.blocks.len() + batch.items.len() + batch.entities.len()) as u64;
                } else {
                    let held = hold(host, &batch, job.operation);
                    job.waiting = Some(Waiting {
                        batch,
                        held,
                        ticks: 0,
                    });
                }
            }
            None => {
                return Some(Finished {
                    to: job.to,
                    op: job.op,
                    ids: job.ids,
                    stats: job.stats,
                    moved: job.moved,
                    seconds: job.started.elapsed().as_secs_f64(),
                    with_items: job.with_items,
                });
            }
        }
    }
    *lock(&JOB) = Some(job);
    None
}

/// A level's tick has ended: the waiting batches of its world are written, while the tick's
/// budget lasts and the next batch's chunks are already there.
pub fn level_ticked(host: &mut dyn ServerHost, level: LevelRef, budget: Duration) {
    let Some(mut job) = lock(&JOB).take() else {
        return;
    };
    let started = Instant::now();
    while let Some(waiting) = job.waiting.take() {
        let here = level_of(&*host, &waiting.batch.world) == Some(level);
        let ready = waiting.ticks >= LOAD_TIMEOUT_TICKS || all_loaded(&*host, &waiting.batch);
        if !here || !ready {
            job.waiting = Some(waiting);
            break;
        }
        let (stats, moved) = write(host, &waiting.batch, job.with_items);
        job.moved.extend(moved);
        release(host, &waiting.batch.world, &waiting.held, job.operation);
        job.stats.blocks += stats.blocks;
        job.stats.items += stats.items;
        job.stats.entities += stats.entities;
        job.stats.skipped += stats.skipped;
        if started.elapsed() >= budget {
            break;
        }
        // The next batch goes on in this tick when it is in this world and already loaded.
        match job.batches.front() {
            Some(next)
                if level_of(&*host, &next.world) == Some(level) && all_loaded(&*host, next) =>
            {
                let batch = job.batches.pop_front().expect("front above");
                let held = hold(host, &batch, job.operation);
                job.waiting = Some(Waiting {
                    batch,
                    held,
                    ticks: 0,
                });
            }
            _ => break,
        }
    }
    *lock(&JOB) = Some(job);
}

/// Network NBT back as a compound.
fn compound(bytes: &[u8]) -> Option<Compound> {
    match Tag::from_network_bytes(bytes, None).ok()?.0 {
        Tag::Compound(c) => Some(c),
        _ => None,
    }
}

/// The stack `item` with `components` (network NBT, empty for none).
pub fn item_stack(host: &dyn ServerHost, item: &str, components: &[u8]) -> Option<ItemStack> {
    let key = host.item_key(&mod_api::Identifier::parse(item).ok()?)?;
    let mut stack = ItemStack::new(key, 1)?;
    if !components.is_empty() {
        let patch = compound(components)?;
        stack.apply_components(&patch).ok()?;
    }
    Some(stack)
}

/// Writes one batch: blocks, then their block entities, then items and entities. Also the items
/// that really moved.
fn write(host: &mut dyn ServerHost, batch: &Batch, with_items: bool) -> (Stats, Vec<ItemTarget>) {
    let mut stats = Stats::default();
    let mut moved = Vec::new();
    let Some(level) = level_of(&*host, &batch.world) else {
        stats.skipped += (batch.blocks.len() + batch.items.len() + batch.entities.len()) as u64;
        return (stats, moved);
    };
    let (changed, written) = write_blocks(
        host,
        &batch.world,
        &batch.blocks,
        with_items,
        &mut stats.skipped,
    );
    stats.blocks += changed;
    // Only where the edit wrote the block: loading data over a block left alone (one that holds
    // items now, a chunk that isn't loaded) would empty or fill whatever container stands there.
    for b in written.into_iter().map(|i| &batch.blocks[i]) {
        let Some(data) = b.data.as_deref().and_then(compound) else {
            continue;
        };
        match host.block_entity(level, b.pos) {
            Some(entity) => {
                let _ = entity.replace_data(host, data);
            }
            None => stats.skipped += 1,
        }
    }
    for i in &batch.items {
        match move_items(host, level, i) {
            Some(n) => {
                stats.items += n;
                // A short move (items taken since, or no room) is partial: counted as left out,
                // and only what moved is remembered for `/co undo`.
                if n < i.delta.unsigned_abs() {
                    stats.skipped += 1;
                }
                if n > 0 {
                    let n = i64::try_from(n).unwrap_or(i64::MAX);
                    moved.push(ItemTarget {
                        delta: n * i.delta.signum(),
                        ..i.clone()
                    });
                }
            }
            None => stats.skipped += 1,
        }
    }
    for e in &batch.entities {
        if entity(host, e, with_items) {
            stats.entities += 1;
        } else {
            stats.skipped += 1;
        }
    }
    (stats, moved)
}

/// The blocks through one `edit_blocks`: how many changed, and the indices in `blocks` of the
/// ones it wrote.
fn write_blocks(
    host: &mut dyn ServerHost,
    world: &str,
    blocks: &[BlockTarget],
    with_items: bool,
    skipped: &mut u64,
) -> (u64, Vec<usize>) {
    let mut palette: Vec<BlockState> = Vec::new();
    let mut index: HashMap<&str, Option<u32>> = HashMap::new();
    let mut runs = Vec::with_capacity(blocks.len());
    let mut written = Vec::with_capacity(blocks.len());
    // `edit_blocks` leaves out runs in chunks that aren't loaded without saying so.
    let level = level_of(&*host, world);
    let mut loaded: HashMap<[i32; 2], bool> = HashMap::new();
    for (n, b) in blocks.iter().enumerate() {
        let chunk = chunk_of(b.pos);
        let is_loaded = *loaded.entry(chunk).or_insert_with(|| {
            level
                .and_then(|l| l.chunk_ref(&*host, chunk))
                .is_some_and(|c| c.loaded(&*host))
        });
        if !is_loaded {
            *skipped += 1;
            continue;
        }
        // Writing over a block that holds items deletes them (an edit drops nothing): a chest
        // someone filled since, a shulker box the griefer placed and others filled.
        if !with_items && level.is_some_and(|l| holds_items(&*host, l, b.pos)) {
            *skipped += 1;
            continue;
        }
        let i = *index.entry(b.state.as_str()).or_insert_with(|| {
            let state = host.block_state_id(&b.state)?;
            palette.push(state);
            Some((palette.len() - 1) as u32)
        });
        let Some(block) = i else {
            *skipped += 1;
            continue;
        };
        runs.push(BlockRun {
            x: b.pos[0],
            z: b.pos[2],
            y: b.pos[1],
            height: 1,
            surface: None,
            block,
            only: None,
        });
        written.push(n);
    }
    if runs.is_empty() {
        return (0, written);
    }
    let edit = BlockEdit {
        palette,
        filters: Vec::new(),
        runs,
    };
    match host.edit_blocks(world, &edit) {
        Ok(changed) => (changed, written),
        Err(e) => {
            eprintln!("[blocklog] a rollback's edit in {world} was refused: {e}");
            *skipped += edit.runs.len() as u64;
            (0, Vec::new())
        }
    }
}

/// Whether the block entity at `pos` holds items now.
fn holds_items(host: &dyn ServerHost, level: LevelRef, pos: [i32; 3]) -> bool {
    host.block_entity(level, pos)
        .and_then(|entity| entity.data(host))
        .is_some_and(|data| crate::items::holds(&data))
}

/// Puts items into the container at `i.pos` or takes them out: how many moved; None without a
/// container or an item the server knows.
fn move_items(host: &mut dyn ServerHost, level: LevelRef, i: &ItemTarget) -> Option<u64> {
    let storage = level.capability(host, &STORAGE, i.pos, None)?;
    let stack = item_stack(&*host, &i.item, &i.components)?;
    let resource = ItemResource::of(&stack);
    let amount = i.delta.unsigned_abs();
    let moved = host
        .transaction(|host, tx| {
            Ok::<_, ()>(if i.delta > 0 {
                storage.insert(host, tx, &resource, amount)
            } else {
                storage.extract(host, tx, &resource, amount)
            })
        })
        .unwrap_or(0);
    Some(moved)
}

/// The UUID saved in an entity's data (`UUID`, four ints).
fn saved_uuid(nbt: &Compound) -> Option<u128> {
    match nbt.get(&"UUID".into())? {
        Tag::IntArray(v) if v.len() == 4 => Some(
            v.iter()
                .fold(0u128, |acc, part| (acc << 32) | u128::from(*part as u32)),
        ),
        _ => None,
    }
}

/// Where an entity's data says it stood, else the middle of its logged block.
fn saved_pos(nbt: &Compound, pos: [i32; 3]) -> [f64; 3] {
    if let Some(Tag::List(p)) = nbt.get(&"Pos".into())
        && let [Tag::Double(x), Tag::Double(y), Tag::Double(z)] = p.as_slice()
    {
        return [*x, *y, *z].map(f64::from_bits);
    }
    [
        f64::from(pos[0]) + 0.5,
        f64::from(pos[1]),
        f64::from(pos[2]) + 0.5,
    ]
}

/// Brings a killed entity back (rollback) or takes the one brought back away (restore).
fn entity(host: &mut dyn ServerHost, e: &EntityTarget, with_items: bool) -> bool {
    let Some(mut nbt) = compound(&e.nbt) else {
        return false;
    };
    if e.summon {
        // Its riders are their own entities, alive or logged on their own.
        nbt.remove(&"Passengers".into());
        let pos = saved_pos(&nbt, e.pos);
        return host.summon(&e.world, &e.kind, pos, nbt).is_some();
    }
    let Some(uuid) = saved_uuid(&nbt) else {
        return false;
    };
    // Never a player, whatever the row says.
    if host.player(uuid).is_some() {
        return false;
    }
    match host.entity_by_uuid(EntityUuid(uuid)) {
        Some(entity) => {
            // Without `#items`, a mob that holds items now (picked up or given since it came
            // back) stays: taking it away would delete them.
            if !with_items
                && entity
                    .nbt(host)
                    .is_some_and(|nbt| crate::items::holds(&nbt))
            {
                return false;
            }
            entity.discard(host)
        }
        None => false,
    }
}

// ---- previews ----

/// Blocks sent to a player (shown or hidden again) in one tick, over all previews: a preview of
/// a large plan is spread over ticks instead of stalling one.
const PREVIEW_BLOCKS_PER_TICK: usize = 2048;

/// A preview a player sees: the plan to apply, and how far its blocks are shown.
struct Preview {
    op: Op,
    plan: Plan,
    /// The player's world when the preview began: only its blocks are shown.
    world: Option<String>,
    /// How many of `plan.blocks` have been looked at for showing.
    sent: usize,
}

/// A preview's blocks being shown as they really are again.
struct Hiding {
    player: u128,
    world: String,
    positions: Vec<[i32; 3]>,
    sent: usize,
}

static HIDING: Mutex<Vec<Hiding>> = Mutex::new(Vec::new());

/// Keeps `plan` for `/co apply` and starts showing its blocks in the player's world to them
/// alone, a few ticks' worth at a time. How many blocks it will show.
pub fn preview(host: &mut dyn ServerHost, player: u128, op: Op, plan: Plan) -> u64 {
    let world = host
        .player(player)
        .and_then(|p| p.dimension(&*host).map(|d| d.to_string()));
    let shown = world.as_ref().map_or(0, |w| {
        plan.blocks.iter().filter(|b| &b.world == w).count() as u64
    });
    lock(&PREVIEWS).get_or_insert_with(HashMap::new).insert(
        player,
        Preview {
            op,
            plan,
            world,
            sent: 0,
        },
    );
    shown
}

/// The tick's end: previews are shown, and ended ones hidden, up to the tick's block budget.
pub fn pump(host: &mut dyn ServerHost) {
    let mut budget = PREVIEW_BLOCKS_PER_TICK;
    let mut hiding = std::mem::take(&mut *lock(&HIDING));
    for h in &mut hiding {
        if budget == 0 {
            break;
        }
        let level = level_of(&*host, &h.world);
        let player = host.player(h.player);
        let end = (h.sent + budget).min(h.positions.len());
        for &pos in &h.positions[h.sent..end] {
            if let (Some(p), Some(level)) = (&player, level)
                && let Some(real) = level.block_state(&*host, pos)
            {
                let _ = p.show_block(host, pos, real);
            }
        }
        budget -= end - h.sent;
        h.sent = end;
    }
    hiding.retain(|h| h.sent < h.positions.len());
    lock(&HIDING).append(&mut hiding);
    // Show the previews' blocks, the oldest preview's player first is not needed: any order.
    let mut previews = lock(&PREVIEWS).take();
    for (&uuid, preview) in previews.iter_mut().flatten() {
        if budget == 0 {
            break;
        }
        let Some(world) = preview.world.clone() else {
            preview.sent = preview.plan.blocks.len();
            continue;
        };
        let Some(p) = host.player(uuid) else {
            preview.sent = preview.plan.blocks.len();
            continue;
        };
        let end = (preview.sent + budget).min(preview.plan.blocks.len());
        for b in preview.plan.blocks[preview.sent..end]
            .iter()
            .filter(|b| b.world == world)
        {
            if let Some(state) = host.block_state_id(&b.state) {
                let _ = p.show_block(host, b.pos, state);
            }
        }
        budget -= end - preview.sent;
        preview.sent = end;
    }
    if let Some(taken) = previews {
        let mut current = lock(&PREVIEWS);
        // A preview that began while this ran is kept, the older ones put back beside it.
        let map = current.get_or_insert_with(HashMap::new);
        for (k, v) in taken {
            map.entry(k).or_insert(v);
        }
    }
}

/// Whether `player`'s preview moves items (`#items`).
pub fn preview_items(player: u128) -> bool {
    lock(&PREVIEWS)
        .as_ref()
        .and_then(|p| p.get(&player))
        .is_some_and(|p| p.plan.with_items)
}

/// The kind of `player`'s preview.
pub fn preview_op(player: u128) -> Option<Op> {
    lock(&PREVIEWS).as_ref()?.get(&player).map(|p| p.op)
}

/// Ends `player`'s preview: the real blocks are shown again, over the next ticks. Its plan comes
/// back for `/co apply`; None without one.
pub fn end_preview(player: u128) -> Option<(Op, Plan)> {
    let preview = lock(&PREVIEWS).as_mut()?.remove(&player)?;
    if let Some(world) = preview.world.clone() {
        let positions: Vec<[i32; 3]> = preview.plan.blocks[..preview.sent]
            .iter()
            .filter(|b| b.world == world)
            .map(|b| b.pos)
            .collect();
        if !positions.is_empty() {
            lock(&HIDING).push(Hiding {
                player,
                world,
                positions,
                sent: 0,
            });
        }
    }
    Some((preview.op, preview.plan))
}

/// The player left: their preview goes (the client that showed it is gone).
pub fn forget(player: u128) {
    if let Some(previews) = lock(&PREVIEWS).as_mut() {
        previews.remove(&player);
    }
    lock(&HIDING).retain(|h| h.player != player);
}

// ---- undo ----

/// What an operation did, for `/co undo`.
#[derive(Clone, Debug)]
pub struct Done {
    pub op: Op,
    pub ids: Vec<i64>,
    /// The items it really moved.
    pub moved: Vec<ItemTarget>,
    /// It ran with `#items`: so does its undo.
    pub with_items: bool,
}

/// Remembers what `to` last did.
pub fn done(to: Asker, done: Done) {
    lock(&DONE)
        .get_or_insert_with(HashMap::new)
        .insert(to, done);
}

/// What `to` last did. It stays until the next operation of theirs ends, so an undo that finds
/// nothing to do, or is refused, doesn't lose it.
pub fn last_done(to: Asker) -> Option<Done> {
    lock(&DONE).as_ref()?.get(&to).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(world: &str, pos: [i32; 3]) -> BlockTarget {
        BlockTarget {
            world: world.into(),
            pos,
            state: "minecraft:stone".into(),
            data: None,
        }
    }

    #[test]
    fn a_plan_splits_by_world_and_chunk() {
        let mut blocks: Vec<BlockTarget> = (0..10)
            .map(|i| block("minecraft:overworld", [i * 16, 64, 0]))
            .collect();
        blocks.push(block("minecraft:the_nether", [0, 64, 0]));
        blocks.push(block("minecraft:overworld", [1, 70, 1]));
        let out = batches(Plan {
            blocks,
            ..Plan::default()
        });
        let shape: Vec<(&str, usize, usize)> = out
            .iter()
            .map(|b| (b.world.as_str(), b.chunks.len(), b.blocks.len()))
            .collect();
        // Ten overworld chunks (one with two blocks) in batches of eight, then the Nether's.
        assert_eq!(
            shape,
            [
                ("minecraft:overworld", 8, 9),
                ("minecraft:overworld", 2, 2),
                ("minecraft:the_nether", 1, 1)
            ]
        );
    }

    #[test]
    fn a_short_move_is_left_out_and_only_what_moved_is_remembered() {
        use mod_api::prelude::ItemsHost;
        use mod_api::testing::FakeHost;
        let mut host = FakeHost::new();
        let chest = [4, 64, 4];
        host.level.block_entity(chest).with_items(27);
        let ids = ["minecraft:apple"].map(|id| mod_api::Identifier::parse(id).unwrap());
        host.registries.resolve_items(ids.clone()).unwrap();
        // 10 apples were added, and 6 taken since: 4 are left.
        let apples = ItemStack::new(host.item_key(&ids[0]).unwrap(), 4).unwrap();
        host.level.block_entity(chest).items.as_mut().unwrap().slots[0] = Some(apples);
        let target = ItemTarget {
            world: "minecraft:overworld".into(),
            pos: chest,
            item: "minecraft:apple".into(),
            components: Vec::new(),
            delta: -10,
        };
        let batch = Batch {
            world: "minecraft:overworld".into(),
            chunks: vec![[0, 0]],
            items: vec![target],
            ..Batch::default()
        };
        let (stats, moved) = write(&mut host, &batch, true);
        assert_eq!((stats.items, stats.skipped), (4, 1));
        assert_eq!(moved.len(), 1);
        assert_eq!(moved[0].delta, -4);
    }

    #[test]
    fn a_container_rollback_takes_out_what_was_added_and_puts_back_what_was_taken() {
        use mod_api::prelude::ItemsHost;
        use mod_api::testing::FakeHost;
        let mut host = FakeHost::new();
        let level = host.level.level();
        let chest = [4, 64, 4];
        host.level.block_entity(chest).with_items(27);
        let ids = ["minecraft:apple", "minecraft:diamond"]
            .map(|id| mod_api::Identifier::parse(id).unwrap());
        host.registries.resolve_items(ids.clone()).unwrap();
        let apples = ItemStack::new(host.item_key(&ids[0]).unwrap(), 10).unwrap();
        host.level.block_entity(chest).items.as_mut().unwrap().slots[0] = Some(apples);
        let target = |item: &str, delta| ItemTarget {
            world: "minecraft:overworld".into(),
            pos: chest,
            item: item.into(),
            components: Vec::new(),
            delta,
        };
        let server: &mut dyn ServerHost = &mut host;
        // Someone added 4 apples and took 2 diamonds: the rollback reverses both.
        assert_eq!(
            move_items(server, level, &target("minecraft:apple", -4)),
            Some(4)
        );
        assert_eq!(
            move_items(server, level, &target("minecraft:diamond", 2)),
            Some(2)
        );
        // No container there: nothing to write into.
        let mut away = target("minecraft:apple", 1);
        away.pos = [40, 64, 40];
        assert_eq!(move_items(server, level, &away), None);
        let items = host
            .level
            .block_entity_at(chest)
            .unwrap()
            .items
            .as_ref()
            .unwrap();
        assert_eq!(items.count("minecraft:apple"), 6);
        assert_eq!(items.count("minecraft:diamond"), 2);
    }
}
