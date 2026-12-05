# spatial-hatch-kit

Hatch pattern model and editor, shared by SpatialDrawingBoard and HatchManager. MIT. Depends only on `serde` by default and on `spatial-geometry`; never on an app's crates.

## Features

- **Default (model only):** the pattern model (`model::*`): tiles, line patterns, `.pat` import and export, the editor's tile maths and snapping. No egui, so the model builds and tests without a window.
- **`ui`:** the hatch list and tile editor (`ui::*`), drawn with egui. Turns it on in the consuming crate with `features = ["ui"]`.

## Parts Catalog

Look here before writing hatch or line-pattern code in an app. The Kit Keeper extends a kit part; an app never copies one.

### Model (Default Build)

| Module | Main parts | What it's for |
|---|---|---|
| `model::fill` | `FillPatternDef`, `FillPatternLine` | A hatch pattern as PAT-style line families: what is drawn and exported. |
| `model::line_pattern` | `LinePattern`, `LinePatternElement` | Line types (dashes, dots, spaces, text), the AutoCAD LTYPE model. |
| `model::catalog` | `PatternCatalog`, `FillPatternDefData`, `ImportChoice` | The host's pattern list: lookup, naming rules, and import name clashes. |
| `model::units` | `PatternUnit` | Whether a pattern's numbers are millimeters or inches. |
| `model::provenance` | `StableId`, `PatternMeta`, `DefinitionOrigin` | Stable ids and where a pattern came from. |
| `model::acad` | `normalize_hatch_lines`, `defs_agree` | Reading AutoCAD hatch data back into the kit's pattern frame. |
| `model::coordinate` | `Coordinate` | Re-export of `spatial_geometry::Coordinate`. |
| `model::editor` | `tile`, `snap`, `angle_snap`, `clip`, `modify`, `trim_extend`, `resize`, `convert`, `from_def`, `pat_import`, `pat_export`, `svg_export` | The Pattern Editor's tile model and its math: snapping, clipping, editing, and `.pat` / SVG import and export. |
| `session` | `SwitchGuard`, `ImportSession`, `new_draft_name`, `copy_draft_name` | The list's decisions: the unapplied-changes prompt, import name clashes, and draft names. |

### UI (Feature `ui`)

| Module | Main parts | What it's for |
|---|---|---|
| `ui::host` | `HatchHost`, `HatchEvent`, `HatchEditorRequest`, `HatchTheme` | The seam an app implements, and the events the kit sends back. |
| `ui::list` | `reset`, `set_thumbnails`, `set_notice` | The pattern list column: List / Thumbnails, New, Edit, Copy, Delete, Import, Export. |
| `ui::editor` | `PatternEditorState`, `render_viewport`, `render_viewport_with_folder_tabs` | The Pattern Editor window: tiled preview, tile canvas, mini ribbon, and settings. |
| `ui::thumbnail` | `paint_builtin_thumbnail` | The kit's own pattern preview, for a host that paints none. |

The UI is drawn with SpatialUiKit parts (`dropdown`, `mini_ribbon`, `off_on_switch`, `form`); geometry comes from SpatialGeometry (`snap`, `angle_snap`, `trim`).

### Possible Duplicates (Listed, Not Changed)

1. **`model::editor::angle_snap` and `model::editor::trim_extend` vs SpatialGeometry's `angle_snap` and `trim`.** The kit versions call SpatialGeometry, but also hold their own logic for tile curves; worth checking for overlap.
2. **`ui::list`'s List / Thumbnail strip.** The list is the kit's `style_list`, but the Pattern Editor shows List / Thumbnail as a tab strip while the style managers show icons (audit 1.10 item 5, S11: one view switch).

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
