//! The Pattern Editor's core data model and algorithms -- no UI, no `.sds`
//! persistence, no dependence on app/document state beyond the caller
//! passing a unit preference for tile-resize snapping. Kept this way
//! deliberately (per the task this module was built for): Chris may later
//! ship the Pattern Editor as a stand-alone AutoCAD hatch editor, so its
//! model and conversion/export path need to stand on their own, not lean
//! on `MergedCategoryManager`, `World`, or anything else document-shaped.
//!
//! This now lives in SpatialHatchKit (the MIT hatch crate shared by
//! SpatialDrawingBoard and HatchManager) so a stand-alone hatch editor can
//! reuse it without taking any app crate; see
//! `docs/superpowers/specs/2026-10-16-hatchmanager-shared-hatch-kit-design.md`
//! in SpatialDrawingBoard. It depends only on `spatial_geometry::Coordinate`, the
//! `FillPatternDef`/`FillPatternLine` model ([`crate::model::fill`]), the
//! `LinePattern` model, and the geometry primitives in
//! `spatial_geometry`. `sdb_core::pattern_editor` re-exports this module,
//! so existing paths keep working.
//!
//! ## Module map
//! - [`tile`]: `PatternTile`/`TileElement` -- the rectangular tile and its
//!   drawn line/arc geometry, with the hard boundary invariant enforced at
//!   `try_add` (task item 1).
//! - [`resize`]: edge-drag resize, snapped to whole inches/centimeters
//!   (task item 2).
//! - [`snap`]: boundary crossing points and their opposite-edge mirrors,
//!   plus the nearest-snap-point/continuation query API a UI calls (task
//!   item 3).
//! - [`convert`]: tile geometry -> `FillPatternDef` (task item 4), plus
//!   `convert::stepped_arc_chords`'s exportable-direction curve stepping
//!   (2026-09-25 "curves on export" decision).
//! - [`from_def`]: line families -> editable tile, for "Edit a copy" of
//!   built-in/imported patterns that carry no drawn source.
//! - [`pat_export`]: `FillPatternDef` -> `.pat` text, plus the analytic
//!   re-tiling check used to verify a conversion is correct (task item 5).
//! - [`angle_snap`]: drawing-time nearest-exportable-direction snapping and
//!   the resize revalidation query (2026-09-25 decision (b)).
//! - [`angle_fit`]: the smallest move that makes every line repeat, and the
//!   tile shapes that keep an angle exact.
//!
//! See `docs/design/2026-09-24_pattern-editor-and-libraries.md`'s
//! "Implementation notes (core)" section for the API summary and open
//! design questions this module leaves for a UI agent and for Chris.

pub mod angle_fit;
pub mod angle_snap;
pub mod clip;
pub mod convert;
mod curve_step;
pub mod from_def;
pub mod modify;
pub mod pat_export;
pub mod pat_import;
pub mod resize;
pub mod snap;
pub mod svg_export;
pub mod svg_read;
pub mod tile;
pub mod trim_extend;

pub use angle_fit::{
    LineTurn, RepeatFit, TileShape, fit_lines_to_repeat, fit_to_repeat, repeat_steps, tile_shapes_for_angles,
};
pub use angle_snap::{
    exportable_directions, is_exportable_direction, snap_directions, snap_segment_end,
    soft_snap_segment_end, validate_exportable,
};
pub use convert::{DEFAULT_CHORD_TOLERANCE_MM, to_fill_pattern_def};
pub use from_def::{
    CopyTileError, ImportNote, SolidDashReason,
    tile_from_fill_pattern_def, tile_from_fill_pattern_def_with_notes,
};
pub use pat_export::{
    family_contains_point, pat_text_with_comments, pattern_contains_point, pattern_def_to_pat_text,
};
pub use pat_import::{ParsedPattern, PatParse, parse_pat_comments, parse_pat_text};
pub use resize::{ResizeEdge, TileUnitPreference, resize_edge, snap_length};
pub use snap::{BoundarySnapPoint, TileEdge, opposite_edge_point};
pub use svg_export::tile_to_svg;
pub use svg_read::{SvgReadError, SvgShapes, SvgSkipped, read_svg};
pub use tile::{BOUNDARY_EPSILON_MM, PatternEditError, PatternTile, TileElement};
