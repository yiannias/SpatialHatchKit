# spatial-hatch-kit

Hatch pattern model and editor, shared by SpatialDrawingBoard and HatchManager. MIT. Depends only on `serde` by default and on `spatial-geometry`; never on an app's crates.

## Features

- **Default (model only):** the pattern model (`model::*`): tiles, line patterns, `.pat` import and export, the editor's tile maths and snapping. No egui, so the model builds and tests without a window.
- **`ui`:** the hatch list and tile editor (`ui::*`), drawn with egui. Turns it on in the consuming crate with `features = ["ui"]`.

## The `ui` feature

The kit draws the UI but never changes a document itself. A host does two things:

- **Implements `HatchHost`** (`ui::host`), once per app. It supplies:
  - `theme()`: colors for the current light or dark palette
  - `line_patterns()` and `pattern_unit()`: the line-pattern library and the unit saved patterns use
  - `pat_description()`: the text written into `.pat` and DWG exports
  - `glyph()`: monochrome button art (a `false` return falls back to a letter)
  - `paint_thumbnail()`, `delete_blocker()`, `can_export_dwg()`: optional, with defaults
- **Implements `PatternCatalog`** (`model::catalog`) over its own storage. Only `patterns()` is required.
  Implement `is_reserved()` for names the host won't allow.

Each frame, the host calls the editor and gets back a `Vec<HatchEvent>`:

- `Open(HatchEditorRequest)`: open or retarget the editor
- `Close`: close without applying
- `Apply { session_id, editing, name, tile, chord_tolerance_mm }`: save the draft
- `Delete { name }`, `Import { items }`, `ExportDwg { name, tile, chord_tolerance_mm, path }`

The host turns each event into its own command. An `Apply` from a session that is no longer current should be ignored.

## Usage sketch

```rust
use spatial_hatch_kit::model::editor::TileUnitPreference;
use spatial_hatch_kit::ui::editor::render_viewport;
use spatial_hatch_kit::ui::{HatchEditorRequest, HatchEvent};

// Once per frame, inside the host's egui viewport. `host` implements HatchHost
// and `catalog` implements PatternCatalog.
let req = HatchEditorRequest { editing: None, copy: false, retargets: false };
let events: Vec<HatchEvent> =
    render_viewport(ui, &req, &host, &catalog, TileUnitPreference::Centimeters);
for event in events {
    match event {
        HatchEvent::Apply { name, tile, chord_tolerance_mm, .. } => my_app.save(name, tile, chord_tolerance_mm),
        HatchEvent::Delete { name } => my_app.delete(&name),
        HatchEvent::Close => my_app.close_editor(),
        other => my_app.handle(other), // Open, Import, ExportDwg
    }
}
```

## License

MIT. See LICENSE.
