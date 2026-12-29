# Replay Studio

The replay editor for [Horizon](https://github.com/horizon-rust/horizon), as a sandboxed WebAssembly mod
(`kind = "mod"`). Recording, `.mcpr` files and playback stay in the game; this mod drives them through the replay
calls of `horizon-mod-api` and draws the editor: recordings browser, timeline, free camera and camera paths.

Work in progress, tracked in [horizon-rust/horizon#15406](https://github.com/horizon-rust/horizon/issues/15406)
and [#18628](https://github.com/horizon-rust/horizon/issues/18628).

- **F8** (rebindable in Controls) opens the recordings browser: open a recording, the recordings folder, record and
  stop; the pointer over a recording shows when (UTC), where and on which version it was recorded.
- **A replay** opens the editor over it, as the built-in Studio's: the top bar (File, Camera, View), the timeline
  (transport, clock, speed, ruler, scenes, keyframes, markers), the free camera (WASD, Space and Shift, Control to
  go faster, the wheel for speed, the right button to look) and camera paths (keyframes, lock to spline), saved in
  the replay in the built-in Studio's format. Shortcuts: F free camera, K keyframe, Delete, L lock, M marker, T
  timeline, Home back to the player, P or F8 hides the editor, Esc closes the replay.
- **Speed and time-of-day rows** under the timeline: J or N, or a click on the row's name, adds a point at the playhead;
  drag it to move it, turn the wheel over it to change it, Delete or the right button removes it. The replay plays at
  the speed row's speed, and the sky shows the time row's time.
- **Editing:** Ctrl+Z and Ctrl+Y undo and redo, Ctrl+C and Ctrl+V copy the selected keyframe or point to the playhead.
  The wheel over the timeline, or - and =, zoom it; over the sequence bar the wheel changes the selected keyframe's
  field of view. [ and ] change the free camera's field of view, comma and period roll it.
- **`/replaystudio`**, the built-in Studio's `/studio` commands under the mod's name: `record start [name]|stop|status`,
  `replay open ID|pause|resume|speed N|seek MS|status|close`, `freecam on|off`, `keyframe add|remove INDEX|clear`,
  `path lock|unlock`.

## Build

The mod's own repository ([Joansitoh/replay-studio](https://github.com/Joansitoh/replay-studio)) builds it in CI:
format, clippy, tests and the wasm `.hmod`, kept as an artifact. Locally, with `cargo-horizon-mod` installed from
the pinned SDK build in `Cargo.toml`:

```sh
cargo horizon-mod check
cargo horizon-mod build --wasm
```

## Licence

MIT. The camera path, free camera and editor layout (`src/spline.rs`, `src/freecam.rs`, `src/editor.rs`) are ported
from Horizon's built-in Studio, from code Horizon published under the MIT licence: Copyright (c) 2026 Ludovic Marie
and the Horizon contributors.
