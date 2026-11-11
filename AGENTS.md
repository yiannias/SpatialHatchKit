# SpatialHatchKit: agent guide

Hatch pattern model and editor shared by SpatialDrawingBoard (SDB) and
HatchManager (and a future AutoCAD plug-in).

## Kit rules

- MIT licensed. Never copy GPL code in (SDB is GPL); record provenance of borrowed code.
- Depends only on serde and SpatialGeometry (by git rev). Never depends on an `sdb_*` crate, an AutoCAD assembly, or a product crate (e.g. HatchManager, Layer Herder); never takes in GPL code.
- `Coordinate` is `spatial_geometry::Coordinate`; the kit takes no direct glam dependency.
- `f64` for every coordinate; Rust 2024, MSRV 1.85; no `unsafe`.
- Public items carry `///` docs; comments say *why*.
- `cargo build` and `cargo test` are warning-free.
- Changes are additive and backward-compatible, and pushed the same sitting
  they are made: a local working copy hides a break from the consuming apps.

## Consumption

- SDB consumes the kit by git URL and pinned rev (ADR 0019). Local builds use the sibling checkout through the SpatialStudio folder's `.cargo/config.toml`.
- HatchManager consumes it by git rev.

## Backlog.md

Open work is tracked on the Backlog.md board in `backlog/`. Start with `backlog task list --plain`, and read a task in full with `backlog task <id> --plain` before starting it. Settled decisions: `backlog decision list --plain`. Create and update tasks with the `backlog` CLI, not by hand-editing task files. Use `backlog browser` for the web view. Auto-commit is on. This kit's board is its own; SpatialDrawingBoard's board tracks the app-side work that uses it.
