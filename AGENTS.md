# SpatialHatchKit: agent guide

Hatch pattern model and editor shared by SpatialDrawingBoard (SDB) and
HatchManager (and a future AutoCAD plug-in).

## Kit rules

- MIT licensed. Never copy GPL code in (SDB is GPL); record provenance of borrowed code.
- Never depend on any app's crates (no `sdb_*`). The dependency arrow points one way: apps -> kit.
- No `glam` dependency; `Coordinate` is plain `f64` fields.
- `f64` for every coordinate; Rust 2024, MSRV 1.85; no `unsafe`.
- Public items carry `///` docs; comments say *why*.
- `cargo build` and `cargo test` are warning-free.
- Changes are additive and backward-compatible, and pushed the same sitting
  they are made: a local working copy hides a break from the consuming apps.

## Consumption

- SDB consumes the kit by path dependency.
- HatchManager consumes it by git rev.
