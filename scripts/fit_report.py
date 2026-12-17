#!/usr/bin/env python3
"""Which published code mods still work on a given game build, and which API changes break the most of them.

For the newest version of every `native-mod` and `mod` entry in mods/, downloads its package from its own release,
rehashes it against the entry's SHA-256, and asks `cargo horizon-mod fits <package> --build <build>` (the launcher's
own rule: docs/modding/src/reference/sdk/04-fit.md in horizon-rust/horizon). Writes a Markdown report and a JSON file.

  fit_report.py <checkout> <tool> <build> <out-dir>

<checkout> holds mods/; <tool> is a cargo-horizon-mod binary new enough to read <build>'s SDK (a tool older than the
SDK's format says "unknown asset kind"); <build> is a full commit with a published SDK. Nothing a package holds is
run: the tool only reads it, from an empty working directory with no token in its environment, as scripts/native-
inspect.sh does. Informational: the exit code is 0 unless the report could not be made.
"""
import collections
import concurrent.futures
import hashlib
import json
import os
import pathlib
import re
import subprocess
import sys
import tempfile
import tomllib

KINDS = ("native-mod", "mod")
ID = re.compile(r"[a-z0-9_]{1,64}")
BUILD = re.compile(r"[0-9a-f]{40}")
# What `fits` prints, by outcome (cargo-horizon-mod, crates/cargo-horizon-mod).
STATUSES = ("fits", "made-for", "does-not-fit", "exact", "content", "no-uses", "error")
LABELS = {
    "fits": "fits: nothing it uses changed",
    "made-for": "made for this build",
    "does-not-fit": "does not fit: an item it uses changed",
    "exact": "made for one build (mixin, loop, bridge or internals)",
    "content": "content mod, no code to check",
    "no-uses": "package lists no `uses.json` (made by an older tool)",
    "error": "could not be checked",
}


def classify(code, text):
    """(status, changed items) of one `fits` run: its exit code and everything it printed."""
    lines = [l for l in text.splitlines() if l.strip()]
    items = [l.strip() for l in lines if l.startswith("    ")]
    body = " ".join(lines)
    if code == 1 and "does not fit" in body:
        return "does-not-fit", items
    if code == 0:
        return ("made-for" if re.search(r"\bmade for\s*$", lines[-1]) else "fits"), []
    if code == 2:
        if "made for exactly one build" in body:
            return "exact", []
        if "is a content mod" in body:
            return "content", []
        if "doesn't say what it uses" in body:
            return "no-uses", []
    return "error", lines[-1:] if lines else []


def item_key(line):
    """An item without the mod's own source line, so one API change counts once across mods."""
    line = re.sub(r",? and `[^`]*:\d+` builds it( field by field)?", "", line)
    return re.sub(r"`[^`]*:\d+`", "`file:line`", line).strip()


def latest(listing, kinds):
    """The newest version of each id as (sha256, id, version, file, kind): `registry list` prints a version's
    records newest first, and only .hmod files are code (a .zip is a datapack or resource pack)."""
    seen, out = set(), []
    for line in listing.splitlines():
        sha, id_, version, file = line.split()
        if id_ in seen:
            continue
        seen.add(id_)
        kind = kinds.get(id_)
        if kind in KINDS and file.endswith(".hmod"):
            out.append((sha, id_, version, file, kind))
    return out


def entry_kinds(checkout):
    kinds = {}
    for path in sorted((checkout / "mods").glob("*.toml")):
        kinds[path.stem] = tomllib.loads(path.read_text()).get("kind")
    return kinds


def download(sha, id_, version, file, dest):
    """The package from its own release, rehashed: a file that isn't the entry's is never used."""
    with tempfile.TemporaryDirectory(dir=dest) as tmp:
        done = subprocess.run(
            ["gh", "release", "download", f"{id_}-{version}", "--pattern", file, "--dir", tmp],
            capture_output=True,
        )
        got = pathlib.Path(tmp, file)
        if done.returncode != 0 or not got.is_file() or got.is_symlink():
            return None
        if hashlib.sha256(got.read_bytes()).hexdigest() != sha:
            return None
        final = pathlib.Path(dest, f"{id_}.hmod")
        got.replace(final)
        return final


