//! The seam between the shared hatch list and editor and the app that embeds
//! them.
//!
//! WHY a trait rather than direct calls: the list and editor need things only
//! the host knows (its palette, its glyph art, its reference check on fill
//! styles, its unit convention), and each app supplies its own. The kit never
//! reaches into an app crate, so HatchManager can host the same widgets with
//! its own answers.

use crate::model::Coordinate;
use crate::model::catalog::{FillPatternDefData, ImportChoice};
use crate::model::editor::{ParsedPattern, PatternTile};
use crate::model::line_pattern::LinePattern;
use crate::model::units::PatternUnit;
use egui::{Color32, Context, Painter, Rect, Ui};
use spatial_ui_kit::mini_ribbon::MiniRibbonTheme;
use std::path::PathBuf;

/// The menu request, reply token, and items used by an optional native menu.
pub use spatial_ui_kit::style_list::{MenuAction, MenuItem, MenuRequest, MenuRequestId};

/// Identifies a heading in the hatch pattern list.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ListHeading {
    /// The person's saved patterns.
    MyPatterns,
    /// The patterns used in the open drawing.
    ThisDrawing,
    /// A host library by ID. The original Library uses an empty string.
    Library(String),
}

/// An item the host adds to a heading's context menu.
pub struct HeadingItem {
    /// The ID returned in [`HatchEvent::HeadingMenu`].
    pub id: u32,
    /// The displayed label.
    pub label: String,
    /// Whether the item can be chosen from the menu.
    pub enabled: bool,
}

/// What the editor should open on. `editing: None` starts a new tile.
#[derive(Clone, Debug, PartialEq)]
pub struct HatchEditorRequest {
    /// The saved pattern to open, matched by name. `None` starts a blank tile.
    pub editing: Option<String>,
    /// Open an editable copy of `editing` rather than editing it in place.
    /// Ignored when `editing` is `None`.
    pub copy: bool,
    /// The host will point the source of this copy at the new pattern after
    /// Apply. Only the editor's copy notice reads it, to word the note about
    /// what happens next. `false` for a plain open from the list.
    pub retargets: bool,
}

/// What a host's DWG or SVG pattern import produced, for the list's clash
/// prompt. The name is DWG-flavored because that was the first file format
/// this host seam served; SVG reuses the same shape rather than spawn a
/// duplicate type with identical fields.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct DwgImportOutcome {
    /// The drawing's pattern definitions, in drawing order, duplicates by the
    /// host's equality rules already collapsed. All in millimetres.
    pub patterns: Vec<ParsedPattern>,
    /// HATCHes in the drawing that gave no definition at all: solid fills,
    /// gradients and line-less hatches the host refused rather than invent.
    pub skipped: usize,
}

