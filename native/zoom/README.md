# Zoom

Horizon's official Zoom: hold a key (Z by default) to zoom in, and turn the mouse wheel while you hold it to zoom
further in or out (1.25x to 10x). The hotbar stays put while you zoom.

## Install

In the Horizon launcher: **Mods**, find Zoom, **Install**. It is a WebAssembly mod, so nothing is built on your
computer.

## Settings

- **Key:** Options > Controls, under Zoom. Kept as `key.zoom.zoom:…` in `horizon-mods.txt`.
- **Options > Mods > Zoom > Config:** starting zoom (2x to 10x, default 4x), smooth zoom (eased like the spyglass,
  on), slower turning while zoomed (on), hide the HUD while zoomed (off), middle
  click goes back to the starting zoom (off). Kept in `horizon-mods/.horizon-mod-data/zoom/`; `level`, `smooth` and
  `sensitivity` are the same files earlier versions used.

**Multiplayer.** Some servers disallow zoom, hidden HUDs or other client features, and an anticheat may flag them: check
the server's rules before you use this mod on a server you don't run.

## Build

With [`cargo horizon-mod`](https://github.com/horizon-rust/horizon/tree/main/docs/modding):

```sh
cargo test                       # the zoom logic
cargo horizon-mod build --wasm   # target/horizon-mod/zoom.hmod
cargo horizon-mod check
```

## Licence

MIT, see [LICENSE](LICENSE).
