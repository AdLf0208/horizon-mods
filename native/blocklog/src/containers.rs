//! Container changes, as CoreProtect logs them: the items a block's container holds when a player
//! opens its menu, against what it holds when they close it. What went up was added, what went down
//! was taken. A double chest reads as one container.

use std::collections::BTreeMap;

use mod_api::{ItemStack, MAX_STORAGE_PAGE, STORAGE, ServerHost, StoragePage, Tag};

/// An item and its components (network NBT, empty when it has none).
pub type ItemKind = (String, Vec<u8>);

/// How many of each kind a container holds.
pub type Contents = BTreeMap<ItemKind, i64>;

/// The kind of `stack`: its item id and its components' bytes.
pub fn kind_of(host: &dyn ServerHost, stack: &ItemStack) -> ItemKind {
    let id = stack.item().id(host);
    let components = stack
        .components()
        .map(|c| c.as_nbt())
        .filter(|c| !c.is_empty())
        .and_then(|c| Tag::Compound(c.clone()).to_network_bytes().ok())
        .unwrap_or_default();
    (id, components)
}

/// What the container at `pos` holds, by kind, as hoppers reach it (a double chest is one);
/// None where there is no container.
pub fn read(host: &mut dyn ServerHost, dimension: &str, pos: [i32; 3]) -> Option<Contents> {
    let level = host.level(dimension)?;
    let storage = level.capability(host, &STORAGE, pos, None)?;
    let mut page = StoragePage::new(MAX_STORAGE_PAGE).ok()?;
    let mut contents = Contents::new();
    let mut cursor = 0;
    loop {
        let next = storage.page(host, cursor, &mut page).ok()?;
        for (resource, amount) in page.entries() {
            let kind = kind_of(&*host, resource.as_stack());
            *contents.entry(kind).or_default() += i64::try_from(*amount).unwrap_or(i64::MAX);
        }
        match next {
            Some(n) if n > cursor => cursor = n,
            _ => break,
        }
    }
    Some(contents)
}

/// What changed from `before` to `after`: each kind and how many more (positive) or fewer.
pub fn diff(before: &Contents, after: &Contents) -> Vec<(ItemKind, i64)> {
    let mut out = Vec::new();
    for (kind, count) in after {
        let was = before.get(kind).copied().unwrap_or(0);
        if *count != was {
            out.push((kind.clone(), count - was));
        }
    }
    for (kind, was) in before {
        if !after.contains_key(kind) {
            out.push((kind.clone(), -was));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(id: &str) -> ItemKind {
        (id.to_owned(), Vec::new())
    }

    #[test]
    fn a_diff_names_what_went_in_and_what_came_out() {
        let before = Contents::from([(kind("minecraft:apple"), 10), (kind("minecraft:stone"), 64)]);
        let after = Contents::from([(kind("minecraft:apple"), 4), (kind("minecraft:diamond"), 2)]);
        let mut changes = diff(&before, &after);
        changes.sort();
        assert_eq!(
            changes,
            [
                (kind("minecraft:apple"), -6),
                (kind("minecraft:diamond"), 2),
                (kind("minecraft:stone"), -64)
            ]
        );
        assert!(diff(&after, &after).is_empty());
    }
}
