"""Registry diagnostics from the package's uses.json and Horizon main's public API catalogue."""
import json
import re
import subprocess
import sys
import tomllib
import zipfile
import zlib
from pathlib import Path

URL = "https://raw.githubusercontent.com/horizon-rust/horizon/main/tools/ci/api-lifecycle.json"
UNAVAILABLE = f"Warning: API lifecycle data unavailable or invalid at {URL}. Lifecycle checks skipped."
MAX_CATALOGUE = 1 << 20
MAX_USES = 4 << 20  # horizon-mod-surface's UsesTable
MAX_MANIFEST = 32 << 20
LEVELS = ("protected", "experimental", "preview", "stable")


def unique_keys(pairs):
    obj = dict(pairs)
    if len(obj) != len(pairs):
        raise ValueError("duplicate JSON key")
    return obj


def strings(values):
    return isinstance(values, list) and all(isinstance(s, str) and s.strip() for s in values)


def fetch():
    """Fetch once, without credentials, curl configuration or redirects. None during rollout/outages."""
    try:
        raw = subprocess.run(
            ["curl", "--disable", "--silent", "--fail", "--max-time", "15",
             "--max-filesize", str(MAX_CATALOGUE), URL],
            env={"PATH": "/usr/bin:/bin"}, stdout=subprocess.PIPE, check=True, timeout=20,
        ).stdout
        if len(raw) > MAX_CATALOGUE:
            return None
        data = json.loads(raw.decode(), object_pairs_hook=unique_keys)
        if type(data["schema"]) is not int or data["schema"] != 1 or not isinstance(data["groups"], list):
            return None
        for g in data["groups"]:
            if (g["level"] not in LEVELS or not strings([g["name"], g["owner"]])
                    or type(g["design"]) is not int or g["design"] <= 0
                    or not strings(g.get("items", [])) or not strings(g.get("calls", []))
                    or not (g.get("items") or g.get("calls"))
                    or not strings([g[k] for k in ("guidance", "deprecated_since", "replacement") if k in g])):
                return None
        return data["groups"]
    except (OSError, subprocess.SubprocessError, ValueError, KeyError, TypeError, RecursionError):
        return None


def member(archive, name, limit):
    # No extraction. Ambiguous names, oversized records and unsupported compression are unknown.
    info, = [i for i in archive.infolist() if i.orig_filename == name]
    if info.file_size > limit or info.compress_type not in (zipfile.ZIP_STORED, zipfile.ZIP_DEFLATED):
        raise ValueError(name)
    with archive.open(info) as f:
        return f.read(limit + 1)


def usage_ids(raw, pin):
    table = json.loads(raw.decode(), object_pairs_hook=unique_keys)
    if (set(table) != {"schema", "made_for", "entries"}
            or type(table["schema"]) is not int or table["schema"] != 1
            or not re.fullmatch("[0-9a-f]{40}", table["made_for"])
            or (pin is not None and table["made_for"] != pin)
            or not isinstance(table["entries"], list) or not table["entries"]):
        raise ValueError("unknown or mismatched usage table")
    ids = set()
    for entry in table["entries"]:
        key = entry["id"]
        if (not isinstance(key, str) or not key or key in ids
                or not re.fullmatch("[0-9a-f]{32}([0-9a-f]{32})?", entry["hash"])):
            raise ValueError("invalid or duplicate usage record")
        ids.add(key)
    return ids


def wasm_calls(ids):
    # The unambiguous subset of UsesTable::calls. No owner guesses, wrapper expansion or
    # raw imports (generated Wasm can import calls the mod never uses).
    for item in ids:
        kind, _, path = item.partition(":")
        if kind == "hook" and "." not in path:
            yield f"Hooks::{path}"
        elif kind in ("method", "handle", "assoc") and "::" in path:
            yield path


def inspect(package, groups):
    """Return one example per group. These are usage records, not evidence a path ran."""
    try:
        with zipfile.ZipFile(package) as archive:
            manifest = tomllib.loads(member(archive, "horizon-mod.toml", MAX_MANIFEST).decode("utf-8-sig"))
            if "native" not in manifest and "wasm" not in manifest:
                return {"status": "content"}
            pin = manifest["native"]["horizon"] if "native" in manifest else None
            ids = usage_ids(member(archive, "uses.json", MAX_USES), pin)
    except (OSError, ValueError, KeyError, TypeError, RecursionError, RuntimeError,
            EOFError, zipfile.BadZipFile, zlib.error):
        return {"status": "unknown"}

    calls = set(wasm_calls(ids)) if "wasm" in manifest else set()
    matches = []
    for group in groups:
        item = next((key for key in group.get("items", []) if key in ids), None)
        call = next((key for key in group.get("calls", []) if key in calls), None)
        if item or call:
            match = {k: v for k, v in group.items() if k in
                     ("name", "level", "design", "guidance", "deprecated_since", "replacement")}
            matches.append(dict(match, record=item or f"call:{call}"))
    return {"status": "checked", "matches": matches}


def messages(result):
    if result["status"] == "unknown":
        yield False, "Unknown API usage (no reliable uses.json)."
    for m in result.get("matches", []):
        level = m["level"]
        if level in ("protected", "stable") and not ("guidance" in m or "deprecated_since" in m):
            continue
        note = f'{m["name"]} ({level}, Horizon #{m["design"]}), potential use via {m["record"]}.'
        if level == "experimental":
            note += " Experimental APIs are excluded from new registry files."
        if "deprecated_since" in m:
            note += f' Deprecated since {m["deprecated_since"]}.'
        if "replacement" in m:
            note += f' Use {m["replacement"]} instead.'
        if "guidance" in m:
            note += " " + m["guidance"]
        yield level == "experimental", " ".join(note.split())


def versions(root):
    for path in sorted((root / "mods").glob("*.toml")):
        entry = tomllib.loads(path.read_text(encoding="utf-8-sig"))
        for version in entry["versions"]:
            yield entry, version


def submissions(base, head):
    # Same scope as cargo horizon-mod registry check, including owner updates and backfills.
    old = {(entry["id"], v["sha256"]) for entry, v in versions(base)}
    for entry, version in versions(head):
        sha = version["sha256"]
        if entry["kind"] in ("native-mod", "mod") and (entry["id"], sha) not in old:
            if not re.fullmatch("[a-f0-9]{64}", sha):
                raise ValueError("invalid registry sha256")
            yield entry["id"], version["version"], sha


def main(base, head, files):
    new = list(submissions(base, head))
    if not new:
        return 0
    groups = fetch()
    if groups is None:
        print(UNAVAILABLE)
        return 0
    failed = False
    heading = True
    for mod, version, sha in new:
        result = inspect(files / sha, groups)
        if result["status"] == "content":
            continue
        if heading:
            print("## API lifecycle (Horizon main)\n")
            heading = False
        notes = list(messages(result))
        if not notes:
            print(f"    {mod} {version}: no lifecycle warnings.")
        for blocked, note in notes:
            failed |= blocked
            label = "Error" if blocked else "Warning"
            print(f"    {label}: {mod} {version}: {note}")
    return int(failed)


if __name__ == "__main__":
    sys.exit(main(*map(Path, sys.argv[1:])))