/// Something the user asked the hatch UI to do. The host turns each one into
/// its own command; the kit never mutates a document itself.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum HatchEvent {
    /// Open the editor, or retarget it if it is already open.
    Open(HatchEditorRequest),
    /// Close the editor without applying anything.
    Close,
    /// Apply the editor's draft to the library under `name`.
    Apply {
        /// The editor session the draft belongs to. The host ignores an
        /// apply from a session that is no longer current.
        session_id: u64,
        /// The saved name the draft came from, or `None` for a new pattern.
        editing: Option<String>,
        /// The name to save the pattern under.
        name: String,
        /// The drawn tile to save.
        tile: PatternTile,
        /// Chord tolerance, in millimetres, used when the tile is compiled
        /// into hatch lines.
        chord_tolerance_mm: f64,
    },
    /// The user pressed OK on a saved pattern without changing it, so no
    /// `Apply` ran. A `Close` follows. Hosts that tie the editor to something
    /// that uses a pattern (a fill layer) point it at `name`.
    Use {
        /// The saved pattern that was chosen.
        name: String,
    },
    /// Remove a saved pattern from the library. The host decides whether it
    /// may be removed; see [`HatchHost::delete_blocker`].
    Delete {
        /// The pattern to remove, matched by name.
        name: String,
    },
    /// A saved pattern has already been renamed by the host. Update any open
    /// request or UI selection that still refers to the old name.
    Renamed {
        /// The previous name.
        old: String,
        /// The saved name.
        new: String,
    },
    /// The person clicked one of the open drawing's patterns to look at it
    /// (see `PatternCatalog::drawing_patterns`). A host that reads a pattern's
    /// lines only when they are needed reads them now.
    Look {
        /// The drawing's pattern, matched by name.
        name: String,
    },
    /// Copy one of the open drawing's patterns into the person's own, under a
    /// free name, and open the copy. The drawing does not change. An unsaved
    /// draft was asked about before this is sent; a host that answers later
    /// checks `ui::list::looking_at` before it opens the copy.
    SaveCopy {
        /// The drawing's pattern, matched by name.
        name: String,
    },
    /// Copy a read-only library pattern into My Patterns under a free name.
    /// Resolve the source with `ui::library::find`. An unsaved draft was
    /// asked about first. Before opening a delayed copy, check
    /// `ui::library::looking_at` to see whether the source is still selected.
    SaveLibraryCopy {
        /// The full source folder path within the catalog's library.
        folder: Vec<String>,
        /// The source pattern name within the folder.
        name: String,
    },
    /// Run a host-provided command for a list heading.
    HeadingMenu {
        /// The heading where the command was chosen.
        heading: ListHeading,
        /// The host's command ID.
        id: u32,
    },
    /// Copy a read-only pattern into My Patterns after asking about unsaved
    /// changes. Resolve it with `ui::library::find_in` and check
    /// `ui::library::looking_at_in` before opening a delayed copy.
    SaveFromLibrary {
        /// The source library ID.
        library: String,
        /// The folder path within that library. An empty path means the root.
        folder: Vec<String>,
        /// The source pattern name.
        name: String,
    },
    /// Copy a saved My Patterns entry into a named library.
    CopyToLibrary {
        /// The destination library ID.
        library: String,
        /// The saved pattern name.
        name: String,
    },
    /// Change the heading of a named library.
    RenameLibrary {
        /// The library ID.
        library: String,
        /// The requested heading.
        name: String,
    },
    /// Remove a named library from the list.
    RemoveLibrary {
        /// The library ID.
        library: String,
    },
    /// Move a named library among the library sections.
    MoveLibrary {
        /// The library ID.
        library: String,
        /// The section index after the move.
        index: usize,
    },
    /// Add patterns read from a `.pat` file, each with its clash choice.
    Import {
        /// Each parsed pattern paired with how to resolve a name clash.
        items: Vec<(ParsedPattern, ImportChoice)>,
    },
    /// Write one pattern to an AutoCAD DWG file as a sample hatch.
    ///
    /// The tile travels, not its compiled hatch lines: compiling a tile can
    /// take a while, and the host does it on its worker thread.
    ExportDwg {
        /// The pattern's name, written into the DWG.
        name: String,
        /// The drawn tile to compile and write.
        tile: PatternTile,
        /// Chord tolerance, in millimetres, used when the tile is compiled
        /// into hatch lines.
        chord_tolerance_mm: f64,
        /// Where to write the file.
        path: PathBuf,
    },
}

/// The AutoCAD-style cursor a host asks the pattern editor to draw in place
/// of the built-in cursor look.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CursorLook {
    /// Length of each crosshair line as a percentage of the drawing area's
    /// width or height, centered on the cursor. `100` reaches the edges.
    pub size_percent: f32,
    /// Half-width of the pick box in pixels. The box is `2 * pick_box + 1`
    /// across.
    pub pick_box: f32,
    /// Color of the horizontal crosshair line.
    pub x: egui::Color32,
    /// Color of the vertical crosshair line.
    pub y: egui::Color32,
    /// Color of the pick box.
    pub pick_box_color: egui::Color32,
}

/// The colors the hatch list and editor paint with, already resolved for the
/// active light or dark palette. The host builds this from its own theme.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HatchTheme {
    /// Fill behind the editor's panes and canvases.
    pub surface: Color32,
    /// Border drawn around the mini ribbon's capsules.
    pub border: Color32,
    /// Width of that capsule border, in points.
    pub border_width: f32,
    /// Text color of the mini ribbon's rotated group labels.
    pub label_foreground: Color32,
    /// Fill behind the mini ribbon's rotated group labels.
    pub label_background: Color32,
    /// Color of the armed mini-ribbon button. Color marks state only, so the
    /// unarmed buttons never use it. The host supplies it: it is the app's
    /// own tool accent, not part of its chrome palette, so the kit has no
    /// default for it.
    pub tool_accent: Color32,
}

