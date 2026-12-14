#!/usr/bin/env python3
"""Generate src/rules/smp_recipes_data.rs (the embedded vanilla recipe graph)
from a Minecraft 26.3 `data/minecraft` folder (recipe/ and tags/item/).

    python3 native/smp/gen_recipes.py <data/minecraft> [out.rs]

Only the recipe kinds that turn items into items are kept (shaped/shapeless
crafting, transmuting, dyeing, decorated pots, the furnaces and campfire,
stonecutting, smithing, imbuing), mirroring `smp_recipes::parse`. Tags are
expanded to item choices, identical choice groups are merged, and duplicate
recipes (smelting/blasting/smoking/campfire variants of one conversion) are
kept once. Item ids are written without the `minecraft:` prefix (every id in
vanilla data is in that namespace); `smp_recipes::recipes` adds it back.

Special crafting recipes (book cloning, banner/shield/firework decoration,
arrows from a dragon's breath, ...) are skipped: their results are decorated
or unstackable items the market does not trade plain.
"""
import collections
import json
import os
import sys

DATA = sys.argv[1]
OUT = sys.argv[2] if len(sys.argv) > 2 else os.path.join(
    os.path.dirname(os.path.abspath(__file__)), "src/rules/smp_recipes_data.rs"
)


def load_tags(root):
    raw = {}
    for dirpath, _dirs, files in os.walk(os.path.join(root, "tags/item")):
        for name in files:
            if not name.endswith(".json"):
                continue
            path = os.path.join(dirpath, name)
            rel = os.path.relpath(path, os.path.join(root, "tags/item"))[:-5]
            raw[f"minecraft:{rel}"] = json.load(open(path)).get("values", [])

    def expand(name, depth):
        out = []
        for v in raw.get(name, []):
            if isinstance(v, str) and v.startswith("#"):
                if depth < 16:
                    out += expand(v[1:], depth + 1)
            elif isinstance(v, str):
                out.append(v)
            elif isinstance(v, dict) and "id" in v:
                out.append(v["id"])
        return out

    return {k: expand(k, 0) for k in raw}


TAGS = load_tags(DATA)


def choices(v):
    if isinstance(v, str):
        return TAGS.get(v[1:], []) if v.startswith("#") else [v]
    if isinstance(v, list):
        out = []
        for x in v:
            out += choices(x)
        return out
    if isinstance(v, dict):
        if "item" in v:
            return choices(v["item"])
        if "tag" in v:
            return choices(v["tag"] if v["tag"].startswith("#") else "#" + v["tag"])
    return []


def bare(item):
    assert item.startswith("minecraft:"), item
    return item[len("minecraft:"):]


def groups(raw):
    """[(choice-set, n)...] with identical choice sets merged, sorted."""
    merged = collections.Counter()
    for choice_set, n in raw:
        merged[tuple(sorted(set(choice_set)))] += n
    return tuple(sorted((set_, n) for set_, n in merged.items()))


def parse(j):
    kind = j.get("type", "")
    if kind.startswith("minecraft:"):
        kind = kind[len("minecraft:"):]
    result = j.get("result")
    if isinstance(result, str):
        rid, count = result, 1
    elif isinstance(result, dict):
        rid, count = result.get("id"), int(result.get("count", 1))
    else:
        return None
    if not rid:
        return None
    try:
        if kind == "crafting_shaped":
            counts = collections.Counter()
            for row in j["pattern"]:
                for ch in row:
                    if ch != " ":
                        counts[ch] += 1
            ins = [(choices(j["key"][ch]), n) for ch, n in counts.items()]
        elif kind == "crafting_shapeless":
            ins = [(choices(i), 1) for i in j["ingredients"]]
        elif kind == "crafting_transmute":
            ins = [(choices(j["input"]), 1), (choices(j["material"]), 1)]
        elif kind == "crafting_dye":
            ins = [(choices(j["target"]), 1), (choices(j["dye"]), 1)]
        elif kind == "crafting_decorated_pot":
            ins = [(choices(j[side]), 1) for side in ("back", "front", "left", "right")]
        elif kind == "crafting_imbue":
            ins = [(choices(j["material"]), 8), (choices(j["source"]), 1)]
        elif kind == "crafting_special_firework_rocket":
            # The star is optional; the cheapest rocket is paper + gunpowder.
            ins = [(choices(j["shell"]), 1), (choices(j["fuel"]), 1)]
        elif kind in ("smelting", "blasting", "smoking", "campfire_cooking", "stonecutting"):
            ins = [(choices(j["ingredient"]), 1)]
        elif kind == "smithing_transform":
            ins = [(choices(j["template"]), 1), (choices(j["base"]), 1), (choices(j["addition"]), 1)]
        else:
            return None
    except (KeyError, TypeError):
        return None
    if any(not c for c, _n in ins):
        return None
    return rid, count, groups(ins)


recipes = {}
recipe_dir = os.path.join(DATA, "recipe")
for name in sorted(os.listdir(recipe_dir)):
    if not name.endswith(".json"):
        continue
    parsed = parse(json.load(open(os.path.join(recipe_dir, name))))
    if parsed is not None:
        recipes[parsed] = True

lines = [
    "// The vanilla 26.3 recipes as (result, count, inputs): each input is a",
    "// choice of items (any one of them, a tag expanded) and how many.",
    "// Generated by gen_recipes.py from the game's recipe and item-tag data;",
    "// do not edit by hand. Item ids omit the `minecraft:` prefix (all of",
    "// vanilla's are in that namespace); `smp_recipes::recipes` adds it back.",
    "/// One recipe row: result id (no `minecraft:`), how many, and its inputs",
    "/// as (choices, how many) pairs.",
    "pub type DataRecipe = (&'static str, u32, &'static [(&'static [&'static str], u32)]);",
    "",
    "#[rustfmt::skip]",
    "pub const VANILLA: &[DataRecipe] = &[",
]
for rid, count, ins in sorted(recipes):
    parts = []
    for choice_set, n in ins:
        items = ", ".join(f'"{bare(i)}"' for i in choice_set)
        parts.append(f"(&[{items}], {n})")
    lines.append(f'    ("{bare(rid)}", {count}, &[{", ".join(parts)}]),')
lines.append("];")
lines.append("")

with open(OUT, "w") as f:
    f.write("\n".join(lines))
print(f"{OUT}: {len(recipes)} recipes")