def run_fits(tool, package, build, work):
    """`fits` for one package from an empty folder, with an environment that holds no token."""
    env = {
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        "HOME": str(work),
        "HORIZON_HOME": str(work / "home"),
        "XDG_CACHE_HOME": str(work / "cache"),
        "XDG_DATA_HOME": str(work / "data"),
        "XDG_CONFIG_HOME": str(work / "config"),
    }
    try:
        done = subprocess.run(
            [str(tool), "horizon-mod", "fits", str(package), "--build", build],
            cwd=work, env=env, capture_output=True, text=True, timeout=180,
        )
    except subprocess.TimeoutExpired:
        return 2, "timed out"
    return done.returncode, done.stdout + done.stderr


def report(results, build):
    """results: id -> {status, version, kind, items}. The Markdown summary."""
    count = collections.Counter(r["status"] for r in results.values())
    judged = count["fits"] + count["does-not-fit"]
    out = [f"# Do published mods fit `{build[:10]}`?", "", f"{len(results)} entries (newest version of each).", "",
           "| Outcome | Mods |", "| --- | ---: |"]
    out += [f"| {LABELS[s]} | {count[s]} |" for s in STATUSES if count[s]]
    if judged:
        out += ["", f"Of the {judged} the check can judge against this build, **{count['fits']}** fit "
                f"({100 * count['fits'] // judged}%)."]
    users = collections.defaultdict(set)
    for id_, r in results.items():
        for item in r["items"]:
            users[item_key(item)].add(id_)
    if users:
        out += ["", "## API changes that switch off the most mods", "", "| Mods | Change |", "| ---: | --- |"]
        for key, ids in sorted(users.items(), key=lambda kv: (-len(kv[1]), kv[0]))[:25]:
            out.append(f"| {len(ids)} | {key} |")
    for status, title in (("does-not-fit", "Do not fit"), ("no-uses", "No `uses.json`"), ("exact", "Made for one build"),
                          ("error", "Could not be checked")):
        rows = sorted((i, r) for i, r in results.items() if r["status"] == status)
        if not rows:
            continue
        out += ["", f"<details><summary>{title} ({len(rows)})</summary>", ""]
        for id_, r in rows:
            note = "; ".join(item_key(x) for x in r["items"][:3])
            out.append(f"- `{id_}` {r['version']}" + (f": {note}" if note else ""))
        out += ["", "</details>"]
    return "\n".join(out) + "\n"


def main(argv):
    if len(argv) != 5:
        sys.exit(__doc__)
    checkout, tool, build, out_dir = pathlib.Path(argv[1]), pathlib.Path(argv[2]).resolve(), argv[3], pathlib.Path(argv[4])
    if not BUILD.fullmatch(build):
        sys.exit(f"{build!r} is not a full commit")
    out_dir.mkdir(parents=True, exist_ok=True)
    listing = subprocess.run(
        [str(tool), "horizon-mod", "registry", "list", str(checkout)], capture_output=True, text=True, check=True
    ).stdout
    entries = latest(listing, entry_kinds(checkout))
    with tempfile.TemporaryDirectory(dir=out_dir) as tmp:
        tmp = pathlib.Path(tmp)
        pkgs = tmp / "packages"
        work = tmp / "work"
        pkgs.mkdir()
        work.mkdir()
        results = {}

        def fetch(entry):
            sha, id_, version, file, kind = entry
            return entry, download(sha, id_, version, file, pkgs)

        with concurrent.futures.ThreadPoolExecutor(8) as pool:
            fetched = list(pool.map(fetch, entries))
        todo = []
        for (sha, id_, version, file, kind), package in fetched:
            results[id_] = {"version": version, "kind": kind, "status": "error", "items": ["package not downloaded"]}
            if package:
                todo.append((id_, package))
        # The first run fetches and caches the build's surface: alone, so parallel runs don't write it together.
        if todo:
            first = todo.pop(0)
            queue = [first] + todo
            code, text = run_fits(tool, first[1], build, work)
            results[first[0]].update(zip(("status", "items"), classify(code, text)))
            queue = queue[1:]

            def check(job):
                id_, package = job
                return id_, classify(*run_fits(tool, package, build, work))

            with concurrent.futures.ThreadPoolExecutor(8) as pool:
                for id_, (status, items) in pool.map(check, queue):
                    results[id_].update(status=status, items=items)
    (out_dir / "fit-report.json").write_text(json.dumps({"build": build, "mods": results}, indent=1, sort_keys=True) + "\n")
    (out_dir / "fit-report.md").write_text(report(results, build))
    print((out_dir / "fit-report.md").read_text())


if __name__ == "__main__":
    main(sys.argv)