impl HatchTheme {
    /// The theme read from egui's visuals, for a host with no palette of its
    /// own. Each field takes the nearest visual: the panel fill for the
    /// surface, the non-interactive widget's stroke, text and fill for the
    /// mini ribbon's capsules and labels, and the selection fill for the tool
    /// accent.
    pub fn from_visuals(v: &egui::Visuals) -> Self {
        Self {
            surface: v.panel_fill,
            border: v.widgets.noninteractive.bg_stroke.color,
            border_width: v.widgets.noninteractive.bg_stroke.width,
            label_foreground: v.widgets.noninteractive.fg_stroke.color,
            label_background: v.widgets.noninteractive.bg_fill,
            tool_accent: v.selection.bg_fill,
        }
    }

    /// The mini ribbon's theme, built from this theme's fields.
    pub fn mini_ribbon(&self) -> MiniRibbonTheme {
        MiniRibbonTheme {
            surface: self.surface,
            border: self.border,
            border_width: self.border_width,
            label_foreground: self.label_foreground,
            label_background: self.label_background,
            tool_accent: self.tool_accent,
        }
    }
}

/// How a selected line is highlighted in the editor's canvas: the same
/// settings an app keeps for its own selection, without any serialization.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SelectionStyle {
    /// Color of the selected line's own highlight, as linear RGB 0..=1.
    pub highlight_color: [f32; 3],
    /// Length of each dash of the highlight, in screen points.
    pub dash_length_px: f32,
    /// Gap between dashes of the highlight, in screen points.
    pub dash_gap_px: f32,
    /// Color of the glow drawn around the selected line, as linear RGB 0..=1.
    pub glow_color: [f32; 3],
    /// Width of the glow, in screen points.
    pub glow_width_px: f32,
    /// Number of glow layers; more layers give a softer edge.
    pub glow_layers: u32,
}

impl Default for SelectionStyle {
    /// The highlight a host starts from: a teal highlight with a soft glow,
    /// the look an app gets from its own default selection settings. A host
    /// that keeps different defaults passes its own style instead.
    fn default() -> Self {
        // A teal highlight (0x40, 0xE0, 0xD0) and its glow 40% of the way to
        // white, computed the same way the app computes them, so the two agree
        // bit for bit.
        let highlight_color = [
            0x40 as f32 / 255.0,
            0xE0 as f32 / 255.0,
            0xD0 as f32 / 255.0,
        ];
        Self {
            highlight_color,
            dash_length_px: 6.0,
            dash_gap_px: 4.0,
            glow_color: highlight_color.map(|v| v + (1.0 - v) * 0.4),
            glow_width_px: 6.0,
            glow_layers: 3,
        }
    }
}

/// The Arc button's flyout: each row is `(key, label, enabled, note)`, in the
/// order that matches the arc entry-mode numbers `0..=4`. A host zips this
/// table against its own mode setting by position, so the order is part of the
/// contract and must not be reshuffled.
pub const ARC_MODE_ITEMS: &[(&str, &str, bool, &str)] = &[
    ("arc.three_point", "3-Point", true, ""),
    ("arc.start_center_end", "Start, Center, End", true, ""),
    ("arc.center_start_end", "Center, Start, End", true, ""),
    ("arc.start_end_angle", "Start, End, Angle", true, ""),
    ("arc.start_end_radius", "Start, End, Radius", true, ""),
];

/// Label and hover text of the three toggles every editor has.
const SNAP_CAPS: [(&str, &str); 3] = [
    ("GSNAP", "Grid snap: round points to the grid"),
    (
        "OSNAP",
        "Object snap: snap to boundary points and tile edges",
    ),
    ("ORTHO", "Ortho: constrain lines to horizontal or vertical"),
];

/// Toggles as plain selectable labels, for a host without its own art.
fn plain_caps<const N: usize>(
    ui: &mut Ui,
    states: [bool; N],
    caps: [(&str, &str); N],
) -> [bool; N] {
    let mut clicked = [false; N];
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
        for (i, (label, tip)) in caps.into_iter().enumerate() {
            clicked[i] = ui
                .add(egui::Button::selectable(states[i], label))
                .on_hover_text(tip)
                .clicked();
        }
    });
    clicked
}

