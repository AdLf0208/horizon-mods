// Popular is a projection of the append-only audit. The checkpoint is disposable:
// an older world or a damaged checkpoint costs one streaming pass over the log.
use super::super::smp_store::parse_uuid;
use super::super::smp_store::save_json;
use super::{DAY_MS, Economy, read_json, uuid_string};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;

const HOUR: i64 = DAY_MS / 24;
const WEEK: i64 = 7 * DAY_MS;
/// The most of the audit one pass reads: its newest part, as only a week counts.
const MAX_READ: u64 = 64 << 20;

#[derive(Clone, Default, Deserialize, Serialize)]
struct Checkpoint {
    // One last successful trade per (item, UUID), independent of side or venue.
    players: BTreeMap<String, BTreeMap<String, i64>>,
    offset: u64,
    // Recognize a replaced audit even if it is longer than the old one.
    tail: Vec<u8>,
}

/// A finished replay, and whether its checkpoint differs from the saved one.
type Replayed = (Checkpoint, bool);

#[derive(Default)]
pub(super) struct Popular {
    dir: PathBuf,
    data: Checkpoint,
    hour: Option<i64>,
    /// The replay under way. It reads the audit on its own thread, so the
    /// SMP's lock is never held for that. The thread writes nothing.
    job: Option<JoinHandle<Replayed>>,
    /// Counts the replays taken in, so menus know when to count again.
    pub(super) generation: u64,
}

impl Economy {
    /// Distinct players trading this item in the last seven days, updated hourly.
    pub fn popular(&self, item: &str) -> usize {
        self.popular
            .data
            .players
            .get(item)
            .map_or(0, |players| self.trader_count(players))
    }

    fn trader_count(&self, players: &BTreeMap<String, i64>) -> usize {
        // A menu can open before the first tick expires an idle world's cache.
        if self.popular.hour.is_none() {
            let cutoff = self.now.saturating_sub(WEEK);
            return players.values().filter(|&&last| last > cutoff).count();
        }
        players.len()
    }

    pub fn popular_items(&self) -> impl Iterator<Item = (&str, usize)> {
        self.popular
            .data
            .players
            .iter()
            .filter_map(|(item, players)| {
                let count = self.trader_count(players);
                (count > 0).then_some((item.as_str(), count))
            })
    }
}

impl Popular {
    pub(super) fn open(dir: &Path) -> Self {
        let data: Checkpoint = read_json(&dir.join("popular.json")).unwrap_or_default();
        // The glue supplies the world clock only after open. Bootstrap from
        // the audit clock and expire idle time on the first tick.
        let job = Some(start(dir, data.clone(), None));
        Self {
            dir: dir.to_owned(),
            data,
            hour: None,
            job,
            generation: 0,
        }
    }

    pub(super) fn refresh(&mut self, now: i64) {
        if self.job.as_ref().is_some_and(JoinHandle::is_finished) {
            self.take_in();
        }
        let hour = now.div_euclid(HOUR);
        if self.hour != Some(hour) && self.job.is_none() && !self.dir.as_os_str().is_empty() {
            self.hour = Some(hour);
            self.job = Some(start(&self.dir, self.data.clone(), Some(now)));
        }
    }

    fn take_in(&mut self) {
        match self.job.take().map(JoinHandle::join) {
            Some(Ok((data, changed))) => {
                self.data = data;
                self.generation += 1;
                if changed && let Err(err) = save_json(&self.dir.join("popular.json"), &self.data) {
                    log::warn!("[smp] Popular checkpoint: {err}");
                }
            }
            Some(Err(_)) => log::warn!("[smp] Popular audit: the replay stopped"),
            None => {}
        }
    }

    #[cfg(test)]
    pub(super) fn wait(&mut self) {
        self.take_in();
    }
}

fn start(dir: &Path, data: Checkpoint, now: Option<i64>) -> JoinHandle<Replayed> {
    let dir = dir.to_owned();
    std::thread::spawn(move || update(&dir, data, now))
}

fn update(dir: &Path, mut data: Checkpoint, now: Option<i64>) -> Replayed {
    let before = (data.offset, data.tail.clone());
    let latest = match data.replay(&dir.join("audit.log"), MAX_READ) {
        Ok(latest) => latest,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            data.offset = 0;
            data.tail.clear();
            None
        }
        Err(err) => {
            log::warn!("[smp] Popular audit: {err}");
            return (data, false);
        }
    };
    let mut changed = data.offset != before.0 || data.tail != before.1;
    if let Some(time) = now.or(latest) {
        let cutoff = time.saturating_sub(WEEK);
        data.players.retain(|_, players| {
            let len = players.len();
            players.retain(|_, last| *last > cutoff);
            changed |= players.len() != len;
            !players.is_empty()
        });
    }
    (data, changed)
}

