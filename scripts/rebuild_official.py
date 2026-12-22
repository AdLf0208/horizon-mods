"""Prepare candidate packages from the four reviewed official Wasm sources.

Only run on a trusted registry checkout. Never use downloaded package sources, release
credentials or the publisher's caches. Nothing here stages or publishes a package.
"""
import hashlib
import json
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
import zipfile

# Paths come from this file, never from a package, manifest or report.
SOURCES = {"coords_hud": "coords-hud", "fps_overlay": "fps-overlay", "keystrokes": "keystrokes", "zoom": "zoom"}


def candidates(report):
    """Only attempt a definite mismatch. Missing evidence needs investigation."""
    return [mod for mod in SOURCES if report["mods"].get(mod, {}).get("status") == "does-not-fit"]


def prepare(checkout, work, mod, version):
    source = checkout / "native" / SOURCES[mod]
    entry = tomllib.loads((checkout / "mods" / f"{mod}.toml").read_text())
    if (entry["id"] != mod or entry["owners"] != ["horizon-rust"] or entry["authors"] != ["Horizon"]
            or entry["owner_ids"] != [349008135] or entry["kind"] != "mod"
            or entry["versions"][0]["version"] != version or not re.fullmatch(r"\d+\.\d+\.\d+", version)):
        raise ValueError(f"{mod} needs manual review")
    prefix, patch = version.rsplit(".", 1)
    new = f"{prefix}.{int(patch) + 1}"
    if any(v["version"] == new for v in entry["versions"]):
        raise ValueError(f"{mod} {new} already exists")
    shutil.copytree(source, work, ignore=shutil.ignore_patterns("target", ".horizon", "mod.wasm"))
    for name in ("Cargo.toml", "horizon-mod.toml"):
        path = work / name
        before = path.read_text()
        old = f'version = "{version}"'
        if before.splitlines().count(old) != 1:
            raise ValueError(f"check {mod} version in {name}")
        path.write_text(re.sub(f"^{re.escape(old)}$", f'version = "{new}"', before, flags=re.MULTILINE))
    return new


def rebuild(checkout, tool, mod, report, out):
    build = report["build"]
    if not re.fullmatch("[0-9a-f]{40}", build):
        raise ValueError("expected an SDK commit")
    with tempfile.TemporaryDirectory() as tmp:
        work = pathlib.Path(tmp) / mod
        version = prepare(checkout, work, mod, report["mods"][mod]["version"])

        def run(*args):
            subprocess.run([str(tool), "horizon-mod", *args], cwd=work, check=True, timeout=1200)

        run("update", "--horizon", build)
        run("build", "--wasm")
        package = work / "target/horizon-mod" / f"{mod}.hmod"
        run("check", str(package), "--kind", "mod")
        run("fits", str(package), "--build", build)
        with zipfile.ZipFile(package) as archive:
            manifest = tomllib.loads(archive.read("horizon-mod.toml").decode())
            if (manifest["id"] != mod or manifest["version"] != version or "wasm" not in manifest
                    or json.loads(archive.read("uses.json"))["made_for"] != build):
                raise ValueError(f"wrong package or SDK for {mod}")
        export_candidate(work, package, mod, version, out)


def export_candidate(work, package, mod, version, out):
    # The upload runs even after a failure. Stage beside its root so it can
    # only see a complete directory, including when a later build fails.
    out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=out.parent) as tmp:
        dest = pathlib.Path(tmp) / mod
        dest.mkdir()
        for name in ("Cargo.toml", "Cargo.lock", "horizon-mod.toml"):
            shutil.copyfile(work / name, dest / name)
        file = f"{mod}-{version}.hmod"
        shutil.copyfile(package, dest / file)
        digest = hashlib.sha256((dest / file).read_bytes()).hexdigest()
        (dest / "SHA256SUMS").write_text(f"{digest}  {file}\n")
        dest.rename(out / mod)


if __name__ == "__main__":
    checkout, tool, report, out = map(pathlib.Path, sys.argv[1:])
    data = json.loads(report.read_text())
    failures = []
    for mod in candidates(data):
        try:
            rebuild(checkout, tool.resolve(), mod, data, out)
        except (OSError, KeyError, ValueError, subprocess.SubprocessError, zipfile.BadZipFile) as error:
            print(f"{mod} needs manual review ({error})", file=sys.stderr)
            failures.append(mod)
    if failures:
        sys.exit("Could not rebuild " + ", ".join(failures))