/// What an app must provide to host the hatch list and editor. The four
/// methods without a default are the minimum; the rest have defaults that
/// describe a host with no special art, no reference checks and no DWG
/// export, which is also what a host gets until it opts in.
pub trait HatchHost {
    /// Queues a native row or heading context menu and returns true if the host will
    /// show it. Return promptly, then send the choice with
    /// [`super::list::reply_to_pattern_menu`]. The default uses the kit menu.
    fn show_pattern_menu(&self, _request: &MenuRequest) -> bool {
        false
    }

    /// The hover hint for a heading, when the host supplies one.
    fn heading_hint(&self, _heading: &ListHeading) -> Option<String> {
        None
    }

    /// Commands to put first in a heading's context menu.
    fn heading_menu(&self, _heading: &ListHeading) -> Vec<HeadingItem> {
        Vec::new()
    }

    /// The My Patterns menu item to also show as a folder button.
    fn my_patterns_folder_item(&self) -> Option<u32> {
        None
    }

    /// Whether a saved My Patterns entry can be renamed in place.
    fn can_rename_pattern(&self, _name: &str) -> bool {
        false
    }

    /// Validates and saves a rename, including any file backup the host needs.
    /// Return the reason on failure. On success publish the updated name in
    /// the next catalog snapshot and handle [`HatchEvent::Renamed`] to follow it.
    fn rename_pattern(&self, _old: &str, _new: &str) -> Result<(), String> {
        Err("This pattern cannot be renamed".into())
    }

    /// The colors to paint with, for the current light or dark palette.
    fn theme(&self) -> HatchTheme;

    /// The line-pattern library, used to draw each line family's dashes.
    fn line_patterns(&self) -> &[LinePattern];

    /// The unit the host stores pattern coordinates in. A `.pat` file with no
    /// declared unit is read in this unit.
    fn pattern_unit(&self) -> PatternUnit;

    /// The description written into a `.pat` or DWG export, identifying the
    /// app that made it.
    fn pat_description(&self) -> &str;

    /// Supplies clipboard geometry in tile millimeters, with Y up and
    /// (0, 0) at the placement anchor. The editor asks when it receives an
    /// image or non-SVG text paste event. For native content with no text or
    /// image, such as AutoCAD objects, the host handles Ctrl+V and calls
    /// [`super::paste_into_tile`] with the shapes.
    fn clipboard_shapes(&mut self) -> Option<Vec<crate::model::editor::TileElement>> {
        None
    }

    /// Whether the Line tool may move a free start point so that a line ending
    /// on an object snap runs at an angle the tile can repeat. Only applies
    /// with Polar on and Ortho off. The default keeps the start where it was
    /// clicked, so the line stays red when its angle cannot repeat.
    fn free_line_start_moves(&self) -> bool {
        false
    }

    /// Whether the editor offers Hatch Angles in place of the Polar toggle: a
    /// choice between angles matched while drawing and lines adjusted after
    /// drawing, with a note beside each line that moved. The default is no.
    fn hatch_angles(&self) -> bool {
        false
    }

    /// Whether editor and list messages show in the window's footer instead of
    /// over the drawing and under the settings at the left. The default is no,
    /// so nothing changes for a host that does not ask.
    fn footer_messages(&self) -> bool {
        false
    }

    /// Whether the editor gives its preview, drawing, and large-view panes a
    /// one-point rounded border, with the color behind the pane showing in the
    /// corners. The default is no, so a host keeps the pens as they are today.
    fn pane_borders(&self) -> bool {
        false
    }

    /// Whether the editor window uses even 14-point margins at its edges,
    /// with a 62-point footer in place of 56. The default is no, so the window
    /// keeps its usual margins for a host that does not ask.
    fn even_margins(&self) -> bool {
        false
    }

    /// The AutoCAD-style cursor look for the editor's drawing area, or `None`
    /// to keep the built-in cursor shapes and icons. The default is `None`, so
    /// nothing changes for a host that does not ask.
    fn cursor_look(&self) -> Option<CursorLook> {
        None
    }