impl Checkpoint {
    fn replay(&mut self, path: &Path, limit: u64) -> io::Result<Option<i64>> {
        let mut file = File::open(path)?;
        let mut tail = vec![0; self.tail.len()];
        file.seek(SeekFrom::Start(
            self.offset.saturating_sub(tail.len() as u64),
        ))?;
        let resume = if file.read_exact(&mut tail).is_err() || tail != self.tail {
            0
        } else {
            self.offset
        };
        // Entries logged while this runs wait for the next replay.
        let end = file.metadata()?.len();
        let floor = end.saturating_sub(limit);
        // A skip lands inside a line: the byte before tells, and it is dropped.
        let skip = floor > resume;
        let start = if skip { floor - 1 } else { resume };
        file.seek(SeekFrom::Start(start))?;
        let mut reader = BufReader::new(file.take(end.saturating_sub(start)));
        let mut offset = start;
        if skip {
            offset += reader.read_until(b'\n', &mut Vec::new())? as u64;
        }
        let mut latest = None;
        let mut pending: Option<Value> = None;
        let mut paid = false;
        let mut line = Vec::new();
        loop {
            line.clear();
            let size = reader.read_until(b'\n', &mut line)?;
            if !line.ends_with(b"\n") {
                break;
            }
            offset += size as u64;
            let Ok(event) = serde_json::from_slice::<Value>(&line) else {
                continue;
            };
            if let Some(time) = event["time"].as_i64() {
                latest = Some(time.max(latest.unwrap_or(time)));
            }
            // Direct swaps and legacy market purchases are logged before
            // delivery. Their synchronous rollback follows in the same tick.
            let kind = event["kind"].as_str().unwrap_or_default();
            if kind == "trade_money" {
                paid = true;
                continue;
            }
            if kind == "ah_hold" {
                continue;
            }
            if let Some(previous) = pending.take() {
                self.completed(&previous, &event, paid);
            }
            paid = false;
            if matches!(kind, "trade" | "ah_buy") || kind.starts_with("buy ") {
                pending = Some(event);
            } else {
                self.completed(&event, &Value::Null, false);
            }
        }
        if let Some(previous) = pending {
            self.completed(&previous, &Value::Null, paid);
        }
        let mut tail = vec![0; offset.min(64) as usize];
        let mut file = reader.into_inner().into_inner();
        file.seek(SeekFrom::Start(offset - tail.len() as u64))?;
        file.read_exact(&mut tail)?;
        self.offset = offset;
        self.tail = tail;
        Ok(latest)
    }

