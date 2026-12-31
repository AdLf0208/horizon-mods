## Making a mod

Start a new code mod (native or WebAssembly `.hmod`) from the official
[horizon-mod-template](https://github.com/horizon-rust/horizon-mod-template) (a working Veinminer example on
`horizon-mod-api` and the exact-build Mod SDK), or scaffold one with `cargo horizon-mod new`. Full guides live in the
[Horizon modding book](https://github.com/horizon-rust/horizon/tree/main/docs/modding/src).

## Submit

Submit a new package or version with a pull request:

1. Attach the file to a GitHub release of your own repository, under the name the entry gives it.
2. Open a pull request that adds or updates `mods/<id>.toml` with a new `[[versions]]` record: its `version`, `file`
   name and the file's `sha256` (`sha256sum <file>`). Link the release's file in the pull request's description:
   `https://github.com/<owner>/<repo>/releases/download/<tag>/<file>`.

For a page-only correction, open a pull request editing the metadata without adding a version or uploading a file.
No file needs staging. The registry check still runs and a reviewer reads the change. For an active project with
an archived ID, even a page edit fails the final owner check if the author is not a recorded owner. A maintainer
must verify ownership by hand and every other check must pass on that exact commit.

Then, for a new file:

1. The `stage` workflow downloads each linked file, makes sure its name and SHA-256 are a new record's, runs the
   checker on it and puts it in the `staging` prerelease as `<sha256>.<extension>`. If the check failed because the
   file was missing, it re-runs the check once. It reads the pull request only as data and runs none of it. At most
   3 files a run, 64 MiB each.
2. Checks compare the entry with main, verify package structure, hashes and signatures, and build the candidate
   index. They never compile or execute submitted code. Their report and candidate index are in the pull request.
3. A reviewer (see [`.github/CODEOWNERS`](.github/CODEOWNERS)) reads the entry, the source and the report (a native
   mod's source also gets a security review), and merges it unless one of the blocking reasons in
   [REVIEWING.md](REVIEWING.md) applies. Bugs get a comment, not a hold, and small problems in the submission are
   fixed by the reviewer in the pull request. Eligible owner updates can skip this step (see Updates below).
4. Merging publishes it: the file becomes a release, the project appears on the site and in the launcher within
   minutes.

The form at [playhorizon.dev/mods/submit](https://playhorizon.dev/mods/submit) is legacy. Use a pull request
for `.hmod` and `.hshader` files ([#1289](https://github.com/horizon-rust/horizon-mods/issues/1289)). The form
still accepts `.hpack` modpacks and resource, data or shader packs in `.zip` files.

Accepted kinds include content/wasm mods, native source mods, modpacks of current registry mods, resource/data packs
and shader packs supported by the checker. Before submitting, use the checker for the reviewed engine revision:

```sh
cargo install --locked --git https://github.com/horizon-rust/horizon --rev "$(cat .github/horizon-rev)" cargo-horizon-mod
cargo horizon-mod check target/horizon-mod/my_mod.hmod
```

For each new native or Wasm file, including owner updates, the check compares `uses.json` with
[Horizon's API lifecycle data](https://github.com/horizon-rust/horizon/blob/main/tools/ci/api-lifecycle.json).
A matching experimental record blocks the new file. Preview, deprecation and migration guidance are
warnings. Records indicate possible use. The check never guesses from Wasm imports. Missing or
unreliable records give an unknown result, and an unavailable catalogue gives a warning. Neither
blocks submission. The fit report also shows these findings without changing compatibility verdicts.

**Updates** come the same way: a pull request adds a version to your entry, and a reviewer reads it before it is
published, except an owner's update of a pack (below) and, while the repository variable `NATIVE_AUTO_MERGE` is `on`,
an owner's update of a native mod that passes the stricter automatic inspection (below). Only an entry's `owners` can
add versions (Horizon's own former extras are the exception, see the archive section below), and apart from those two
exceptions every version of a mod, native or not, is reviewed, owner or not: a native mod's code runs with the
player's account permissions.

An owner's update of a `kind = "resourcepack"`, `"shader"` (`.hshader`) or `"datapack"` entry publishes without a
reviewer once its checks pass (`owner-update.yml`); a `"shaderpack"` (a zip) is reviewed. The pull request is opened
by an account in the entry's `owner_ids` and only adds `[[versions]]` records to that one live entry, every other
field unchanged, and the project is not taken down. A new record goes above any record with the same `published`
day: the index keeps a same-day tie in the entry's order, and the launcher takes the first as the newest. New
projects, page changes and every mod version still get a person, apart from the two exceptions above. A published
file never changes: publish a new version.

An owner's update of a native mod can publish without a reviewer too, but only while `NATIVE_AUTO_MERGE` is `on` and
only once its whole new package passes `tools/native-subset` (`owner-update.yml`, `scripts/owner_update.py`): the
inspection builds that tool from main, reads the package in a step that gets no token, and accepts no `unsafe` code,
no file, network or process access and no new build inputs. `shadow` runs the inspection and reports it but never
merges. Anything the inspection refuses, and every native update while the variable is unset or set to anything but
`on`, waits for a reviewer.

The checker reads a resource or data pack's `pack.mcmeta` and paths, so other files in it, `.wasm` or Rust sources
included, are accepted but never loaded (a shader pack holding them is refused). In
[horizon](https://github.com/horizon-rust/horizon) at `.github/horizon-rev`:

- the kind decides where the launcher installs the file: `resourcepacks/`, `shaderpacks/`, or the zip copied into a
  world's `datapacks/` (`launcher/src/browser/horizon.rs:830-837`, `launcher/src/datapacks.rs:92-106`);
- the game loads mods, and so code, only from `horizon-mods/` and `horizon-native-mods/`
  (`crates/horizon-mod-package/src/mod_list.rs:16-19`, `crates/horizon-client/src/game/modding/mods/mod.rs:1557-1558`);
- the file must have its kind's extension, `.zip` or `.hshader`, or the index build refuses it
  (`crates/horizon-mod-package/src/index.rs:113-120`, `623-627`);
- an owner update can't change the kind (`scripts/owner_update.py`).

**Signing** is optional and recommended: put your [minisign](https://jedisct1.github.io/minisign/) public key in your
entry, and every later version must be signed with it, so nobody else can publish an update in your name.

## Staging by hand

A file `stage` doesn't take (a GitHub release download linked outside the pull request's description, or more than 3
files) is staged by a maintainer. If automatic staging would exceed 900 files, a maintainer stages it after
`cleanup.yml` makes room (a release holds at most 1000 files). From a checkout of main they trust, signed in to `gh` as a maintainer, they run
`scripts/stage.sh <pull request> <base sha> <head sha> <link>` with the head they reviewed and
`git merge-base origin/main <head sha>`. To have both commits without checking the pull request out, first run
`git fetch origin main refs/pull/<pull request>/head`. The script reads the pull request as data and runs none of its
code; it stages the file once its name and SHA-256 match a version the pull request adds. Then they re-run the
check, and merge that reviewed head once its required checks pass.

## Report

Something wrong with a project? [Report it](../../issues/new?template=report.yml). Your work published without your
permission? [Ask for a takedown](../../issues/new?template=takedown.yml) ([mod policy](MOD-POLICY.md)). A project that does harm is taken
down in [`revoked.toml`](revoked.toml): the launcher then refuses it and turns installed copies off, telling players
why.

## Layout

| Path | What |
| --- | --- |
| `mods/<id>.toml` | One project: its page and its versions, each pinned by SHA-256 |
| `icons/<id>.png` | Its icon, at most 256 KiB |
| `revoked.toml` | Files taken down |
| `.github/workflows/stage.yml` | A pull request's new files, into `staging` |
| `.github/workflows/check.yml` | A pull request's checks |
| `.github/workflows/owner-update.yml` | After the check: merges an owner's update of a resource, shader or data pack |
| `.github/workflows/publish.yml` | On merge: releases, then `index.json` on Pages |
| `.github/workflows/cleanup.yml` | Daily: staging files nobody needs any more |
| `.github/workflows/checker.yml` | When the pin changes: builds the checker once, attested, as release `checker@<rev>` |
| `archive/native-v1/mods/` | Frozen original native-project histories, including earlier `.hmod` releases, and their dependent modpack; never installed or validated as current packages |
| `archive/api-0.1/mods/` | Frozen shader API 0.1 packs and content mods with pre-SDK manifests, whole projects with no version the current tool reads; same rules as native-v1 |
| `native/<name>/` | Official mod sources and historical projects. The nightly fit report prepares review artifacts only for Zoom, FPS Counter, Keystrokes and Coordinates HUD. |
| `scripts/catalogue.py` | Byte-preserving archival review and the explicitly incompatible historical catalogue page |
| `scripts/` | What the workflows share |

The entry and index format is
[the registry reference](https://github.com/horizon-rust/horizon/blob/main/docs/modding/src/reference/registry-index.md).
Checks and publishing use `cargo horizon-mod` from **the exact reviewed 40-character engine commit** in
`.github/horizon-rev`. Each job reads it from its trusted checkout (a pull request's check from main, never from the
pull request), so fork pull requests get the same tool. Changing the pin is a reviewed commit to main. A live project leaves the index only by a move listed in
`.github/archive-moves.txt` on main.
Missing, abbreviated or floating revisions fail closed; there is no `main` fallback.
Deploy `horizon-mod-registry` from the coordinated engine release: an old deployed service does not understand
the new package contract. Validation uses the trusted base scripts; never execute a pull request's copy or bypass
required checks.

The index: `https://horizon-rust.github.io/horizon-mods/index.json`.