    /// Outline and fill colors for the selection rectangle: `[window, crossing]`.
    /// A window is left to right, a crossing right to left. The default uses the
    /// published theme's blue and green at about 25 percent fill strength.
    fn selection_box_colors(&self, ui: &Ui) -> [(Color32, Color32); 2] {
        let colors = spatial_ui_kit::interface_tokens::theme_colors(ui)
            .unwrap_or(spatial_ui_kit::interface_tokens::InterfaceColors::DARK);
        let fill =
            |color: Color32| Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 64);
        [
            (colors.pill_active, fill(colors.pill_active)),
            (colors.highlight, fill(colors.highlight)),
        ]
    }

    /// Draws the grid snap, object snap, and ortho toggles, for an editor whose
    /// fourth one is the Hatch Angles choice. Same rules as
    /// [`Self::drawing_assist_caps`]. The default draws plain labels.
    fn snap_caps(&self, ui: &mut Ui, states: [bool; 3]) -> [bool; 3] {
        plain_caps(ui, states, SNAP_CAPS)
    }

    /// Paints the monochrome glyph for `key` into `rect` in `color`. Returns
    /// `false` when there is no art for `key`, and the caller falls back to
    /// its own letter glyph. The default draws the shared kit icon for `key`
    /// from `spatial_ui_kit::tool_icons`, so a host gets the standard art
    /// unless it overrides this method with its own.
    fn glyph(
        &self,
        painter: &Painter,
        _ctx: &Context,
        rect: Rect,
        key: &str,
        color: Color32,
    ) -> bool {
        spatial_ui_kit::tool_icons::draw(painter, rect, key, color)
    }

    /// Draws the four drawing-assist toggles and returns which were clicked.
    /// `states` holds the current on/off state in the order grid snap,
    /// object snap, ortho, polar; the returned array uses the same order.
    /// `polar_tip` is the hover text for the polar toggle, which varies by
    /// tool. The default draws plain selectable labels.
    fn drawing_assist_caps(&self, ui: &mut Ui, states: [bool; 4], polar_tip: &str) -> [bool; 4] {
        let [grid, object, ortho] = SNAP_CAPS;
        plain_caps(ui, states, [grid, object, ortho, ("POLAR", polar_tip)])
    }

    /// The segments that draw one tile element, in tile millimetres. The
    /// default is the model's own segmentation; a host overrides it only to
    /// add per-app line-type detail.
    fn stroke_segments(
        &self,
        tile: &PatternTile,
        index: usize,
        tolerance: f64,
    ) -> Vec<(Coordinate, Coordinate)> {
        tile.stroke_segments(index, tolerance)
    }

    /// Paints a list thumbnail for `entry` into `rect`. Returns `true` when it
    /// painted, and `false` to let the list draw its own plain preview. The
    /// default paints nothing.
    fn paint_thumbnail(
        &self,
        _painter: &Painter,
        _rect: Rect,
        _entry: &FillPatternDefData,
    ) -> bool {
        false
    }

    /// Why `name` cannot be deleted right now, or `None` when it can. A host
    /// returns a message for a pattern that some fill still uses.
    fn delete_blocker(&self, _name: &str) -> Option<String> {
        None
    }

    /// The question the Delete box asks before it removes pattern `name`. The
    /// default is the kit's own wording; a host overrides it to name its own
    /// document or undo.
    fn delete_question(&self, name: &str) -> String {
        format!("Delete '{name}' from this drawing's hatch patterns? Undo brings it back.")
    }

    /// A plain line shown under the import clash question ("Replace it, keep
    /// both, or skip") when pattern `name` clashes with one already present.
    /// The default shows no line.
    fn replace_note(&self, _name: &str) -> Option<String> {
        None
    }

    /// Comment lines to write after pattern `name`'s hatch lines in a `.pat`
    /// export. `tile` is the drawn tile and `chord_tolerance_mm` is the
    /// tolerance the export compiles it with. Returned text is written after
    /// the hatch lines, ending with a newline in the file's line endings.
    /// `None`, the default, writes the file byte for byte as before.
    fn pat_comments(&self, _tile: &PatternTile, _chord_tolerance_mm: f64) -> Option<String> {
        None
    }

    /// Receives the `;%` comment lines an imported `.pat` file gives pattern
    /// `name`, in file order and unchanged, when the kit parses the file for
    /// import. Called once for each pattern that has comments. The default
    /// does nothing; the kit does not interpret the comments.
    fn pat_comments_read(&self, _name: &str, _comments: &[String]) {}

    /// Whether the host can write a DWG for a pattern. The editor offers
    /// Export to DWG only when this is `true`.
    fn can_export_dwg(&self) -> bool {
        false
    }

    /// Whether the host can read pattern definitions from a DWG file. The
    /// import dialog offers DWG files only when this is `true`.
    fn can_import_dwg(&self) -> bool {
        false
    }

    /// Ask the host to read pattern definitions from `path`, a DWG file the
    /// caller picked in its own file dialog. The host parses the file; the
    /// kit never sees DWG bytes. The DWG definitions come back in
    /// millimetres -- the kit holds patterns in millimetres, and the host's
    /// reader does the unit conversion once.
    ///
    /// Definitions an app cannot use (solid fills, gradients, hatches with no
    /// line families) do not come back as patterns; they are counted in
    /// [`DwgImportOutcome::skipped`] so the clash prompt can admit them, the
    /// same way the `.pat` path reports unreadable lines. The default host
    /// cannot import DWG patterns and returns an error meant for the user.
    fn import_dwg(&self, _path: &std::path::Path) -> Result<DwgImportOutcome, String> {
        Err("This build cannot import patterns from a DWG file.".to_string())
    }

    /// Whether the host can read an SVG pattern -- only SDB's own export
    /// dialect is meant: an arbitrary SVG has no repeat tile and is refused
    /// by the host's reader, not half-read. The "Import from…" picker offers
    /// SVG either way; `true` means the host reads it as a whole pattern.
    fn can_import_svg(&self) -> bool {
        false
    }

    /// Like [`HatchHost::import_dwg`], for an SDB-exported SVG pattern file.
    /// The host parses the file; the kit never reads it. See
    /// [`DwgImportOutcome`]; its `skipped` says how many of the export's own
    /// losses were notes the reader had to attach (for example dash styles
    /// that lost their text marks), or zero when there was nothing to say.
    fn import_svg(&self, _path: &std::path::Path) -> Result<DwgImportOutcome, String> {
        Err("This build cannot import patterns from an SVG file.".to_string())
    }

    /// Called once per frame by the list, after it has decided which pattern
    /// names it shows. A host that caches per-name work (such as thumbnail
    /// previews) drops the entries whose names are not in `live_names`, so the
    /// cache follows the library. The default keeps nothing, so a host with no
    /// cache has nothing to do.
    fn end_frame(&self, _live_names: &[&str]) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Coordinate;
    use crate::model::editor::TileElement;
    use crate::model::fill::FillPatternDef;

    #[test]
    fn from_visuals_dark_and_light_differ() {
        let dark = HatchTheme::from_visuals(&egui::Visuals::dark());
        let light = HatchTheme::from_visuals(&egui::Visuals::light());
        assert_ne!(dark, light);
    }

    /// A host that supplies only the four required methods, so every default
    /// is the one under test.
    struct TestHost {
        theme: HatchTheme,
    }

    impl HatchHost for TestHost {
        fn theme(&self) -> HatchTheme {
            self.theme
        }
        fn line_patterns(&self) -> &[LinePattern] {
            &[]
        }
        fn pattern_unit(&self) -> PatternUnit {
            PatternUnit::Millimeters
        }
        fn pat_description(&self) -> &str {
            "test host"
        }
    }

    fn host() -> TestHost {
        TestHost {
            theme: HatchTheme {
                surface: Color32::BLACK,
                border: Color32::GRAY,
                border_width: 1.0,
                label_foreground: Color32::WHITE,
                label_background: Color32::BLACK,
                tool_accent: Color32::RED,
            },
        }
    }

    fn entry() -> FillPatternDefData {
        FillPatternDefData {
            name: "Test".into(),
            def: FillPatternDef { lines: Vec::new() },
            source_tile: None,
            solid: false,
            meta: Default::default(),
        }
    }

    /// Counts the shapes a glyph call paints on a fresh layer, so a test can
    /// tell a drawn icon from a `false` that paints nothing.
    fn glyph_shape_count(key: &str) -> (bool, usize) {
        let host = host();
        let ctx = Context::default();
        let layer = egui::LayerId::new(egui::Order::Foreground, egui::Id::unique(key));
        let painter = Painter::new(ctx.clone(), layer, Rect::EVERYTHING);
        let rect = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(24.0, 24.0));
        let drawn = host.glyph(&painter, &ctx, rect, key, Color32::WHITE);
        let count = ctx.graphics(|g| g.get(layer).map_or(0, |list| list.all_entries().count()));
        (drawn, count)
    }

    #[test]
    fn default_glyph_draws_kit_icons() {
        for key in ["line", "trim"]
            .into_iter()
            .chain(ARC_MODE_ITEMS.iter().map(|item| item.0))
        {
            let (drawn, count) = glyph_shape_count(key);
            assert!(drawn, "default glyph returned false for {key}");
            assert!(count > 0, "default glyph painted nothing for {key}");
        }
        let (drawn, count) = glyph_shape_count("no.such.key");
        assert!(!drawn, "unknown key should return false");
        assert_eq!(count, 0, "unknown key should paint nothing");
    }

    #[test]
    fn default_delete_question_is_todays_sentence() {
        assert_eq!(
            host().delete_question("Brick"),
            "Delete 'Brick' from this drawing's hatch patterns? Undo brings it back."
        );
    }

    #[test]
    fn default_host_methods() {
        let mut host = host();
        assert_eq!(host.clipboard_shapes(), None);
        let mut tile = PatternTile::new_square(10.0);
        tile.try_add(TileElement::Line {
            p0: Coordinate::new(0.0, 0.0),
            p1: Coordinate::new(10.0, 0.0),
        })
        .unwrap();

        // The default segmentation is the tile's own, and a line segments to
        // something non-empty, so this is not a vacuous comparison.
        let segments = host.stroke_segments(&tile, 0, 0.01);
        assert_eq!(segments, tile.stroke_segments(0, 0.01));
        assert!(!segments.is_empty());

        let ctx = Context::default();
        let painter = Painter::new(ctx.clone(), egui::LayerId::background(), Rect::EVERYTHING);
        assert!(!host.glyph(
            &painter,
            &ctx,
            Rect::EVERYTHING,
            "no.such.key",
            Color32::WHITE
        ));
        assert!(!host.paint_thumbnail(&painter, Rect::EVERYTHING, &entry()));
        assert_eq!(host.delete_blocker("Test"), None);
        assert_eq!(host.replace_note("Test"), None);
        assert_eq!(host.pat_comments(&tile, 0.05), None);
        host.pat_comments_read("Test", &[]);
        assert!(!host.pane_borders());
        assert!(!host.even_margins());
        assert_eq!(host.cursor_look(), None);
        assert!(!host.can_export_dwg());
        assert!(!host.footer_messages());
        assert!(!host.can_import_dwg());
        let error = host
            .import_dwg(std::path::Path::new("sample.dwg"))
            .unwrap_err();
        assert!(error.contains("cannot import"), "{error}");
        assert!(!host.can_import_svg());
        let error = host
            .import_svg(std::path::Path::new("sample.svg"))
            .unwrap_err();
        assert!(error.contains("cannot import"), "{error}");

        // The default assist toggles draw inside a real frame. No pointer input
        // is fed, so no toggle reports a click.
        let mut clicked = [true; 4];
        ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                clicked = host.drawing_assist_caps(ui, [false; 4], "Polar tip");
            });
        })
        .drop_without_applying_deltas();
        assert_eq!(clicked, [false; 4]);
    }

    #[test]
    fn arc_mode_items_has_one_row_per_entry_mode() {
        assert_eq!(ARC_MODE_ITEMS.len(), 5);
    }

    #[test]
    fn theme_maps_to_the_mini_ribbon_fields() {
        let theme = host().theme();
        let ribbon = theme.mini_ribbon();
        assert_eq!(ribbon.surface, theme.surface);
        assert_eq!(ribbon.border, theme.border);
        assert_eq!(ribbon.border_width, theme.border_width);
        assert_eq!(ribbon.label_foreground, theme.label_foreground);
        assert_eq!(ribbon.label_background, theme.label_background);
        assert_eq!(ribbon.tool_accent, theme.tool_accent);
    }
}