    fn completed(&mut self, event: &Value, next: &Value, paid: bool) {
        let Some(time) = event["time"].as_i64() else {
            return;
        };
        let mut credit = |item: &str, fields: &[&str]| {
            for field in fields {
                if let Some(id) = event[*field].as_str().and_then(parse_uuid) {
                    let last = self
                        .players
                        .entry(item.to_owned())
                        .or_default()
                        .entry(uuid_string(id))
                        .or_insert(time);
                    *last = (*last).max(time);
                }
            }
        };
        match event["kind"].as_str().unwrap_or_default() {
            "order_fill" if event["qty"].as_u64().unwrap_or_default() > 0 => {
                if let Some(item) = event["item"].as_str() {
                    credit(item, &["from", "to"]);
                }
            }
            "trade" => {
                if (!paid && event["a_money"] != event["b_money"])
                    || matches!(
                        next["kind"].as_str(),
                        Some("trade_failed" | "trade_money_refund")
                    )
                {
                    return;
                }
                for side in ["a_items", "b_items"] {
                    if let Some(stacks) = event[side].as_array() {
                        for stack in stacks {
                            if let Some(item) = stack["item"].as_str()
                                && stack["count"].as_u64().unwrap_or_default() > 0
                            {
                                credit(item, &["a", "b"]);
                            }
                        }
                    }
                }
            }
            "ah_award" => {
                if let Some(item) = event["item"].as_str() {
                    credit(item, &["buyer", "seller"]);
                }
            }
            "ah_buy" if next["kind"] == "ah_sale" && next["to"] == event["seller"] => {
                if let Some(item) = event["item"].as_str() {
                    credit(item, &["buyer", "seller"]);
                }
            }
            kind => {
                let mut words = kind.split_whitespace();
                let (Some(side @ ("buy" | "sell")), Some(qty), Some(item), None) =
                    (words.next(), words.next(), words.next(), words.next())
                else {
                    return;
                };
                if qty.parse::<u32>().unwrap_or_default() == 0 {
                    return;
                }
                if side == "buy"
                    && next["to"] == event["from"]
                    && next["kind"] == format!("refund {qty} {item}")
                {
                    return;
                }
                credit(item, if side == "buy" { &["from"] } else { &["to"] });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::smp_orderbook::{Orders, Settlement};
    use super::*;
    use serde_json::json;
    use std::fs;

    fn world(name: &str) -> (PathBuf, Economy) {
        let dir = std::env::temp_dir().join(format!("smp-popular-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let economy = Economy::open(&dir, Default::default()).unwrap();
        (dir, economy)
    }

    #[test]
    fn hourly_snapshot_counts_each_trader_once_and_expires_each_last_trade() {
        let (dir, mut e) = world("hourly");
        e.seen(1, "Alex");
        let change = Settlement {
            events: vec![
                json!({"kind":"order_open","item":"stone","qty":10,"from":uuid_string(3)}),
                json!({"kind":"order_cancel","item":"stone","to":uuid_string(3)}),
                json!({"kind":"order_fill","item":"stone","qty":7,"from":uuid_string(1),"to":uuid_string(2)}),
                json!({"kind":"buy 2 stone","from":uuid_string(1)}),
            ],
            ..Default::default()
        };
        e.settle_orders(Orders::default(), change).unwrap();
        e.popular.wait();
        e.save().unwrap();
        e.popular.wait();
        assert_eq!(e.popular("stone"), 2);
        e.now = 1;
        e.adjust("sell 12 stone", 1, 12, "").unwrap();
        e.adjust("sell 1 apple", 1, 1, "").unwrap();
        e.save().unwrap();
        assert_eq!(e.popular("apple"), 0);
        e.now = HOUR;
        e.save().unwrap();
        e.popular.wait();
        assert_eq!(
            e.popular_items().collect::<Vec<_>>(),
            [("apple", 1), ("stone", 2)]
        );
        drop(e);
        fs::remove_file(dir.join("audit.log")).unwrap();
        let mut e = Economy::open(&dir, Default::default()).unwrap();
        e.popular.wait();
        e.now = WEEK;
        assert_eq!(e.popular("stone"), 1);
        e.save().unwrap();
        e.popular.wait();
        assert_eq!(e.popular("stone"), 1);
        e.now += HOUR;
        e.save().unwrap();
        e.popular.wait();
        assert_eq!(e.popular_items().count(), 0);
    }

    #[test]
    fn bootstraps_old_audit_and_replays_new_swaps_but_excludes_rollbacks() {
        let (dir, mut e) = world("replay");
        let swap = |item: &str| {
            json!({"kind":"trade","a":uuid_string(1),"b":uuid_string(2),
            "a_items":[{"item":item,"count":3}],"b_items":[{"item":"coal","count":1}]})
        };
        e.record(swap("iron")).unwrap();
        let mut unpaid = swap("copper");
        unpaid["a_money"] = 5.into();
        e.record(unpaid).unwrap();
        e.record(swap("gold")).unwrap();
        e.record(json!({"kind":"trade_money"})).unwrap();
        e.record(json!({"kind":"trade_failed"})).unwrap();
        e.record(json!({"kind":"buy 3 apple","from":uuid_string(1)}))
            .unwrap();
        e.record(json!({"kind":"refund 3 apple","to":uuid_string(1)}))
            .unwrap();
        drop(e);
        let mut e = Economy::open(&dir, Default::default()).unwrap();
        e.popular.wait();
        assert_eq!(
            e.popular_items().collect::<Vec<_>>(),
            [("coal", 2), ("iron", 2)]
        );
        e.record(json!({"kind":"sell 4 iron","to":uuid_string(3)}))
            .unwrap();
        drop(e);
        let mut e = Economy::open(&dir, Default::default()).unwrap();
        e.popular.wait();
        assert_eq!(e.popular("iron"), 3);
    }

    #[test]
    fn a_long_audit_is_read_from_its_newest_part_on() {
        let (dir, mut e) = world("bounded");
        let sale = |item: &str| json!({"kind":format!("sell 1 {item}"),"to":uuid_string(1)});
        for item in ["old", "new"] {
            e.record(sale(item)).unwrap();
        }
        e.audit.sync();
        let path = dir.join("audit.log");
        let text = fs::read_to_string(&path).unwrap();
        let newest = text.lines().last().unwrap().len() as u64 + 1;
        // Exactly the newest line, then a limit that cuts into the older one.
        for limit in [newest, newest + 5] {
            let mut data = Checkpoint::default();
            data.replay(&path, limit).unwrap();
            assert_eq!(data.players.keys().collect::<Vec<_>>(), ["new"], "{limit}");
            assert_eq!(data.offset, text.len() as u64);
        }
    }
}
