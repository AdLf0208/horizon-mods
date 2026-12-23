//! One client-only text display above each nearby chunk loader, per viewer.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard};

use mod_api::{
    ClientEntityRefusal, ClientEntitySpec, Compound, EntityDataItem, Identifier, ServerHost, Tag,
    VarInt,
};

// Display and TextDisplay data indices, and their EntityDataSerializers ids.
const SCALE: u8 = 12;
const BILLBOARD: u8 = 15;
const BRIGHTNESS: u8 = 16;
const VIEW_RANGE: u8 = 17;
const TEXT: u8 = 23;
const STYLE_FLAGS: u8 = 27;
const BYTE: i32 = 0;
const INT: i32 = 1;
const FLOAT: i32 = 3;
const COMPONENT: i32 = 5;
const VECTOR3: i32 = 39;

fn spec([x, y, z]: [i32; 3], status: &str) -> Result<ClientEntitySpec, ClientEntityRefusal> {
    let color = if status.starts_with("In use") {
        "green"
    } else if status.starts_with("Ready") {
        "aqua"
    } else {
        "gray"
    };
    let detail = Tag::Compound(Compound::from([
        ("text".into(), Tag::String(status.into())),
        ("color".into(), Tag::String(color.into())),
    ]));
    let text = Tag::Compound(Compound::from([
        ("text".into(), Tag::String("Chunk Loader\n".into())),
        ("color".into(), Tag::String("gold".into())),
        ("extra".into(), Tag::List(vec![detail])),
    ]))
    .to_network_bytes()
    .map_err(|_| ClientEntityRefusal::InvalidData)?;

    let kind = Identifier::parse("minecraft:text_display").expect("a valid id");
    let position = [f64::from(x) + 0.5, f64::from(y) + 1.18, f64::from(z) + 0.5];
    let mut display = ClientEntitySpec::new(kind, position);
    let full_bright = VarInt(15 << 4 | 15 << 20);
    display.data = vec![
        EntityDataItem::new(SCALE, VECTOR3, 0.8_f32.to_be_bytes().repeat(3)),
        EntityDataItem::new(BILLBOARD, BYTE, vec![3]), // Face the camera on both axes.
        EntityDataItem::new(
            BRIGHTNESS,
            INT,
            mod_api::encode_payload(&full_bright, 5).expect("a VarInt fits in five bytes"),
        ),
        // A quarter of the default 64-block view range.
        EntityDataItem::new(VIEW_RANGE, FLOAT, 0.25_f32.to_be_bytes().to_vec()),
        EntityDataItem::new(TEXT, COMPONENT, text),
        // Shadow only. Leave alignment centered and see-through off.
        EntityDataItem::new(STYLE_FLAGS, BYTE, vec![1]),
    ];
    Ok(display)
}

struct Label {
    id: i32,
    status: String,
    spawned_at: i64,
}

struct Shown {
    dimension: Identifier,
    labels: HashMap<[i32; 3], Label>,
}

fn shown() -> MutexGuard<'static, HashMap<u128, Shown>> {
    static SHOWN: LazyLock<Mutex<HashMap<u128, Shown>>> = LazyLock::new(Mutex::default);
    SHOWN.lock().unwrap_or_else(|e| e.into_inner())
}

// A same-dimension respawn can silently discard the client's displays.
const REFRESH_MS: i64 = 30_000;

pub(crate) fn update(
    host: &mut dyn ServerHost,
    uuid: u128,
    labels: &[([i32; 3], String)],
    now: i64,
) {
    let old = shown().remove(&uuid);
    if labels.is_empty() && old.is_none() {
        return;
    }
    let Some(player) = host.player(uuid) else {
        return;
    };
    let dimension = player.dimension(host);
    let same_dimension = old.as_ref().map(|s| &s.dimension) == dimension.as_ref();
    let mut active = old.map(|s| s.labels).unwrap_or_default();
    let mut wanted: HashMap<_, _> = labels
        .iter()
        .map(|(pos, status)| (*pos, status.as_str()))
        .collect();
    active.retain(|pos, label| {
        if same_dimension
            && now.saturating_sub(label.spawned_at) < REFRESH_MS
            && wanted.get(pos).copied() == Some(label.status.as_str())
        {
            wanted.remove(pos);
            true
        } else {
            let _ = player.remove_client_entity(host, label.id);
            false
        }
    });
    let Some(dimension) = dimension else {
        return;
    };
    for (pos, status) in wanted {
        match spec(pos, status).and_then(|display| player.spawn_client_entity(host, display)) {
            Ok(id) => {
                active.insert(
                    pos,
                    Label {
                        id,
                        status: status.into(),
                        spawned_at: now,
                    },
                );
            }
            Err(e) => log::warn!("[smp] chunk loader label for {uuid:032x} at {pos:?}: {e:?}"),
        }
    }
    if !active.is_empty() {
        shown().insert(
            uuid,
            Shown {
                dimension,
                labels: active,
            },
        );
    }
}

pub(crate) fn forget(uuid: u128) {
    shown().remove(&uuid);
}
