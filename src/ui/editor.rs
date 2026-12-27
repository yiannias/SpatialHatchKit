//! Pattern Editor's self-contained tile-editing view.

use crate::model::Coordinate;
use crate::model::PatternUnit;
use crate::model::catalog::PatternCatalog;
use crate::model::editor::trim_extend::{
    CHOOSE_CUTTING_EDGE, CHOOSE_CUTTING_EDGE_OR_BOUNDARY, CLOSED_CIRCLE_HAS_NO_ENDPOINT,
    EDGE_DOES_NOT_CUT, NO_EXTENSION_REACHES, POINT_CANNOT_BE_TRIMMED_OR_EXTENDED,
};
use crate::model::editor::{
    ImportNote, PatternTile, ResizeEdge, SolidDashReason, TileElement, TileUnitPreference,
    tile_from_fill_pattern_def_with_notes, validate_exportable,
};
use crate::model::line_pattern::LinePattern;
use crate::ui::drawing_patterns;
use crate::ui::{
    ARC_MODE_ITEMS, CursorLook, HatchEditorRequest, HatchEvent, HatchHost, SelectionStyle,
};
use spatial_ui_kit::dropdown::{Dropdown, DropdownOption};
use spatial_ui_kit::mini_ribbon::{
    MiniFlyoutItem, MiniRibbonGroup, MiniRibbonItem, MiniRibbonStyle,
};
use spatial_ui_kit::undo_history::{OpenEdit, UndoHistory};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

mod clipboard;
mod hatch_angles;
mod paste;
mod svg_import;
use clipboard::HostAccess;
pub use hatch_angles::{HatchAngles, hatch_angles_mode, set_hatch_angles_mode};
pub use paste::paste_into_tile;
pub(super) use svg_import::LABEL as IMPORT_SVG_LABEL;
pub(super) use svg_import::SVG_DRAWING_FILTER;

const BOUNDARY_DOT_DELAY: Duration = Duration::from_millis(350);
const SESSION_ID: &str = "hatch_kit_pattern_editor_session";
const PAT_EXPORT_RESULT_KEY: &str = "hatch_kit_pattern_editor_pat_export_result";
static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);

// Visual tokens from Chris's 2026-10-12 sketch (Lunacy, "Hatch Pattern
// Editor"): rounded panes (radius 12, a 3C3C3D outline -- egui dark's own
// noninteractive stroke, so the outline color comes from the visuals), a
// dashed teal line marking the repeating tile, red dots where geometry
// crosses the tile edge.
/// Corner radius of the editor's framed panes.
pub(super) const PANE_RADIUS: u8 = 12;
/// The preview column inside the side: the tiled preview and its settings.
/// The rest is the tile canvas (the mock's 230 at 1100 wide).
const PREVIEW_COLUMN_WIDTH: f32 = 230.0;
/// The least room the tile canvas keeps when the window is narrow.
const MIN_CANVAS_WIDTH: f32 = 220.0;
/// Gap between the editor pane's top edge and the floating mini-ribbon row.
const RIBBON_INSET: f32 = 8.0;
/// The repeating tile's boundary. A fixed hue rather than a theme color: it
/// marks a state of the drawing (where the repeat is), not chrome.
const TILE_BOUNDARY_COLOR: egui::Color32 = egui::Color32::from_rgb(0x23, 0x6E, 0x82);
/// Larger dashes for the editable tile's own border.
const TILE_BORDER_DASH: (f32, f32) = (12.0, 7.0);
/// Boundary Hints: where geometry crosses the tile edge (and so must
/// continue on the opposite edge for a seamless repeat).
const BOUNDARY_DOT_COLOR: egui::Color32 = egui::Color32::from_rgb(0xFF, 0x1E, 0xB6);
const BOUNDARY_DOT_RADIUS: f32 = 3.0;

/// Stroke width of the tile's geometry on the editor canvas.
const LINE_WIDTH: f32 = 1.5;
/// Footer pills: the primary action in the sketch's blue, the others grey.
pub(crate) const APPLY_FILL: egui::Color32 = egui::Color32::from_rgb(0x55, 0x7E, 0xAF);
pub(crate) const SECONDARY_FILL: egui::Color32 = egui::Color32::from_rgb(0x82, 0x82, 0x82);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// The drawing tool armed on the tile canvas; one is active at a time.
pub enum PatternEditorTool {
    Select,
    Line,
    Arc,
    Circle,
    Spline,
    Sketch,
    /// A fixed-size stipple dot, placed with one click.
    Point,
    Move,
    Copy,
    Rotate,
    Mirror,
    Trim,
    Extend,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PointerGesture {
    None,
    Resize(ResizeEdge),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TypedEntryKind {
    Distance,
    Angle,
}

const INVALID_TYPED_LENGTH_HINT: &str = "That is not a number";

/// The live preview of Move, Copy, Rotate or Mirror at the mouse.
#[derive(Debug)]
struct ModifyPreview {
    pieces: Vec<TileElement>,
    guide: Option<[Coordinate; 2]>,
    fade_originals: bool,
}

/// Which shapes the host's cursor look draws in the current tool state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CursorLookMode {
    /// Crosshair lines with a box at the middle, the lines stopping at it.
    CrosshairWithBox,
    /// Crosshair lines that meet.
    Crosshair,
    /// The pick box alone.
    PickBox,
}

/// The drawing assists the editor canvas offers, the same four the main
/// drawing has. They start as whatever was on in the last active drawing space
/// (`set_drawing_assists`), since that is what the user was comfortable with.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrawingAssists {
    /// Snap new points to the tile grid.
    pub grid_snap: bool,
    /// Constrain new lines to horizontal and vertical.
    pub ortho: bool,
    /// Snap a new line to the angles the tile can repeat across (the editor's
    /// original always-on rule; the main drawing calls this Polar).
    pub angle_snap: bool,
    /// Snap to existing tile geometry while drawing.
    pub object_snap: bool,
    /// The main drawing's Arc sequence, so the Arc tool opens the same way.
    pub arc_entry_mode: u8,
    /// Half-width, degrees, of the free cone around each snap angle (the main
    /// drawing's Polar Cone setting).
    pub angle_cone_deg: f64,
    /// Object snap's reach in screen pixels (the main drawing's Object-Snap
    /// Radius setting).
    pub snap_reach_px: f64,
}

impl Default for DrawingAssists {
    fn default() -> Self {
        Self {
            grid_snap: false,
            ortho: false,
            angle_snap: true,
            object_snap: true,
            arc_entry_mode: 2,
            angle_cone_deg: 4.0,
            snap_reach_px: 12.0,
        }
    }
}

/// Which handle of a selected element a grip is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GripKind {
    Start,
    End,
    /// The middle: moves a line or sketch whole, bends an arc, resizes a
    /// circle.
    Mid,
    /// One of a spline's four control points.
    Control(usize),
    /// A dot's only handle.
    Only,
}

/// A grip being dragged: the element as it was, and where the drag began and
/// is now. Nothing changes in the tile until the drag ends.
/// The line type called `name` in `lines`, matched without regard to case.
fn find_line<'a>(lines: &'a [LinePattern], name: &str) -> Option<&'a LinePattern> {
    lines.iter().find(|p| p.name.eq_ignore_ascii_case(name))
}

#[derive(Clone, Debug)]
struct GripDrag {
    index: usize,
    kind: GripKind,
    original: TileElement,
    from: Coordinate,
    to: Coordinate,
}

/// A selection rectangle being placed, either click-click or press-drag.
#[derive(Clone, Debug)]
struct SelectionBox {
    start: Coordinate,
    end: Coordinate,
    dragging: bool,
}

/// Pixels either side of a grip's centre that still hit it.
const GRIP_REACH_PX: f32 = 8.0;

/// The handles a selected element shows, with where each sits.
fn element_grips(element: &TileElement) -> Vec<(GripKind, Coordinate)> {
    let mid = |a: Coordinate, b: Coordinate| {
        Coordinate::new((a.x() + b.x()) / 2.0, (a.y() + b.y()) / 2.0)
    };
    match element {
        TileElement::Line { p0, p1 } => vec![
            (GripKind::Start, *p0),
            (GripKind::End, *p1),
            (GripKind::Mid, mid(*p0, *p1)),
        ],
        TileElement::Arc {
            center,
            radius,
            start_angle,
            end_angle,
        } => {
            let at = |a: f64| {
                Coordinate::new(center.x() + radius * a.cos(), center.y() + radius * a.sin())
            };
            if end_angle - start_angle >= std::f64::consts::TAU - 1e-9 {
                // A whole circle: one handle, to change its radius.
                vec![(GripKind::Mid, at(*start_angle))]
            } else {
                vec![
                    (GripKind::Start, at(*start_angle)),
                    (GripKind::End, at(*end_angle)),
                    (GripKind::Mid, at((start_angle + end_angle) / 2.0)),
                ]
            }
        }
        TileElement::Spline { control } => control
            .iter()
            .enumerate()
            .map(|(i, p)| (GripKind::Control(i), *p))
            .collect(),
        TileElement::Sketch { points } => match (points.first(), points.last()) {
            (Some(first), Some(last)) if points.len() >= 2 => vec![
                (GripKind::Start, *first),
                (GripKind::End, *last),
                (GripKind::Mid, points[points.len() / 2]),
            ],
            _ => Vec::new(),
        },
        TileElement::Point { at } => vec![(GripKind::Only, *at)],
    }
}

/// The move a middle grip gives a line. A line that runs from the left edge to
/// the right edge slides up and down only, so its sideways part is dropped. A
/// line from the bottom edge to the top edge slides sideways only. A line from
/// corner to opposite corner keeps the whole move.
fn line_mid_grip_move(
    p0: Coordinate,
    p1: Coordinate,
    tile_width: f64,
    tile_height: f64,
    dx: f64,
    dy: f64,
) -> (f64, f64) {
    let eps = crate::model::editor::BOUNDARY_EPSILON_MM;
    let at = |v: f64, edge: f64| (v - edge).abs() <= eps;
    let spans_x =
        (at(p0.x(), 0.0) && at(p1.x(), tile_width)) || (at(p0.x(), tile_width) && at(p1.x(), 0.0));
    let spans_y = (at(p0.y(), 0.0) && at(p1.y(), tile_height))
        || (at(p0.y(), tile_height) && at(p1.y(), 0.0));
    match (spans_x, spans_y) {
        (true, false) => (0.0, dy),
        (false, true) => (dx, 0.0),
        _ => (dx, dy),
    }
}

/// `element` with grip `kind` dragged from `from` to `to`, or `None` when the
/// move does not make a valid element. `tile_width` and `tile_height` set the
/// tile edges that a line's middle grip keeps its ends on.
fn apply_grip(
    element: &TileElement,
    kind: GripKind,
    from: Coordinate,
    to: Coordinate,
    tile_width: f64,
    tile_height: f64,
) -> Option<TileElement> {
    let (dx, dy) = (to.x() - from.x(), to.y() - from.y());
    let shift = |p: Coordinate| Coordinate::new(p.x() + dx, p.y() + dy);
    Some(match (element, kind) {
        (TileElement::Line { p1, .. }, GripKind::Start) => TileElement::Line { p0: to, p1: *p1 },
        (TileElement::Line { p0, .. }, GripKind::End) => TileElement::Line { p0: *p0, p1: to },
        (TileElement::Line { p0, p1 }, GripKind::Mid) => {
            let (mdx, mdy) = line_mid_grip_move(*p0, *p1, tile_width, tile_height, dx, dy);
            let shift_line = |p: Coordinate| Coordinate::new(p.x() + mdx, p.y() + mdy);
            TileElement::Line {
                p0: shift_line(*p0),
                p1: shift_line(*p1),
            }
        }
        (
            TileElement::Arc {
                center,
                radius,
                start_angle,
                end_angle,
            },
            kind,
        ) => {
            let angle = |q: Coordinate| (q.y() - center.y()).atan2(q.x() - center.x());
            let at = |a: f64| {
                Coordinate::new(center.x() + radius * a.cos(), center.y() + radius * a.sin())
            };
            let whole = end_angle - start_angle >= std::f64::consts::TAU - 1e-9;
            let ccw = |from: f64, to: f64| {
                let mut to = to;
                while to < from {
                    to += std::f64::consts::TAU;
                }
                to
            };
            match kind {
                GripKind::Mid if whole => {
                    let r = (to.x() - center.x()).hypot(to.y() - center.y());
                    if r <= 1e-9 {
                        return None;
                    }
                    TileElement::Arc {
                        center: *center,
                        radius: r,
                        start_angle: *start_angle,
                        end_angle: *end_angle,
                    }
                }
                GripKind::Start => {
                    let a = angle(to);
                    TileElement::Arc {
                        center: *center,
                        radius: *radius,
                        start_angle: a,
                        end_angle: ccw(a, *end_angle),
                    }
                }
                GripKind::End => TileElement::Arc {
                    center: *center,
                    radius: *radius,
                    start_angle: *start_angle,
                    end_angle: ccw(*start_angle, angle(to)),
                },
                GripKind::Mid => {
                    // Bend: the arc through its two ends and the dragged point.
                    let (c, r, a0, a1) = arc_from_clicks(
                        ArcMode::ThreePoint,
                        [at(*start_angle), to, at(*end_angle)],
                    )?;
                    TileElement::Arc {
                        center: c,
                        radius: r,
                        start_angle: a0,
                        end_angle: a1,
                    }
                }
                _ => return None,
            }
        }
        (TileElement::Spline { control }, GripKind::Control(i)) if i < 4 => {
            let mut control = *control;
            control[i] = to;
            TileElement::Spline { control }
        }
        (TileElement::Sketch { points }, GripKind::Start) => {
            let mut points = points.clone();
            *points.first_mut()? = to;
            TileElement::Sketch { points }
        }
        (TileElement::Sketch { points }, GripKind::End) => {
            let mut points = points.clone();
            *points.last_mut()? = to;
            TileElement::Sketch { points }
        }
        (TileElement::Sketch { points }, GripKind::Mid) => TileElement::Sketch {
            points: points.iter().copied().map(shift).collect(),
        },
        (TileElement::Point { .. }, GripKind::Only) => TileElement::Point { at: to },
        _ => return None,
    })
}

/// What a mini-ribbon button (or a row of its flyout) asks the editor to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RibbonAction {
    Tool(PatternEditorTool),
    Arc(ArcMode),
}

/// How the Arc tool takes its three clicks. The main drawing's Arc menu has
/// five sequences; these three need only clicks (the other two want a typed
/// angle or radius).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArcMode {
    ThreePoint,
    StartCenterEnd,
    CenterStartEnd,
}

impl ArcMode {
    const ALL: [ArcMode; 3] = [
        ArcMode::ThreePoint,
        ArcMode::StartCenterEnd,
        ArcMode::CenterStartEnd,
    ];

    /// From the main drawing's Arc setting (0 = 3-Point, 1 = Start-Center-End,
    /// 2 = Center-Start-End; the typed-entry modes fall back to 3-Point).
    pub fn from_main_setting(value: u8) -> Self {
        match value {
            1 => ArcMode::StartCenterEnd,
            2 => ArcMode::CenterStartEnd,
            _ => ArcMode::ThreePoint,
        }
    }

    fn prompts(self) -> &'static str {
        match self {
            ArcMode::ThreePoint => "Arc: choose start, a point on the arc, then end.",
            ArcMode::StartCenterEnd => "Arc: choose start, center, then end.",
            ArcMode::CenterStartEnd => "Arc: choose center, start, then end.",
        }
    }
}

/// Resolves three arc clicks into `(center, radius, start_angle, end_angle)`
/// with the arc running counter-clockwise from start to end, which is how the
/// tile stores it. `None` when the clicks do not make an arc.
fn arc_from_clicks(mode: ArcMode, p: [Coordinate; 3]) -> Option<(Coordinate, f64, f64, f64)> {
    let tau = std::f64::consts::TAU;
    let angle = |c: Coordinate, q: Coordinate| (q.y() - c.y()).atan2(q.x() - c.x());
    let (center, start, end, ccw) = match mode {
        ArcMode::CenterStartEnd => (p[0], p[1], p[2], true),
        ArcMode::StartCenterEnd => (p[1], p[0], p[2], true),
        ArcMode::ThreePoint => {
            let [a, b, c] = p;
            let d =
                2.0 * (a.x() * (b.y() - c.y()) + b.x() * (c.y() - a.y()) + c.x() * (a.y() - b.y()));
            if d.abs() < 1e-12 {
                return None;
            }
            let (aa, bb, cc) = (
                a.x() * a.x() + a.y() * a.y(),
                b.x() * b.x() + b.y() * b.y(),
                c.x() * c.x() + c.y() * c.y(),
            );
            let center = Coordinate::new(
                (aa * (b.y() - c.y()) + bb * (c.y() - a.y()) + cc * (a.y() - b.y())) / d,
                (aa * (c.x() - b.x()) + bb * (a.x() - c.x()) + cc * (b.x() - a.x())) / d,
            );
            let sweep_end = (angle(center, c) - angle(center, a)).rem_euclid(tau);
            let sweep_through = (angle(center, b) - angle(center, a)).rem_euclid(tau);
            (center, a, c, sweep_through <= sweep_end)
        }
    };
    let radius = (start.x() - center.x()).hypot(start.y() - center.y());
    if radius <= 1e-9 {
        return None;
    }
    // A clockwise arc is the same arc stored counter-clockwise from its end.
    let (from, to) = if ccw { (start, end) } else { (end, start) };
    let start_angle = angle(center, from);
    let mut end_angle = angle(center, to);
    while end_angle < start_angle {
        end_angle += tau;
    }
    ((end_angle - start_angle).abs() > 1e-9).then_some((center, radius, start_angle, end_angle))
}

/// Seeds the editor's assists from the main drawing's. The app calls this every
/// frame; the editor reads it once, when it opens.
pub fn set_drawing_assists(ctx: &egui::Context, assists: DrawingAssists) {
    ctx.data_mut(|data| {
        data.insert_temp(egui::Id::unique("pattern_editor_drawing_assists"), assists)
    });
}

fn seeded_drawing_assists(ctx: &egui::Context) -> DrawingAssists {
    ctx.data(|data| data.get_temp(egui::Id::unique("pattern_editor_drawing_assists")))
        .unwrap_or_default()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PatternExport {
    Pat = 1,
    Svg = 2,
    Dwg = 3,
}

impl PatternExport {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Pat => ".pat  AutoCAD hatch pattern",
            Self::Svg => "SVG  scalable vector drawing",
            Self::Dwg => "DWG  AutoCAD drawing",
        }
    }
}

/// Ephemeral editor state. The committed tile stays separate from a live
/// resize so the repeated preview can remain frozen until the drag ends.
#[derive(Clone, Debug)]
pub struct PatternEditorState {
    session_id: u64,
    saved: Option<(String, PatternTile, f64)>,
    /// The name, tile and chord tolerance sent with the Apply in flight, so
    /// going back to the last saved version while it waits still counts as
    /// unsaved.
    submitted: Option<(String, PatternTile, f64)>,
    document_name: Option<String>,
    // The host may still send the old source name for a frame after a rename.
    renamed_source: Option<RenamedSource>,
    selected: Vec<usize>,
    /// The element newly drawn and highlighted by `add_one`, while that
    /// highlight has not been replaced by the person's own selection.
    selection_highlight: Option<usize>,
    /// Whether a modify tool is still collecting objects before its points.
    modify_selecting: bool,
    /// Whether Trim or Extend is still asking for its cutting or boundary edges.
    trim_selecting_edges: bool,
    /// Whether Trim or Extend took every object as an edge with the select all key.
    trim_all_edges: bool,
    /// The last real tool armed, so Enter, Space or right click can repeat it.
    last_tool: Option<PatternEditorTool>,
    /// Drawing assists (grid, ortho, snapping) for the tile canvas.
    pub assists: DrawingAssists,
    grip_drag: Option<GripDrag>,
    /// The selection rectangle being placed in Select, modify selection, or
    /// Trim/Extend target mode.
    selection_box: Option<SelectionBox>,
    /// Arc entry mode the Arc tool opens with.
    pub arc_mode: ArcMode,
    /// Millimetres per screen pixel on the editor canvas, kept current by
    /// `tile_canvas` so snap reach is a fixed number of pixels, not of mm.
    mm_per_px: f64,
    creation_style: LinePattern,
    /// Pattern name, as shown to the user and written on save.
    pub name: String,
    /// The tile being edited: the working copy, not yet applied.
    pub tile: PatternTile,
    /// The armed drawing tool.
    pub tool: PatternEditorTool,
    /// Whether the tile's boundary hint lines are drawn.
    pub boundary_hints: bool,
    /// Zoom factor of the tile canvas.
    pub tile_zoom: f32,
    /// Pan offset of the tile canvas, in screen points.
    pub tile_pan: egui::Vec2,
    /// Zoom factor of the repeated-pattern preview.
    pub preview_zoom: f32,
    /// Pan offset of the repeated-pattern preview, in screen points.
    pub preview_pan: egui::Vec2,
    /// Chord tolerance, in mm, used when arcs are converted to line segments.
    pub chord_tolerance_mm: f64,
    pending_pat_export: bool,
    suppress_lossy_export_warning: bool,
    export_in_progress: bool,
    /// Which format the running or last export wrote ("PAT" or "SVG"), for
    /// the status line.
    export_kind: &'static str,
    export_message: Option<Result<String, String>>,
    /// Events the editor raised during this frame, handed to the app when the
    /// frame's render returns.
    pending_events: Vec<HatchEvent>,
    /// An Apply was sent and the app has not answered yet. The pattern list's
    /// unapplied-changes prompt waits on this before it switches patterns.
    apply_in_flight: bool,
    /// OK was pressed: close the editor as soon as the Apply it started is
    /// answered successfully. An Apply that fails leaves the editor open.
    close_after_apply: bool,
    pending_points: Vec<Coordinate>,
    paste: Option<paste::PastePlacement>,
    /// Whether the pending line's start was placed free: no assist moved it
    /// and it does not lie on a tile edge. Only a free start may move.
    pending_start_free: bool,
    /// Whether the running Copy command has already placed a copy from its
    /// base point, so Undo takes that copy back instead of only the base.
    copy_has_placed: bool,
    /// Numeric distance, radius, or angle being entered at a point prompt.
    typed_value: String,
    /// Last visible base-to-cursor length, retained for a typed Rotate guide
    /// when the pointer leaves the canvas.
    last_rotation_guide_length: f64,
    /// The host allows a free Line start to move. Set from the host each frame
    /// in `show`.
    free_line_start_moves: bool,
    /// Hatch Angles, when the host has it on. Read each frame in `show`.
    hatch_angles: Option<HatchAngles>,
    /// What the last adjustment did, or proposes, shown beside its line.
    angle_note: Option<hatch_angles::AngleNote>,
    /// Lines that the last adjustment found no way to turn.
    held_lines: Vec<usize>,
    /// The tile the status line last worked out a turn for, and that turn.
    red_line_turn: Option<(PatternTile, Option<(f64, f64)>)>,
    /// Whether the reason for a turn is shown, here and beside the next line.
    why_open: bool,
    /// Whether the Hatch Angles explanation box is open.
    hatch_help_open: bool,
    /// What the preview draws with Hatch Angles on, kept until the tile changes.
    true_repeat: Option<hatch_angles::TrueRepeat>,
    gesture: PointerGesture,
    resize_origin: Option<PatternTile>,
    preview_snapshot: Option<PatternTile>,
    continuation_ready_at: Vec<Option<Instant>>,
    pending_crossing_since: Option<Instant>,
    resize_invalid_lines: Vec<usize>,
    hover_point: Option<Coordinate>,
    /// Pick reach in tile millimetres from the host's cursor look, or `None`
    /// for the three percent default.
    cursor_pick_reach_mm: Option<f64>,
    /// The floating mini-ribbon's covered area from the last frame, so the
    /// custom cursor stays a normal arrow over it.
    ribbon_rect: Option<egui::Rect>,
    error: Option<String>,
    /// An informational note about something that succeeded but did not do
    /// everything -- currently: the copy was saved but its layer could not be
    /// retargeted, because that style is no longer being edited.
    ///
    /// Kept apart from `error` because the Apply *did* succeed. Reporting a
    /// success as a failure would send the user hunting for a problem that is
    /// not there, and would hide the advice they actually need.
    note: Option<String>,
    /// Why this session is not editing the named pattern in place; the editor
    /// shows it until the first successful Apply.
    copy_notice: Option<CopyNotice>,
    /// Whether the host asked for messages in the window's footer.
    footer_messages: bool,
    /// Recency of the footer's message sources, kept between frames.
    footer: FooterState,
    /// Points at the top of the tile canvas kept clear for the floating
    /// mini-ribbon: the tile is fitted below it so the ribbon never covers
    /// the tile, while the canvas (and its faint repeats) still runs
    /// underneath the ribbon to the pane's top edge, as in the sketch.
    tile_fit_top_inset: f32,
    /// Finished tile edits, for Undo and Redo. Each step holds the tile as it
    /// was before one user action.
    history: UndoHistory<PatternTile>,
    /// The tile as the history last saw it. A tile that differs from this is a
    /// change not yet closed as a step.
    history_base: PatternTile,
    #[cfg(test)]
    warning_refreshes: usize,
}

/// How an "Edit" request on a pattern without a drawn source was handled.
#[derive(Clone, Debug, PartialEq)]
enum CopyNotice {
    /// The line families were rebuilt as an editable tile. `notes` lists any
    /// dashed family drawn solid instead, which the user must be told about.
    Copied {
        original: String,
        notes: Vec<ImportNote>,
    },
    /// They could not be (see the reason); the editor starts blank instead.
    Blank { original: String, reason: String },
    /// A solid entry has no geometry at all -- there is nothing to draw and
    /// nothing to edit. Distinct from `Blank`, which means "we tried to rebuild
    /// a tile and failed"; here there was never a tile to rebuild.
    Solid { original: String },
}

/// Buttons and text for the copy notice, so the card and the footer share one
/// source.
const NEW_PATTERN_LABEL: &str = "New pattern";
const EDIT_A_COPY_LABEL: &str = "Edit a copy";
/// The lossy PAT export warning, shared by the left column and the footer.
const PENDING_PAT_TEXT: &str = "Saving as .pat turns true curves and custom line styles into plain straight hatch lines, and the tile's repeat may be slightly off.";
const PENDING_PAT_DONT_SHOW: &str = "Don't show this warning again";
const CONTINUE_LABEL: &str = "Continue";
const CANCEL_LABEL: &str = "Cancel";
const WHY_LABEL: &str = "Why?";
const DISMISS_LABEL: &str = "Dismiss";
/// Hints that ask for a selection first, shared by the messages and their
/// footer color rule.
const SELECT_GEOMETRY_BEFORE_MODIFYING: &str = "Select geometry before modifying it";
const SELECT_GEOMETRY_FIRST: &str = "Select geometry first";

/// Which buttons a copy notice offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CopyNoticeActions {
    None,
    NewPattern,
    NewOrCopy,
}

/// The wording and buttons of a copy notice, shared by its card and the
/// footer.
#[derive(Clone, Debug, PartialEq)]
struct CopyNoticeView {
    headline: Option<String>,
    text: String,
    actions: CopyNoticeActions,
}

impl CopyNoticeView {
    fn footer_text(&self) -> String {
        match &self.headline {
            Some(headline) => format!("{headline} {}", self.text),
            None => self.text.clone(),
        }
    }

    fn fingerprint(&self) -> String {
        format!("{:?}|{:?}|{}", self.actions, self.headline, self.text)
    }
}

/// One footer message source's current fingerprint and arrival number.
#[derive(Clone, Debug, Default)]
struct FooterSlot {
    fingerprint: Option<String>,
    seq: u64,
}

impl FooterSlot {
    fn touch(&mut self, fingerprint: Option<String>, next_seq: &mut u64) {
        match fingerprint {
            Some(fp) if self.fingerprint.as_deref() == Some(fp.as_str()) => {}
            Some(fp) => {
                *next_seq += 1;
                self.seq = *next_seq;
                self.fingerprint = Some(fp);
            }
            None => {
                self.fingerprint = None;
                self.seq = 0;
            }
        }
    }

    fn active(&self) -> Option<(&str, u64)> {
        self.fingerprint.as_deref().map(|fp| (fp, self.seq))
    }
}

/// The kinds of message the footer and the left column can show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FooterKind {
    Error,
    Note,
    Copy,
    List,
    RedLine,
    Untileable,
    AngleNote,
    Export,
    PendingPat,
}

/// Recency of each message source for the footer's one-at-a-time line.
#[derive(Clone, Debug, Default)]
struct FooterState {
    next_seq: u64,
    error: FooterSlot,
    note: FooterSlot,
    copy: FooterSlot,
    list: FooterSlot,
    red_line: FooterSlot,
    untileable: FooterSlot,
    angle: FooterSlot,
    export: FooterSlot,
    pending_pat: FooterSlot,
    dismissed_red: Option<String>,
    dismissed_untileable: Option<String>,
}

/// The export status line as data, shared by the left column and the footer.
#[derive(Clone, Debug, PartialEq)]
struct ExportView {
    text: String,
    is_error: bool,
}

/// A plain footer message ready to draw, with the kind and fingerprint its
/// Dismiss button acts on.
struct FooterLine {
    kind: FooterKind,
    fingerprint: String,
    text: String,
    ink: egui::Color32,
    dismiss: bool,
}

/// Plain-words sentence for the dashed families an import drew solid, or
/// `None` when every dash was kept. One sentence per reason, with counts.
fn solid_dash_text(notes: &[ImportNote]) -> Option<String> {
    let mut sentences = Vec::new();
    for reason in [SolidDashReason::TooFine, SolidDashReason::NotExact] {
        let count = notes
            .iter()
            .filter(|note| {
                matches!(
                    note,
                    ImportNote::DashesDrawnSolid { reason: r, .. } if *r == reason
                )
            })
            .count();
        if count == 0 {
            continue;
        }
        let (subject, noun) = if count == 1 {
            ("family was", "lines")
        } else {
            ("families were", "lines")
        };
        sentences.push(format!(
            "{count} dashed line {subject} imported as solid {noun} because {}.",
            reason.text()
        ));
    }
    (!sentences.is_empty()).then(|| sentences.join(" "))
}

impl Default for PatternEditorState {
    fn default() -> Self {
        Self::new_square("New Pattern", 100.0)
    }
}

impl PatternEditorState {
    /// A new session on a square tile of `size_mm` per side.
    pub fn new_square(name: impl Into<String>, size_mm: f64) -> Self {
        let tile = PatternTile::new_square(size_mm);
        Self {
            session_id: NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed),
            saved: None,
            submitted: None,
            document_name: None,
            renamed_source: None,
            selected: Vec::new(),
            selection_highlight: None,
            modify_selecting: false,
            trim_selecting_edges: false,
            trim_all_edges: false,
            last_tool: None,
            assists: DrawingAssists::default(),
            grip_drag: None,
            selection_box: None,
            arc_mode: ArcMode::CenterStartEnd,
            mm_per_px: size_mm / 680.0,
            creation_style: LinePattern::continuous(),
            name: name.into(),
            history: UndoHistory::default(),
            history_base: tile.clone(),
            tile,
            tool: PatternEditorTool::Select,
            boundary_hints: true,
            tile_zoom: 1.0,
            tile_pan: egui::Vec2::ZERO,
            preview_zoom: 1.0,
            preview_pan: egui::Vec2::ZERO,
            chord_tolerance_mm: crate::model::editor::DEFAULT_CHORD_TOLERANCE_MM,
            pending_pat_export: false,
            suppress_lossy_export_warning: false,
            export_in_progress: false,
            export_kind: "PAT",
            export_message: None,
            pending_events: Vec::new(),
            apply_in_flight: false,
            close_after_apply: false,
            pending_points: Vec::new(),
            paste: None,
            pending_start_free: false,
            copy_has_placed: false,
            typed_value: String::new(),
            last_rotation_guide_length: 0.0,
            free_line_start_moves: false,
            hatch_angles: None,
            angle_note: None,
            held_lines: Vec::new(),
            red_line_turn: None,
            why_open: false,
            hatch_help_open: false,
            true_repeat: None,
            gesture: PointerGesture::None,
            resize_origin: None,
            preview_snapshot: None,
            continuation_ready_at: Vec::new(),
            pending_crossing_since: None,
            resize_invalid_lines: Vec::new(),
            hover_point: None,
            cursor_pick_reach_mm: None,
            ribbon_rect: None,
            error: None,
            note: None,
            copy_notice: None,
            footer_messages: false,
            footer: FooterState::default(),
            tile_fit_top_inset: 0.0,
            #[cfg(test)]
            warning_refreshes: 0,
        }
    }

    /// Replaces the draft with an empty square tile and a fresh name.
    fn reset_to_blank(&mut self, name: String) {
        self.name = name;
        self.tile = PatternTile::new_square(100.0);
        self.cancel_pending_element();
        self.gesture = PointerGesture::None;
        self.resize_origin = None;
        self.preview_snapshot = None;
        self.resize_invalid_lines.clear();
        self.pending_crossing_since = None;
        self.continuation_ready_at.clear();
        self.selected.clear();
        self.selection_highlight = None;
        self.modify_selecting = false;
        self.trim_selecting_edges = false;
        self.trim_all_edges = false;
        self.error = None;
        self.drop_angle_note();
        self.clear_history();
    }

    /// Forgets every undo and redo step and makes the current tile the
    /// starting point. For a newly opened or newly started pattern.
    fn clear_history(&mut self) {
        self.history.clear();
        self.history_base = self.tile.clone();
    }

    /// Closes the tile's pending change, if any, as one undo step. Every
    /// finished user action ends with this, so each action is its own step.
    /// A resize or grip drag in progress does not, until it ends.
    fn record_step(&mut self) {
        if self.tile != self.history_base {
            let before = self.history_base.clone();
            self.history.record(before, &self.tile, false);
            self.history_base = self.tile.clone();
        }
    }

    /// Ends an unfinished resize or grip drag without recording it, putting
    /// the tile back as it was when the drag began. Returns whether there was
    /// such a drag.
    fn abandon_gesture(&mut self) -> bool {
        let grip = self.grip_drag.take().is_some();
        let resize = self.is_resizing();
        if let Some(origin) = self.resize_origin.take() {
            self.tile = origin;
        }
        self.gesture = PointerGesture::None;
        self.preview_snapshot = None;
        grip || resize
    }

    /// Brings the screen in line with a tile that an undo or redo just swapped
    /// in: the warning, the boundary dots and the selection are recomputed.
    fn after_history_jump(&mut self) {
        self.history_base = self.tile.clone();
        self.error = None;
        self.drop_angle_note();
        self.cancel_pending_element();
        self.selected.clear();
        self.selection_highlight = None;
        self.modify_selecting = self.is_pick_modify_tool();
        self.trim_selecting_edges = matches!(
            self.tool,
            PatternEditorTool::Trim | PatternEditorTool::Extend
        );
        self.trim_all_edges = false;
        self.refresh_untileable_lines();
        self.continuation_ready_at = self
            .tile
            .boundary_points()
            .iter()
            .map(|point| point.is_continuation.then(Instant::now))
            .collect();
    }

    /// Undoes one step. The first press takes back a half-drawn shape, if
    /// there is one; otherwise it takes back an unfinished drag, if there is
    /// one; otherwise it steps back through the finished changes. Returns
    /// whether anything changed.
    pub fn undo(&mut self) -> bool {
        if self.cancel_paste() {
            return true;
        }
        if self.tool == PatternEditorTool::Line {
            self.typed_value.clear();
        }
        let copy_undoes_step = self.tool == PatternEditorTool::Copy && self.copy_has_placed;
        if !self.pending_points.is_empty()
            && !(self.tool == PatternEditorTool::Line && self.pending_points.len() >= 2)
            && !copy_undoes_step
        {
            self.cancel_pending_element();
            return true;
        }
        if self.abandon_gesture() {
            self.after_history_jump();
            return true;
        }
        self.record_step();
        // Nothing is ever left open in this history, so the open-edit choice
        // does not matter here; `Keep` is the one that cannot flush anything.
        if self.history.undo(&mut self.tile, OpenEdit::Keep) {
            self.after_history_jump();
            true
        } else {
            false
        }
    }

    /// Redoes one undone step, ending any unfinished drag first. Returns
    /// whether anything changed.
    pub fn redo(&mut self) -> bool {
        self.abandon_gesture();
        self.record_step();
        if self.history.redo(&mut self.tile, OpenEdit::Keep) {
            self.after_history_jump();
            true
        } else {
            false
        }
    }

    /// Whether Undo would do anything: a half-drawn shape, a drag in progress,
    /// a change not yet closed, or a finished step.
    pub fn can_undo(&self) -> bool {
        self.paste.is_some()
            || !self.pending_points.is_empty()
            || self.is_resizing()
            || self.grip_drag.is_some()
            || self.tile != self.history_base
            || self.history.can_undo()
    }

    /// Whether Redo would do anything. A change not yet closed would clear the
    /// redo steps, so Redo is off until it is closed (or a drag is ended).
    pub fn can_redo(&self) -> bool {
        let settled =
            self.tile == self.history_base || self.is_resizing() || self.grip_drag.is_some();
        settled && self.history.can_redo()
    }

    /// The copy notice's wording and buttons, or `None` when there is none.
    fn copy_notice_view(&self, retargets: bool) -> Option<CopyNoticeView> {
        if self.document_name.is_some() {
            return None;
        }
        let notice = self.copy_notice.clone()?;
        Some(match notice {
            CopyNotice::Copied { original, notes } => CopyNoticeView {
                headline: solid_dash_text(&notes),
                // The second sentence is the one that was wrong. Apply now
                // retargets the layer this editor was opened from, so there is
                // nothing left to do by hand; and when there is no such layer
                // -- opened from a menu -- the old instruction is still true,
                // so it is kept for that case rather than dropped.
                text: if retargets {
                    format!(
                        "'{original}' is a built-in pattern without a drawn tile, so you are editing a copy. The original is not changed. Apply saves the copy as a new pattern and points this layer at it."
                    )
                } else {
                    format!(
                        "'{original}' is a built-in pattern without a drawn tile, so you are editing a copy. The original is not changed. Apply saves the copy as a new pattern; then choose it in the layer's Pattern list."
                    )
                },
                actions: CopyNoticeActions::None,
            },
            CopyNotice::Blank { original, reason } => CopyNoticeView {
                headline: None,
                text: format!(
                    "'{original}' cannot be turned into a drawn tile because {reason}. The original is not changed; draw a new pattern below."
                ),
                actions: CopyNoticeActions::NewPattern,
            },
            CopyNotice::Solid { original } => CopyNoticeView {
                headline: None,
                text: format!(
                    "'{original}' is a solid fill. Solid has no tile to edit, because it has no lines. The original is not changed. Draw a new pattern below, or start an editable copy to hatch out."
                ),
                actions: CopyNoticeActions::NewOrCopy,
            },
        })
    }

    /// Starts a blank draft from the copy notice's "New pattern" button.
    fn new_pattern_from_copy_notice(&mut self, catalog: &dyn PatternCatalog) {
        let new_name = catalog.unique_name("New Pattern");
        self.reset_to_blank(new_name);
    }

    /// Gives the copy a blank tile from the copy notice's "Edit a copy"
    /// button. Already a fresh, unmutated copy name; just give it a tile to
    /// draw into.
    fn edit_copy_from_copy_notice(&mut self) {
        let name = self.name.clone();
        self.reset_to_blank(name);
    }

    /// Why this session is not editing the named pattern in place (a copy of a
    /// tile-less or solid one, or one that is gone), with the buttons that
    /// start over. Shown inside the side until the first successful Apply.
    fn copy_notice_block(
        &mut self,
        ui: &mut egui::Ui,
        catalog: &dyn PatternCatalog,
        retargets: bool,
    ) {
        let Some(view) = self.copy_notice_view(retargets) else {
            return;
        };
        if let Some(headline) = &view.headline {
            ui.label(headline);
        }
        ui.label(&view.text);
        match view.actions {
            CopyNoticeActions::None => {}
            CopyNoticeActions::NewPattern => {
                if ui.button(NEW_PATTERN_LABEL).clicked() {
                    self.new_pattern_from_copy_notice(catalog);
                }
            }
            CopyNoticeActions::NewOrCopy => {
                ui.horizontal(|ui| {
                    if ui.button(NEW_PATTERN_LABEL).clicked() {
                        self.new_pattern_from_copy_notice(catalog);
                    }
                    if ui.button(EDIT_A_COPY_LABEL).clicked() {
                        self.edit_copy_from_copy_notice();
                    }
                });
            }
        }
        ui.add_space(6.0);
    }

    /// The export progress line, or `None` when no export is running.
    fn export_progress_view(&self) -> Option<ExportView> {
        self.export_in_progress.then(|| ExportView {
            text: format!("Writing {} file…", self.export_kind),
            is_error: false,
        })
    }

    /// The finished export's result line, or `None` when there is none.
    fn export_result_view(&self) -> Option<ExportView> {
        match &self.export_message {
            Some(Ok(path)) => Some(ExportView {
                text: format!("{} exported to {path}", self.export_kind),
                is_error: false,
            }),
            Some(Err(error)) => Some(ExportView {
                text: error.clone(),
                is_error: true,
            }),
            None => None,
        }
    }

    /// The one export line the footer shows: the running export first, else
    /// the last result.
    fn export_view(&self) -> Option<ExportView> {
        self.export_progress_view()
            .or_else(|| self.export_result_view())
    }

    /// Whether the draft differs from what was last applied (or loaded). The
    /// pattern list asks before it throws such a draft away.
    pub fn is_dirty(&self) -> bool {
        let differs = |(name, tile, tolerance): &(String, PatternTile, f64)| {
            *name != self.name || *tile != self.tile || *tolerance != self.chord_tolerance_mm
        };
        self.saved.as_ref().is_none_or(differs)
            || (self.apply_in_flight && self.submitted.as_ref().is_some_and(differs))
    }

    /// True while an Apply request is still running.
    pub(super) fn apply_in_flight(&self) -> bool {
        self.apply_in_flight
    }

    /// True when the last action left an error showing.
    pub(super) fn has_error(&self) -> bool {
        self.error.is_some()
    }

    /// The name the draft is known by, for prompts.
    pub(super) fn draft_name(&self) -> &str {
        &self.name
    }

    pub(super) fn follow_saved_rename(&mut self, old: &str, new: &str) {
        if self
            .document_name
            .as_deref()
            .is_some_and(|name| name.eq_ignore_ascii_case(old))
        {
            self.document_name = Some(new.to_owned());
            self.name = new.to_owned();
            if let Some((saved_name, _, _)) = &mut self.saved {
                *saved_name = new.to_owned();
            }
        }
    }

    /// Which editor session this is; changes whenever a new one is opened.
    pub(super) fn session_id(&self) -> u64 {
        self.session_id
    }

    /// The Apply event for the current draft; marks it in flight.
    pub(super) fn begin_apply(&mut self) -> crate::ui::HatchEvent {
        self.apply_in_flight = true;
        self.submitted = Some((
            self.name.clone(),
            self.tile.clone(),
            self.chord_tolerance_mm,
        ));
        self.apply_event()
    }

    /// Like `begin_apply`, but `None` while an earlier Apply is still waiting
    /// for the host's answer. The answer is what turns a new pattern into an
    /// existing one; a second request sent before it would still say "new".
    pub(super) fn try_begin_apply(&mut self) -> Option<crate::ui::HatchEvent> {
        (!self.apply_in_flight).then(|| self.begin_apply())
    }

    /// What the footer's status text says about the draft.
    pub(super) fn save_status(&self) -> SaveStatus {
        if self.apply_in_flight {
            SaveStatus::Saving
        } else if self.is_dirty() {
            SaveStatus::Unsaved
        } else if self.document_name.is_some() {
            SaveStatus::Saved
        } else {
            SaveStatus::NotSavedYet
        }
    }

    /// OK: save the draft and close. Nothing changed since the last save (or
    /// nothing was ever drawn): just close. Otherwise Apply is sent now and the
    /// close follows the answer (see `finish_ok`). `None` while an earlier
    /// Apply is still waiting.
    ///
    /// Nothing changed on a pattern that is in the library: the host is told it
    /// was chosen (`HatchEvent::Use`) before the close, so a layer that opened the
    /// editor can follow a pattern picked from the list even though no Apply ran.
    pub(super) fn press_ok(&mut self) -> Vec<crate::ui::HatchEvent> {
        use crate::ui::HatchEvent;
        if self.apply_in_flight {
            return Vec::new();
        }
        if !self.is_dirty() {
            let mut events = Vec::new();
            if let Some(name) = &self.document_name {
                events.push(HatchEvent::Use { name: name.clone() });
            }
            events.push(HatchEvent::Close);
            return events;
        }
        self.error = None;
        let event = self.try_begin_apply();
        self.close_after_apply = event.is_some();
        event.into_iter().collect()
    }

    /// Called every frame: once the Apply that OK started has been answered,
    /// close if it worked, and stay open (showing its error) if it did not.
    pub(super) fn finish_ok(&mut self) -> Option<crate::ui::HatchEvent> {
        if !self.close_after_apply || self.apply_in_flight {
            return None;
        }
        self.close_after_apply = false;
        (!self.has_error() && !self.is_dirty()).then_some(crate::ui::HatchEvent::Close)
    }

    fn apply_event(&self) -> crate::ui::HatchEvent {
        crate::ui::HatchEvent::Apply {
            session_id: self.session_id,
            editing: self.document_name.clone(),
            name: self.name.clone(),
            tile: self.tile.clone(),
            chord_tolerance_mm: self.chord_tolerance_mm,
        }
    }

    /// True while a tile-resize drag is in progress.
    pub fn is_resizing(&self) -> bool {
        matches!(self.gesture, PointerGesture::Resize(_))
    }

    fn mark_saved(&mut self) {
        self.saved = Some((
            self.name.clone(),
            self.tile.clone(),
            self.chord_tolerance_mm,
        ));
    }

    #[cfg(test)]
    fn restore_saved(&mut self) {
        if let Some((name, tile, tolerance)) = self.saved.clone() {
            self.name = name;
            self.tile = tile;
            self.chord_tolerance_mm = tolerance;
            self.cancel_pending_element();
            self.gesture = PointerGesture::None;
            self.resize_origin = None;
            self.preview_snapshot = None;
            self.resize_invalid_lines.clear();
            self.pending_crossing_since = None;
            self.error = None;
            self.selected.clear();
            self.selection_highlight = None;
            self.modify_selecting = false;
            self.trim_selecting_edges = false;
            self.trim_all_edges = false;
            self.continuation_ready_at = self
                .tile
                .boundary_points()
                .iter()
                .map(|point| point.is_continuation.then(Instant::now))
                .collect();
        }
    }

    /// The tile to draw: the snapshot taken during a resize, otherwise the working tile.
    pub fn preview_tile(&self) -> &PatternTile {
        self.preview_snapshot.as_ref().unwrap_or(&self.tile)
    }

    /// Indices of lines that are invalid at the current resize, for highlighting.
    pub fn invalid_line_indices(&self) -> &[usize] {
        &self.resize_invalid_lines
    }

    /// Drops any half-placed element, such as a line with one point set.
    pub fn cancel_pending_element(&mut self) {
        self.cancel_paste();
        self.pending_points.clear();
        self.pending_start_free = false;
        self.copy_has_placed = false;
        self.selection_box = None;
    }

    /// The four assist toggles, bottom-right of the canvas, laid out like the
    /// main drawing's status buttons.
    fn assist_toolbar(
        &mut self,
        ctx: &egui::Context,
        host: &dyn HatchHost,
        canvas: egui::Rect,
    ) -> egui::Rect {
        // Three buttons where Hatch Angles has taken the fourth one's place.
        let width = if self.hatch_angles.is_some() {
            168.0
        } else {
            224.0
        };
        let pos = egui::pos2(canvas.right() - width, canvas.bottom() - 38.0);
        egui::Area::new(egui::Id::unique("pattern_editor_assists"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                let a = &mut self.assists;
                if self.hatch_angles.is_some() {
                    let clicked = host.snap_caps(ui, [a.grid_snap, a.object_snap, a.ortho]);
                    a.grid_snap ^= clicked[0];
                    a.object_snap ^= clicked[1];
                    a.ortho ^= clicked[2];
                    return;
                }
                let clicked = host.drawing_assist_caps(
                    ui,
                    [a.grid_snap, a.object_snap, a.ortho, a.angle_snap],
                    "Polar: snap lines to angles the tile can repeat across",
                );
                a.grid_snap ^= clicked[0];
                a.object_snap ^= clicked[1];
                a.ortho ^= clicked[2];
                a.angle_snap ^= clicked[3];
            })
            .response
            .rect
    }

    /// How far object snap reaches, in tile millimetres: a fixed few pixels,
    /// so a tiny tile (the default diagonal is ~4 mm across) is no stickier
    /// than a big one. A reach set in mm made a quarter of the tile a snap
    /// zone and the pencil jumped between points.
    fn snap_reach_mm(&self) -> f64 {
        self.assists.snap_reach_px * self.mm_per_px
    }

    /// Grid spacing for grid snap: a twentieth of the tile, so it scales with
    /// whatever size the tile is.
    fn grid_spacing(&self) -> f64 {
        (self.tile.width.max(self.tile.height) / 20.0).max(1e-6)
    }

    /// A pointer position after the assists that apply to any tool: grid snap,
    /// then object snap.
    /// `point` on the grid, by the main drawing's grid-snap function.
    fn snap_to_grid(&self, point: Coordinate) -> Coordinate {
        let spacing = self.grid_spacing();
        spatial_geometry::snap::snap_to_grid(&point, spacing, 0.0, [0.0, 0.0])
    }

    /// Whether the armed tool draws new geometry, which may start or end
    /// anywhere on the canvas, outside the tile too.
    fn is_drawing_tool(&self) -> bool {
        matches!(
            self.tool,
            PatternEditorTool::Line
                | PatternEditorTool::Arc
                | PatternEditorTool::Circle
                | PatternEditorTool::Spline
                | PatternEditorTool::Sketch
                | PatternEditorTool::Point
        )
    }

    /// Whether the armed tool moves or changes selected geometry.
    fn is_modify_tool(&self) -> bool {
        matches!(
            self.tool,
            PatternEditorTool::Move
                | PatternEditorTool::Copy
                | PatternEditorTool::Rotate
                | PatternEditorTool::Mirror
                | PatternEditorTool::Trim
                | PatternEditorTool::Extend
        )
    }

    /// Whether Move, Copy, Rotate and Mirror are still collecting objects.
    fn is_pick_modify_tool(&self) -> bool {
        matches!(
            self.tool,
            PatternEditorTool::Move
                | PatternEditorTool::Copy
                | PatternEditorTool::Rotate
                | PatternEditorTool::Mirror
        )
    }

    /// Whether the armed tool is picking an object, which gets a pickbox.
    /// Select, Trim and Extend always pick objects. Move, Copy, Rotate and
    /// Mirror pick objects while they select, then pick points.
    fn wants_pickbox(&self) -> bool {
        self.paste.is_none()
            && (self.tool == PatternEditorTool::Select
                || matches!(
                    self.tool,
                    PatternEditorTool::Trim | PatternEditorTool::Extend
                )
                || (self.is_pick_modify_tool() && self.modify_selecting))
    }

    /// Which shapes the host's cursor look draws in the current tool state.
    fn cursor_look_mode(&self) -> Option<CursorLookMode> {
        if self.selection_box.is_some() {
            Some(CursorLookMode::Crosshair)
        } else if self.wants_pickbox() {
            Some(if self.tool == PatternEditorTool::Select {
                CursorLookMode::CrosshairWithBox
            } else {
                CursorLookMode::PickBox
            })
        } else if self.paste.is_some()
            || self.is_drawing_tool()
            || (self.is_pick_modify_tool() && !self.modify_selecting)
        {
            Some(CursorLookMode::Crosshair)
        } else {
            None
        }
    }

    fn assist_point(&self, point: Coordinate) -> Coordinate {
        // An object snap near the raw pointer beats grid snap, which applies
        // only when no object snap is in reach.
        if self.assists.object_snap {
            if let Some(snap) = self.tile.nearest_point_snap(point, self.snap_reach_mm()) {
                return snap;
            }
        }
        let mut point = point;
        if self.assists.grid_snap {
            point = self.snap_to_grid(point);
        }
        if self.assists.object_snap {
            let reach = self.snap_reach_mm();
            point = if let Some((width, height)) = self.paste_growth_size() {
                snap_to_tile_edges(point, width, height, reach)
            } else {
                snap_to_existing_boundary(&self.tile, point, reach)
            };
        }
        point
    }

    /// The far end of a line started at `start`: the assists above plus ortho
    /// and angle snap, which need an anchor.
    ///
    /// Also returns whether the end is the nearest-point object snap.
    fn assist_line_end(&self, start: Coordinate, cursor: Coordinate) -> (Coordinate, bool) {
        // An object snap near the raw pointer beats ortho, angle snap and grid
        // snap, even when the line's angle then cannot repeat (the red warning
        // shows that).
        if self.assists.object_snap {
            if let Some(snap) = self.tile.nearest_point_snap(cursor, self.snap_reach_mm()) {
                return (snap, true);
            }
        }
        let mut end = cursor;
        if self.assists.grid_snap {
            end = self.snap_to_grid(end);
        }
        // Ortho and the angle snap are the same functions the main drawing's
        // Ortho and Polar use (`spatial_geometry::snap`), with the user's cone, so
        // they behave alike everywhere.
        if self.assists.ortho {
            end = spatial_geometry::snap::snap_ortho(end, start);
        } else if self.assists.angle_snap {
            end = crate::model::editor::soft_snap_segment_end(
                &self.tile,
                start,
                end,
                self.assists.angle_cone_deg.to_radians(),
            );
        }
        if self.assists.object_snap {
            let snapped = snap_to_existing_boundary(&self.tile, end, self.snap_reach_mm());
            let direction = (snapped.x() - start.x(), snapped.y() - start.y());
            // Keep the object snap unless it would break the exportable
            // angle the angle snap just chose.
            if !self.assists.angle_snap
                || self.assists.ortho
                || crate::model::editor::is_exportable_direction(
                    direction,
                    self.tile.width,
                    self.tile.height,
                )
            {
                end = snapped;
            }
        }
        (end, false)
    }

    /// The start and end a line from `start` to `cursor` is previewed and
    /// committed with. Both call this, so they always match. A free start may
    /// move (see `repeating_line_start`) when the line ends on a nearest-point
    /// object snap at an angle the tile cannot repeat, the host allows it, and
    /// Polar is on with Ortho off.
    fn line_start_and_end(
        &self,
        start: Coordinate,
        cursor: Coordinate,
        start_free: bool,
    ) -> (Coordinate, Coordinate) {
        let (end, from_point_snap) = self.assist_line_end(start, cursor);
        let may_move = start_free
            && from_point_snap
            && self.free_line_start_moves
            && self.assists.angle_snap
            && !self.assists.ortho;
        if !may_move {
            return (start, end);
        }
        match repeating_line_start(&self.tile, start, end, self.assists.angle_cone_deg) {
            Some(moved) => (moved, end),
            None => (start, end),
        }
    }

    /// Whether the current prompt accepts a typed distance, radius, or angle.
    fn typed_entry_kind(&self) -> Option<TypedEntryKind> {
        match self.tool {
            PatternEditorTool::Line if !self.pending_points.is_empty() => {
                Some(TypedEntryKind::Distance)
            }
            PatternEditorTool::Circle if self.pending_points.len() == 1 => {
                Some(TypedEntryKind::Distance)
            }
            PatternEditorTool::Move | PatternEditorTool::Copy
                if !self.modify_selecting && self.pending_points.len() == 1 =>
            {
                Some(TypedEntryKind::Distance)
            }
            PatternEditorTool::Rotate
                if !self.modify_selecting && self.pending_points.len() == 1 =>
            {
                Some(TypedEntryKind::Angle)
            }
            _ => None,
        }
    }

    /// Point implied by the typed magnitude and the direction the current
    /// preview shows after the drawing assists have been applied.
    fn typed_point(
        &self,
        cursor: Option<Coordinate>,
        units: TileUnitPreference,
    ) -> Option<Coordinate> {
        let kind = self.typed_entry_kind()?;
        if !Self::typed_text_is_valid(&self.typed_value, kind) {
            return None;
        }
        let (base, distance, direction) = match kind {
            TypedEntryKind::Angle => {
                let value = self.typed_value.parse::<f64>().ok()?;
                if !value.is_finite() {
                    return None;
                }
                let base = *self.pending_points.first()?;
                let angle = value.to_radians();
                return Some(Coordinate::new(
                    base.x() + angle.cos(),
                    base.y() + angle.sin(),
                ));
            }
            TypedEntryKind::Distance => {
                let bare_unit = match units {
                    TileUnitPreference::Inches => spatial_ui_kit::length_text::BareUnit::Inches,
                    TileUnitPreference::Centimeters => {
                        spatial_ui_kit::length_text::BareUnit::Centimeters
                    }
                };
                let distance =
                    spatial_ui_kit::length_text::parse_length_mm(&self.typed_value, bare_unit)?;
                if distance <= 0.0 {
                    return None;
                }
                if self.tool == PatternEditorTool::Circle {
                    let center = *self.pending_points.first()?;
                    return Some(Coordinate::new(center.x() + distance, center.y()));
                }
                let base = *self.pending_points.last()?;
                let cursor = cursor?;
                let assisted = if self.tool == PatternEditorTool::Line {
                    let start_free = self.pending_start_free && self.pending_points.len() == 1;
                    self.line_start_and_end(base, cursor, start_free).1
                } else {
                    self.assist_point(cursor)
                };
                (base, distance, assisted)
            }
        };
        let dx = direction.x() - base.x();
        let dy = direction.y() - base.y();
        let length = dx.hypot(dy);
        (length > 1e-9).then(|| {
            Coordinate::new(
                base.x() + distance * dx / length,
                base.y() + distance * dy / length,
            )
        })
    }

    fn typed_text_is_valid(text: &str, kind: TypedEntryKind) -> bool {
        match kind {
            TypedEntryKind::Angle => text.parse::<f64>().is_ok_and(f64::is_finite),
            TypedEntryKind::Distance => spatial_ui_kit::length_text::parse_length_mm(
                text,
                spatial_ui_kit::length_text::BareUnit::Inches,
            )
            .is_some(),
        }
    }

    fn collect_typed_input(&mut self, ctx: &egui::Context) {
        let Some(_) = self.typed_entry_kind() else {
            self.typed_value.clear();
            return;
        };
        let events = ctx.input(|input| input.events.clone());
        for event in events {
            match event {
                egui::Event::Text(text) => {
                    for ch in text.chars() {
                        if ch.is_whitespace() {
                            continue;
                        }
                        if ch.is_alphabetic() && self.typed_value.is_empty() {
                            continue;
                        }
                        self.typed_value.push(ch);
                    }
                }
                egui::Event::Key {
                    key: egui::Key::Backspace,
                    pressed: true,
                    modifiers,
                    ..
                } if modifiers == egui::Modifiers::NONE => {
                    self.typed_value.pop();
                }
                _ => {}
            }
        }
    }

    fn accept_typed_value(&mut self, units: TileUnitPreference) -> bool {
        if self.typed_value.is_empty() {
            return false;
        }
        let Some(point) = self.typed_point(self.hover_point, units) else {
            self.error = Some(INVALID_TYPED_LENGTH_HINT.into());
            return true;
        };
        self.typed_value.clear();
        self.click_typed_point(point);
        true
    }

    /// Whether a first click is free. It is not free when grid snap is on,
    /// when object snap finds an existing point in reach, or when the
    /// boundary snap would move the click. This holds even if the click lands
    /// exactly on the target, so the snap still counts as a snap. A click that
    /// moved, or that lies on a tile edge, is not free either.
    fn start_is_free(&self, raw: Coordinate, assisted: Coordinate) -> bool {
        let eps = crate::model::editor::BOUNDARY_EPSILON_MM;
        let reach = self.snap_reach_mm();
        let snap_in_play = self.assists.grid_snap
            || (self.assists.object_snap
                && (self.tile.nearest_point_snap(raw, reach).is_some()
                    || snap_to_existing_boundary(&self.tile, raw, reach) != raw));
        let moved = (raw.x() - assisted.x()).hypot(raw.y() - assisted.y()) > eps;
        let (x, y) = (assisted.x(), assisted.y());
        let (w, h) = (self.tile.width, self.tile.height);
        let on_vertical_edge =
            (x.abs() <= eps || (x - w).abs() <= eps) && y >= -eps && y <= h + eps;
        let on_horizontal_edge =
            (y.abs() <= eps || (y - h).abs() <= eps) && x >= -eps && x <= w + eps;
        !snap_in_play && !moved && !on_vertical_edge && !on_horizontal_edge
    }

    /// The grip of the selected element under screen position `pos`, if any.
    fn grip_at(&self, tile_rect: egui::Rect, pos: egui::Pos2) -> Option<(usize, GripKind)> {
        if self.tool != PatternEditorTool::Select {
            return None;
        }
        self.selected.iter().copied().find_map(|index| {
            let element = self.tile.elements().get(index)?;
            element_grips(element).into_iter().find_map(|(kind, at)| {
                let screen = model_to_screen(tile_rect, self.tile.width, self.tile.height, at);
                ((pos.x - screen.x).abs() <= GRIP_REACH_PX
                    && (pos.y - screen.y).abs() <= GRIP_REACH_PX)
                    .then_some((index, kind))
            })
        })
    }

    /// Ends a grip drag: the moved element replaces the original, clipped to
    /// the tile like anything newly drawn, keeping the original's line type.
    fn finish_grip_drag(&mut self) {
        let Some(drag) = self.grip_drag.take() else {
            return;
        };
        let Some(moved) = apply_grip(
            &drag.original,
            drag.kind,
            drag.from,
            drag.to,
            self.tile.width,
            self.tile.height,
        ) else {
            return;
        };
        if moved == drag.original {
            return;
        }
        let pieces =
            crate::model::editor::clip::clip_to_tile(&moved, self.tile.width, self.tile.height);
        if pieces.is_empty() {
            self.error = Some("None of that is inside the tile".into());
            return;
        }
        // The line goes to the end of the list, so a note's number would be off.
        self.drop_angle_note();
        let before = self.tile.clone();
        let style = self.tile.style(drag.index);
        let was_selected = self.selected.contains(&drag.index);
        self.tile.remove(drag.index);
        self.selected.retain(|&index| index != drag.index);
        for index in &mut self.selected {
            if *index > drag.index {
                *index -= 1;
            }
        }
        let mut preserved_selection = self.selected.clone();
        let first_new = self.tile.elements().len();
        for piece in pieces {
            self.add_one(piece);
        }
        for index in first_new..self.tile.elements().len() {
            self.tile.set_style(index, style.clone());
        }
        if was_selected {
            preserved_selection.extend(first_new..self.tile.elements().len());
        }
        self.selected = preserved_selection;
        self.selection_highlight = None;
        self.refresh_untileable_lines();
        self.continuation_ready_at = self
            .tile
            .boundary_points()
            .iter()
            .map(|point| point.is_continuation.then(Instant::now))
            .collect();
        self.record_step();
        self.angles_after_edit(&before);
    }

    /// Deletes the selected elements (Delete / Backspace) as one undo step.
    pub fn delete_selected(&mut self) {
        if self.selected.is_empty() {
            return;
        }
        let mut indices = self.selected.clone();
        indices.sort_unstable();
        indices.dedup();
        let mut removed = false;
        for index in indices.into_iter().rev() {
            if self.tile.remove(index).is_some() {
                removed = true;
            }
        }
        if removed {
            self.selected.clear();
            self.selection_highlight = None;
            self.selection_box = None;
            if self.is_pick_modify_tool() {
                self.modify_selecting = true;
                self.cancel_pending_element();
            } else if self.tool == PatternEditorTool::Line {
                self.cancel_pending_element();
            } else if matches!(
                self.tool,
                PatternEditorTool::Trim | PatternEditorTool::Extend
            ) {
                self.trim_selecting_edges = true;
                self.trim_all_edges = false;
            } else {
                self.modify_selecting = false;
            }
            self.error = None;
            self.drop_angle_note();
            self.refresh_untileable_lines();
            self.continuation_ready_at = self
                .tile
                .boundary_points()
                .iter()
                .map(|point| point.is_continuation.then(Instant::now))
                .collect();
            self.record_step();
        }
    }

    /// Drops a selection that is only the highlight left by `add_one` after
    /// drawing; it is not a person's selection.
    fn drop_drawing_highlight(&mut self) {
        if self
            .selection_highlight
            .is_some_and(|index| self.selected.len() == 1 && self.selected[0] == index)
        {
            self.selected.clear();
        }
        self.selection_highlight = None;
    }

    /// Switches the armed tool, first discarding any half-placed element.
    pub fn set_tool(&mut self, tool: PatternEditorTool) {
        self.typed_value.clear();
        if tool == PatternEditorTool::Rotate {
            self.last_rotation_guide_length = 0.0;
        }
        self.cancel_pending_element();
        self.tool = tool;
        if tool != PatternEditorTool::Select {
            self.last_tool = Some(tool);
        }
        self.drop_drawing_highlight();
        self.modify_selecting = matches!(
            tool,
            PatternEditorTool::Move
                | PatternEditorTool::Copy
                | PatternEditorTool::Rotate
                | PatternEditorTool::Mirror
        ) && self.selected.is_empty();
        self.trim_selecting_edges =
            matches!(tool, PatternEditorTool::Trim | PatternEditorTool::Extend)
                && self.selected.is_empty();
        self.trim_all_edges = false;
    }

    /// Commits a click on the tile.
    pub fn click_tile(&mut self, point: Coordinate) {
        self.click_tile_with_shift(point, false);
    }

    fn click_tile_with_shift(&mut self, point: Coordinate, shift: bool) {
        self.click_tile_with_shift_mode(point, shift, true);
    }

    /// Commits a typed point through the same command and history path as a
    /// click, without snapping its already-computed location a second time.
    fn click_typed_point(&mut self, point: Coordinate) {
        self.click_tile_with_shift_mode(point, false, false);
    }

    fn click_tile_with_shift_mode(&mut self, point: Coordinate, shift: bool, apply_assists: bool) {
        if self.paste.is_some() {
            self.place_paste(point);
            return;
        }
        self.typed_value.clear();
        self.drop_angle_note();
        let before = self.hatch_angles.map(|_| self.tile.clone());
        let saved_assists = (!apply_assists).then_some(self.assists);
        if !apply_assists {
            self.assists.grid_snap = false;
            self.assists.ortho = false;
            self.assists.angle_snap = false;
            self.assists.object_snap = false;
        }
        self.handle_tile_click(point, shift);
        if let Some(assists) = saved_assists {
            self.assists = assists;
        }
        let changed = self.tile != self.history_base;
        self.record_step();
        if let Some(before) = before.filter(|_| changed)
            && !matches!(
                self.tool,
                PatternEditorTool::Trim | PatternEditorTool::Extend
            )
        {
            self.angles_after_edit(&before);
        }
        if self.tool == PatternEditorTool::Line && self.pending_points.len() >= 2 {
            self.sync_line_last_vertex();
        }
    }

    /// Ends the running command, leaving Select armed and nothing selected.
    fn finish_command(&mut self) {
        self.typed_value.clear();
        if self.tool != PatternEditorTool::Select {
            self.last_tool = Some(self.tool);
        }
        self.cancel_pending_element();
        self.selected.clear();
        self.selection_highlight = None;
        self.modify_selecting = false;
        self.trim_selecting_edges = false;
        self.trim_all_edges = false;
        self.tool = PatternEditorTool::Select;
    }

    /// The element nearest `point` within the pick reach, if any. The reach is
    /// what the host's pick box touches when a cursor look is active, else
    /// three percent of the tile.
    fn pick_element_at(&self, point: Coordinate) -> Option<usize> {
        let reach = self
            .cursor_pick_reach_mm
            .unwrap_or_else(|| self.tile.width.max(self.tile.height) * 0.03);
        self.tile
            .elements()
            .iter()
            .enumerate()
            .filter_map(|(index, element)| {
                let points = element.stroke_points(0.05);
                // A lone point has no segments to measure against.
                let lone = match points.as_slice() {
                    [only] => only.distance_to(&point),
                    _ => f64::INFINITY,
                };
                let distance = points
                    .windows(2)
                    .map(|pair| {
                        let dx = pair[1].x() - pair[0].x();
                        let dy = pair[1].y() - pair[0].y();
                        let t = (((point.x() - pair[0].x()) * dx + (point.y() - pair[0].y()) * dy)
                            / (dx * dx + dy * dy).max(1e-18))
                        .clamp(0.0, 1.0);
                        (point.x() - pair[0].x() - t * dx).hypot(point.y() - pair[0].y() - t * dy)
                    })
                    .fold(lone, f64::min);
                (distance <= reach).then_some((index, distance))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(index, _)| index)
    }

    fn tool_uses_selection_box(&self) -> bool {
        self.tool == PatternEditorTool::Select
            || (self.is_pick_modify_tool() && self.modify_selecting)
            || matches!(
                self.tool,
                PatternEditorTool::Trim | PatternEditorTool::Extend
            )
    }

    fn start_selection_box(&mut self, start: Coordinate, dragging: bool) {
        self.selection_box = Some(SelectionBox {
            start,
            end: start,
            dragging,
        });
        self.error = None;
    }

    fn finish_selection_box(&mut self, end: Coordinate, shift: bool) {
        let Some(mut boxed) = self.selection_box.take() else {
            return;
        };
        boxed.end = end;
        self.apply_selection_box(boxed, shift);
    }

    fn apply_selection_box(&mut self, boxed: SelectionBox, shift: bool) {
        if matches!(
            self.tool,
            PatternEditorTool::Trim | PatternEditorTool::Extend
        ) && !self.trim_selecting_edges
        {
            let area = selection_box_area(boxed.start, boxed.end);
            let matched = selection_box_matches(self.tile.elements(), &boxed);
            if matched.is_empty() {
                return;
            }
            let extend = match self.tool {
                PatternEditorTool::Extend => !shift,
                PatternEditorTool::Trim => shift,
                _ => false,
            };
            let picks: Vec<(usize, Coordinate)> = matched
                .into_iter()
                .filter_map(|index| {
                    self.tile
                        .elements()
                        .get(index)
                        .map(|element| (index, pick_point_in_area(element, &area)))
                })
                .collect();
            self.selection_highlight = None;
            for (index, pick) in picks.into_iter().rev() {
                self.apply_trim_extend(index, pick, extend);
            }
            return;
        }
        let matched = selection_box_matches(self.tile.elements(), &boxed);
        if matched.is_empty() {
            return;
        }
        self.drop_drawing_highlight();
        if shift {
            self.selected.retain(|index| !matched.contains(index));
        } else {
            for index in matched {
                if !self.selected.contains(&index) {
                    self.selected.push(index);
                }
            }
        }
        self.error = None;
    }

    fn select_all(&mut self) {
        if self.tool == PatternEditorTool::Select
            || (self.is_pick_modify_tool() && self.modify_selecting)
            || (matches!(
                self.tool,
                PatternEditorTool::Trim | PatternEditorTool::Extend
            ) && self.trim_selecting_edges)
        {
            self.selected = (0..self.tile.elements().len()).collect();
            self.selection_highlight = None;
            self.error = None;
        }
    }

    fn handle_tile_click(&mut self, point: Coordinate, shift: bool) {
        self.error = None;
        if self.tool_uses_selection_box()
            && let Some(boxed) = self.selection_box.take()
        {
            if !boxed.dragging {
                self.apply_selection_box(
                    SelectionBox {
                        end: point,
                        ..boxed
                    },
                    shift,
                );
                return;
            }
            self.selection_box = Some(boxed);
        }
        if self.tool == PatternEditorTool::Select {
            if let Some(picked) = self.pick_element_at(point) {
                self.drop_drawing_highlight();
                if shift {
                    self.selected.retain(|&index| index != picked);
                } else if !self.selected.contains(&picked) {
                    self.selected.push(picked);
                }
                self.error = None;
            } else if self.tool_uses_selection_box() {
                self.start_selection_box(point, false);
            }
            return;
        }
        if self.is_pick_modify_tool() && self.modify_selecting {
            if let Some(picked) = self.pick_element_at(point) {
                self.drop_drawing_highlight();
                if shift {
                    self.selected.retain(|&index| index != picked);
                } else if !self.selected.contains(&picked) {
                    self.selected.push(picked);
                }
                self.error = None;
            } else if self.tool_uses_selection_box() {
                self.start_selection_box(point, false);
            }
            return;
        }
        if matches!(
            self.tool,
            PatternEditorTool::Trim | PatternEditorTool::Extend
        ) {
            self.handle_trim_extend_click(point, point, shift);
            return;
        }
        let raw_point = point;
        let point = self.assist_point(point);
        match self.tool {
            PatternEditorTool::Move
            | PatternEditorTool::Copy
            | PatternEditorTool::Rotate
            | PatternEditorTool::Mirror => self.handle_modify_click(raw_point, point, shift),
            PatternEditorTool::Circle => {
                if let Some(center) = self.pending_points.first().copied() {
                    let radius = (point.x() - center.x()).hypot(point.y() - center.y());
                    if radius > 1e-9 {
                        self.add_element(TileElement::Arc {
                            center,
                            radius,
                            start_angle: 0.0,
                            end_angle: std::f64::consts::TAU,
                        });
                    }
                    self.pending_points.clear();
                } else {
                    self.pending_points.push(point);
                }
            }
            PatternEditorTool::Spline => {
                self.pending_points.push(point);
                if self.pending_points.len() == 4 {
                    let control = self.pending_points.as_slice().try_into().unwrap();
                    self.add_element(TileElement::Spline { control });
                    self.pending_points.clear();
                }
            }
            PatternEditorTool::Sketch => {}
            PatternEditorTool::Point => self.add_element(TileElement::Point { at: point }),
            PatternEditorTool::Trim | PatternEditorTool::Extend => {
                self.handle_trim_extend_click(raw_point, point, shift)
            }
            PatternEditorTool::Select => {}
            PatternEditorTool::Line => self.handle_line_click(raw_point, point),
            PatternEditorTool::Arc => {
                self.pending_points.push(point);
                if self.pending_points.len() == 3 {
                    let clicks = [
                        self.pending_points[0],
                        self.pending_points[1],
                        self.pending_points[2],
                    ];
                    match arc_from_clicks(self.arc_mode, clicks) {
                        Some((center, radius, start_angle, end_angle)) => {
                            self.add_element(TileElement::Arc {
                                center,
                                radius,
                                start_angle,
                                end_angle,
                            });
                        }
                        None => {
                            self.error = Some("Those three points do not make an arc".into());
                        }
                    }
                    self.pending_points.clear();
                }
            }
        }
    }

    fn handle_modify_click(&mut self, raw_point: Coordinate, point: Coordinate, shift: bool) {
        use crate::model::editor::modify::Modification;
        if self.modify_selecting {
            match self.pick_element_at(raw_point) {
                Some(index) => {
                    self.selection_highlight = None;
                    if shift {
                        self.selected.retain(|&selected| selected != index);
                    } else if !self.selected.contains(&index) {
                        self.selected.push(index);
                    }
                    self.error = None;
                }
                None => {
                    if self.selected.is_empty() {
                        self.error = Some(SELECT_GEOMETRY_BEFORE_MODIFYING.into());
                    }
                }
            }
            return;
        }
        if self.tool == PatternEditorTool::Mirror && self.pending_points.len() >= 2 {
            return;
        }
        if self.pending_points.is_empty() {
            self.pending_points.push(point);
            return;
        }
        match self.tool {
            PatternEditorTool::Move => {
                let base = self.pending_points[0];
                let delta = Coordinate::new(point.x() - base.x(), point.y() - base.y());
                if self.apply_modify_group(Modification::Move { delta }, false) {
                    self.finish_command();
                } else {
                    self.pending_points.clear();
                }
            }
            PatternEditorTool::Copy => {
                let base = self.pending_points[0];
                let delta = Coordinate::new(point.x() - base.x(), point.y() - base.y());
                if self.apply_modify_group(Modification::Move { delta }, true) {
                    self.copy_has_placed = true;
                }
                self.pending_points.truncate(1);
            }
            PatternEditorTool::Rotate => {
                let base = self.pending_points[0];
                let angle = (point.y() - base.y()).atan2(point.x() - base.x());
                if self.apply_modify_group(
                    Modification::Rotate {
                        center: base,
                        angle,
                    },
                    false,
                ) {
                    self.finish_command();
                } else {
                    self.pending_points.clear();
                }
            }
            PatternEditorTool::Mirror => {
                let first = self.pending_points[0];
                if first.distance_to(&point) < 1e-9 {
                    self.error = Some("Choose two different mirror-axis points".into());
                    self.pending_points.clear();
                    return;
                }
                self.pending_points.push(point);
            }
            _ => {}
        }
    }

    fn handle_line_click(&mut self, raw_point: Coordinate, point: Coordinate) {
        if self.pending_points.is_empty() {
            self.pending_start_free = self.start_is_free(raw_point, point);
            self.pending_points.push(point);
            return;
        }
        let start = *self.pending_points.last().unwrap();
        let start_free = self.pending_start_free && self.pending_points.len() == 1;
        let (start, end) = self.line_start_and_end(start, point, start_free);
        if (end.x() - start.x()).hypot(end.y() - start.y())
            <= crate::model::editor::BOUNDARY_EPSILON_MM
        {
            self.error = Some("Line endpoints must be different".into());
            return;
        }
        let candidate = TileElement::Line { p0: start, p1: end };
        let pieces =
            crate::model::editor::clip::clip_to_tile(&candidate, self.tile.width, self.tile.height);
        if pieces.is_empty() {
            self.error = Some("None of that is inside the tile".into());
            return;
        }
        let first = pieces.first().and_then(TileElement::endpoints);
        let last = pieces.last().and_then(TileElement::endpoints);
        let (actual_start, actual_end) = match (first, last) {
            (Some((first_start, _)), Some((_, last_end))) => (first_start, last_end),
            _ => (start, end),
        };
        self.add_element(candidate);
        if self.pending_points.len() == 1 {
            self.pending_points[0] = actual_start;
            self.pending_points.push(actual_end);
        } else {
            if let Some(previous) = self.pending_points.last_mut() {
                *previous = actual_start;
            }
            self.pending_points.push(actual_end);
        }
        self.pending_start_free = false;
    }

    fn sync_line_last_vertex(&mut self) {
        if self.tool != PatternEditorTool::Line || self.pending_points.len() < 2 {
            return;
        }
        let Some(old) = self.pending_points.last().copied() else {
            return;
        };
        let Some(TileElement::Line { p0, p1 }) = self.tile.elements().last() else {
            return;
        };
        let new_last = if p0.distance_to(&old) <= p1.distance_to(&old) {
            *p0
        } else {
            *p1
        };
        if let Some(target) = self.pending_points.last_mut() {
            *target = new_last;
        }
    }

    fn close_line_run(&mut self) {
        if self.tool != PatternEditorTool::Line || self.pending_points.len() < 3 {
            return;
        }
        let first = self.pending_points[0];
        let last = *self.pending_points.last().unwrap();
        if last.distance_to(&first) < 1e-9 {
            return;
        }
        self.drop_angle_note();
        let before = self.hatch_angles.map(|_| self.tile.clone());
        self.add_element(TileElement::Line {
            p0: last,
            p1: first,
        });
        let changed = self.tile != self.history_base;
        self.record_step();
        if let Some(before) = before.filter(|_| changed) {
            self.angles_after_edit(&before);
        }
        self.finish_command();
    }

    fn undo_line_segment(&mut self) {
        self.typed_value.clear();
        if self.tool != PatternEditorTool::Line || self.pending_points.len() < 2 {
            return;
        }
        self.drop_angle_note();
        let Some(last_index) = self.tile.elements().len().checked_sub(1) else {
            return;
        };
        if self.tile.remove(last_index).is_some() {
            self.pending_points.pop();
            self.selected.clear();
            self.selection_highlight = None;
            self.refresh_untileable_lines();
            self.continuation_ready_at = self
                .tile
                .boundary_points()
                .iter()
                .map(|point| point.is_continuation.then(Instant::now))
                .collect();
            self.record_step();
        }
    }

    fn command_line_letter(&mut self, close: bool) -> bool {
        if self.tool != PatternEditorTool::Line {
            return false;
        }
        if close {
            self.close_line_run();
        } else {
            self.undo_line_segment();
        }
        true
    }

    fn handle_trim_extend_click(&mut self, raw_point: Coordinate, _point: Coordinate, shift: bool) {
        if self.trim_selecting_edges {
            match self.pick_element_at(raw_point) {
                Some(index) => {
                    self.drop_drawing_highlight();
                    if shift {
                        self.selected.retain(|&selected| selected != index);
                    } else if !self.selected.contains(&index) {
                        self.selected.push(index);
                    }
                    self.error = None;
                }
                None => self.start_selection_box(raw_point, false),
            }
            return;
        }
        let Some(target) = self.pick_element_at(raw_point) else {
            self.start_selection_box(raw_point, false);
            return;
        };
        let extend = match self.tool {
            PatternEditorTool::Extend => !shift,
            PatternEditorTool::Trim => shift,
            _ => return,
        };
        self.apply_trim_extend(target, raw_point, extend);
    }

    fn apply_trim_extend(&mut self, target: usize, pick: Coordinate, extend: bool) -> bool {
        let edges: Vec<usize> = if self.trim_all_edges {
            (0..self.tile.elements().len()).collect()
        } else {
            self.selected.clone()
        };
        let result = if extend {
            crate::model::editor::trim_extend::extend_result(&self.tile, target, &edges, pick)
        } else {
            crate::model::editor::trim_extend::trim_result(&self.tile, target, &edges, pick)
        };
        match result {
            Ok((tile, _)) => {
                let old_len = self.tile.elements().len();
                let new_len = tile.elements().len();
                self.tile = tile;
                let delta = new_len as isize - old_len as isize;
                let pieces = (delta + 1).max(0) as usize;
                if !self.trim_all_edges {
                    self.selected = self
                        .selected
                        .iter()
                        .flat_map(|&index| {
                            if index == target {
                                (target..target + pieces).collect::<Vec<_>>()
                            } else if index > target {
                                vec![(index as isize + delta).max(0) as usize]
                            } else {
                                vec![index]
                            }
                        })
                        .collect();
                }
                self.selection_highlight = None;
                self.refresh_untileable_lines();
                self.continuation_ready_at = self
                    .tile
                    .boundary_points()
                    .iter()
                    .map(|point| point.is_continuation.then(Instant::now))
                    .collect();
                true
            }
            Err(error) => {
                self.error = Some(error);
                false
            }
        }
    }

    fn trim_extend_preview(&self, shift: bool) -> Option<TileElement> {
        if !matches!(
            self.tool,
            PatternEditorTool::Trim | PatternEditorTool::Extend
        ) || self.trim_selecting_edges
            || self.selection_box.is_some()
        {
            return None;
        }
        let pick = self.hover_point?;
        let target = self.pick_element_at(pick)?;
        let edges: Vec<usize> = if self.trim_all_edges {
            (0..self.tile.elements().len()).collect()
        } else {
            self.selected.clone()
        };
        let extend = match self.tool {
            PatternEditorTool::Extend => !shift,
            PatternEditorTool::Trim => shift,
            _ => return None,
        };
        let result = if extend {
            crate::model::editor::trim_extend::extend_result(&self.tile, target, &edges, pick)
        } else {
            crate::model::editor::trim_extend::trim_result(&self.tile, target, &edges, pick)
        };
        result.ok().and_then(|(_, piece)| piece)
    }

    fn apply_modify_group(
        &mut self,
        operation: crate::model::editor::modify::Modification,
        copy: bool,
    ) -> bool {
        let selected = self.selected.clone();
        match crate::model::editor::modify::apply_clipped(&self.tile, &selected, operation, copy) {
            Ok((tile, new_selection)) => {
                self.tile = tile;
                self.selected = new_selection;
                self.selection_highlight = None;
                self.refresh_untileable_lines();
                self.continuation_ready_at = self
                    .tile
                    .boundary_points()
                    .iter()
                    .map(|point| point.is_continuation.then(Instant::now))
                    .collect();
                true
            }
            Err(error) => {
                self.error = Some(error);
                false
            }
        }
    }

    /// Answers the Mirror erases prompt: `true` removes the originals and
    /// keeps only the mirrored objects, `false` keeps both.
    fn answer_mirror(&mut self, erase: bool) {
        use crate::model::editor::modify::Modification;
        if self.tool != PatternEditorTool::Mirror
            || self.modify_selecting
            || self.pending_points.len() < 2
        {
            return;
        }
        let first = self.pending_points[0];
        let second = self.pending_points[1];
        self.drop_angle_note();
        let before = self.hatch_angles.map(|_| self.tile.clone());
        let operation = Modification::Mirror { first, second };
        let ok = self.apply_modify_group(operation, !erase);
        self.pending_points.clear();
        if ok {
            let changed = self.tile != self.history_base;
            self.finish_command();
            self.record_step();
            if let Some(before) = before.filter(|_| changed) {
                self.angles_after_edit(&before);
            }
        }
    }

    /// Enter, Space or right click: ends a step, takes the default answer,
    /// or starts the last tool again from Select.
    fn command_confirm(&mut self) {
        if self.tool == PatternEditorTool::Select && self.selection_box.take().is_some() {
            // With a rectangle open, the press only drops it; the next press
            // starts the last tool.
            return;
        }
        self.selection_box = None;
        match self.tool {
            PatternEditorTool::Select => {
                if self.pending_points.is_empty()
                    && !self.is_resizing()
                    && self.grip_drag.is_none()
                    && let Some(tool) = self.last_tool
                {
                    self.set_tool(tool);
                }
            }
            PatternEditorTool::Move
            | PatternEditorTool::Copy
            | PatternEditorTool::Rotate
            | PatternEditorTool::Mirror => {
                if self.modify_selecting {
                    if self.selected.is_empty() {
                        self.error = Some(SELECT_GEOMETRY_BEFORE_MODIFYING.into());
                    } else {
                        self.modify_selecting = false;
                        self.pending_points.clear();
                    }
                } else if self.tool == PatternEditorTool::Mirror && self.pending_points.len() >= 2 {
                    self.answer_mirror(false);
                } else {
                    self.finish_command();
                }
            }
            PatternEditorTool::Line => self.finish_command(),
            PatternEditorTool::Trim | PatternEditorTool::Extend => {
                if self.trim_selecting_edges {
                    if self.selected.is_empty() {
                        self.trim_all_edges = true;
                    }
                    self.trim_selecting_edges = false;
                    self.pending_points.clear();
                } else {
                    self.finish_command();
                }
            }
            _ => {}
        }
    }

    fn command_letter(&mut self, yes: bool) -> bool {
        if self.tool == PatternEditorTool::Mirror
            && !self.modify_selecting
            && self.pending_points.len() >= 2
        {
            self.answer_mirror(yes);
            true
        } else {
            false
        }
    }

    /// Commits a freshly drawn element: only the part inside the tile is
    /// kept (see `crate::model::editor::clip`), ending exactly on the
    /// boundary where it crossed it.
    fn add_element(&mut self, element: TileElement) {
        let pieces =
            crate::model::editor::clip::clip_to_tile(&element, self.tile.width, self.tile.height);
        if pieces.is_empty() {
            self.error = Some("None of that is inside the tile".into());
            return;
        }
        for piece in pieces {
            self.add_one(piece);
        }
    }

    /// Recomputes the untileable-line warning for the tile as it stands: the
    /// same check export and resize use, run after every line edit so the red
    /// lines show as soon as a line is drawn and clear when none is left.
    fn refresh_untileable_lines(&mut self) {
        #[cfg(test)]
        {
            self.warning_refreshes += 1;
        }
        self.resize_invalid_lines =
            validate_exportable(&self.tile, self.tile.width, self.tile.height);
    }

    fn add_one(&mut self, element: TileElement) {
        let old_point_count = self.tile.boundary_points().len();
        if self.tile.try_add(element).is_err() {
            self.error = Some("The geometry must stay inside the tile boundary".into());
        } else {
            self.selected = vec![self.tile.elements().len() - 1];
            self.selection_highlight = Some(self.tile.elements().len() - 1);
            self.tile
                .set_style(self.tile.elements().len() - 1, self.creation_style.clone());
            self.refresh_untileable_lines();
            let points = self.tile.boundary_points();
            self.continuation_ready_at.truncate(old_point_count);
            let ready = Instant::now() + BOUNDARY_DOT_DELAY;
            self.continuation_ready_at.extend(
                points
                    .iter()
                    .skip(old_point_count)
                    .map(|point| point.is_continuation.then_some(ready)),
            );
        }
    }

    fn pending_element_preview(
        &self,
        point: Coordinate,
        units: TileUnitPreference,
    ) -> Option<TileElement> {
        let typed_point = self.typed_point(Some(point), units);
        let is_typed = typed_point.is_some();
        let point = typed_point.unwrap_or_else(|| self.assist_point(point));
        match (self.tool, self.pending_points.as_slice()) {
            (PatternEditorTool::Point, []) => Some(TileElement::Point { at: point }),
            (PatternEditorTool::Circle, [center]) => Some(TileElement::Arc {
                center: *center,
                radius: (point.x() - center.x()).hypot(point.y() - center.y()),
                start_angle: 0.0,
                end_angle: std::f64::consts::TAU,
            }),
            (PatternEditorTool::Spline, [start, first, second]) => Some(TileElement::Spline {
                control: [*start, *first, *second, point],
            }),
            // Before the third control is placed, show the curve the clicks so
            // far would make with the cursor as its end.
            (PatternEditorTool::Spline, [start, first]) => Some(TileElement::Spline {
                control: [*start, *first, point, point],
            }),
            (PatternEditorTool::Sketch, points) if points.len() >= 2 => Some(TileElement::Sketch {
                points: points.to_vec(),
            }),
            (PatternEditorTool::Line, points) if !points.is_empty() => {
                let start = *points.last().unwrap();
                let (start, end) = if is_typed {
                    (start, point)
                } else {
                    let start_free = self.pending_start_free && points.len() == 1;
                    self.line_start_and_end(start, point, start_free)
                };
                (end != start).then_some(TileElement::Line { p0: start, p1: end })
            }
            // One click so far: the radius or chord the arc will be built on.
            (PatternEditorTool::Arc, [first]) => (point != *first).then_some(TileElement::Line {
                p0: *first,
                p1: point,
            }),
            (PatternEditorTool::Arc, [first, second]) => {
                arc_from_clicks(self.arc_mode, [*first, *second, point]).map(
                    |(center, radius, start_angle, end_angle)| TileElement::Arc {
                        center,
                        radius,
                        start_angle,
                        end_angle,
                    },
                )
            }
            _ => None,
        }
    }

    /// Begins a resize transaction and freezes the repeated preview.
    pub fn begin_resize(&mut self, edge: ResizeEdge) {
        self.drop_angle_note();
        if self.gesture != PointerGesture::None {
            return;
        }
        self.record_step();
        self.resize_origin = Some(self.tile.clone());
        self.preview_snapshot = Some(self.tile.clone());
        self.gesture = PointerGesture::Resize(edge);
    }

    /// Updates from the original tile, avoiding cumulative rounding.
    pub fn update_resize(&mut self, target_mm: f64, units: TileUnitPreference) {
        let PointerGesture::Resize(edge) = self.gesture else {
            return;
        };
        if let Some(origin) = &self.resize_origin {
            match crate::model::editor::resize_edge(origin, edge, target_mm, units) {
                Ok(tile) => {
                    self.tile = tile;
                    self.resize_invalid_lines =
                        validate_exportable(origin, self.tile.width, self.tile.height);
                    self.error = None;
                }
                Err(_) => self.error = Some("The tile cannot shrink past its geometry".into()),
            }
        }
    }

    /// Ends a resize gesture, if one is running, and returns to idle.
    pub fn finish_resize(&mut self) {
        if self.is_resizing() {
            self.gesture = PointerGesture::None;
            self.resize_origin = None;
            self.preview_snapshot = None;
            let ready_at = Instant::now() + BOUNDARY_DOT_DELAY;
            self.continuation_ready_at = self
                .tile
                .boundary_points()
                .iter()
                .map(|point| point.is_continuation.then_some(ready_at))
                .collect();
            self.record_step();
        }
    }

    /// The two settings under the tiled preview, as the kit's form rows (SDB
    /// TASK-768): each label in the label column, each control at the left edge
    /// of the value column, so the Boundary Hints switch lines up with the Line
    /// Type box below it. Draw it in a block [`Self::preview_controls_width`]
    /// wide (the sketch right-aligns it under the preview). Returns the switch's
    /// and the Line Type box's rects.
    fn preview_controls(
        &mut self,
        ui: &mut egui::Ui,
        lines: &[LinePattern],
    ) -> (egui::Rect, egui::Rect) {
        use spatial_ui_kit::setting_rows::{SettingColumns, SettingRow};
        let columns = SettingColumns::for_ui(ui);
        let switch = SettingRow::new("Boundary Hints").switch(ui, &columns, self.boundary_hints);
        if let Some(on) = switch.inner.0 {
            self.boundary_hints = on;
        }
        let combo =
            SettingRow::new("Line Type").show(ui, &columns, |ui| self.line_type_combo(ui, lines));
        (switch.control, combo.control)
    }

    /// Line Type dropdown: sets the style of the selected element, or the style
    /// the next drawn element will get when nothing is selected. Its label is
    /// the form row's (see [`Self::preview_controls`]). Returns the box's rect.
    fn line_type_combo(&mut self, ui: &mut egui::Ui, lines: &[LinePattern]) -> egui::Rect {
        let chosen = self
            .selected
            .first()
            .map(|&index| self.tile.style(index))
            .unwrap_or_else(|| self.creation_style.clone());
        let mixed = self.selected.len() > 1
            && self
                .selected
                .iter()
                .any(|&index| self.tile.style(index) != chosen);
        // One list in the app-wide dropdown style: the four everyday types
        // first, then every other line pattern under an "Other" heading
        // (what used to be the "Other >" submenu). Built only while open.
        let current_name = chosen.name.clone();
        let shown = if mixed {
            "Multiple"
        } else if chosen.name == "Dot" {
            "Dotted"
        } else {
            chosen.name.as_str()
        };
        let picked: std::rc::Rc<std::cell::RefCell<Vec<Option<LinePattern>>>> = Default::default();
        let sink = picked.clone();
        let out = Dropdown::new("hatch_line_type")
            .width(ui.available_width().max(60.0))
            .selected_text(shown)
            .italic_text(mixed)
            .lazy_options(move || {
                let mut picks: Vec<Option<LinePattern>> = Vec::new();
                let mut options = Vec::new();
                for (label, name) in [
                    ("Continuous", "Continuous"),
                    ("Hidden", "Hidden"),
                    ("Dashed", "Dashed"),
                    ("Dotted", "Dot"),
                ] {
                    if let Some(pattern) = find_line(lines, name) {
                        options.push(DropdownOption::new(label));
                        picks.push(Some(pattern.clone()));
                    }
                }
                let others: Vec<&LinePattern> = lines
                    .iter()
                    .filter(|p| {
                        !["Continuous", "Hidden", "Dashed", "Dot"]
                            .iter()
                            .any(|common| p.name.eq_ignore_ascii_case(common))
                    })
                    .collect();
                if !others.is_empty() {
                    options.push(DropdownOption::heading("Other"));
                    picks.push(None);
                }
                for pattern in others {
                    options.push(DropdownOption::new(pattern.name.clone()));
                    picks.push(Some(pattern.clone()));
                }
                let selected = if mixed {
                    None
                } else {
                    picks.iter().position(|p| {
                        p.as_ref()
                            .is_some_and(|p| p.name.eq_ignore_ascii_case(&current_name))
                    })
                };
                *sink.borrow_mut() = picks;
                (options, selected)
            })
            .show(ui);
        if let Some(pattern) = out
            .chosen
            .and_then(|i| picked.borrow().get(i).cloned().flatten())
        {
            for &index in &self.selected {
                self.tile.set_style(index, pattern.clone());
            }
            self.creation_style = pattern;
        }
        out.response.rect
    }

    /// The mini-ribbon's capsules: SELECT (select), then CREATE (line, arc,
    /// circle, spline, sketch, point) and MODIFY (move, copy, rotate, mirror,
    /// extend, trim). Select leads the drawing tools so the pod is for every
    /// host without a switch.
    fn ribbon_groups(&self) -> Vec<MiniRibbonGroup<RibbonAction>> {
        use PatternEditorTool as T;
        let item = |id, glyph, label, tooltip, tool| MiniRibbonItem {
            id,
            glyph,
            label,
            tooltip,
            action: RibbonAction::Tool(tool),
            selected: self.tool == tool,
            enabled: true,
            flyout: Vec::new(),
        };
        // The Arc button's hold-flyout is the kit's arc table (`ARC_MODE_ITEMS`),
        // which the main ribbon's flyout also reads, so a label fixed there is
        // fixed here.
        let arc_flyout: Vec<MiniFlyoutItem<RibbonAction>> = ARC_MODE_ITEMS
            .iter()
            .enumerate()
            .take(ArcMode::ALL.len())
            .map(|(index, &(key, label, _, _))| MiniFlyoutItem {
                key,
                label,
                actions: vec![
                    RibbonAction::Arc(ArcMode::from_main_setting(index as u8)),
                    RibbonAction::Tool(T::Arc),
                ],
            })
            .collect();
        vec![
            MiniRibbonGroup {
                label: "Select",
                items: vec![item(
                    "hatch_editor.select",
                    "select",
                    "Select",
                    "",
                    T::Select,
                )],
            },
            MiniRibbonGroup {
                label: "Create",
                items: vec![
                    item("hatch_editor.line", "line", "Line", "", T::Line),
                    MiniRibbonItem {
                        flyout: arc_flyout,
                        ..item(
                            "hatch_editor.arc",
                            "arc",
                            "Arc",
                            "Hold for more ways to draw an arc",
                            T::Arc,
                        )
                    },
                    item("hatch_editor.circle", "circle", "Circle", "", T::Circle),
                    item("hatch_editor.spline", "spline", "Spline", "", T::Spline),
                    item("hatch_editor.sketch", "sketch", "Sketch", "", T::Sketch),
                    item("hatch_editor.point", "dot", "Point", "", T::Point),
                ],
            },
            MiniRibbonGroup {
                label: "Modify",
                items: vec![
                    item("hatch_editor.move", "move", "Move", "", T::Move),
                    item("hatch_editor.copy", "copy", "Copy", "", T::Copy),
                    item("hatch_editor.rotate", "rotate", "Rotate", "", T::Rotate),
                    item("hatch_editor.mirror", "mirror", "Mirror", "", T::Mirror),
                    item("hatch_editor.extend", "extend", "Extend", "", T::Extend),
                    item("hatch_editor.trim", "trim", "Trim", "", T::Trim),
                ],
            },
        ]
    }

    /// The live preview of Move, Copy, Rotate or Mirror, before the click is
    /// committed.
    fn modify_preview(&self, units: TileUnitPreference) -> Option<ModifyPreview> {
        use crate::model::editor::modify::{Modification, transform_element};
        if !self.is_pick_modify_tool() || self.modify_selecting || self.selected.is_empty() {
            return None;
        }
        let (operation, guide, fade_originals) = match self.tool {
            PatternEditorTool::Move | PatternEditorTool::Copy => {
                let base = *self.pending_points.first()?;
                if self.pending_points.len() != 1 {
                    return None;
                }
                let hover = self.hover_point?;
                let mouse = self
                    .typed_point(Some(hover), units)
                    .unwrap_or_else(|| self.assist_point(hover));
                (
                    Modification::Move {
                        delta: Coordinate::new(mouse.x() - base.x(), mouse.y() - base.y()),
                    },
                    [base, mouse],
                    self.tool == PatternEditorTool::Move,
                )
            }
            PatternEditorTool::Rotate => {
                let base = *self.pending_points.first()?;
                if self.pending_points.len() != 1 {
                    return None;
                }
                let typed_angle = self.typed_entry_kind() == Some(TypedEntryKind::Angle)
                    && !self.typed_value.is_empty();
                let hover = self.hover_point;
                let mouse = match hover {
                    Some(hover) => self
                        .typed_point(Some(hover), units)
                        .unwrap_or_else(|| self.assist_point(hover)),
                    None if typed_angle => self.typed_point(None, units)?,
                    None => return None,
                };
                let guide_mouse = if typed_angle {
                    let angle = (mouse.y() - base.y()).atan2(mouse.x() - base.x());
                    let length = hover
                        .map(|hover| base.distance_to(&hover))
                        .filter(|length| *length > 1e-9)
                        .unwrap_or(self.last_rotation_guide_length);
                    Coordinate::new(
                        base.x() + length * angle.cos(),
                        base.y() + length * angle.sin(),
                    )
                } else {
                    mouse
                };
                (
                    Modification::Rotate {
                        center: base,
                        angle: (mouse.y() - base.y()).atan2(mouse.x() - base.x()),
                    },
                    [base, guide_mouse],
                    false,
                )
            }
            PatternEditorTool::Mirror => {
                let first = *self.pending_points.first()?;
                let second = if self.pending_points.len() >= 2 {
                    self.pending_points[1]
                } else {
                    self.assist_point(self.hover_point?)
                };
                if first.distance_to(&second) < 1e-9 {
                    return None;
                }
                (
                    Modification::Mirror { first, second },
                    [first, second],
                    false,
                )
            }
            _ => return None,
        };
        let mut pieces = Vec::new();
        for &index in &self.selected {
            if let Some(element) = self.tile.elements().get(index) {
                let changed = transform_element(element, operation);
                pieces.extend(crate::model::editor::clip::clip_to_tile(
                    &changed,
                    self.tile.width,
                    self.tile.height,
                ));
            }
        }
        Some(ModifyPreview {
            pieces,
            guide: Some(guide),
            fade_originals,
        })
    }

    fn modify_prompt_text(&self) -> Option<&'static str> {
        if self.paste.is_some() {
            return Some("Click to place the shapes. Press Esc to cancel.");
        }
        if self.tool == PatternEditorTool::Line {
            return Some(if self.pending_points.is_empty() {
                "Line: Specify first point"
            } else {
                "Line: Specify next point"
            });
        }
        if self.tool == PatternEditorTool::Circle && self.pending_points.len() == 1 {
            return Some("Circle: Specify radius");
        }
        if matches!(
            self.tool,
            PatternEditorTool::Trim | PatternEditorTool::Extend
        ) {
            return Some(match self.tool {
                PatternEditorTool::Trim if self.trim_selecting_edges => {
                    "Trim: Select cutting edges or <select all>"
                }
                PatternEditorTool::Trim => "Trim: Select object to trim, or Shift-select to extend",
                PatternEditorTool::Extend if self.trim_selecting_edges => {
                    "Extend: Select boundary edges or <select all>"
                }
                PatternEditorTool::Extend => {
                    "Extend: Select object to extend, or Shift-select to trim"
                }
                _ => return None,
            });
        }
        if !self.is_pick_modify_tool() {
            return None;
        }
        if self.modify_selecting {
            return Some(match self.tool {
                PatternEditorTool::Move => "Move: Select objects",
                PatternEditorTool::Copy => "Copy: Select objects",
                PatternEditorTool::Rotate => "Rotate: Select objects",
                PatternEditorTool::Mirror => "Mirror: Select objects",
                _ => return None,
            });
        }
        match self.tool {
            PatternEditorTool::Move => Some(match self.pending_points.len() {
                0 => "Move: Specify base point",
                _ => "Move: Specify second point",
            }),
            PatternEditorTool::Copy => Some(match self.pending_points.len() {
                0 => "Copy: Specify base point",
                _ => "Copy: Specify second point",
            }),
            PatternEditorTool::Rotate => Some(match self.pending_points.len() {
                0 => "Rotate: Specify base point",
                _ => "Rotate: Specify rotation angle",
            }),
            PatternEditorTool::Mirror => Some(match self.pending_points.len() {
                0 => "Mirror: Specify first point of mirror line",
                1 => "Mirror: Specify second point of mirror line",
                _ => "Mirror: Erase source objects? [Yes/No] <No>",
            }),
            _ => None,
        }
    }

    /// The prompt at the lower left of the drawing, on a patch of its own.
    fn modify_prompt(&mut self, ctx: &egui::Context, canvas: egui::Rect, units: TileUnitPreference) {
        let Some(text) = self.modify_prompt_text() else {
            return;
        };
        let asking = self.tool == PatternEditorTool::Mirror
            && !self.modify_selecting
            && self.pending_points.len() >= 2;
        let line_close = self.tool == PatternEditorTool::Line && self.pending_points.len() >= 3;
        let line_undo = self.tool == PatternEditorTool::Line && self.pending_points.len() >= 2;
        let mut answer = None;
        let mut close_clicked = false;
        let mut undo_clicked = false;
        let paste_question = self.paste_size_question(units);
        let mut paste_choice = None;
        let visuals = ctx.global_style().visuals.clone();
        // Only a prompt with buttons takes the pointer. A text-only prompt
        // lets clicks and hover pass through to the drawing beneath it.
        let has_buttons = paste_question.is_some() || asking || line_close || line_undo;
        egui::Area::new(egui::Id::unique("pattern_editor_command_prompt"))
            .order(spatial_ui_kit::layers::Layer::Floating.order())
            .interactable(has_buttons)
            .pivot(egui::Align2::LEFT_BOTTOM)
            .fixed_pos(canvas.left_bottom() + egui::vec2(14.0, -10.0))
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(visuals.window_fill)
                    .corner_radius(egui::CornerRadius::same(4))
                    .inner_margin(egui::Margin::same(6))
                    .show(ui, |ui| {
                        if let Some(question) = &paste_question {
                            ui.label(egui::RichText::new(question).color(visuals.text_color()));
                            ui.horizontal(|ui| {
                                use paste::ResizeChoice;
                                for (label, choice) in [
                                    ("Resize Shapes", ResizeChoice::Shapes),
                                    ("Resize Tile", ResizeChoice::Tile),
                                    ("Cancel", ResizeChoice::Cancel),
                                ] {
                                    if spatial_ui_kit::row_button::row_button(ui, label).clicked() {
                                        paste_choice = Some(choice);
                                    }
                                }
                            });
                            return;
                        }
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let prompt = if self.typed_value.is_empty() {
                                text.to_owned()
                            } else {
                                format!("{text}  {}", self.typed_value)
                            };
                            ui.label(egui::RichText::new(prompt).color(visuals.text_color()));
                            if asking {
                                if spatial_ui_kit::row_button::row_button(ui, "Yes").clicked() {
                                    answer = Some(true);
                                }
                                if spatial_ui_kit::row_button::row_button(ui, "No").clicked() {
                                    answer = Some(false);
                                }
                            }
                            if line_close {
                                if spatial_ui_kit::row_button::row_button(ui, "Close").clicked() {
                                    close_clicked = true;
                                }
                            }
                            if line_undo {
                                if spatial_ui_kit::row_button::row_button(ui, "Undo").clicked() {
                                    undo_clicked = true;
                                }
                            }
                        });
                    });
            });
        if let Some(choice) = paste_choice {
            self.answer_paste_size(choice, units);
            ctx.request_repaint();
        } else if let Some(erase) = answer {
            self.answer_mirror(erase);
        } else if close_clicked {
            self.close_line_run();
        } else if undo_clicked {
            self.undo_line_segment();
        }
    }

    /// One-line guidance for the armed tool, shown at the editor pane's foot.
    fn tool_hint(&self) -> Option<&'static str> {
        Some(match self.tool {
            PatternEditorTool::Spline => {
                "Spline: choose start, first control, second control, then end."
            }
            PatternEditorTool::Sketch => "Sketch: drag a stroke inside the tile.",
            PatternEditorTool::Arc => self.arc_mode.prompts(),
            PatternEditorTool::Circle => "Circle: Specify center point",
            PatternEditorTool::Point => "Point: click to place a dot inside the tile.",
            _ => return None,
        })
    }

    /// The pattern editor's file commands. Exports use the visible draft.
    pub(super) fn export_menu(&mut self, ui: &mut egui::Ui, host: &dyn HatchHost) {
        use PatternExport::{Dwg, Pat, Svg};
        ui.set_min_width(230.0);
        ui.label(egui::RichText::new("Export the pattern shown here").weak());
        if ui
            .add_enabled(self.can_export(Pat), egui::Button::new(Pat.label()))
            .clicked()
        {
            ui.close();
            self.export_format(ui.ctx(), host, Pat);
        }
        if ui
            .add_enabled(self.can_export(Svg), egui::Button::new(Svg.label()))
            .on_hover_text(
                "One tile with its repeat boundary, true curves, and line types, in millimeters",
            )
            .clicked()
        {
            ui.close();
            self.export_format(ui.ctx(), host, Svg);
        }
        if ui.button(IMPORT_SVG_LABEL).clicked() {
            ui.close();
            self.import_svg_file(ui.ctx());
        }
        // Offered only when the host can write a DWG. A host that cannot
        // leaves the item out rather than greying it.
        if host.can_export_dwg() {
            if ui
                .add_enabled(self.can_export(Dwg), egui::Button::new(Dwg.label()))
                .on_hover_text("One AutoCAD hatch over ten tiles each way, using this pattern")
                .clicked()
            {
                ui.close();
                self.export_format(ui.ctx(), host, Dwg);
            }
            ui.label(
                egui::RichText::new(
                    "DWG: curves become line segments; line types are not carried.",
                )
                .weak()
                .small(),
            );
        }
        ui.separator();
        // The header names DWG, so it shows only when DWG is offered; the
        // tolerance below is for .pat and DWG alike and always shows.
        if host.can_export_dwg() {
            ui.label(egui::RichText::new(".pat and DWG option").weak());
        }
        ui.horizontal(|ui| {
            ui.label("Curve tolerance (mm)")
                .on_hover_text("How closely curves are approximated by straight lines in the file");
            ui.add(egui::DragValue::new(&mut self.chord_tolerance_mm).range(0.001..=10.0));
        });
    }

    pub(super) fn can_export(&self, format: PatternExport) -> bool {
        !self.export_in_progress
            && !self.pending_pat_export
            && (format == PatternExport::Svg || self.resize_invalid_lines.is_empty())
    }

    pub(super) fn export_format(
        &mut self,
        ctx: &egui::Context,
        host: &dyn HatchHost,
        format: PatternExport,
    ) {
        if !self.can_export(format) {
            return;
        }
        match format {
            PatternExport::Pat => self.start_pat_export(ctx, host),
            PatternExport::Svg => self.export_svg(ctx),
            PatternExport::Dwg => self.export_dwg(),
        }
    }

    /// Starts a .pat export, asking first when the file cannot hold the
    /// pattern exactly.
    fn start_pat_export(&mut self, ctx: &egui::Context, host: &dyn HatchHost) {
        let has_loss = self.tile.elements().is_empty()
            || self.tile.elements().iter().any(|element| {
                matches!(
                    element,
                    TileElement::Arc { .. }
                        | TileElement::Spline { .. }
                        | TileElement::Sketch { .. }
                )
            })
            || !validate_exportable(&self.tile, self.tile.width, self.tile.height).is_empty()
            || (0..self.tile.elements().len()).any(|i| !self.tile.style(i).elements.is_empty());
        if has_loss && !self.suppress_lossy_export_warning {
            self.pending_pat_export = true;
        } else {
            self.export_pat(ctx, host);
        }
    }

    /// Draws the editor's side: the tiled preview and its two settings at the
    /// left, the tile canvas at the right. Returns the preview's and the
    /// canvas's rects.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        host: &dyn HatchHost,
        units: TileUnitPreference,
    ) -> (egui::Rect, egui::Rect) {
        self.show_with_host(ui, HostAccess::Shared(host), units)
    }

    /// Draws the editor and lets it ask the host for native clipboard shapes.
    pub fn show_with_clipboard(
        &mut self,
        ui: &mut egui::Ui,
        host: &mut dyn HatchHost,
        units: TileUnitPreference,
    ) -> (egui::Rect, egui::Rect) {
        self.show_with_host(ui, HostAccess::Mutable(host), units)
    }

    fn show_with_host(
        &mut self,
        ui: &mut egui::Ui,
        access: HostAccess<'_>,
        units: TileUnitPreference,
    ) -> (egui::Rect, egui::Rect) {
        let ctx = ui.ctx().clone();
        let request = paste::take_request(&ctx, self.session_id);
        let host_request_taken = request
            .as_ref()
            .is_some_and(paste::PasteRequest::is_host_request);
        if let Some(request) = request {
            self.receive_paste(request);
        }
        let host = access.shared();
        let footer_messages = host.footer_messages();
        self.footer_messages = footer_messages;
        let column_message = footer_messages.then(|| {
            self.sync_hatch_angles(&ctx, host);
            let notice = super::list::current_notice(&ctx);
            self.update_message_selection(false, notice.as_ref()).1
        }).flatten();
        let areas = self.show_pane(ui, host, units, None, false, column_message.as_ref());
        if !Self::command_input_blocked(&ctx)
            && let Some(clipboard) = clipboard::read_paste(&ctx, host_request_taken)
        {
            clipboard.queue(&ctx, self, access);
        }
        areas
    }

    /// Whether a text field had focus this frame or last frame, or a modal,
    /// menu or popup is open, so command keys and right clicks must leave
    /// those alone. The previous frame is remembered because a list rename
    /// takes the focus away on the same frame its Enter key is committed.
    fn command_input_blocked(ctx: &egui::Context) -> bool {
        let stamp = egui::Id::unique("hatch_editor_command_input_blocked");
        let frame = ctx.cumulative_frame_nr();
        let stored = ctx.memory(|memory| memory.data.get_temp::<(bool, bool, bool, u64)>(stamp));
        if let Some((blocked, _, _, last_frame)) = stored
            && last_frame == frame
        {
            return blocked;
        }
        let (last_text, last_popup, last_frame) = match stored {
            Some((_, text, popup, last_frame)) => (text, popup, last_frame),
            None => (false, false, 0),
        };
        let text_now = ctx.egui_wants_keyboard_input() || ctx.text_edit_focused();
        let popup_now = ctx.any_popup_open()
            || spatial_ui_kit::style_list::host_menu_is_open(ctx, super::list::RENAME_KEY)
            || spatial_ui_kit::dropdown::dropdown_owns_escape(ctx)
            || ctx.memory(|memory| memory.top_modal_layer().is_some());
        let recent = last_frame.saturating_add(1) >= frame;
        let blocked = text_now || popup_now || (recent && (last_text || last_popup));
        ctx.memory_mut(|memory| {
            memory
                .data
                .insert_temp(stamp, (blocked, text_now, popup_now, frame));
        });
        blocked
    }

    fn show_pane(
        &mut self,
        ui: &mut egui::Ui,
        host: &dyn HatchHost,
        units: TileUnitPreference,
        catalog: Option<&dyn PatternCatalog>,
        retargets: bool,
        column_message: Option<&(FooterKind, String)>,
    ) -> (egui::Rect, egui::Rect) {
        self.free_line_start_moves = host.free_line_start_moves();
        self.footer_messages = host.footer_messages();
        self.sync_hatch_angles(ui.ctx(), host);
        let weak = ui.visuals().weak_text_color();
        let surface = host.theme().surface;
        let pane_border = pane_border_for(ui, host);
        // The pattern name lives in the list (right-click or F2 to rename).
        let keys_blocked = Self::command_input_blocked(ui.ctx());
        let typed_value_was_nonempty = !self.typed_value.is_empty();
        if self.paste.is_some() {
            if !ui.ctx().text_edit_focused()
                && !ui.ctx().any_popup_open()
                && !spatial_ui_kit::dropdown::dropdown_owns_escape(ui.ctx())
                && ui.ctx().memory(|memory| memory.top_modal_layer().is_none())
                && ui.input_mut(|input| {
                    let redo = input.consume_key(
                        egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                        egui::Key::Z,
                    );
                    let undo = !redo && input.consume_key(egui::Modifiers::COMMAND, egui::Key::Z);
                    undo || input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)
                })
            {
                self.cancel_paste();
            }
        } else if !keys_blocked {
            self.collect_typed_input(ui.ctx());
            let escape = ui.input(|input| input.key_pressed(egui::Key::Escape));
            if escape && self.hatch_help_open && self.hatch_angles.is_some() {
                self.hatch_help_open = false;
            } else if escape && self.selection_box.take().is_some() {
                // One Esc drops the rectangle and keeps the selection.
                self.pending_crossing_since = None;
            } else if escape && !spatial_ui_kit::dropdown::dropdown_owns_escape(ui.ctx()) {
                if self.tool != PatternEditorTool::Select {
                    // One press ends the command and leaves Select armed with
                    // nothing selected, keeping what is already placed.
                    if self.abandon_gesture() {
                        self.after_history_jump();
                    }
                    self.pending_crossing_since = None;
                    self.finish_command();
                } else {
                    if self.abandon_gesture() {
                        self.after_history_jump();
                    }
                    self.cancel_pending_element();
                    self.selected.clear();
                    self.selection_highlight = None;
                    self.modify_selecting = false;
                    self.trim_selecting_edges = false;
                    self.trim_all_edges = false;
                }
                self.pending_crossing_since = None;
            }
            if !spatial_ui_kit::dropdown::dropdown_owns_escape(ui.ctx()) {
                let confirm = ui.input(|input| {
                    input.key_pressed(egui::Key::Enter) || input.key_pressed(egui::Key::Space)
                });
                if confirm && !self.accept_typed_value(units) {
                    self.command_confirm();
                }
                let typed_is_empty = self.typed_value.is_empty();
                if ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Y)) {
                    self.command_letter(true);
                }
                if ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::N))
                    && typed_is_empty
                {
                    self.command_letter(false);
                }
                if ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::C))
                    && typed_is_empty
                {
                    self.command_line_letter(true);
                }
                if ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::U)) {
                    self.command_line_letter(false);
                }
                if ui.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::A)) {
                    self.select_all();
                }
            }
            if !typed_value_was_nonempty
                && self.typed_value.is_empty()
                && ui.input(|input| {
                    input.key_pressed(egui::Key::Delete) || input.key_pressed(egui::Key::Backspace)
                })
            {
                self.delete_selected();
            }
            // Command is Ctrl on Windows and Linux, Cmd on Mac. Redo's Shift
            // form is checked first so Ctrl+Shift+Z is not read as undo.
            let (redo, undo) = ui.input_mut(|input| {
                let redo = input.consume_key(
                    egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                    egui::Key::Z,
                ) || input.consume_key(egui::Modifiers::COMMAND, egui::Key::Y);
                let undo = input.consume_key(egui::Modifiers::COMMAND, egui::Key::Z);
                (redo, undo)
            });
            if redo {
                self.redo();
            } else if undo {
                self.undo();
            }
        }
        let scale = spatial_ui_kit::theme::current_text_scale(ui);
        let total_width = ui.available_width();
        let height = ui.available_height();
        let gap = 14.0 * scale;
        // The preview column keeps the mock's 230; the canvas takes the rest,
        // and never gives up more than its least width.
        let preview_width = (PREVIEW_COLUMN_WIDTH * scale)
            .min((total_width - gap - MIN_CANVAS_WIDTH * scale).max(120.0 * scale))
            .max((120.0 * scale).min(total_width));
        let editor_width = (total_width - gap - preview_width).max(0.0);
        let mut preview_rect = egui::Rect::ZERO;
        let mut canvas_rect = egui::Rect::ZERO;
        let mut hatch_help_anchor = None;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            ui.allocate_ui_with_layout(
                egui::vec2(preview_width, height),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(preview_width);
                    ui.add_space(2.0 * scale);
                    ui.horizontal(|ui| {
                        ui.add_space(6.0 * scale);
                        ui.label(
                            egui::RichText::new("Tiled Pattern Preview")
                                .size(13.7 * scale)
                                .color(weak),
                        );
                    });
                    ui.add_space(4.0 * scale);
                    let size = egui::vec2(preview_width, (preview_width * 0.88).max(80.0));
                    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::drag());
                    preview_rect = rect;
                    self.preview_canvas(ui, host, rect, &response);
                    finish_pane(ui.painter(), rect, surface, pane_border);
                    ui.add_space(10.0 * scale);
                    self.preview_controls(ui, host.line_patterns());
                    hatch_help_anchor = self.hatch_angles_choice(ui);
                    if self.footer_messages
                        && let Some((kind, fingerprint)) = column_message
                    {
                        ui.add_space(if self.hatch_angles.is_some() {
                            6.0
                        } else {
                            14.0
                        });
                        self.column_message_area(ui, host, catalog, retargets, *kind, fingerprint);
                    }
                    self.status_lines(ui, host);
                },
            );
            ui.allocate_ui_with_layout(
                egui::vec2(editor_width, height),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(editor_width);
                    let size = egui::vec2(editor_width, height.max(180.0));
                    let (rect, response) = ui.allocate_exact_size(
                        size,
                        egui::Sense::click_and_drag().union(egui::Sense::drag()),
                    );
                    canvas_rect = rect;
                    let ribbon_style = MiniRibbonStyle::default();
                    let ribbon_top = egui::vec2(2.0, RIBBON_INSET);
                    self.tile_fit_top_inset = ribbon_top.y
                        + ribbon_style.button_height
                        + 2.0 * spatial_ui_kit::ribbon::GAP;
                    self.tile_canvas(ui, host, rect, &response, units);
                    if response.secondary_clicked() && !Self::command_input_blocked(ui.ctx()) {
                        if !self.accept_typed_value(units) {
                            self.command_confirm();
                        }
                    }
                    self.modify_prompt(ui.ctx(), rect, units);
                    if self.modify_prompt_text().is_none()
                        && let Some(hint) = self.tool_hint()
                    {
                        ui.painter().with_clip_rect(rect.shrink(4.0)).text(
                            rect.left_bottom() + egui::vec2(14.0, -10.0),
                            egui::Align2::LEFT_BOTTOM,
                            hint,
                            egui::FontId::proportional(11.0),
                            weak,
                        );
                    }
                    finish_pane(ui.painter(), rect, surface, pane_border);
                    // Drawn after the canvas so it sits on top and takes
                    // the pointer over its own buttons.
                    let ribbon = spatial_ui_kit::mini_ribbon::show_floating(
                        ui,
                        "hatch_editor_mini_ribbon",
                        rect.min + ribbon_top,
                        rect.width() - 2.0 * ribbon_top.x,
                        &self.ribbon_groups(),
                        &ribbon_style,
                        &host.theme().mini_ribbon(),
                        &|painter, ctx, rect, key, color| {
                            host.glyph(painter, ctx, rect, key, color)
                        },
                    );
                    let ribbon_rect = ribbon.rect;
                    for action in ribbon.actions {
                        match action {
                            RibbonAction::Tool(tool) => self.set_tool(tool),
                            RibbonAction::Arc(mode) => {
                                self.cancel_paste();
                                self.arc_mode = mode;
                                self.pending_points.clear();
                            }
                        }
                    }
                    self.ribbon_rect = Some(ribbon_rect);
                },
            );
        });
        if let Some(anchor) = hatch_help_anchor {
            self.show_hatch_help(ui.ctx(), anchor, canvas_rect.left());
        }
        // Closes whatever this frame changed (a sketch stroke, a Line Type
        // pick) as one step. A resize in progress waits for its own end.
        if !self.is_resizing() {
            if self.tile != self.history_base {
                self.close_note_of_made_move();
            }
            self.record_step();
        }
        (preview_rect, canvas_rect)
    }

    /// The editor's own status lines under the preview settings: an error, an
    /// Apply note, untileable lines, and the lossy-export prompt. When the host
    /// asks for footer messages, these all move to the footer and nothing is
    /// drawn here.
    fn status_lines(&mut self, ui: &mut egui::Ui, host: &dyn HatchHost) {
        // The paste prompt and its import notice stay visible even when the
        // footer is showing another message, such as an outside click.
        if let Some(message) = self.paste.as_ref().and_then(|paste| paste.import_message.as_deref()) {
            ui.colored_label(ui.visuals().warn_fg_color, message);
        }
        if self.footer_messages {
            return;
        }
        if let Some(error) = &self.error {
            let ink = if error == INVALID_TYPED_LENGTH_HINT {
                ui.visuals().warn_fg_color
            } else {
                ui.visuals().error_fg_color
            };
            ui.colored_label(ink, error);
        }
        // The note sits directly under the error slot and is styled as a warning
        // rather than an error: the Apply succeeded and this is the one follow-up
        // that did not happen. Rendering it in the error colour would make a
        // successful save look like a failed one.
        if let Some(note) = &self.note {
            ui.colored_label(ui.visuals().warn_fg_color, note);
        }
        if self.hatch_angles.is_some() {
            self.red_line_status(ui);
        } else if !self.resize_invalid_lines.is_empty() {
            ui.colored_label(
                ui.visuals().error_fg_color,
                untileable_lines_message(self.resize_invalid_lines.len()),
            );
        }
        if self.pending_pat_export {
            ui.separator();
            ui.label(PENDING_PAT_TEXT);
            let _ = dont_show_again_box(ui, &mut self.suppress_lossy_export_warning);
            ui.horizontal(|ui| {
                if ui.button(CONTINUE_LABEL).clicked() {
                    self.pending_pat_export = false;
                    self.export_pat(ui.ctx(), host);
                }
                if ui.button(CANCEL_LABEL).clicked() {
                    self.pending_pat_export = false;
                }
            });
        }
        if let Some(view) = self.export_progress_view() {
            ui.weak(view.text);
        }
        if let Some(view) = self.export_result_view() {
            if view.is_error {
                ui.colored_label(ui.visuals().error_fg_color, view.text);
            } else {
                ui.weak(view.text);
            }
        }
    }

    fn tile_canvas(
        &mut self,
        ui: &egui::Ui,
        host: &dyn HatchHost,
        rect: egui::Rect,
        response: &egui::Response,
        units: TileUnitPreference,
    ) {
        let surface = host.theme().surface;
        let painter = ui.painter().with_clip_rect(rect);
        painter.rect_filled(rect, PANE_RADIUS, surface);
        let fit_base = self.resize_origin.as_ref().unwrap_or(&self.tile);
        let (fit_width, fit_height) = (fit_base.width, fit_base.height);
        // Fit below the floating mini-ribbon (when there is one), so it never
        // covers the tile; the canvas itself still runs under the ribbon.
        let mut fit_bounds = rect;
        fit_bounds.min.y = (rect.min.y + self.tile_fit_top_inset).min(rect.max.y - 40.0);
        let fit_rect = fitted_tile_rect(
            fit_bounds,
            fit_width,
            fit_height,
            self.tile_zoom,
            self.tile_pan,
        );
        let fit_rect = self.fit_paste_growth(fit_bounds, fit_rect);
        let growth = self.paste_growth_outline(fit_rect);
        self.mm_per_px = fit_width / f64::from(tile_pitch(fit_rect).x);
        let cursor_look = host.cursor_look();
        self.cursor_pick_reach_mm =
            cursor_look.map(|look| (look.pick_box.max(0.0) as f64 + 0.5) * self.mm_per_px);
        let tile_rect = self
            .resize_origin
            .as_ref()
            .map(|origin| resize_display_rect(fit_rect, origin, &self.tile, self.gesture))
            .unwrap_or(fit_rect);
        // Faint copies of the neighbouring repeats, so lines visibly run on
        // past the tile edge the way they will in the hatch (as in the sketch).
        let pitch = tile_pitch(tile_rect);
        let (w, h) = (pitch.x, pitch.y);
        let reach_x = (((tile_rect.left() - rect.left()).max(rect.right() - tile_rect.right())) / w)
            .ceil()
            .clamp(1.0, 4.0) as i32;
        let reach_y = (((tile_rect.top() - rect.top()).max(rect.bottom() - tile_rect.bottom())) / h)
            .ceil()
            .clamp(1.0, 4.0) as i32;
        let faint = geometry_tone(ui, surface, 0.3);
        for row in -reach_y..=reach_y {
            for col in -reach_x..=reach_x {
                if row == 0 && col == 0 {
                    continue;
                }
                let neighbour = tile_rect.translate(egui::vec2(col as f32 * w, row as f32 * h));
                if !neighbour.intersects(rect) {
                    continue;
                }
                for index in 0..self.tile.elements().len() {
                    draw_styled_element(host, &painter, neighbour, &self.tile, index, faint);
                }
            }
        }
        let border_scale = if growth.is_some() { 0.55 } else { 1.0 };
        tile_border(&painter, tile_rect, border_scale, self.paste.is_none());
        if let Some(outline) = growth {
            tile_border(&painter, outline, 1.0, false);
        }
        if self.paste.is_none()
            && let Some(pos) = response.hover_pos().filter(|_| response.hovered())
        {
            match hit_resize_edge(fit_rect, pos) {
                Some(ResizeEdge::Left | ResizeEdge::Right) => {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal)
                }
                Some(ResizeEdge::Top | ResizeEdge::Bottom) => {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical)
                }
                None => {}
            }
        }
        let modify_preview = self.modify_preview(units);
        let shift_held = ui.input(|input| {
            input.modifiers.shift
                || input.events.iter().any(|event| {
                    matches!(
                        event,
                        egui::Event::PointerButton { modifiers, .. } if modifiers.shift
                    )
                })
        });
        let trim_preview = self.trim_extend_preview(shift_held);
        let trim_preview_extends = match self.tool {
            PatternEditorTool::Extend => !shift_held,
            PatternEditorTool::Trim => shift_held,
            _ => false,
        };
        let fade_originals = modify_preview
            .as_ref()
            .is_some_and(|preview| preview.fade_originals);
        let selected: HashSet<_> = self.selected.iter().copied().collect();
        let sel_style = selection_style(ui.ctx());
        for index in 0..self.tile.elements().len() {
            // The element being dragged by a grip is shown as its preview.
            if self
                .grip_drag
                .as_ref()
                .is_some_and(|drag| drag.index == index)
            {
                continue;
            }
            // Color only for state: an invalid line. Selection is the shared
            // glow/dash effect drawn over the line's own colour.
            let invalid = self.resize_invalid_lines.contains(&index);
            let is_selected = selected.contains(&index);
            let color = if invalid {
                let waiting = ui.visuals().warn_fg_color;
                let cannot_turn = if self.hatch_angles.is_some() {
                    hatch_angles::error_ink(ui)
                } else {
                    ui.visuals().error_fg_color
                };
                self.line_color(index, waiting, cannot_turn)
            } else if fade_originals && is_selected {
                geometry_tone(ui, surface, 0.3)
            } else {
                geometry_color(ui, surface)
            };
            draw_styled_element(host, &painter, tile_rect, &self.tile, index, color);
            if is_selected && (!fade_originals || invalid) {
                draw_selected_element(
                    host,
                    &painter,
                    tile_rect,
                    &self.tile,
                    index,
                    &sel_style,
                );
                // Selected and red: the highlight stays, around a red core.
                if self.hatch_angles.is_some() && invalid {
                    let highlight = sel_style.highlight_color;
                    for (a, b) in host.stroke_segments(&self.tile, index, 0.05) {
                        let at =
                            |p| model_to_screen(tile_rect, self.tile.width, self.tile.height, p);
                        painter.line_segment(
                            [at(a), at(b)],
                            egui::Stroke::new(LINE_WIDTH + 3.0, rgb_to_color32(highlight, 1.0)),
                        );
                    }
                    draw_styled_element(host, &painter, tile_rect, &self.tile, index, color);
                }
            }
        }
        self.draw_angle_proposal(&painter, tile_rect, geometry_tone(ui, surface, 1.0));
        if self.hatch_angles.is_some() {
            for index in &self.resize_invalid_lines {
                if let Some(TileElement::Line { p0, p1 }) = self.tile.elements().get(*index) {
                    let at = |p| model_to_screen(tile_rect, self.tile.width, self.tile.height, p);
                    let ink = self.line_color(
                        *index,
                        ui.visuals().warn_fg_color,
                        hatch_angles::error_ink(ui),
                    );
                    hatch_angles::cannot_repeat_mark(
                        &painter,
                        at(*p0).lerp(at(*p1), 0.5),
                        ink,
                        surface,
                    );
                }
            }
        }
        // Grips of the selected elements, or the live preview of one being moved.
        let grip_colour = rgb_to_color32(sel_style.highlight_color, 1.0);
        if let Some(drag) = &self.grip_drag {
            if let Some(element) = apply_grip(
                &drag.original,
                drag.kind,
                drag.from,
                drag.to,
                self.tile.width,
                self.tile.height,
            )
            .or_else(|| Some(drag.original.clone()))
            {
                draw_element(
                    &painter.with_clip_rect(rect),
                    tile_rect,
                    self.tile.width,
                    self.tile.height,
                    &element,
                    grip_colour.gamma_multiply(0.4),
                );
                for piece in crate::model::editor::clip::clip_to_tile(
                    &element,
                    self.tile.width,
                    self.tile.height,
                ) {
                    draw_element(
                        &painter.with_clip_rect(rect),
                        tile_rect,
                        self.tile.width,
                        self.tile.height,
                        &piece,
                        grip_colour,
                    );
                }
            }
        }
        if self.tool == PatternEditorTool::Select && self.paste.is_none() {
            for &index in &self.selected {
                let Some(element) = self.tile.elements().get(index) else {
                    continue;
                };
                for (_, at) in element_grips(element) {
                    let centre = model_to_screen(tile_rect, self.tile.width, self.tile.height, at);
                    let square = egui::Rect::from_center_size(centre, egui::vec2(9.0, 9.0));
                    painter.rect_filled(square, 1.0, surface);
                    painter.rect_stroke(
                        square,
                        1.0,
                        egui::Stroke::new(1.5, grip_colour),
                        egui::StrokeKind::Inside,
                    );
                }
            }
        }
        if self.paste.is_none()
            && let Some(pos) = response.hover_pos().filter(|_| response.hovered())
        {
            if self.grip_at(tile_rect, pos).is_some() || self.grip_drag.is_some() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
            }
        }
        if cursor_look.is_none()
            && let Some(pos) = response.hover_pos().filter(|_| response.hovered())
        {
            let over_edge = self.paste.is_none() && hit_resize_edge(fit_rect, pos).is_some();
            let over_grip = self.paste.is_none()
                && (self.grip_at(tile_rect, pos).is_some() || self.grip_drag.is_some());
            if !over_edge && !over_grip && !self.is_resizing() {
                if self.selection_box.is_some() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
                } else if self.wants_pickbox() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::None);
                    let square = egui::Rect::from_center_size(pos, egui::vec2(9.0, 9.0));
                    painter.rect_stroke(
                        square,
                        0.0,
                        egui::Stroke::new(1.0, ui.visuals().strong_text_color()),
                        egui::StrokeKind::Middle,
                    );
                } else if self.paste.is_some() || self.is_drawing_tool()
                    || (self.is_pick_modify_tool() && !self.modify_selecting)
                {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
                }
            }
        }
        if let Some(preview) = &modify_preview {
            let preview_colour = geometry_color(ui, surface);
            if let Some(guide) = preview.guide {
                let at = |p| model_to_screen(tile_rect, self.tile.width, self.tile.height, p);
                painter.extend(egui::Shape::dashed_line(
                    &[at(guide[0]), at(guide[1])],
                    egui::Stroke::new(LINE_WIDTH, preview_colour),
                    6.0,
                    4.0,
                ));
            }
            for piece in &preview.pieces {
                draw_element(
                    &painter.with_clip_rect(rect),
                    tile_rect,
                    self.tile.width,
                    self.tile.height,
                    piece,
                    preview_colour,
                );
            }
        }
        if let Some(piece) = &trim_preview {
            let colour = if trim_preview_extends {
                geometry_color(ui, surface)
            } else {
                geometry_tone(ui, surface, 0.3)
            };
            draw_element(
                &painter.with_clip_rect(rect),
                tile_rect,
                self.tile.width,
                self.tile.height,
                piece,
                colour,
            );
        }
        if let Some(point) = self.hover_point {
            if let Some(candidate) = self.pending_element_preview(point, units) {
                let old_point_count = self.tile.boundary_points().len();
                let mut candidate_tile = self.tile.clone();
                // What would actually be committed: the part inside the tile.
                let pieces = crate::model::editor::clip::clip_to_tile(
                    &candidate,
                    self.tile.width,
                    self.tile.height,
                );
                let mut all_fit = !pieces.is_empty();
                for piece in pieces {
                    all_fit &= candidate_tile.try_add(piece).is_ok();
                }
                let candidate_points = if all_fit {
                    candidate_tile
                        .boundary_points()
                        .into_iter()
                        .skip(old_point_count)
                        .collect::<Vec<_>>()
                } else {
                    Vec::new()
                };
                if candidate_points.iter().any(|snap| !snap.is_continuation) {
                    let crossing_since =
                        *self.pending_crossing_since.get_or_insert_with(Instant::now);
                    let delayed = crossing_since.elapsed() >= BOUNDARY_DOT_DELAY;
                    if !delayed {
                        ui.ctx()
                            .request_repaint_after(BOUNDARY_DOT_DELAY - crossing_since.elapsed());
                    }
                    for snap in candidate_points {
                        if self.boundary_hints && (!snap.is_continuation || delayed) {
                            let p = model_to_screen(
                                tile_rect,
                                self.tile.width,
                                self.tile.height,
                                snap.point,
                            );
                            let dot = if snap.is_continuation {
                                BOUNDARY_DOT_COLOR.gamma_multiply(0.5)
                            } else {
                                BOUNDARY_DOT_COLOR
                            };
                            glow_dot(&painter, p, BOUNDARY_DOT_RADIUS, dot, 0.5);
                        }
                    }
                } else {
                    self.pending_crossing_since = None;
                }
                // The whole thing faintly, so the user sees what they are
                // drawing even where it leaves the tile; the part that will be
                // kept, in full strength.
                let colour = if candidate_tile.elements().len() > self.tile.elements().len() {
                    ui.visuals().weak_text_color()
                } else {
                    ui.visuals().error_fg_color
                };
                draw_element(
                    &painter.with_clip_rect(rect),
                    tile_rect,
                    self.tile.width,
                    self.tile.height,
                    &candidate,
                    colour.gamma_multiply(0.35),
                );
                for piece in crate::model::editor::clip::clip_to_tile(
                    &candidate,
                    self.tile.width,
                    self.tile.height,
                ) {
                    draw_element(
                        &painter.with_clip_rect(rect),
                        tile_rect,
                        self.tile.width,
                        self.tile.height,
                        &piece,
                        colour,
                    );
                }
            } else {
                self.pending_crossing_since = None;
            }
        } else {
            self.pending_crossing_since = None;
        }
        if self.boundary_hints {
            let now = Instant::now();
            for (index, snap) in self.tile.boundary_points().iter().enumerate() {
                let ready_at = self.continuation_ready_at.get(index).copied().flatten();
                let visible = !snap.is_continuation || ready_at.is_some_and(|at| now >= at);
                if !visible {
                    if let Some(at) = ready_at {
                        ui.ctx()
                            .request_repaint_after(at.saturating_duration_since(now));
                    }
                }
                if visible {
                    let p =
                        model_to_screen(tile_rect, self.tile.width, self.tile.height, snap.point);
                    glow_dot(&painter, p, BOUNDARY_DOT_RADIUS, BOUNDARY_DOT_COLOR, 0.5);
                }
            }
        }
        if self.assists.grid_snap {
            let step = self.grid_spacing();
            let dot = geometry_tone(ui, surface, 0.35);
            let (mut x, mut ix) = (0.0, 0);
            while x <= self.tile.width + 1e-9 && ix < 200 {
                let (mut y, mut iy) = (0.0, 0);
                while y <= self.tile.height + 1e-9 && iy < 200 {
                    let p = model_to_screen(
                        tile_rect,
                        self.tile.width,
                        self.tile.height,
                        Coordinate::new(x, y),
                    );
                    painter.circle_filled(p, 1.0, dot);
                    y += step;
                    iy += 1;
                }
                x += step;
                ix += 1;
            }
        }
        let assist_rect = self.assist_toolbar(ui.ctx(), host, rect);
        self.show_angle_note(ui.ctx(), &painter, rect, tile_rect);
        for &placed in &self.pending_points {
            let at = model_to_screen(tile_rect, self.tile.width, self.tile.height, placed);
            painter.circle_filled(at, 3.0, ui.visuals().weak_text_color());
        }
        let hover_pos = response.hover_pos();
        self.hover_point = if response.hovered() {
            hover_pos.and_then(|pos| {
                (rect.contains(pos)
                    && (tile_rect.contains(pos)
                        || self.is_drawing_tool()
                        || self.is_modify_tool()
                        || self.tool == PatternEditorTool::Select))
                    .then(|| screen_to_model(tile_rect, self.tile.width, self.tile.height, pos))
            })
        } else {
            None
        };
        if self.tool == PatternEditorTool::Rotate
            && self.pending_points.len() == 1
            && let (Some(base), Some(hover)) = (self.pending_points.first(), self.hover_point)
        {
            let length = base.distance_to(&hover);
            if length > 1e-9 {
                self.last_rotation_guide_length = length;
            }
        }
        if let Some(boxed) = self.selection_box.as_mut()
            && !boxed.dragging
            && let Some(hover) = self.hover_point
        {
            boxed.end = hover;
        }
        if let Some(boxed) = self.selection_box.as_ref() {
            let area = selection_box_area(boxed.start, boxed.end);
            if area.width() > 1e-9 && area.height() > 1e-9 {
                let crossing = boxed.end.x() < boxed.start.x();
                let colors = host.selection_box_colors(ui);
                let (outline, fill) = if crossing { colors[1] } else { colors[0] };
                let a = model_to_screen(
                    tile_rect,
                    self.tile.width,
                    self.tile.height,
                    Coordinate::new(area.min.x(), area.min.y()),
                );
                let b = model_to_screen(
                    tile_rect,
                    self.tile.width,
                    self.tile.height,
                    Coordinate::new(area.max.x(), area.max.y()),
                );
                let screen_area = egui::Rect::from_two_pos(a, b);
                painter.rect_filled(screen_area, 0.0, fill);
                if crossing {
                    let corners = [
                        screen_area.left_top(),
                        screen_area.right_top(),
                        screen_area.right_bottom(),
                        screen_area.left_bottom(),
                        screen_area.left_top(),
                    ];
                    painter.extend(egui::Shape::dashed_line(
                        &corners,
                        egui::Stroke::new(1.0, outline),
                        6.0,
                        4.0,
                    ));
                } else {
                    painter.rect_stroke(
                        screen_area,
                        0.0,
                        egui::Stroke::new(1.0, outline),
                        egui::StrokeKind::Middle,
                    );
                }
            }
        }
        if let Some(hover) = self.hover_point.filter(|_| self.paste.is_some()) {
            self.draw_paste(
                &painter,
                tile_rect,
                growth.unwrap_or(tile_rect),
                hover,
                geometry_color(ui, surface),
            );
        }
        // Object snap preview: a marker where the cursor will land when snap
        // moves it (onto a pink boundary dot, a tile edge, ...). A tool asking
        // for objects does not snap: AutoCAD snaps only when asking for points.
        if let Some(hover) = self
            .hover_point
            .filter(|_| self.paste.is_none() && self.assists.object_snap && !self.wants_pickbox())
        {
            let snapped = self.assist_point(hover);
            if (snapped.x() - hover.x()).hypot(snapped.y() - hover.y()) > 1e-9 {
                let at = model_to_screen(tile_rect, self.tile.width, self.tile.height, snapped);
                let marker = egui::Rect::from_center_size(at, egui::vec2(12.0, 12.0));
                painter.rect_stroke(
                    marker,
                    1.0,
                    egui::Stroke::new(2.0, BOUNDARY_DOT_COLOR),
                    egui::StrokeKind::Middle,
                );
            }
        }
        if let Some(look) = cursor_look {
            self.draw_cursor_look(
                ui,
                &painter,
                rect,
                response,
                fit_rect,
                tile_rect,
                surface,
                look,
                assist_rect,
            );
        }
        if response.hovered() {
            let scroll = ui.input(|input| input.smooth_scroll_delta.y);
            if scroll.abs() > 0.0 {
                let fit_ratio = self.paste_growth_size().map_or(1.0, |(width, height)| {
                    tile_fit_scale(fit_bounds, width, height)
                        / tile_fit_scale(fit_bounds, fit_width, fit_height)
                });
                self.tile_zoom = (self.tile_zoom * (1.0 + scroll * 0.001))
                    .clamp(0.25 * fit_ratio, 8.0 * fit_ratio);
            }
        }
        if self.paste.is_some() {
            if response.clicked_by(egui::PointerButton::Primary)
                && let Some(pos) = response.interact_pointer_pos().filter(|pos| rect.contains(*pos))
                && !ui.ctx().layer_id_at(pos).is_some_and(|layer| layer != ui.layer_id())
            {
                self.click_tile(screen_to_model(tile_rect, self.tile.width, self.tile.height, pos));
                if self.paste.is_none()
                    && let Some(outline) = growth
                {
                    self.rebase_paste_view(fit_bounds, outline);
                }
                ui.ctx().request_repaint();
            }
            if response.dragged_by(egui::PointerButton::Middle) {
                self.tile_pan += response.drag_delta();
            }
            return;
        }
        if let Some(pos) = response.interact_pointer_pos() {
            let finishing_box = self
                .selection_box
                .as_ref()
                .is_some_and(|boxed| !boxed.dragging);
            let grip_here = self.grip_at(tile_rect, pos).is_some();
            let shift_on_grip = shift_held && self.tool == PatternEditorTool::Select && grip_here;
            if response.clicked()
                && rect.contains(pos)
                && (tile_rect.contains(pos)
                    || self.is_drawing_tool()
                    || self.tool == PatternEditorTool::Select
                    || self.is_modify_tool())
                && (finishing_box
                    || shift_on_grip
                    || (!grip_here && hit_resize_edge(fit_rect, pos).is_none()))
                && !ui
                    .ctx()
                    .layer_id_at(pos)
                    .is_some_and(|layer| layer != ui.layer_id())
            {
                self.click_tile_with_shift(
                    screen_to_model(tile_rect, self.tile.width, self.tile.height, pos),
                    shift_held,
                );
            }
            if response.drag_started_by(egui::PointerButton::Primary) && rect.contains(pos) {
                let pressed = ui
                    .input(|input| input.pointer.press_origin())
                    .unwrap_or(pos);
                if self.tool == PatternEditorTool::Sketch
                    && (tile_rect.contains(pressed) || rect.contains(pressed))
                {
                    self.pending_points = vec![screen_to_model(
                        tile_rect,
                        self.tile.width,
                        self.tile.height,
                        pressed,
                    )];
                } else if self.selection_box.is_none() {
                    if let Some((index, kind)) = self.grip_at(tile_rect, pressed) {
                        // A press on a grip never falls through to the edge
                        // resize handle; Shift suppresses the grip drag only.
                        if !shift_held
                            && let Some(original) = self.tile.elements().get(index).cloned()
                        {
                            let at = screen_to_model(
                                tile_rect,
                                self.tile.width,
                                self.tile.height,
                                pressed,
                            );
                            // Start from the grip's own position, not the
                            // pointer's, so the element does not jump.
                            let grip_at = element_grips(&original)
                                .into_iter()
                                .find(|(k, _)| *k == kind)
                                .map_or(at, |(_, p)| p);
                            self.grip_drag = Some(GripDrag {
                                index,
                                kind,
                                original,
                                from: grip_at,
                                to: grip_at,
                            });
                        }
                    } else if let Some(edge) = hit_resize_edge(fit_rect, pressed) {
                        self.begin_resize(edge);
                    } else if self.tool_uses_selection_box()
                        && rect.contains(pressed)
                        && !ui
                            .ctx()
                            .layer_id_at(pressed)
                            .is_some_and(|layer| layer != ui.layer_id())
                    {
                        let start =
                            screen_to_model(tile_rect, self.tile.width, self.tile.height, pressed);
                        if self.pick_element_at(start).is_none() {
                            self.start_selection_box(start, true);
                        }
                    }
                }
            }
            if let Some(boxed) = self.selection_box.as_mut()
                && boxed.dragging
                && response.dragged_by(egui::PointerButton::Primary)
            {
                boxed.end = screen_to_model(tile_rect, self.tile.width, self.tile.height, pos);
            }
            if self
                .selection_box
                .as_ref()
                .is_some_and(|boxed| boxed.dragging)
                && response.drag_stopped_by(egui::PointerButton::Primary)
            {
                let end = screen_to_model(tile_rect, self.tile.width, self.tile.height, pos);
                self.drop_angle_note();
                let before = self.hatch_angles.map(|_| self.tile.clone());
                self.finish_selection_box(end, shift_held);
                let changed = self.tile != self.history_base;
                self.record_step();
                if let Some(before) = before.filter(|_| changed)
                    && !matches!(
                        self.tool,
                        PatternEditorTool::Trim | PatternEditorTool::Extend
                    )
                {
                    self.angles_after_edit(&before);
                }
            }
            if self.grip_drag.is_some() {
                if response.dragged() {
                    let model = screen_to_model(tile_rect, self.tile.width, self.tile.height, pos);
                    let snapped = self.assist_point(model);
                    if let Some(drag) = self.grip_drag.as_mut() {
                        drag.to = snapped;
                    }
                }
                if response.drag_stopped() {
                    self.finish_grip_drag();
                }
            }
            if self.tool == PatternEditorTool::Sketch && !self.is_resizing() {
                if response.dragged_by(egui::PointerButton::Primary)
                    && !self.pending_points.is_empty()
                {
                    let clamped = pos.clamp(rect.min, rect.max);
                    let point =
                        screen_to_model(tile_rect, self.tile.width, self.tile.height, clamped);
                    if self.pending_points.last().is_none_or(|last| {
                        (point.x() - last.x()).hypot(point.y() - last.y())
                            > self.tile.width.max(self.tile.height) * 0.001
                    }) {
                        self.pending_points.push(point);
                    }
                }
                if response.drag_stopped_by(egui::PointerButton::Primary)
                    && self.pending_points.len() >= 2
                {
                    let points = std::mem::take(&mut self.pending_points);
                    self.add_element(TileElement::Sketch { points });
                }
            }
            if response.dragged_by(egui::PointerButton::Middle) {
                self.tile_pan += response.drag_delta();
            }
            if self.is_resizing() && response.dragged() {
                let Some(origin) = self.resize_origin.as_ref() else {
                    return;
                };
                let origin_rect = fit_rect;
                let model = screen_to_model(origin_rect, origin.width, origin.height, pos);
                let target = match self.gesture {
                    PointerGesture::Resize(ResizeEdge::Left) => origin.width - model.x(),
                    PointerGesture::Resize(ResizeEdge::Right) => model.x(),
                    PointerGesture::Resize(ResizeEdge::Top) => model.y(),
                    PointerGesture::Resize(ResizeEdge::Bottom) => origin.height - model.y(),
                    _ => return,
                };
                self.update_resize(target, units);
            }
            if response.drag_stopped() {
                self.finish_resize();
            }
        }
    }

    /// Draws the host's AutoCAD-style cursor in the drawing area. Leaves the
    /// normal arrow over floating bars and today's icons over grips and edges.
    #[allow(clippy::too_many_arguments)]
    fn draw_cursor_look(
        &self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        rect: egui::Rect,
        response: &egui::Response,
        fit_rect: egui::Rect,
        tile_rect: egui::Rect,
        surface: egui::Color32,
        look: CursorLook,
        assist_rect: egui::Rect,
    ) {
        let Some(pos) = response.hover_pos().filter(|_| response.hovered()) else {
            return;
        };
        if !rect.contains(pos) {
            return;
        }
        if self.grip_drag.is_some() || self.is_resizing() {
            return;
        }
        let over_floating = assist_rect.contains(pos)
            || self.ribbon_rect.is_some_and(|ribbon| ribbon.contains(pos))
            || ui
                .ctx()
                .layer_id_at(pos)
                .is_some_and(|layer| layer != ui.layer_id());
        if over_floating {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Default);
            return;
        }
        let over_edge = self.paste.is_none() && hit_resize_edge(fit_rect, pos).is_some();
        let over_grip = self.paste.is_none() && self.grip_at(tile_rect, pos).is_some();
        if over_edge || over_grip {
            return;
        }
        let Some(mode) = self.cursor_look_mode() else {
            return;
        };
        let x_color = cursor_look_color(ui, surface, look.x);
        let y_color = cursor_look_color(ui, surface, look.y);
        let pick_box_color = cursor_look_color(ui, surface, look.pick_box_color);
        // On the snapped point when a snap holds the cursor, as the drawn
        // line is. A pickbox asks for objects, so its cursor stays raw.
        let pos = if self.wants_pickbox() {
            pos
        } else {
            match self.hover_point {
                Some(hover) => {
                    let snapped = if self.tool == PatternEditorTool::Line
                        && let Some(start) = self.pending_points.last().copied()
                    {
                        let start_free = self.pending_start_free && self.pending_points.len() == 1;
                        self.line_start_and_end(start, hover, start_free).1
                    } else {
                        self.assist_point(hover)
                    };
                    if (snapped.x() - hover.x()).abs() > 1e-9
                        || (snapped.y() - hover.y()).abs() > 1e-9
                    {
                        model_to_screen(tile_rect, self.tile.width, self.tile.height, snapped)
                    } else {
                        pos
                    }
                }
                None => pos,
            }
        };
        let ppp = ui.ctx().pixels_per_point();
        let snap_px = |value: f32| (value * ppp).round() / ppp;
        let floor_px = |value: f32| (value * ppp).floor() / ppp;
        let ceil_px = |value: f32| (value * ppp).ceil() / ppp;
        let center = egui::pos2(snap_px(pos.x), snap_px(pos.y));
        let size = (look.size_percent / 100.0).clamp(0.0, 1.0);
        let half_w = rect.width() * size * 0.5;
        let half_h = rect.height() * size * 0.5;
        let box_side = (2.0 * look.pick_box.max(0.0) + 1.0).max(1.0);
        let box_half = box_side * 0.5;
        let stroke_x = egui::Stroke::new(1.0, x_color);
        let stroke_y = egui::Stroke::new(1.0, y_color);
        let cursor_painter = painter.with_clip_rect(rect);
        let horizontal = |left: f32, right: f32, y: f32| {
            let left = snap_px(left);
            let right = snap_px(right);
            if right > left {
                cursor_painter.hline(left..=right, y, stroke_x);
            }
        };
        let vertical = |x: f32, top: f32, bottom: f32| {
            let top = snap_px(top);
            let bottom = snap_px(bottom);
            if bottom > top {
                cursor_painter.vline(x, top..=bottom, stroke_y);
            }
        };
        let box_rect = egui::Rect::from_center_size(center, egui::vec2(box_side, box_side));
        let draw_box = || {
            cursor_painter.rect_stroke(
                box_rect,
                0.0,
                egui::Stroke::new(1.0, pick_box_color),
                egui::StrokeKind::Middle,
            );
        };
        ui.ctx().set_cursor_icon(egui::CursorIcon::None);
        match mode {
            CursorLookMode::CrosshairWithBox => {
                horizontal(center.x - half_w, floor_px(center.x - box_half), center.y);
                horizontal(ceil_px(center.x + box_half), center.x + half_w, center.y);
                vertical(center.x, center.y - half_h, floor_px(center.y - box_half));
                vertical(center.x, ceil_px(center.y + box_half), center.y + half_h);
                draw_box();
            }
            CursorLookMode::Crosshair => {
                horizontal(center.x - half_w, center.x + half_w, center.y);
                vertical(center.x, center.y - half_h, center.y + half_h);
            }
            CursorLookMode::PickBox => draw_box(),
        }
    }

    fn preview_canvas(
        &mut self,
        ui: &egui::Ui,
        host: &dyn HatchHost,
        rect: egui::Rect,
        response: &egui::Response,
    ) {
        let surface = host.theme().surface;
        let painter = ui.painter().with_clip_rect(rect);
        painter.rect_filled(rect, PANE_RADIUS, surface);
        let tile = self.preview_tile();
        let min_zoom = preview_min_zoom(rect.size(), tile);
        let scale = preview_cell_scale(rect.size(), tile, self.preview_zoom);
        let w = tile.width as f32 * scale;
        let h = tile.height as f32 * scale;
        let pan = egui::vec2(
            self.preview_pan.x.rem_euclid(w),
            self.preview_pan.y.rem_euclid(h),
        );
        let origin = rect.center() + pan;
        let columns = (rect.width() / w).ceil() as i32 + 2;
        let rows = (rect.height() / h).ceil() as i32 + 2;
        let cell_at = |col: i32, row: i32| {
            egui::Rect::from_min_size(
                origin + egui::vec2(col as f32 * w - w / 2.0, row as f32 * h - h / 2.0),
                egui::vec2(w, h),
            )
        };
        let color = geometry_tone(ui, surface, 0.6);
        // A curve that cannot repeat must not be shown as copied tiles: draw
        // the hatch's own lines, as Hatch Angles does.
        let curve_cannot_repeat = self.resize_invalid_lines.iter().any(|&index| {
            !matches!(
                tile.elements().get(index),
                None | Some(TileElement::Line { .. })
            )
        });
        if self.hatch_angles.is_some() || curve_cannot_repeat {
            self.draw_true_preview_inks(
                &painter,
                rect,
                cell_at(0, 0),
                color,
                ui.visuals().warn_fg_color,
                hatch_angles::error_ink(ui),
            );
        } else {
            for row in -rows..=rows {
                for col in -columns..=columns {
                    let cell = cell_at(col, row);
                    if !cell.intersects(rect) {
                        continue;
                    }
                    for index in 0..tile.elements().len() {
                        draw_styled_element(host, &painter, cell, tile, index, color);
                    }
                }
            }
        }
        // One dashed box marks a single repeat; the rest of the field is the
        // pattern as it will hatch, with no seams drawn into it.
        tile_border(&painter, cell_at(0, 0), 0.6, false);
        self.preview_zoom = preview_wheel_zoom(self.preview_zoom, 0.0, min_zoom);
        if response.dragged() {
            self.preview_pan += response.drag_delta();
        } else if response.hovered() {
            let scroll = ui.input(|input| input.smooth_scroll_delta.y);
            if scroll.abs() > 0.0 {
                self.preview_zoom = preview_wheel_zoom(self.preview_zoom, scroll, min_zoom);
            }
        }
    }

    /// Writes the tile as an SVG. Unlike `.pat` there is no direction rule and
    /// no lossy conversion (curves and line types survive), so this needs no
    /// validation or warning, only a name for the title and file.
    fn export_svg(&mut self, ctx: &egui::Context) {
        let name = self.name.trim().to_owned();
        if name.is_empty() {
            self.error = Some("Enter a pattern name before exporting".into());
            return;
        }
        let mut file_name = name.replace(['\\', '/', ':', '*', '?', '"', '<', '>', '|'], "_");
        if !file_name.to_ascii_lowercase().ends_with(".svg") {
            file_name.push_str(".svg");
        }
        let Some(path) = rfd::FileDialog::new()
            .add_filter("SVG drawing", &["svg"])
            .set_file_name(&file_name)
            .save_file()
        else {
            return;
        };
        let tile = self.tile.clone();
        let result_id = pat_export_result_id(self.session_id);
        let repaint_ctx = ctx.clone();
        self.export_in_progress = true;
        self.export_kind = "SVG";
        self.export_message = None;
        // One tile, so the text is built on the thread only to keep the file
        // write and the build together; there is nothing to partition.
        std::thread::spawn(move || {
            let result = std::fs::write(&path, crate::model::editor::tile_to_svg(&tile, &name))
                .map(|()| path.display().to_string())
                .map_err(|error| format!("Could not write the SVG file: {error}"));
            repaint_ctx.data_mut(|data| {
                data.insert_temp(result_id, result);
            });
            repaint_ctx.request_repaint();
        });
    }

    /// Asks for a file, then hands the export to the app. The app compiles the
    /// tile and writes the DWG off the UI thread; the one-line loss note lives
    /// in the export menu.
    fn export_dwg(&mut self) {
        let Some(name) = self.dwg_export_name() else {
            return;
        };
        let mut file_name = name.replace(['\\', '/', ':', '*', '?', '"', '<', '>', '|'], "_");
        if !file_name.to_ascii_lowercase().ends_with(".dwg") {
            file_name.push_str(".dwg");
        }
        let Some(path) = rfd::FileDialog::new()
            .add_filter("AutoCAD drawing", &["dwg"])
            .set_file_name(&file_name)
            .save_file()
        else {
            return;
        };
        self.export_in_progress = true;
        self.export_kind = "DWG";
        self.export_message = None;
        let event = self.dwg_event(name, path);
        self.pending_events.push(event);
    }

    /// The name a DWG export writes under. `None` sets the error the user
    /// sees when the tile cannot be exported yet.
    fn dwg_export_name(&mut self) -> Option<String> {
        self.resize_invalid_lines =
            validate_exportable(&self.tile, self.tile.width, self.tile.height);
        if !self.resize_invalid_lines.is_empty() {
            self.error =
                Some("Fix the red lines first: they can't repeat cleanly across the tile".into());
            return None;
        }
        let name = self.name.trim().to_owned();
        if name.is_empty() {
            self.error = Some("Enter a pattern name before exporting".into());
            return None;
        }
        if self.tile.elements().is_empty() {
            self.error = Some("Draw something in the tile before exporting".into());
            return None;
        }
        Some(name)
    }

    /// The event that asks the app to write this tile as a DWG at `path`.
    fn dwg_event(&self, name: String, path: PathBuf) -> HatchEvent {
        HatchEvent::ExportDwg {
            name,
            tile: self.tile.clone(),
            chord_tolerance_mm: self.chord_tolerance_mm,
            path,
        }
    }

    fn export_pat(&mut self, ctx: &egui::Context, host: &dyn HatchHost) {
        self.resize_invalid_lines =
            validate_exportable(&self.tile, self.tile.width, self.tile.height);
        if !self.resize_invalid_lines.is_empty() {
            self.error =
                Some("Fix the red lines first: they can't repeat cleanly across the tile".into());
            return;
        }
        let name = self.name.trim();
        if name.is_empty() || name.chars().any(|ch| matches!(ch, ',' | '\r' | '\n')) {
            self.error = Some("Enter a pattern name without commas or line breaks".into());
            return;
        }
        let mut file_name = name.replace(['\\', '/', ':', '*', '?', '"', '<', '>', '|'], "_");
        if !file_name.to_ascii_lowercase().ends_with(".pat") {
            file_name.push_str(".pat");
        }
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Hatch pattern", &["pat"])
            .set_file_name(&file_name)
            .save_file()
        else {
            return;
        };
        let tile = self.tile.clone();
        let name = name.to_string();
        let tolerance = self.chord_tolerance_mm;
        let session_id = self.session_id;
        let result_id = pat_export_result_id(session_id);
        let repaint_ctx = ctx.clone();
        let description = host.pat_description().to_owned();
        let unit = host.pattern_unit();
        let comments = host.pat_comments(&tile, tolerance);
        self.export_in_progress = true;
        self.export_kind = "PAT";
        self.export_message = None;
        std::thread::spawn(move || {
            let text = pat_text_for_export(
                &tile,
                &name,
                tolerance,
                &description,
                unit,
                comments.as_deref(),
            );
            let result = std::fs::write(&path, text)
                .map(|()| path.display().to_string())
                .map_err(|error| format!("Could not write the PAT file: {error}"));
            repaint_ctx.data_mut(|data| {
                data.insert_temp(result_id, result);
            });
            repaint_ctx.request_repaint();
        });
    }

    /// Updates the recency of every active message source and returns the
    /// newest footer message and the newest left-column message, each with its
    /// fingerprint. The two places choose independently from the same order.
    fn update_message_selection(
        &mut self,
        retargets: bool,
        list_notice: Option<&Result<String, String>>,
    ) -> (Option<(FooterKind, String)>, Option<(FooterKind, String)>) {
        let error_fp = self.error.clone();
        let mut note_fp = self.note.clone();
        let paste_note = note_fp.as_deref().is_some_and(|text| text.starts_with(paste::RESULT_PREFIX));
        let copy_view = self.copy_notice_view(retargets);
        let copy_has_actions = copy_view
            .as_ref()
            .is_some_and(|view| view.actions != CopyNoticeActions::None);
        let copy_fp = copy_view.map(|view| view.fingerprint());
        let list_fp = list_notice.map(|notice| match notice {
            Ok(text) => format!("ok:{text}"),
            Err(text) => format!("err:{text}"),
        });
        let angle_fp = self.angle_note_view().map(|view| {
            format!(
                "{}|{}|{}|{}",
                view.text, view.labels[0], view.labels[1], view.proposal
            )
        });
        let red_fp = if self.hatch_angles.is_some() {
            self.red_line_view().map(|view| {
                format!(
                    "{}|{:?}|{:?}|{:?}",
                    view.text, view.turn, view.action, self.resize_invalid_lines
                )
            })
        } else {
            None
        };
        let untileable_fp = if self.hatch_angles.is_none() && !self.resize_invalid_lines.is_empty()
        {
            Some(untileable_lines_message(self.resize_invalid_lines.len()))
        } else {
            None
        };
        let export_fp = self
            .export_view()
            .map(|view| format!("{}|{}", view.is_error, view.text));
        let pending_fp = self
            .pending_pat_export
            .then(|| PENDING_PAT_TEXT.to_string());
        let footer = &mut self.footer;
        let mut next = footer.next_seq;
        footer.error.touch(error_fp, &mut next);
        if !paste_note {
            footer.note.touch(note_fp.take(), &mut next);
        }
        footer.copy.touch(copy_fp, &mut next);
        footer.list.touch(list_fp, &mut next);
        footer.red_line.touch(red_fp, &mut next);
        footer.untileable.touch(untileable_fp, &mut next);
        footer.angle.touch(angle_fp, &mut next);
        footer.export.touch(export_fp, &mut next);
        footer.pending_pat.touch(pending_fp, &mut next);
        if paste_note {
            // A batch may create a repeat warning and report losses together.
            // Show what landed first so a partial paste is never silent.
            footer.note.touch(note_fp, &mut next);
        }
        footer.next_seq = next;
        let red_now = footer.red_line.fingerprint.clone();
        if footer.dismissed_red.as_deref() != red_now.as_deref() {
            footer.dismissed_red = None;
        }
        let untileable_now = footer.untileable.fingerprint.clone();
        if footer.dismissed_untileable.as_deref() != untileable_now.as_deref() {
            footer.dismissed_untileable = None;
        }
        let red_suppressed = footer.dismissed_red.is_some()
            && footer.dismissed_red.as_deref() == footer.red_line.fingerprint.as_deref();
        let untileable_suppressed = footer.dismissed_untileable.is_some()
            && footer.dismissed_untileable.as_deref() == footer.untileable.fingerprint.as_deref();
        let mut footer_best: Option<(FooterKind, String, u64)> = None;
        let mut column_best: Option<(FooterKind, String, u64)> = None;
        let consider = |best: &mut Option<(FooterKind, String, u64)>,
                        kind: FooterKind,
                        slot: &FooterSlot,
                        suppressed: bool| {
            if suppressed {
                return;
            }
            if let Some((fp, seq)) = slot.active()
                && best.as_ref().is_none_or(|(_, _, top)| seq > *top)
            {
                *best = Some((kind, fp.to_owned(), seq));
            }
        };
        consider(&mut footer_best, FooterKind::Error, &footer.error, false);
        consider(&mut footer_best, FooterKind::Note, &footer.note, false);
        if !copy_has_actions {
            consider(&mut footer_best, FooterKind::Copy, &footer.copy, false);
        }
        consider(&mut footer_best, FooterKind::List, &footer.list, false);
        consider(
            &mut footer_best,
            FooterKind::Untileable,
            &footer.untileable,
            untileable_suppressed,
        );
        consider(&mut footer_best, FooterKind::Export, &footer.export, false);
        if copy_has_actions {
            consider(&mut column_best, FooterKind::Copy, &footer.copy, false);
        }
        consider(
            &mut column_best,
            FooterKind::RedLine,
            &footer.red_line,
            red_suppressed,
        );
        consider(
            &mut column_best,
            FooterKind::AngleNote,
            &footer.angle,
            false,
        );
        consider(
            &mut column_best,
            FooterKind::PendingPat,
            &footer.pending_pat,
            false,
        );
        (
            footer_best.map(|(kind, fingerprint, _)| (kind, fingerprint)),
            column_best.map(|(kind, fingerprint, _)| (kind, fingerprint)),
        )
    }

    /// The plain footer message selected for this frame, ready to draw.
    fn footer_line(
        &self,
        ui: &egui::Ui,
        retargets: bool,
        list_notice: &Option<Result<String, String>>,
        selected: &Option<(FooterKind, String)>,
    ) -> Option<FooterLine> {
        let (kind, fingerprint) = selected.as_ref()?;
        let plain = ui.visuals().text_color();
        let warn = ui.visuals().warn_fg_color;
        let error = hatch_angles::error_ink(ui);
        let (text, ink, dismiss) = match kind {
            FooterKind::Error => {
                let text = self.error.clone().unwrap_or_default();
                let ink = footer_error_ink(ui, &text);
                (text, ink, true)
            }
            FooterKind::Note => (self.note.clone().unwrap_or_default(), warn, true),
            FooterKind::Copy => {
                let view = self.copy_notice_view(retargets)?;
                if view.actions != CopyNoticeActions::None {
                    return None;
                }
                (view.footer_text(), plain, true)
            }
            FooterKind::List => {
                let notice = list_notice.as_ref()?;
                let (text, ink) = match notice {
                    Ok(text) => (text.clone(), plain),
                    Err(text) => (text.clone(), error),
                };
                (text, ink, true)
            }
            FooterKind::Untileable => {
                let count = self.resize_invalid_lines.len();
                if count == 0 {
                    return None;
                }
                (untileable_lines_message(count), warn, true)
            }
            FooterKind::Export => {
                let view = self.export_view()?;
                let ink = if view.is_error { error } else { plain };
                (view.text, ink, self.export_message.is_some())
            }
            FooterKind::RedLine | FooterKind::AngleNote | FooterKind::PendingPat => return None,
        };
        Some(FooterLine {
            kind: *kind,
            fingerprint: fingerprint.clone(),
            text,
            ink,
            dismiss,
        })
    }

    /// Draws the footer area when the host asks for footer messages: the save
    /// status alone centered in the room, or the status and the selected plain
    /// message as one centered group 16 apart. The message text is cut only
    /// when the group no longer fits.
    fn show_footer_area(
        &mut self,
        ui: &mut egui::Ui,
        retargets: bool,
        list_notice: &mut Option<Result<String, String>>,
        selected: &Option<(FooterKind, String)>,
        status: SaveStatus,
        status_text: &str,
        status_ink: egui::Color32,
    ) {
        let scale = spatial_ui_kit::theme::current_text_scale(ui);
        let line = self.footer_line(ui, retargets, &*list_notice, selected);
        let status_shown = if line.is_some() {
            footer_short_status(status)
        } else {
            status_text
        };
        let status_width = footer_text_width(ui, status_shown, scale);
        let room = ui.available_rect_before_wrap();
        // The shared manager footer insets this clipped room by GAP after the
        // zoom words and by GAP + FOOTER_BUTTON_GAP before Close, both scaled.
        // Center between those two edges, but keep every shape inside the
        // clipped room.
        let footer_gap = 14.0 * scale;
        let footer_button_gap = 8.0 * scale;
        let distance_to_close = footer_gap + footer_button_gap;
        let zoom_end = room.left() - footer_gap;
        let close_left = room.right() + distance_to_close;
        let target_center = (zoom_end + close_left) / 2.0;
        let max_group = (2.0 * (room.right() - target_center)).max(0.0);
        let status_draw_width = status_width.min(max_group);
        let gap = 16.0;
        let control_gap = 8.0;
        let (message_draw_width, dismiss_width, total) = if let Some(line) = &line {
            let message_width = footer_text_width(ui, &line.text, scale);
            let dismiss_width = if line.dismiss {
                spatial_ui_kit::row_button::row_button_size(ui, DISMISS_LABEL).x
            } else {
                0.0
            };
            let controls = if line.dismiss {
                control_gap + dismiss_width
            } else {
                0.0
            };
            let max_message = (max_group - status_draw_width - gap - controls).max(0.0);
            let message_draw_width = message_width.min(max_message);
            let total = status_draw_width + gap + message_draw_width + controls;
            (message_draw_width, dismiss_width, total)
        } else {
            (0.0, 0.0, status_draw_width)
        };
        let start = target_center - total / 2.0;
        let mut dismiss_clicked = false;
        ui.allocate_ui_with_layout(
            room.size(),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                let at = |x: f32, width: f32| {
                    egui::Rect::from_min_size(
                        egui::pos2(x, room.top()),
                        egui::vec2(width.max(0.0), room.height()),
                    )
                };
                let mut x = start;
                let status_rect = at(x, status_draw_width);
                ui.scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(status_rect)
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    |ui| footer_status_label(ui, status_shown, status_ink, scale),
                );
                x += status_draw_width;
                if let Some(line) = &line {
                    x += gap;
                    if message_draw_width > 0.0 {
                        let message_rect = at(x, message_draw_width);
                        ui.scope_builder(
                            egui::UiBuilder::new()
                                .max_rect(message_rect)
                                .layout(egui::Layout::left_to_right(egui::Align::Center)),
                            |ui| {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(&line.text)
                                            .size(12.0 * scale)
                                            .color(line.ink),
                                    )
                                    .truncate()
                                    .selectable(false),
                                );
                            },
                        );
                    }
                    x += message_draw_width;
                    if line.dismiss {
                        x += control_gap;
                        let dismiss_rect = at(x, dismiss_width);
                        ui.scope_builder(
                            egui::UiBuilder::new()
                                .max_rect(dismiss_rect)
                                .layout(egui::Layout::left_to_right(egui::Align::Center)),
                            |ui| {
                                if spatial_ui_kit::row_button::row_button(ui, DISMISS_LABEL)
                                    .clicked()
                                {
                                    dismiss_clicked = true;
                                }
                            },
                        );
                    }
                }
            },
        );
        if dismiss_clicked && let Some(line) = line {
            match line.kind {
                FooterKind::Error => self.error = None,
                FooterKind::Note => self.note = None,
                FooterKind::Copy => self.copy_notice = None,
                FooterKind::List => {
                    *list_notice = None;
                    super::list::clear_notice(ui.ctx());
                }
                FooterKind::Untileable => {
                    self.footer.dismissed_untileable = Some(line.fingerprint);
                }
                FooterKind::Export => self.export_message = None,
                FooterKind::RedLine | FooterKind::AngleNote | FooterKind::PendingPat => {}
            }
        }
    }

    /// Draws the selected message with buttons in the left column, after the
    /// Hatch Angles choice. Its text wraps and its buttons wrap below it.
    fn show_column_message(
        &mut self,
        ui: &mut egui::Ui,
        host: &dyn HatchHost,
        catalog: Option<&dyn PatternCatalog>,
        retargets: bool,
        kind: FooterKind,
        fingerprint: &str,
    ) {
        let scale = spatial_ui_kit::theme::current_text_scale(ui);
        let plain = ui.visuals().text_color();
        let warn = ui.visuals().warn_fg_color;
        let text = |ui: &mut egui::Ui, text: &str, ink: egui::Color32| {
            ui.label(egui::RichText::new(text).size(12.0 * scale).color(ink));
            ui.add_space(8.0);
        };
        match kind {
            FooterKind::AngleNote => {
                let Some(view) = self.angle_note_view() else {
                    return;
                };
                text(ui, &view.text, warn);
                let mut pressed = None;
                let mut why_clicked = false;
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                    if hatch_angles::suggested_button(ui, &view.labels[0]).clicked() {
                        pressed = Some(0);
                    }
                    if spatial_ui_kit::row_button::row_button(ui, &view.labels[1]).clicked() {
                        pressed = Some(1);
                    }
                    if spatial_ui_kit::row_button::row_button(ui, WHY_LABEL).clicked() {
                        why_clicked = true;
                    }
                });
                if why_clicked {
                    self.why_open = !self.why_open;
                    ui.ctx().request_repaint();
                }
                if self.why_open {
                    self.show_why(ui, Some(view.why_angle));
                }
                if let Some(which) = pressed {
                    self.press_angle_note(which);
                }
            }
            FooterKind::RedLine => {
                let Some(view) = self.red_line_view() else {
                    return;
                };
                text(ui, &view.text, plain);
                let mut action_clicked = false;
                let mut why_clicked = false;
                let mut dismiss_clicked = false;
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                    if let Some(label) = &view.action {
                        if hatch_angles::suggested_button(ui, label).clicked() {
                            action_clicked = true;
                        }
                    }
                    if spatial_ui_kit::row_button::row_button(ui, WHY_LABEL).clicked() {
                        why_clicked = true;
                    }
                    if spatial_ui_kit::row_button::row_button(ui, DISMISS_LABEL).clicked() {
                        dismiss_clicked = true;
                    }
                });
                if action_clicked {
                    self.apply_red_line_action(view.turn);
                }
                if why_clicked {
                    self.why_open = !self.why_open;
                    ui.ctx().request_repaint();
                }
                if dismiss_clicked {
                    self.footer.dismissed_red = Some(fingerprint.to_owned());
                }
                if self.why_open {
                    self.show_why(ui, view.why_angle);
                }
            }
            FooterKind::Copy => {
                let Some(view) = self.copy_notice_view(retargets) else {
                    return;
                };
                if view.actions == CopyNoticeActions::None {
                    return;
                }
                text(ui, &view.footer_text(), plain);
                let mut dismiss_clicked = false;
                let mut new_pattern = false;
                let mut edit_copy = false;
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                    if ui.button(NEW_PATTERN_LABEL).clicked() {
                        new_pattern = true;
                    }
                    if view.actions == CopyNoticeActions::NewOrCopy
                        && ui.button(EDIT_A_COPY_LABEL).clicked()
                    {
                        edit_copy = true;
                    }
                    if spatial_ui_kit::row_button::row_button(ui, DISMISS_LABEL).clicked() {
                        dismiss_clicked = true;
                    }
                });
                if dismiss_clicked {
                    self.copy_notice = None;
                } else if new_pattern {
                    if let Some(catalog) = catalog {
                        self.new_pattern_from_copy_notice(catalog);
                    } else {
                        self.reset_to_blank("New Pattern".into());
                    }
                } else if edit_copy {
                    self.edit_copy_from_copy_notice();
                }
            }
            FooterKind::PendingPat => {
                text(ui, PENDING_PAT_TEXT, warn);
                let mut continue_clicked = false;
                let mut cancel_clicked = false;
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                    let _ = dont_show_again_box(ui, &mut self.suppress_lossy_export_warning);
                    if ui.button(CONTINUE_LABEL).clicked() {
                        continue_clicked = true;
                    }
                    if ui.button(CANCEL_LABEL).clicked() {
                        cancel_clicked = true;
                    }
                });
                if continue_clicked {
                    self.pending_pat_export = false;
                    self.export_pat(ui.ctx(), host);
                } else if cancel_clicked {
                    self.pending_pat_export = false;
                }
            }
            FooterKind::Error
            | FooterKind::Note
            | FooterKind::List
            | FooterKind::Untileable
            | FooterKind::Export => {}
        }
    }

    /// The left column's message space under the choices. It takes only the
    /// room that is left and scrolls inside it, so it never moves the preview
    /// or the choices.
    fn column_message_area(
        &mut self,
        ui: &mut egui::Ui,
        host: &dyn HatchHost,
        catalog: Option<&dyn PatternCatalog>,
        retargets: bool,
        kind: FooterKind,
        fingerprint: &str,
    ) {
        let remaining = ui.available_height().max(0.0);
        if remaining <= 0.0 {
            return;
        }
        let width = ui.available_width().max(0.0);
        egui::ScrollArea::vertical()
            .id_salt("hatch_editor_column_message")
            .max_height(remaining)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width(width);
                self.show_column_message(ui, host, catalog, retargets, kind, fingerprint);
            });
    }
}

/// The width a footer label of `text` takes at the footer's text size.
fn footer_text_width(ui: &egui::Ui, text: &str, scale: f32) -> f32 {
    let font = egui::FontId::proportional(12.0 * scale);
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font, ui.visuals().text_color());
    galley.rect.width()
}

/// The Don't-show-again box for the lossy PAT export warning.
fn dont_show_again_box(ui: &mut egui::Ui, suppress: &mut bool) -> egui::Response {
    ui.checkbox(suppress, PENDING_PAT_DONT_SHOW)
}

/// The footer ink for an error message. Selection hints and Trim/Extend hints
/// where nothing was lost or refused for good are guidance, so they read in
/// the warning color; real refusals stay in the error color.
fn footer_error_ink(ui: &egui::Ui, text: &str) -> egui::Color32 {
    if text == INVALID_TYPED_LENGTH_HINT
        || [
            SELECT_GEOMETRY_BEFORE_MODIFYING,
            SELECT_GEOMETRY_FIRST,
            NO_EXTENSION_REACHES,
            POINT_CANNOT_BE_TRIMMED_OR_EXTENDED,
            CLOSED_CIRCLE_HAS_NO_ENDPOINT,
            EDGE_DOES_NOT_CUT,
            CHOOSE_CUTTING_EDGE,
            CHOOSE_CUTTING_EDGE_OR_BOUNDARY,
        ]
        .contains(&text)
    {
        ui.visuals().warn_fg_color
    } else {
        hatch_angles::error_ink(ui)
    }
}

/// The draft's save status in the footer.
fn footer_status_label(ui: &mut egui::Ui, text: &str, ink: egui::Color32, scale: f32) {
    ui.add(egui::Label::new(egui::RichText::new(text).size(12.0 * scale).color(ink)).truncate());
}

/// The short save status used while a footer message shows, so the message and
/// its buttons have room.
fn footer_short_status(status: SaveStatus) -> &'static str {
    if status == SaveStatus::Saved {
        "Saved"
    } else if status == SaveStatus::Saving {
        "Saving"
    } else {
        "Unsaved changes"
    }
}

/// Whether the draft is safely in the drawing, for the footer's status text.
/// One definition for every manager footer, in the shared kit.
pub(super) use spatial_ui_kit::style_list::SaveStatus;

/// Asks to close the editor window (its X). `true` means close now. `false`
/// means there are unsaved changes: the Save / Discard / Keep editing prompt is
/// now showing, and the editor closes itself if the answer is Save (and it
/// worked) or Discard.
pub fn request_close(ctx: &egui::Context) -> bool {
    if has_unsaved_changes(ctx) {
        super::list::ask_to_close(ctx);
        false
    } else {
        true
    }
}

/// True when the open editor has changes that have not been saved.
pub fn has_unsaved_changes(ctx: &egui::Context) -> bool {
    ctx.data(|data| {
        data.get_temp::<(String, PatternEditorState)>(egui::Id::unique(SESSION_ID))
            .is_some_and(|(_, state)| state.is_dirty())
    })
}

/// Renders the Pattern Editor inside its native viewport: the pattern list
/// column on the left, the editor beside it.
///
/// Draws the pattern list and the editor. `host` supplies the palette, the
/// glyph art and the delete rule; `catalog` holds the saved patterns. Returns
/// what the user asked for, for the app to carry out.
pub fn render_viewport(
    ui: &mut egui::Ui,
    req: &HatchEditorRequest,
    host: &dyn HatchHost,
    catalog: &dyn PatternCatalog,
    units: TileUnitPreference,
) -> Vec<HatchEvent> {
    render_viewport_at_zoom(ui, req, host, catalog, units, 1.0).events
}

/// What one frame of the editor window reports back to its host.
#[derive(Clone, Debug, Default)]
pub struct HatchViewportOutput {
    /// What the user asked for, as [`render_viewport`] returns it.
    pub events: Vec<HatchEvent>,
    /// The window's new zoom when the user changed it (Ctrl +/-, Ctrl 0 or
    /// Ctrl+wheel), for the host to save; `None` when it stayed as it was.
    pub zoom: Option<f32>,
}

/// [`render_viewport`] with the window's saved zoom: the shared manager window
/// zooms itself and reports the new value in [`HatchViewportOutput::zoom`].
pub fn render_viewport_at_zoom(
    ui: &mut egui::Ui,
    req: &HatchEditorRequest,
    host: &dyn HatchHost,
    catalog: &dyn PatternCatalog,
    units: TileUnitPreference,
    saved_zoom: f32,
) -> HatchViewportOutput {
    render_viewport_impl(ui, req, HostAccess::Shared(host), catalog, units, saved_zoom)
}

/// Draws the Pattern Editor and lets it ask the host for native clipboard shapes.
pub fn render_viewport_with_clipboard(
    ui: &mut egui::Ui,
    req: &HatchEditorRequest,
    host: &mut dyn HatchHost,
    catalog: &dyn PatternCatalog,
    units: TileUnitPreference,
) -> Vec<HatchEvent> {
    render_viewport_at_zoom_with_clipboard(ui, req, host, catalog, units, 1.0).events
}

/// Draws the Pattern Editor at its saved zoom with native clipboard support.
pub fn render_viewport_at_zoom_with_clipboard(
    ui: &mut egui::Ui,
    req: &HatchEditorRequest,
    host: &mut dyn HatchHost,
    catalog: &dyn PatternCatalog,
    units: TileUnitPreference,
    saved_zoom: f32,
) -> HatchViewportOutput {
    render_viewport_impl(ui, req, HostAccess::Mutable(host), catalog, units, saved_zoom)
}

/// What the editor drew this frame, kept in the context's memory so tests can
/// read it back: the shared manager window's parts and the two drawing areas
/// inside it.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct DrawnLayout {
    parts: spatial_ui_kit::manager_window::ManagerLayout,
    preview: egui::Rect,
    canvas: egui::Rect,
}

#[cfg(test)]
fn drawn_layout_id() -> egui::Id {
    egui::Id::unique("hatch_editor_drawn_layout")
}

#[derive(Clone, Debug)]
struct RenamedSource {
    previous_key: String,
    name: String,
    copy: bool,
}

impl RenamedSource {
    fn matches(&self, request: &HatchEditorRequest) -> bool {
        self.copy == request.copy
            && request
                .editing
                .as_deref()
                .is_some_and(|name| name.eq_ignore_ascii_case(&self.name))
    }
}

fn editor_session_key(source: Option<&str>, copy: bool) -> String {
    // A copy of X is a different session from editing X in place.
    match (source, copy) {
        (Some(name), true) => format!("copy:{name}"),
        (Some(name), false) => name.to_owned(),
        (None, _) => "<new>".to_owned(),
    }
}

fn render_viewport_impl(
    ui: &mut egui::Ui,
    req: &HatchEditorRequest,
    access: HostAccess<'_>,
    catalog: &dyn PatternCatalog,
    units: TileUnitPreference,
    saved_zoom: f32,
) -> HatchViewportOutput {
    let ctx = ui.ctx().clone();
    let host = access.shared();
    let request_key = editor_session_key(req.editing.as_deref(), req.copy);
    let existing = req.editing.as_deref().and_then(|name| catalog.find(name));
    let source_tile = existing.and_then(|pattern| pattern.source_tile.as_ref());
    let mut state = ctx
        .data(|data| data.get_temp::<(String, PatternEditorState)>(egui::Id::unique(SESSION_ID)))
        .filter(|(key, state)| {
            *key == request_key
                || state.renamed_source.as_ref().is_some_and(|source| {
                    source.matches(req)
                        || (source.copy == req.copy && source.previous_key == request_key)
                })
                // A new pattern that was applied and then renamed: the host
                // now names it, so keep the unsaved edits.
                || (!req.copy
                    && state.document_name.as_deref().is_some_and(|open| {
                        req.editing
                            .as_deref()
                            .is_some_and(|name| name.eq_ignore_ascii_case(open))
                    }))
        })
        .map(|(_, state)| state)
        .unwrap_or_else(|| {
            let mut state = PatternEditorState::new_square(
                existing
                    .map(|pattern| pattern.name.as_str())
                    .or(req.editing.as_deref())
                    .map(str::to_owned)
                    .unwrap_or_else(|| super::list::new_draft_name(catalog)),
                100.0,
            );
            state.assists = seeded_drawing_assists(&ctx);
            state.arc_mode = ArcMode::from_main_setting(state.assists.arc_entry_mode);
            if let (true, Some(pattern), Some(tile)) = (req.copy, existing, source_tile) {
                // The list's Copy: the same drawn tile under a fresh name,
                // unsaved until Apply (document_name stays None, so Apply adds
                // it). No banner: nothing here needs explaining.
                state.name = super::list::copy_draft_name(catalog, &pattern.name);
                state.tile = tile.clone();
                state.continuation_ready_at = tile
                    .boundary_points()
                    .iter()
                    .map(|point| point.is_continuation.then(Instant::now))
                    .collect();
            } else if let Some(tile) = source_tile {
                // Source geometry is authoritative: PAT line families cannot
                // recover the original arcs or independently resized tile edges.
                state.tile = tile.clone();
                state.continuation_ready_at = tile
                    .boundary_points()
                    .iter()
                    .map(|point| point.is_continuation.then(Instant::now))
                    .collect();
                state.document_name = existing.map(|pattern| pattern.name.clone());
            } else if let Some(pattern) = existing {
                if pattern.is_solid() {
                    // A solid has no line families to rebuild and no tile, so
                    // there is nothing to draw here at all. Do NOT fall through
                    // to the rebuild below: it would report a conversion failure
                    // for geometry that was never missing. Open a blank draft
                    // under a fresh name instead, so Apply adds a new pattern and
                    // the original is never mutated.
                    state.name = catalog.unique_copy_name(&pattern.name);
                    state.copy_notice = Some(CopyNotice::Solid {
                        original: pattern.name.clone(),
                    });
                } else {
                    // Built-in/imported pattern: line families only. Never a dead
                    // end, never a mutation of the original: edit a copy under a
                    // fresh name (document_name stays None, so Apply adds it).
                    state.name = catalog.unique_copy_name(&pattern.name);
                    state.copy_notice =
                        Some(match tile_from_fill_pattern_def_with_notes(&pattern.def) {
                            Ok((tile, notes)) => {
                                state.continuation_ready_at = tile
                                    .boundary_points()
                                    .iter()
                                    .map(|point| point.is_continuation.then(Instant::now))
                                    .collect();
                                state.tile = tile;
                                CopyNotice::Copied {
                                    original: pattern.name.clone(),
                                    notes,
                                }
                            }
                            Err(error) => CopyNotice::Blank {
                                original: pattern.name.clone(),
                                reason: error.to_string(),
                            },
                        });
                }
            } else if let Some(missing) = req.editing.as_deref() {
                state.name = catalog.unique_name("New Pattern");
                state.copy_notice = Some(CopyNotice::Blank {
                    original: missing.to_owned(),
                    reason: "it is no longer in this drawing".into(),
                });
            }
            state.clear_history();
            state.mark_saved();
            state
        });
    if state
        .renamed_source
        .as_ref()
        .is_some_and(|source| source.matches(req))
    {
        state.renamed_source = None;
    }
    let mut paste_request = paste::take_request(&ctx, state.session_id);
    let host_request_taken = paste_request
        .as_ref()
        .is_some_and(paste::PasteRequest::is_host_request);
    let mut events: Vec<HatchEvent> = Vec::new();
    events.extend(state.finish_ok());
    let result_id = pat_export_result_id(state.session_id);
    let export_result = ctx.data(|data| data.get_temp::<Result<String, String>>(result_id));
    if let Some(result) = export_result {
        state.export_in_progress = false;
        state.export_message = Some(result);
        ctx.data_mut(|data| data.remove::<Result<String, String>>(result_id));
    }
    // Which list row is highlighted: the pattern being edited in place, or an
    // unsaved New/Copy draft shown as a last row.
    let source = state
        .renamed_source
        .as_ref()
        .map(|source| source.name.as_str())
        .or(req.editing.as_deref());
    let in_place = source.filter(|_| !req.copy);
    let selected_row = state
        .document_name
        .clone()
        .or_else(|| in_place.map(str::to_owned));
    let draft_row = (state.document_name.is_none() && (req.editing.is_none() || req.copy))
        .then(|| state.name.clone());
    // The window is the shared manager window (One Look, Chris 2026-12-12):
    // the framed pattern list at the left, the name and the editor's side at
    // the right, and the shared footer.
    let footer_messages = host.footer_messages();
    let retargets = req.retargets;
    if footer_messages {
        state.footer_messages = true;
        state.sync_hatch_angles(&ctx, host);
    }
    let (footer_message, column_message) = if footer_messages {
        let notice = super::list::current_notice(&ctx);
        state.update_message_selection(retargets, notice.as_ref())
    } else {
        (None, None)
    };
    let status = state.save_status();
    let status_text = status.text();
    let status_ink = status.color(ui.visuals());
    let state_rc = std::rc::Rc::new(std::cell::RefCell::new(state));
    let footer_state = state_rc.clone();
    let mut extra = move |ui: &mut egui::Ui| {
        // The draft's save status, in its state colour (the mock's "Not saved
        // yet" for a new pattern). Messages follow it when the host asks for
        // footer messages.
        let refused_paste = footer_state.borrow().error.as_deref() == Some(paste::READ_ONLY);
        if refused_paste {
            let scale = spatial_ui_kit::theme::current_text_scale(ui);
            footer_status_label(ui, paste::READ_ONLY, ui.visuals().error_fg_color, scale);
        } else if footer_messages {
            let mut state = footer_state.borrow_mut();
            let mut list_notice = super::list::current_notice(ui.ctx());
            state.show_footer_area(
                ui,
                retargets,
                &mut list_notice,
                &footer_message,
                status,
                status_text,
                status_ink,
            );
        } else {
            let scale = spatial_ui_kit::theme::current_text_scale(ui);
            footer_status_label(ui, status_text, status_ink, scale);
        }
    };
    let mut areas = (egui::Rect::ZERO, egui::Rect::ZERO);
    let mut looking = false;
    let list_width = list_column_width(
        catalog.library().is_some(),
        catalog.shared_library().is_some(),
    );
    let output = spatial_ui_kit::manager_window::ManagerWindow::new(
        egui::Id::unique("hatch_pattern_editor_window"),
        saved_zoom,
    )
    .list_width(list_width)
    .even_margins(host.even_margins())
    .footer(spatial_ui_kit::manager_window::Footer {
        leading: None,
        close: "Close",
        primary: Some("Apply"),
        // The question is the editor's own: it offers Save as well as
        // Discard (see `super::list::ask_to_close`).
        ask_on_close: false,
        message: "",
    })
    .footer_extra(&mut extra)
    .show(ui, |ui, body| {
        let mut state_guard = state_rc.borrow_mut();
        let state = &mut *state_guard;
        let list_notice = super::list::show(
            ui,
            body,
            host,
            catalog,
            &super::list::ListInput {
                selected: selected_row.as_deref(),
                draft: draft_row.as_deref(),
            },
            state,
            &mut events,
        );
        let library_selection = super::list::read_only_selection(&ctx);
        let looking_at = super::list::looking_at(&ctx);
        let drawing_selection = looking_at.as_deref().and_then(|name| drawing_patterns::find(catalog, name));
        if library_selection.is_some() || drawing_selection.is_some() {
            let was_placing = state.cancel_paste();
            if paste_request.take().is_some() || was_placing {
                state.error = Some(paste::READ_ONLY.to_owned());
                ctx.request_repaint();
            }
        } else {
            if state.error.as_deref() == Some(paste::READ_ONLY) {
                state.error = None;
            }
            if let Some(request) = paste_request.take() {
                state.receive_paste(request);
                ctx.request_repaint();
            }
        }
        if let Some((source, selection)) = library_selection {
            looking = true;
            let border = pane_border_for(ui, host);
            let notice = if footer_messages {
                None
            } else {
                list_notice.as_ref()
            };
            match super::library::show_view(
                ui,
                body,
                catalog,
                (source, selection),
                host.theme().surface,
                border,
                notice,
            ) {
                Some(super::library::ViewAction::Select(selection)) => {
                    super::list::select_read_only(&ctx, source, selection);
                }
                Some(super::library::ViewAction::Save(folder, name)) => {
                    events.extend(super::list::ask_to_save_read_only_copy(
                        &ctx,
                        source,
                        folder,
                        name,
                        state.is_dirty(),
                    ));
                }
                None => {}
            }
            return spatial_ui_kit::manager_window::BodyState {
                ready: false,
                not_ready_hint: "Save it to My Patterns first, and change the copy.".into(),
                unsaved: state.is_dirty(),
            };
        }
        // One of the drawing's patterns, to look at. The editor and its draft
        // wait, and take no keys meanwhile.
        if let Some(entry) = drawing_selection {
            looking = true;
            body.name(ui, &entry.name);
            let surface = host.theme().surface;
            let pane_border = pane_border_for(ui, host);
            let notice = if footer_messages {
                None
            } else {
                list_notice.as_ref()
            };
            let (save, _pane) = body.side(ui, |ui| {
                drawing_patterns::large_view(ui, entry, surface, notice, pane_border)
            });
            #[cfg(test)]
            ui.data_mut(|d| {
                d.insert_temp(
                    drawn_layout_id(),
                    DrawnLayout {
                        parts: body.parts(),
                        preview: egui::Rect::ZERO,
                        canvas: _pane,
                    },
                )
            });
            if save {
                let name = entry.name.clone();
                events.extend(super::list::ask_to_save_copy(&ctx, name, state.is_dirty()));
            }
            return spatial_ui_kit::manager_window::BodyState {
                ready: false,
                not_ready_hint: "Save it to My Patterns first, and change the copy.".into(),
                unsaved: state.is_dirty(),
            };
        }
        body.name(ui, &state.name);
        areas = body.side(ui, |ui| {
            let areas = state.show_pane(
                ui,
                host,
                units,
                Some(catalog),
                retargets,
                column_message.as_ref(),
            );
            // The notices float over the canvas's top edge, after the canvas
            // is laid out, so they never push the canvas or the preview down.
            // With footer messages they live in the footer instead.
            if !footer_messages {
                notices_over_canvas(ui, state, catalog, retargets, list_notice.as_ref(), areas.1);
            }
            areas
        });
        #[cfg(test)]
        ui.data_mut(|d| {
            d.insert_temp(
                drawn_layout_id(),
                DrawnLayout {
                    parts: body.parts(),
                    preview: areas.0,
                    canvas: areas.1,
                },
            )
        });
        spatial_ui_kit::manager_window::BodyState {
            ready: !state.is_resizing() && !state.apply_in_flight(),
            not_ready_hint: String::new(),
            unsaved: state.is_dirty(),
        }
    });
    super::library::finish_tile_pictures(ui);
    drop(extra);
    let mut state = std::rc::Rc::try_unwrap(state_rc)
        .unwrap_or_else(|_| panic!("the editor state is not shared after the window draws"))
        .into_inner();
    if !looking
        && !output.close
        && !events.iter().any(|event| matches!(event, HatchEvent::Open(_) | HatchEvent::Close))
        && !PatternEditorState::command_input_blocked(&ctx)
        && let Some(clipboard) = clipboard::read_paste(&ctx, host_request_taken)
    {
        clipboard.queue(&ctx, &mut state, access);
    }
    if output.primary
        && !looking
        && let Some(event) = state.try_begin_apply()
    {
        events.push(event);
    }
    if output.close {
        if state.is_dirty() {
            super::list::ask_to_close(&ctx);
        } else {
            events.extend(state.press_ok());
        }
    }
    let zoom = output.zoom;
    events.append(&mut state.pending_events);
    if events.iter().any(|event| {
        matches!(event, HatchEvent::SaveLibraryCopy { .. } | HatchEvent::SaveSharedCopy { .. })
    }) {
        super::list::library_copy_sent(&ctx, state.session_id());
    }
    // A saved copy has its own document name, but the request may still name
    // the original. Follow renames of that source without rebuilding the draft.
    for event in &events {
        if let HatchEvent::Renamed { old, new } = event {
            let source = state
                .renamed_source
                .as_ref()
                .map(|source| source.name.as_str())
                .or(req.editing.as_deref());
            if source.is_some_and(|name| name.eq_ignore_ascii_case(old)) {
                state.renamed_source = Some(RenamedSource {
                    previous_key: request_key.clone(),
                    name: new.clone(),
                    copy: req.copy,
                });
            }
        }
    }
    let session_key = state.renamed_source.as_ref().map_or(request_key, |source| {
        editor_session_key(Some(&source.name), source.copy)
    });
    ctx.data_mut(|data| data.insert_temp(egui::Id::unique(SESSION_ID), (session_key, state)));
    wake_for_events(&ctx, &events);
    HatchViewportOutput { events, zoom }
}

/// The copy notice and the list's notice, drawn as a card over the top of the
/// canvas, just under the mini-ribbon. The card takes no room in the layout,
/// so the canvas stays put with or without a notice. It is drawn after the
/// canvas, so its own buttons take clicks and the rest of the card does not
/// hide the canvas's pointer. Long text wraps, and the card scrolls if it is
/// taller than the canvas.
///
/// This is drawn on the side's own layer, not in an `egui::Area`: an Area
/// paints nothing on its first frame (egui's sizing pass), so a notice would
/// be missing from the very first frame.
fn notices_over_canvas(
    ui: &mut egui::Ui,
    state: &mut PatternEditorState,
    catalog: &dyn PatternCatalog,
    retargets: bool,
    list_notice: Option<&Result<String, String>>,
    canvas: egui::Rect,
) {
    let has_copy_notice = state.document_name.is_none() && state.copy_notice.is_some();
    if !has_copy_notice && list_notice.is_none() {
        return;
    }
    let top = canvas.top() + state.tile_fit_top_inset.max(0.0) + 8.0;
    let card = egui::Rect::from_min_max(
        egui::pos2(canvas.left() + 8.0, top),
        egui::pos2(canvas.right() - 8.0, canvas.bottom() - 8.0),
    );
    let inner_width = (card.width() - 16.0).max(120.0);
    let inner_height = (card.height() - 16.0).max(40.0);
    let visuals = ui.visuals().clone();
    let mut card_ui = ui.new_child(egui::UiBuilder::new().max_rect(card));
    egui::Frame::new()
        .fill(visuals.window_fill)
        .stroke(visuals.window_stroke)
        .corner_radius(egui::CornerRadius::same(6))
        .inner_margin(egui::Margin::same(8))
        .show(&mut card_ui, |ui| {
            ui.set_width(inner_width);
            egui::ScrollArea::vertical()
                .max_height(inner_height)
                .show(ui, |ui| {
                    if has_copy_notice {
                        state.copy_notice_block(ui, catalog, retargets);
                    }
                    // The list's notice (a refused rename, a blocked delete,
                    // an import) wraps here too.
                    if let Some(notice) = list_notice {
                        let (text, ink) = match notice {
                            Ok(text) => (text.as_str(), visuals.weak_text_color()),
                            Err(text) => (text.as_str(), visuals.error_fg_color),
                        };
                        ui.label(egui::RichText::new(text).color(ink));
                    }
                });
        });
}

/// Makes the host see `events` now. The editor normally runs in its own
/// viewport, and egui repaints only the viewport that got input; a host that
/// collects these events and applies them from its main viewport would
/// otherwise sit on them until something else wakes the main window (seconds,
/// on an idle app), so Duplicate / Apply / Delete appeared to lag. The
/// editor's own viewport is woken as well, to redraw once the host has
/// answered.
fn wake_for_events(ctx: &egui::Context, events: &[HatchEvent]) {
    if events.is_empty() {
        return;
    }
    ctx.request_repaint_of(egui::ViewportId::ROOT);
    ctx.request_repaint();
    // The host answers on its next frame; look again right after it.
    ctx.request_repaint_after(std::time::Duration::from_millis(60));
}

/// Accepts the app's document transaction result only for the matching draft.
pub fn is_current_session(ctx: &egui::Context, session_id: u64) -> bool {
    ctx.data(|data| {
        data.get_temp::<(String, PatternEditorState)>(egui::Id::unique(SESSION_ID))
            .is_some_and(|(_, state)| state.session_id == session_id)
    })
}

/// Accepts the app's document transaction result only for the matching draft.
pub fn apply_result(
    ctx: &egui::Context,
    session_id: u64,
    submitted_tile: &PatternTile,
    submitted_tolerance: f64,
    result: Result<String, String>,
) {
    ctx.data_mut(|data| {
        if let Some((key, mut state)) =
            data.get_temp::<(String, PatternEditorState)>(egui::Id::unique(SESSION_ID))
        {
            if state.session_id != session_id {
                return;
            }
            state.apply_in_flight = false;
            match result {
                Ok(name) => {
                    state.name = name.clone();
                    state.document_name = Some(name.clone());
                    // The floating editor may advance while the app processes Apply.
                    // Reset must restore the committed payload, not a later draft.
                    state.saved = Some((name, submitted_tile.clone(), submitted_tolerance));
                    state.error = None;
                    state.note = None;
                }
                Err(error) => state.error = Some(error),
            }
            data.insert_temp(egui::Id::unique(SESSION_ID), (key, state));
        }
    });
}

/// Records that the copy was saved but its layer was not retargeted.
///
/// Separate from `error` on purpose: the pattern is in the library and the
/// Apply worked. What did not happen is the convenience step, so it is reported
/// as a note, and the old "choose it in the layer's Pattern list" advice still
/// applies.
pub fn note_unretargeted(ctx: &egui::Context, session_id: u64) {
    ctx.data_mut(|data| {
        if let Some((key, mut state)) =
            data.get_temp::<(String, PatternEditorState)>(egui::Id::unique(SESSION_ID))
            && state.session_id == session_id
        {
            state.note = Some(
                "Saved as a new pattern, but the layer could not be pointed at it \
                 automatically: that style is no longer being edited. Choose it in \
                 the layer's Pattern list."
                    .into(),
            );
            data.insert_temp(egui::Id::unique(SESSION_ID), (key, state));
        }
    });
}

/// Converts one tile into PAT text through the shared core conversion path,
/// with the description and unit the host supplies. The tile converts to
/// millimetres, then the definition is converted from millimetres to `unit`
/// before it is written.
pub fn pattern_tile_pat_text_for(
    tile: &PatternTile,
    name: &str,
    chord_tolerance_mm: f64,
    description: &str,
    unit: PatternUnit,
) -> String {
    let definition = crate::model::editor::to_fill_pattern_def(tile, chord_tolerance_mm)
        .converted(PatternUnit::Millimeters, unit);
    crate::model::editor::pattern_def_to_pat_text(name, description, &definition, Some(unit))
}

/// The `.pat` text an export writes: the tile through
/// [`pattern_tile_pat_text_for`], then the host's comment lines when it gave
/// any, ending with the file's newline. With no comments the text is the same
/// byte for byte as [`pattern_tile_pat_text_for`].
fn pat_text_for_export(
    tile: &PatternTile,
    name: &str,
    chord_tolerance_mm: f64,
    description: &str,
    unit: PatternUnit,
    comments: Option<&str>,
) -> String {
    let base = pattern_tile_pat_text_for(tile, name, chord_tolerance_mm, description, unit);
    match comments {
        Some(comments) => crate::model::editor::pat_text_with_comments(&base, comments),
        None => base,
    }
}

/// Clears the editor session so a new window open starts from a clean tile.
/// Switches the pattern list between List and Thumbnails. Headless render checks
/// use this; the user does it from the list's own pulldown.
pub fn set_list_thumbnails(ctx: &egui::Context, thumbnails: bool) {
    super::list::set_thumbnails(ctx, thumbnails);
}

/// Shows the outcome of a list action the app carried out (delete, import) in
/// the pattern list column.
pub fn set_list_notice(ctx: &egui::Context, result: Result<String, String>) {
    super::list::set_notice(ctx, result);
}

/// Delivers the outcome of a DWG export the app ran for the editor. While an
/// editor is open its status line shows it, as a `.pat` export does; otherwise
/// the list's notice does.
pub fn finish_export(ctx: &egui::Context, result: Result<String, String>) {
    let session = ctx.data(|data| {
        data.get_temp::<(String, PatternEditorState)>(egui::Id::unique(SESSION_ID))
            .map(|(_, state)| state.session_id)
    });
    match session {
        Some(session_id) => ctx.data_mut(|data| {
            data.insert_temp(pat_export_result_id(session_id), result);
        }),
        None => set_list_notice(ctx, result.map(|path| format!("DWG exported to {path}"))),
    }
}

/// Hands the editor the app-wide selection effect (Settings > Selection
/// Highlight) so a selected line looks like a selected object in the main
/// views. The app sets it every frame; until it does, the default applies.
pub fn set_selection_style(ctx: &egui::Context, style: SelectionStyle) {
    ctx.data_mut(|data| {
        data.insert_temp(egui::Id::unique("pattern_editor_selection_style"), style)
    });
}

/// The selection style the app last set. Until it sets one, use the kit's
/// default, converted, so the look does not change.
fn selection_style(ctx: &egui::Context) -> SelectionStyle {
    ctx.data(|data| data.get_temp(egui::Id::unique("pattern_editor_selection_style")))
        .unwrap_or_default()
}

/// How far a glow reaches past the element, in multiples of the element's own
/// width: a hairline gets a tight halo and a heavy line a wide one, so no
/// setting has to name a pixel count (Chris, 2026-10-15).
const GLOW_REACH: f32 = 3.5;

/// Number of stacked translucent strokes that make the falloff smooth.
const GLOW_STEPS: u32 = 8;

fn rgb_to_color32(c: [f32; 3], a: f32) -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(
        (c[0] * 255.0) as u8,
        (c[1] * 255.0) as u8,
        (c[2] * 255.0) as u8,
        (a * 255.0) as u8,
    )
}

/// A neon halo around a polyline of stroke `width`: wide faint strokes
/// stacked under narrower ones, so brightness falls off smoothly with distance.
fn glow_polyline(painter: &egui::Painter, chain: &[egui::Pos2], width: f32, glow: [f32; 3]) {
    for step in (1..=GLOW_STEPS).rev() {
        let t = step as f32 / GLOW_STEPS as f32;
        painter.add(egui::Shape::line(
            chain.to_vec(),
            egui::Stroke::new(width * (1.0 + GLOW_REACH * t), rgb_to_color32(glow, 0.08)),
        ));
    }
}

/// A neon halo around a dot of `radius`, same falloff as `glow_polyline`.
/// `strength` is 0..=1: how much of the full halo to draw.
fn glow_dot(
    painter: &egui::Painter,
    center: egui::Pos2,
    radius: f32,
    color: egui::Color32,
    strength: f32,
) {
    let [r, g, b, _] = color.to_array();
    for step in (1..=GLOW_STEPS).rev() {
        let t = step as f32 / GLOW_STEPS as f32;
        painter.circle_filled(
            center,
            radius * (1.0 + GLOW_REACH * 0.5 * t),
            egui::Color32::from_rgba_unmultiplied(r, g, b, (14.0 * strength) as u8),
        );
    }
    painter.circle_filled(center, radius, color);
}

/// A selected element: the shared selection colours as a neon tube -- a solid
/// bright core under a halo that scales with the element's own width. The
/// element's own colour is untouched; the glow marks the state.
fn draw_selected_element(
    host: &dyn HatchHost,
    painter: &egui::Painter,
    rect: egui::Rect,
    tile: &PatternTile,
    index: usize,
    style: &SelectionStyle,
) {
    if let Some(TileElement::Point { at }) = tile.elements().get(index) {
        let center = model_to_screen(rect, tile.width, tile.height, *at);
        glow_dot(
            painter,
            center,
            2.0,
            rgb_to_color32(style.highlight_color, 1.0),
            1.0,
        );
        return;
    }
    let tolerance = tile.width.max(tile.height) / rect.width().max(rect.height()) as f64 * 0.15;
    // Chain the segments back into polylines so the glow runs along the whole
    // curve instead of beading on every tiny segment.
    let mut chains: Vec<Vec<egui::Pos2>> = Vec::new();
    for (a, b) in host.stroke_segments(tile, index, tolerance) {
        let a = model_to_screen(rect, tile.width, tile.height, a);
        let b = model_to_screen(rect, tile.width, tile.height, b);
        match chains.last_mut() {
            Some(chain) if chain.last().is_some_and(|p| p.distance(a) < 0.01) => chain.push(b),
            _ => chains.push(vec![a, b]),
        }
    }
    // The marked state copies the element's own line type: its stroke
    // segments already carry the dashes of a dashed line, so a dashed line
    // lights up dashed and a continuous one lights up continuous.
    let core = egui::Stroke::new(LINE_WIDTH + 0.5, rgb_to_color32(style.highlight_color, 1.0));
    for chain in &chains {
        glow_polyline(painter, chain, LINE_WIDTH, style.glow_color);
    }
    for chain in chains {
        painter.add(egui::Shape::line(chain, core));
    }
}

/// Selects element `index` in the open editor session. Headless render checks
/// use this to look at the selection effect without driving the pointer.
pub fn select_element_in_session(ctx: &egui::Context, index: usize) {
    ctx.data_mut(|data| {
        let id = egui::Id::unique(SESSION_ID);
        if let Some((key, mut state)) = data.get_temp::<(String, PatternEditorState)>(id) {
            state.selected = vec![index];
            data.insert_temp(id, (key, state));
        }
    });
}

/// Clears the editor session, pending paste, and PAT export result from this egui context.
pub fn reset(ctx: &egui::Context) {
    super::list::reset(ctx);
    paste::clear_request(ctx);
    ctx.data_mut(|data| {
        let session = data.get_temp::<(String, PatternEditorState)>(egui::Id::unique(SESSION_ID));
        if let Some((_, state)) = session {
            data.remove::<Result<String, String>>(pat_export_result_id(state.session_id));
        }
        data.remove::<(String, PatternEditorState)>(egui::Id::unique(SESSION_ID));
    });
}

fn pat_export_result_id(session_id: u64) -> egui::Id {
    egui::Id::unique((PAT_EXPORT_RESULT_KEY, session_id))
}

/// The editor's own surface color -- the window background behind the panes
/// and the canvases inside them. The chrome surface token (1E1E23 in dark,
/// the sketch's window color) rather than egui's near-black
/// `extreme_bg_color`, which made the panes read as holes in the window.
/// Light strokes for the tile's own geometry.
fn geometry_color(ui: &egui::Ui, surface: egui::Color32) -> egui::Color32 {
    geometry_tone(ui, surface, 0.85)
}

/// The geometry color at `strength` (0 = the canvas, 1 = full strength), as
/// an *opaque* blend. A translucent stroke would double its alpha wherever
/// two short segments of one curve overlap at a joint, which beads every
/// polyline into what reads as a dotted line type.
fn geometry_tone(ui: &egui::Ui, surface: egui::Color32, strength: f32) -> egui::Color32 {
    // A light surface needs a dark far end even under a dark theme, or the
    // lines vanish into the pane. A dark surface keeps the theme's strong
    // text color exactly as before.
    let brightness = (u32::from(surface.r()) * 299
        + u32::from(surface.g()) * 587
        + u32::from(surface.b()) * 114)
        / 1000;
    let fg = if brightness >= 128 {
        egui::Color32::BLACK
    } else {
        ui.visuals().strong_text_color()
    };
    let (bg, fg) = (surface, fg);
    let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * strength).round() as u8;
    egui::Color32::from_rgb(
        mix(bg.r(), fg.r()),
        mix(bg.g(), fg.g()),
        mix(bg.b(), fg.b()),
    )
}

/// A cursor line color that can be seen on `surface`: when its brightness is
/// within 48 of the surface's, use the drawing's full-strength geometry tone.
fn cursor_look_color(ui: &egui::Ui, surface: egui::Color32, color: egui::Color32) -> egui::Color32 {
    let brightness = |c: egui::Color32| -> i32 {
        (i32::from(c.r()) * 299 + i32::from(c.g()) * 587 + i32::from(c.b()) * 114) / 1000
    };
    if (brightness(color) - brightness(surface)).abs() < 48 {
        geometry_tone(ui, surface, 1.0)
    } else {
        color
    }
}

/// The pane border when the host asks for one: the color behind the pane for
/// its rounded corners, and the list frame's own stroke at one point.
fn pane_border_for(ui: &egui::Ui, host: &dyn HatchHost) -> Option<(egui::Color32, egui::Stroke)> {
    host.pane_borders().then(|| {
        let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
        (
            ui.visuals().panel_fill,
            egui::Stroke::new(1.0, stroke.color),
        )
    })
}

/// Rounds a pane's corners over whatever its canvas drew (canvases paint
/// clipped to a plain rectangle, so lines would otherwise poke into the
/// rounded corners). Without a border the pane has no outline of its own:
/// the side's frame is the one frame around it. With one, the corners show
/// the color behind the pane and the rounded rectangle gets a one-point
/// stroke inside.
pub(super) fn finish_pane(
    painter: &egui::Painter,
    rect: egui::Rect,
    background: egui::Color32,
    border: Option<(egui::Color32, egui::Stroke)>,
) {
    let radius = PANE_RADIUS as f32;
    let corner_color = border.map_or(background, |(behind, _)| behind);
    let corners = [
        (rect.left_top(), egui::vec2(1.0, 1.0)),
        (rect.right_top(), egui::vec2(-1.0, 1.0)),
        (rect.right_bottom(), egui::vec2(-1.0, -1.0)),
        (rect.left_bottom(), egui::vec2(1.0, -1.0)),
    ];
    let mut mesh = egui::Mesh::default();
    for (corner, inward) in corners {
        // Fan from the square corner over the quarter arc: the region between
        // them is star-shaped from the corner, so a fan covers it exactly.
        let center = corner + inward * radius;
        let base = mesh.vertices.len() as u32;
        mesh.colored_vertex(corner, corner_color);
        const STEPS: u32 = 8;
        for step in 0..=STEPS {
            let t = step as f32 / STEPS as f32 * std::f32::consts::FRAC_PI_2;
            let point = center - egui::vec2(inward.x * t.cos(), inward.y * t.sin()) * radius;
            mesh.colored_vertex(point, corner_color);
        }
        for step in 0..STEPS {
            mesh.add_triangle(base, base + 1 + step, base + 2 + step);
        }
    }
    painter.add(egui::Shape::mesh(mesh));
    if let Some((_, stroke)) = border {
        painter.rect_stroke(rect, radius, stroke, egui::StrokeKind::Inside);
    }
}

/// The editable tile's border: a thick, glowing dashed outline with a square
/// grip at the middle of each edge, so it reads as something to drag. The
/// pointer turns into a resize arrow over an edge (see `tile_canvas`).
fn tile_border(painter: &egui::Painter, rect: egui::Rect, scale: f32, grips: bool) {
    let path = [
        rect.left_top(),
        rect.right_top(),
        rect.right_bottom(),
        rect.left_bottom(),
        rect.left_top(),
    ];
    let c = TILE_BOUNDARY_COLOR;
    let glow = [
        c.r() as f32 / 255.0,
        c.g() as f32 / 255.0,
        c.b() as f32 / 255.0,
    ];
    glow_polyline(painter, &path, 2.5 * scale, glow);
    painter.extend(egui::Shape::dashed_line(
        &path,
        egui::Stroke::new(2.5 * scale, c),
        TILE_BORDER_DASH.0 * scale,
        TILE_BORDER_DASH.1 * scale,
    ));
    if !grips {
        return;
    }
    for mid in [
        rect.center_top(),
        rect.center_bottom(),
        rect.left_center(),
        rect.right_center(),
    ] {
        let grip = egui::Rect::from_center_size(mid, egui::vec2(10.0, 10.0));
        painter.rect_filled(grip, 1.0, egui::Color32::from_rgb(0x1E, 0x1E, 0x23));
        painter.rect_stroke(
            grip,
            1.0,
            egui::Stroke::new(2.0, c),
            egui::StrokeKind::Inside,
        );
    }
}

/// Pill-shaped footer button (Cancel / Reset / Apply), per the sketch.
pub(crate) fn pill_button(
    ui: &mut egui::Ui,
    enabled: bool,
    text: &str,
    fill: egui::Color32,
) -> egui::Response {
    ui.add_enabled(
        enabled,
        egui::Button::new(egui::RichText::new(text).color(egui::Color32::WHITE))
            .fill(fill)
            .stroke(egui::Stroke::NONE)
            .corner_radius(11)
            .min_size(egui::vec2(120.0, 30.0)),
    )
}

fn fitted_tile_rect(
    bounds: egui::Rect,
    width: f64,
    height: f64,
    zoom: f32,
    pan: egui::Vec2,
) -> egui::Rect {
    let scale = tile_fit_scale(bounds, width, height) * zoom;
    egui::Rect::from_center_size(
        bounds.center() + pan,
        egui::vec2(width as f32 * scale, height as f32 * scale),
    )
}

fn tile_fit_scale(bounds: egui::Rect, width: f64, height: f64) -> f32 {
    ((bounds.width() - 28.0) / width as f32)
        .min((bounds.height() - 28.0) / height as f32)
        .max(f32::EPSILON)
}

fn tile_pitch(rect: egui::Rect) -> egui::Vec2 {
    // Protect divisors when the rectangle collapses at screen precision.
    egui::vec2(rect.width().max(f32::EPSILON), rect.height().max(f32::EPSILON))
}

fn preview_fit(size: egui::Vec2, tile: &PatternTile) -> f32 {
    ((size.x / 4.0) / tile.width as f32)
        .min((size.y / 4.0) / tile.height as f32)
        .max(0.01)
}

fn preview_min_zoom(size: egui::Vec2, tile: &PatternTile) -> f32 {
    if tile.width.max(tile.height) <= crate::model::editor::from_def::LEGACY_TILE_MM {
        return 0.25;
    }
    // A long, narrow repeat can otherwise fit thousands of cells across its
    // short axis. Bound the preview's draw work at the smallest visible scale.
    let repeats = (100_000.0 / tile.elements().len().max(1) as f32)
        .sqrt()
        .clamp(4.0, 64.0);
    let min_scale = (size.x / (tile.width as f32 * repeats))
        .max(size.y / (tile.height as f32 * repeats));
    (min_scale / preview_fit(size, tile)).max(0.25)
}

fn preview_wheel_zoom(zoom: f32, wheel: f32, floor: f32) -> f32 {
    // A very narrow large tile can start beyond the usual upper zoom.
    let ceiling = 8.0_f32.max(2.0 * floor);
    (zoom.max(floor) * (1.0 + wheel * 0.001)).clamp(floor, ceiling)
}

fn preview_cell_scale(size: egui::Vec2, tile: &PatternTile, zoom: f32) -> f32 {
    preview_fit(size, tile) * zoom.max(preview_min_zoom(size, tile))
}

#[cfg(test)]
#[test]
fn large_tile_fits_the_canvas_and_a_narrow_repeat_stays_bounded_in_preview() {
    let bounds = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::splat(48.0));
    let fitted = fitted_tile_rect(bounds, 2500.0, 1250.0, 1.0, egui::Vec2::ZERO);
    assert!((fitted.width() - 20.0).abs() < 0.001);
    assert!((fitted.height() - 10.0).abs() < 0.001);
    let preview_size = egui::vec2(220.0, 300.0);
    let narrow = PatternTile::new_rectangular(2500.0, 0.5);
    let scale = preview_cell_scale(preview_size, &narrow, 0.25);
    assert!(preview_size.y / (scale * narrow.height as f32) <= 64.001);
}

#[cfg(test)]
#[test]
fn subpixel_tile_pitch_preserves_snap_scale_and_neighbour_spacing() {
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(0.4, 80.0));
    let pitch = tile_pitch(rect);
    assert!((12.7 / f64::from(pitch.x) - 31.75).abs() < 1e-4);
    let neighbour = rect.translate(egui::vec2(pitch.x, 0.0));
    assert!((neighbour.left() - rect.right()).abs() < 1e-6);
}

#[cfg(test)]
#[test]
fn preview_repeat_cap_only_limits_large_tiles_and_clamps_wheel_zoom() {
    let size = egui::vec2(220.0, 300.0);
    let tile = PatternTile::new_rectangular(400.0, 0.5);
    assert_eq!(preview_min_zoom(size, &tile), 0.25);
    assert!((preview_cell_scale(size, &tile, 0.25) - preview_fit(size, &tile) * 0.25).abs() < 1e-6);

    let sliver = PatternTile::new_rectangular(2438.4, 12.7);
    let floor = preview_min_zoom(size, &sliver);
    assert!(floor > 0.25);
    let stored = preview_wheel_zoom(0.25, -200.0, floor);
    assert!((stored - floor).abs() < 1e-6);
    assert!(preview_wheel_zoom(stored, 100.0, floor) > stored);
}

fn resize_display_rect(
    origin_rect: egui::Rect,
    origin: &PatternTile,
    current: &PatternTile,
    gesture: PointerGesture,
) -> egui::Rect {
    let PointerGesture::Resize(edge) = gesture else {
        return origin_rect;
    };
    let scale_x = origin_rect.width() / origin.width as f32;
    let scale_y = origin_rect.height() / origin.height as f32;
    let width = current.width as f32 * scale_x;
    let height = current.height as f32 * scale_y;
    let left = match edge {
        ResizeEdge::Left => origin_rect.right() - width,
        _ => origin_rect.left(),
    };
    let right = match edge {
        ResizeEdge::Right => origin_rect.left() + width,
        _ => origin_rect.right(),
    };
    let top = match edge {
        ResizeEdge::Top => origin_rect.bottom() - height,
        _ => origin_rect.top(),
    };
    let bottom = match edge {
        ResizeEdge::Bottom => origin_rect.top() + height,
        _ => origin_rect.bottom(),
    };
    egui::Rect::from_min_max(egui::pos2(left, top), egui::pos2(right, bottom))
}

/// The inline warning for lines whose angle cannot repeat across the tile
/// (`validate_exportable`): a .pat family needs a direction that lands back on
/// a tile edge after a whole number of repeats.
fn untileable_lines_message(count: usize) -> String {
    let (subject, them) = if count == 1 {
        ("1 red line is at an angle that can't".to_owned(), "it")
    } else {
        (
            format!("{count} red lines are at angles that can't"),
            "them",
        )
    };
    format!(
        "{subject} repeat cleanly across the tile, so the pattern can't be exported yet. \
         Redraw {them} with POLAR on (it snaps to angles that do repeat), or change the tile size."
    )
}

/// The object snap for `point`: the nearest point snap in reach (boundary
/// points, ends, midpoints, centers, crossings), else the plain clamp onto a
/// tile edge line.
/// The start that makes the line from it to `end` (same length, same `end`)
/// run at the nearest repeating angle within `cone_deg`. Tries the simple
/// snap directions first, then every exportable direction. `None` when no
/// repeating angle is in the cone, or the result would not repeat.
fn repeating_line_start(
    tile: &PatternTile,
    start: Coordinate,
    end: Coordinate,
    cone_deg: f64,
) -> Option<Coordinate> {
    let (dx, dy) = (end.x() - start.x(), end.y() - start.y());
    let length = dx.hypot(dy);
    if length <= crate::model::editor::BOUNDARY_EPSILON_MM {
        return None;
    }
    let theta = dy.atan2(dx);
    let cone = cone_deg.to_radians();
    // Distance between two line angles, where a line and its reverse match.
    let line_gap = |a: f64| {
        let d = (theta - a).rem_euclid(std::f64::consts::PI);
        d.min(std::f64::consts::PI - d)
    };
    let nearest_in_cone = |dirs: Vec<f64>| {
        dirs.into_iter()
            .map(|a| (line_gap(a), a))
            .filter(|(gap, _)| *gap <= cone)
            .min_by(|x, y| x.0.total_cmp(&y.0))
            .map(|(_, a)| a)
    };
    let angle = nearest_in_cone(crate::model::editor::snap_directions(tile)).or_else(|| {
        nearest_in_cone(crate::model::editor::exportable_directions(
            tile.width,
            tile.height,
        ))
    })?;
    // Keep the sense of the original start-to-end vector: the repeating
    // direction or its reverse, whichever points the same way.
    let phi = if (angle - theta).cos() >= 0.0 {
        angle
    } else {
        angle + std::f64::consts::PI
    };
    let moved = Coordinate::new(end.x() - length * phi.cos(), end.y() - length * phi.sin());
    crate::model::editor::is_exportable_direction(
        (end.x() - moved.x(), end.y() - moved.y()),
        tile.width,
        tile.height,
    )
    .then_some(moved)
}

fn snap_to_existing_boundary(
    tile: &PatternTile,
    point: Coordinate,
    tolerance: f64,
) -> Coordinate {
    if let Some(snap) = tile.nearest_point_snap(point, tolerance) {
        return snap;
    }
    snap_to_tile_edges(point, tile.width, tile.height, tolerance)
}

fn snap_to_tile_edges(
    mut point: Coordinate,
    width: f64,
    height: f64,
    tolerance: f64,
) -> Coordinate {
    if point.x().abs() <= tolerance {
        point = Coordinate::new(0.0, point.y());
    } else if (point.x() - width).abs() <= tolerance {
        point = Coordinate::new(width, point.y());
    }
    if point.y().abs() <= tolerance {
        point = Coordinate::new(point.x(), 0.0);
    } else if (point.y() - height).abs() <= tolerance {
        point = Coordinate::new(point.x(), height);
    }
    point
}

fn model_to_screen(rect: egui::Rect, width: f64, height: f64, p: Coordinate) -> egui::Pos2 {
    egui::pos2(
        rect.left() + (p.x() / width) as f32 * rect.width(),
        rect.bottom() - (p.y() / height) as f32 * rect.height(),
    )
}

fn screen_to_model(rect: egui::Rect, width: f64, height: f64, p: egui::Pos2) -> Coordinate {
    Coordinate::new(
        ((p.x - rect.left()) / rect.width()) as f64 * width,
        ((rect.bottom() - p.y) / rect.height()) as f64 * height,
    )
}

/// The bounds of a selection rectangle, in tile millimetres.
fn selection_box_area(start: Coordinate, end: Coordinate) -> spatial_geometry::Area {
    spatial_geometry::Area::new(
        Coordinate::new(start.x().min(end.x()), start.y().min(end.y())),
        Coordinate::new(start.x().max(end.x()), start.y().max(end.y())),
    )
}

fn area_contains(area: &spatial_geometry::Area, point: &Coordinate) -> bool {
    let eps = 1e-7;
    point.x() >= area.min.x() - eps
        && point.x() <= area.max.x() + eps
        && point.y() >= area.min.y() - eps
        && point.y() <= area.max.y() + eps
}

/// The bounds of an arc, including the cardinal points it sweeps through.
fn arc_bounds(
    center: Coordinate,
    radius: f64,
    start_angle: f64,
    end_angle: f64,
) -> (Coordinate, Coordinate) {
    if (end_angle - start_angle).abs() >= std::f64::consts::TAU - 1e-9 {
        return (
            Coordinate::new(center.x() - radius, center.y() - radius),
            Coordinate::new(center.x() + radius, center.y() + radius),
        );
    }
    let (lo, hi) = if start_angle <= end_angle {
        (start_angle, end_angle)
    } else {
        (end_angle, start_angle)
    };
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut add = |angle: f64| {
        let x = center.x() + radius * angle.cos();
        let y = center.y() + radius * angle.sin();
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    };
    add(start_angle);
    add(end_angle);
    for k in -2..=2 {
        for base in [
            0.0,
            std::f64::consts::FRAC_PI_2,
            std::f64::consts::PI,
            3.0 * std::f64::consts::FRAC_PI_2,
        ] {
            let angle = base + k as f64 * std::f64::consts::TAU;
            if angle >= lo - 1e-12 && angle <= hi + 1e-12 {
                add(angle);
            }
        }
    }
    (Coordinate::new(min_x, min_y), Coordinate::new(max_x, max_y))
}

/// Whether the whole real curve of `element` lies in `area`.
fn element_in_area(element: &TileElement, area: &spatial_geometry::Area) -> bool {
    match element {
        TileElement::Point { at } => area_contains(area, at),
        TileElement::Line { p0, p1 } => area_contains(area, p0) && area_contains(area, p1),
        TileElement::Arc {
            center,
            radius,
            start_angle,
            end_angle,
        } => {
            let (min, max) = arc_bounds(*center, *radius, *start_angle, *end_angle);
            area_contains(area, &min) && area_contains(area, &max)
        }
        TileElement::Sketch { points } => points.iter().all(|p| area_contains(area, p)),
        TileElement::Spline { .. } => element
            .stroke_points(0.01)
            .iter()
            .all(|p| area_contains(area, p)),
    }
}

fn segment_touches_area(a: Coordinate, b: Coordinate, area: &spatial_geometry::Area) -> bool {
    spatial_geometry::intersection::segment_intersects_area(&a, &b, area)
}

/// Whether any point of the real curve of `element` lies in or touches `area`.
fn element_touches_area(element: &TileElement, area: &spatial_geometry::Area) -> bool {
    match element {
        TileElement::Point { at } => area_contains(area, at),
        TileElement::Line { p0, p1 } => segment_touches_area(*p0, *p1, area),
        TileElement::Sketch { points } => {
            points.iter().any(|p| area_contains(area, p))
                || points
                    .windows(2)
                    .any(|pair| segment_touches_area(pair[0], pair[1], area))
        }
        TileElement::Spline { .. } => {
            let points = element.stroke_points(0.01);
            points.iter().any(|p| area_contains(area, p))
                || points
                    .windows(2)
                    .any(|pair| segment_touches_area(pair[0], pair[1], area))
        }
        TileElement::Arc {
            center,
            radius,
            start_angle,
            end_angle,
        } => {
            let full = (end_angle - start_angle).abs() >= std::f64::consts::TAU - 1e-9;
            let at = |angle: f64| {
                Coordinate::new(
                    center.x() + radius * angle.cos(),
                    center.y() + radius * angle.sin(),
                )
            };
            if full {
                let (min, max) = arc_bounds(*center, *radius, *start_angle, *end_angle);
                if area_contains(area, &min) && area_contains(area, &max) {
                    return true;
                }
            } else if area_contains(area, &at(*start_angle)) || area_contains(area, &at(*end_angle))
            {
                return true;
            }
            let corners = [
                Coordinate::new(area.min.x(), area.min.y()),
                Coordinate::new(area.max.x(), area.min.y()),
                Coordinate::new(area.max.x(), area.max.y()),
                Coordinate::new(area.min.x(), area.max.y()),
            ];
            for i in 0..4 {
                let a = corners[i];
                let b = corners[(i + 1) % 4];
                for point in spatial_geometry::intersection::line_circle(&a, &b, center, *radius) {
                    let dx = b.x() - a.x();
                    let dy = b.y() - a.y();
                    let len = dx * dx + dy * dy;
                    let t = if len > 1e-18 {
                        ((point.x() - a.x()) * dx + (point.y() - a.y()) * dy) / len
                    } else {
                        0.0
                    };
                    if !(-1e-9..=1.0 + 1e-9).contains(&t) {
                        continue;
                    }
                    if full
                        || spatial_geometry::angle_in_arc_range(
                            center.angle_to(&point),
                            *start_angle,
                            *end_angle,
                            end_angle > start_angle,
                        )
                    {
                        return true;
                    }
                }
            }
            false
        }
    }
}

fn selection_box_matches(elements: &[TileElement], boxed: &SelectionBox) -> Vec<usize> {
    let area = selection_box_area(boxed.start, boxed.end);
    if area.width() <= 1e-9 || area.height() <= 1e-9 {
        return Vec::new();
    }
    let crossing = boxed.end.x() < boxed.start.x();
    elements
        .iter()
        .enumerate()
        .filter_map(|(index, element)| {
            let hit = if crossing {
                element_touches_area(element, &area)
            } else {
                element_in_area(element, &area)
            };
            hit.then_some(index)
        })
        .collect()
}

fn clip_segment_to_area(
    p0: Coordinate,
    p1: Coordinate,
    area: &spatial_geometry::Area,
) -> Option<(f64, f64)> {
    let (dx, dy) = (p1.x() - p0.x(), p1.y() - p0.y());
    let (mut t0, mut t1) = (0.0_f64, 1.0_f64);
    let p = [-dx, dx, -dy, dy];
    let q = [
        p0.x() - area.min.x(),
        area.max.x() - p0.x(),
        p0.y() - area.min.y(),
        area.max.y() - p0.y(),
    ];
    for i in 0..4 {
        if p[i].abs() < 1e-12 {
            if q[i] < 0.0 {
                return None;
            }
        } else {
            let r = q[i] / p[i];
            if p[i] < 0.0 {
                if r > t1 {
                    return None;
                }
                if r > t0 {
                    t0 = r;
                }
            } else {
                if r < t0 {
                    return None;
                }
                if r < t1 {
                    t1 = r;
                }
            }
        }
    }
    (t0 <= t1 + 1e-9).then_some((t0.min(t1), t1.max(t0)))
}

/// A point on the part of `element` in or nearest to `area`, for trimming or
/// extending everything a crossing rectangle touches.
fn pick_point_in_area(element: &TileElement, area: &spatial_geometry::Area) -> Coordinate {
    if let TileElement::Line { p0, p1 } = element {
        return clip_segment_to_area(*p0, *p1, area)
            .map(|(t0, t1)| p0.lerp(p1, ((t0 + t1) * 0.5).clamp(0.0, 1.0)))
            .unwrap_or_else(|| area.center());
    }
    let points = element.stroke_points(0.01);
    for pair in points.windows(2) {
        if let Some((t0, t1)) = clip_segment_to_area(pair[0], pair[1], area) {
            return pair[0].lerp(&pair[1], ((t0 + t1) * 0.5).clamp(0.0, 1.0));
        }
    }
    let center = area.center();
    points
        .iter()
        .find(|p| area_contains(area, p))
        .copied()
        .or_else(|| {
            points
                .iter()
                .copied()
                .min_by(|a, b| a.distance_to(&center).total_cmp(&b.distance_to(&center)))
        })
        .unwrap_or(center)
}

fn draw_styled_element(
    host: &dyn HatchHost,
    painter: &egui::Painter,
    rect: egui::Rect,
    tile: &PatternTile,
    index: usize,
    color: egui::Color32,
) {
    let tolerance = tile.width.max(tile.height) / rect.width().max(rect.height()) as f64 * 0.15;
    if let Some(TileElement::Point { at }) = tile.elements().get(index) {
        draw_point_dot(
            painter,
            model_to_screen(rect, tile.width, tile.height, *at),
            color,
        );
        return;
    }
    for (a, b) in host.stroke_segments(tile, index, tolerance) {
        painter.line_segment(
            [
                model_to_screen(rect, tile.width, tile.height, a),
                model_to_screen(rect, tile.width, tile.height, b),
            ],
            egui::Stroke::new(1.5, color),
        );
    }
}

/// A stipple dot: the 1.5 px line weight as a filled disc, never smaller than
/// two pixels across so a lone point stays visible.
fn draw_point_dot(painter: &egui::Painter, center: egui::Pos2, color: egui::Color32) {
    painter.circle_filled(center, 2.0, color);
}

fn draw_element(
    painter: &egui::Painter,
    rect: egui::Rect,
    width: f64,
    height: f64,
    element: &TileElement,
    color: egui::Color32,
) {
    match element {
        TileElement::Point { at } => {
            draw_point_dot(painter, model_to_screen(rect, width, height, *at), color)
        }
        TileElement::Spline { .. } | TileElement::Sketch { .. } => {
            let tolerance = width.max(height) / rect.width().max(rect.height()) as f64 * 0.5;
            let points = element
                .stroke_points(tolerance)
                .into_iter()
                .map(|point| model_to_screen(rect, width, height, point))
                .collect();
            painter.add(egui::Shape::line(points, egui::Stroke::new(1.5, color)));
        }
        TileElement::Line { p0, p1 } => {
            painter.line_segment(
                [
                    model_to_screen(rect, width, height, *p0),
                    model_to_screen(rect, width, height, *p1),
                ],
                egui::Stroke::new(1.5, color),
            );
        }
        TileElement::Arc {
            center,
            radius,
            start_angle,
            end_angle,
        } => {
            let steps = (((end_angle - start_angle).abs() * radius / width.max(height)
                * rect.width().max(rect.height()) as f64)
                / 3.0)
                .ceil()
                .clamp(8.0, 128.0) as usize;
            let points: Vec<_> = (0..=steps)
                .map(|i| {
                    let a = start_angle + (end_angle - start_angle) * i as f64 / steps as f64;
                    model_to_screen(
                        rect,
                        width,
                        height,
                        Coordinate::new(
                            center.x() + radius * a.cos(),
                            center.y() + radius * a.sin(),
                        ),
                    )
                })
                .collect();
            painter.add(egui::Shape::line(points, egui::Stroke::new(1.5, color)));
        }
    }
}

fn hit_resize_edge(rect: egui::Rect, pos: egui::Pos2) -> Option<ResizeEdge> {
    // Only the grip squares at the edge mid-points resize the tile; anywhere
    // else along an edge is canvas, so drawing can start and end on it.
    const REACH: f32 = 9.0;
    [
        (rect.left_center(), ResizeEdge::Left),
        (rect.right_center(), ResizeEdge::Right),
        (rect.center_top(), ResizeEdge::Top),
        (rect.center_bottom(), ResizeEdge::Bottom),
    ]
    .into_iter()
    .find(|(mid, _)| (pos.x - mid.x).abs() <= REACH && (pos.y - mid.y).abs() <= REACH)
    .map(|(_, edge)| edge)
}

#[cfg(test)]
mod existing_pattern_tests {
    use super::*;
    use crate::model::catalog::FillPatternDefData;
    use crate::model::fill::{FillPatternDef, FillPatternLine};
    use crate::model::line_pattern::LinePatternElement;
    use crate::ui::HatchTheme;

    /// The catalog these tests build: a plain list of entries, the contract
    /// every host implements. Each host's own library stays out of the kit.
    #[derive(Clone, Debug, PartialEq, Default)]
    struct TestCatalog {
        patterns: Vec<FillPatternDefData>,
        drawing: Option<Vec<FillPatternDefData>>,
    }

    impl PatternCatalog for TestCatalog {
        fn patterns(&self) -> &[FillPatternDefData] {
            &self.patterns
        }
        fn drawing_patterns(&self) -> Option<&[FillPatternDefData]> {
            self.drawing.as_deref()
        }
    }

    /// Line types for the tests: continuous, a dashed type, and a named
    /// "Hidden" type. Hosts supply their own list; these are only test data.
    fn test_lines() -> Vec<LinePattern> {
        let named = |name: &str, elements: Vec<LinePatternElement>| LinePattern {
            name: name.into(),
            description: String::new(),
            elements,
            builtin: false,
            meta: Default::default(),
        };
        vec![
            LinePattern::continuous(),
            named(
                "Dashed",
                vec![
                    LinePatternElement::Dash { length_mm: 6.0 },
                    LinePatternElement::Space { length_mm: 3.0 },
                ],
            ),
            named(
                "Hidden",
                vec![
                    LinePatternElement::Dash { length_mm: 2.0 },
                    LinePatternElement::Space { length_mm: 2.0 },
                ],
            ),
        ]
    }

    /// The Line Type dropdown is the app-wide one: one box that starts at the
    /// control with the current type on top, the four everyday types, an
    /// "Other" heading and then every line pattern; picking one sets the style
    /// the next drawn element gets.
    #[test]
    fn line_type_dropdown_is_the_shared_one_box_list_and_sets_the_creation_style() {
        use egui::{Event, PointerButton, Pos2, RawInput, Rect, Vec2};
        let lines = test_lines();
        let mut state = PatternEditorState::default();
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 500.0));
        let mut frame = 0u32;
        let mut run = |state: &mut PatternEditorState, events: Vec<Event>| {
            frame += 1;
            spatial_ui_kit::layout_output(ctx.run_ui(
                RawInput {
                    time: Some(f64::from(frame) / 60.0),
                    events,
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    ui.add_space(40.0);
                    state.line_type_combo(ui, &lines);
                },
            ))
        };
        let text_at = |out: &egui::FullOutput, label: &str| -> Option<Pos2> {
            fn walk(shape: &egui::Shape, label: &str, found: &mut Option<Pos2>) {
                match shape {
                    egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, label, found)),
                    egui::Shape::Text(t) if t.galley.text() == label && found.is_none() => {
                        *found = Some(t.pos + t.galley.rect.center().to_vec2())
                    }
                    _ => {}
                }
            }
            let mut found = None;
            out.shapes
                .iter()
                .for_each(|c| walk(&c.shape, label, &mut found));
            found
        };
        for _ in 0..3 {
            run(&mut state, Vec::new());
        }
        // The combo is the first thing in the row; its label "Line Type" sits
        // beside it. Click the closed control's text to open it.
        let closed = run(&mut state, Vec::new());
        let control = text_at(&closed, "Continuous").expect("closed control shows the type");
        let click =
            |state: &mut PatternEditorState,
             run: &mut dyn FnMut(&mut PatternEditorState, Vec<Event>) -> egui::FullOutput,
             at: Pos2| {
                run(state, vec![Event::PointerMoved(at)]);
                for pressed in [true, false] {
                    run(
                        state,
                        vec![Event::PointerButton {
                            pos: at,
                            button: PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        }],
                    );
                }
                run(state, Vec::new());
                run(state, Vec::new())
            };
        let open = click(&mut state, &mut run, control);
        assert!(
            text_at(&open, "Other").is_none(),
            "no Other heading when there is nothing under it"
        );
        for label in ["Hidden", "Dashed"] {
            assert!(
                text_at(&open, label).is_some(),
                "{label} is listed: open list"
            );
        }
        let top = text_at(&open, "Continuous").unwrap();
        assert!(
            (top.y - control.y).abs() < 1.0,
            "the current type stays in the control row: {top:?} vs {control:?}"
        );
        assert!(
            text_at(&open, "Hidden").unwrap().y > top.y,
            "others hang below"
        );
        let hidden = text_at(&open, "Hidden").unwrap();
        click(&mut state, &mut run, hidden);
        assert_eq!(state.creation_style.name, "Hidden");
    }

    /// With several elements selected the Line Type row shows a mixed state
    /// and leaves their styles alone until the person picks one; the pick
    /// becomes one undo step for all of them.
    #[test]
    fn line_type_shows_multiple_and_changes_all_selected_only_on_a_pick() {
        use egui::{Event, PointerButton, Pos2, RawInput, Rect, Vec2};
        let lines = test_lines();
        let hidden = find_line(&lines, "Hidden").unwrap().clone();
        let continuous = find_line(&lines, "Continuous").unwrap().clone();
        let host = test_host(false);
        let mut state = plain_state();
        for y in [30.0, 70.0] {
            state
                .tile
                .try_add(TileElement::Line {
                    p0: Coordinate::new(20.0, y),
                    p1: Coordinate::new(60.0, y),
                })
                .unwrap();
        }
        state.tile.set_style(0, hidden.clone());
        state.clear_history();
        state.selected = vec![0, 1];
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 700.0));
        let mut frame = 0u32;
        let mut run = |state: &mut PatternEditorState, events: Vec<Event>| {
            frame += 1;
            ctx.run_ui(
                RawInput {
                    time: Some(f64::from(frame) / 60.0),
                    events,
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    state.show(ui, &host, TileUnitPreference::Centimeters);
                },
            )
        };
        let text_at = |out: &egui::FullOutput, label: &str| -> Option<Pos2> {
            fn walk(shape: &egui::Shape, label: &str, found: &mut Option<Pos2>) {
                match shape {
                    egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, label, found)),
                    egui::Shape::Text(t) if t.galley.text() == label && found.is_none() => {
                        *found = Some(t.pos + t.galley.rect.center().to_vec2())
                    }
                    _ => {}
                }
            }
            let mut found = None;
            out.shapes
                .iter()
                .for_each(|c| walk(&c.shape, label, &mut found));
            found
        };
        for _ in 0..3 {
            run(&mut state, Vec::new()).drop_without_applying_deltas();
        }
        assert_eq!(state.tile.style(0), hidden);
        assert_eq!(state.tile.style(1), continuous);
        assert_eq!(state.creation_style, continuous);
        let closed = run(&mut state, Vec::new());
        assert!(
            text_at(&closed, "Multiple").is_some(),
            "mixed styles show Multiple"
        );
        let control = text_at(&closed, "Multiple").unwrap();
        closed.drop_without_applying_deltas();
        let click =
            |state: &mut PatternEditorState,
             run: &mut dyn FnMut(&mut PatternEditorState, Vec<Event>) -> egui::FullOutput,
             at: Pos2| {
                run(state, vec![Event::PointerMoved(at)]).drop_without_applying_deltas();
                for pressed in [true, false] {
                    run(
                        state,
                        vec![Event::PointerButton {
                            pos: at,
                            button: PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        }],
                    )
                    .drop_without_applying_deltas();
                }
                run(state, Vec::new()).drop_without_applying_deltas();
                run(state, Vec::new())
            };
        let open = click(&mut state, &mut run, control);
        let hidden_at = text_at(&open, "Hidden").expect("Hidden is listed");
        open.drop_without_applying_deltas();
        let picked = click(&mut state, &mut run, hidden_at);
        picked.drop_without_applying_deltas();
        assert_eq!(state.tile.style(0), hidden);
        assert_eq!(state.tile.style(1), hidden, "one pick styles all selected");
        assert_eq!(state.creation_style, hidden);
        assert!(state.undo());
        assert_eq!(state.tile.style(0), hidden);
        assert_eq!(state.tile.style(1), continuous, "the pick is one undo step");
        assert!(state.redo());
        assert_eq!(state.tile.style(1), hidden);
    }

    /// A tile-less entry with one horizontal line family: the kind a `.pat`
    /// import produces, which the editor converts into a drawn tile.
    fn hatch_entry(name: &str) -> FillPatternDefData {
        FillPatternDefData {
            name: name.into(),
            def: FillPatternDef {
                lines: vec![FillPatternLine {
                    angle: 0.0,
                    origin: Coordinate::new(0.0, 0.0),
                    offset: Coordinate::new(0.0, 5.0),
                    dash_lengths: Vec::new(),
                }],
            },
            source_tile: None,
            solid: false,
            meta: Default::default(),
        }
    }

    /// The editor's host in these tests: the kit's own contract, with the
    /// test line types and the DWG option the test chooses.
    struct TestHost {
        lines: Vec<LinePattern>,
        dwg: bool,
    }

    impl HatchHost for TestHost {
        fn theme(&self) -> HatchTheme {
            HatchTheme {
                surface: egui::Color32::from_gray(30),
                border: egui::Color32::from_gray(60),
                border_width: 1.0,
                label_foreground: egui::Color32::WHITE,
                label_background: egui::Color32::BLACK,
                tool_accent: egui::Color32::from_rgb(0x40, 0xE0, 0xD0),
            }
        }
        fn line_patterns(&self) -> &[LinePattern] {
            &self.lines
        }
        fn pattern_unit(&self) -> PatternUnit {
            PatternUnit::Millimeters
        }
        fn pat_description(&self) -> &str {
            "test host"
        }
        fn can_export_dwg(&self) -> bool {
            self.dwg
        }
    }

    fn test_host(dwg: bool) -> TestHost {
        TestHost {
            lines: test_lines(),
            dwg,
        }
    }

    /// A host with its own selection rectangle colors.
    struct ColorHost {
        window: (egui::Color32, egui::Color32),
        crossing: (egui::Color32, egui::Color32),
    }

    impl HatchHost for ColorHost {
        fn theme(&self) -> HatchTheme {
            test_host(false).theme()
        }
        fn line_patterns(&self) -> &[LinePattern] {
            &[]
        }
        fn pattern_unit(&self) -> PatternUnit {
            PatternUnit::Millimeters
        }
        fn pat_description(&self) -> &str {
            "color host"
        }
        fn selection_box_colors(&self, _ui: &egui::Ui) -> [(egui::Color32, egui::Color32); 2] {
            [self.window, self.crossing]
        }
    }

    /// A host that asks for the AutoCAD-style cursor look, with the chosen
    /// look and canvas surface.
    struct LookHost {
        lines: Vec<LinePattern>,
        look: Option<CursorLook>,
        surface: egui::Color32,
    }

    impl HatchHost for LookHost {
        fn theme(&self) -> HatchTheme {
            let mut theme = test_host(false).theme();
            theme.surface = self.surface;
            theme
        }
        fn line_patterns(&self) -> &[LinePattern] {
            &self.lines
        }
        fn pattern_unit(&self) -> PatternUnit {
            PatternUnit::Millimeters
        }
        fn pat_description(&self) -> &str {
            "test host"
        }
        fn cursor_look(&self) -> Option<CursorLook> {
            self.look
        }
    }

    fn look_host(look: Option<CursorLook>) -> LookHost {
        LookHost {
            lines: test_lines(),
            look,
            surface: test_host(false).theme().surface,
        }
    }

    /// A host that asks for footer messages, with Hatch Angles as chosen.
    struct FooterTestHost {
        lines: Vec<LinePattern>,
        angles: bool,
    }

    impl HatchHost for FooterTestHost {
        fn theme(&self) -> HatchTheme {
            test_host(false).theme()
        }
        fn line_patterns(&self) -> &[LinePattern] {
            &self.lines
        }
        fn pattern_unit(&self) -> PatternUnit {
            PatternUnit::Millimeters
        }
        fn pat_description(&self) -> &str {
            "test host"
        }
        fn hatch_angles(&self) -> bool {
            self.angles
        }
        fn footer_messages(&self) -> bool {
            true
        }
    }

    fn footer_host(angles: bool) -> FooterTestHost {
        FooterTestHost {
            lines: test_lines(),
            angles,
        }
    }

    /// A host that asks for pane borders, with no footer messages.
    struct BorderHost {
        lines: Vec<LinePattern>,
    }

    impl HatchHost for BorderHost {
        fn theme(&self) -> HatchTheme {
            test_host(false).theme()
        }
        fn line_patterns(&self) -> &[LinePattern] {
            &self.lines
        }
        fn pattern_unit(&self) -> PatternUnit {
            PatternUnit::Millimeters
        }
        fn pat_description(&self) -> &str {
            "test host"
        }
        fn pane_borders(&self) -> bool {
            true
        }
    }

    /// A host that asks for the window's even 14-point margins.
    struct EvenMarginsHost {
        lines: Vec<LinePattern>,
    }

    impl HatchHost for EvenMarginsHost {
        fn theme(&self) -> HatchTheme {
            test_host(false).theme()
        }
        fn line_patterns(&self) -> &[LinePattern] {
            &self.lines
        }
        fn pattern_unit(&self) -> PatternUnit {
            PatternUnit::Millimeters
        }
        fn pat_description(&self) -> &str {
            "test host"
        }
        fn even_margins(&self) -> bool {
            true
        }
    }

    fn even_margins_host() -> EvenMarginsHost {
        EvenMarginsHost {
            lines: test_lines(),
        }
    }

    /// A host whose canvas surface is light under a dark theme.
    struct LightSurfaceHost {
        lines: Vec<LinePattern>,
    }

    impl HatchHost for LightSurfaceHost {
        fn theme(&self) -> HatchTheme {
            let mut theme = test_host(false).theme();
            theme.surface = egui::Color32::WHITE;
            theme
        }
        fn line_patterns(&self) -> &[LinePattern] {
            &self.lines
        }
        fn pattern_unit(&self) -> PatternUnit {
            PatternUnit::Millimeters
        }
        fn pat_description(&self) -> &str {
            "test host"
        }
        fn hatch_angles(&self) -> bool {
            true
        }
    }

    #[test]
    fn three_point_arc_runs_through_the_middle_click_either_way_round() {
        let (a, b, c) = (
            Coordinate::new(10.0, 0.0),
            Coordinate::new(0.0, 10.0),
            Coordinate::new(-10.0, 0.0),
        );
        // Counter-clockwise over the top: stored start-to-end as clicked.
        let (centre, radius, start, end) = arc_from_clicks(ArcMode::ThreePoint, [a, b, c]).unwrap();
        assert!(centre.x().abs() < 1e-9 && centre.y().abs() < 1e-9);
        assert!((radius - 10.0).abs() < 1e-9);
        assert!(start.abs() < 1e-9 && (end - std::f64::consts::PI).abs() < 1e-9);
        // The same end points but through the bottom: clockwise, so it is
        // stored counter-clockwise from the far end.
        let below = Coordinate::new(0.0, -10.0);
        let (_, _, start, end) = arc_from_clicks(ArcMode::ThreePoint, [a, below, c]).unwrap();
        assert!((start - std::f64::consts::PI).abs() < 1e-9);
        assert!((end - std::f64::consts::TAU).abs() < 1e-9);
        // Collinear points are not an arc.
        let line = [a, Coordinate::new(0.0, 0.0), c];
        assert!(arc_from_clicks(ArcMode::ThreePoint, line).is_none());
    }

    #[test]
    fn resize_only_answers_over_the_mid_point_grips() {
        let rect = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(100.0, 100.0));
        assert_eq!(
            hit_resize_edge(rect, egui::pos2(100.0, 50.0)),
            Some(ResizeEdge::Right)
        );
        assert_eq!(
            hit_resize_edge(rect, egui::pos2(50.0, 0.0)),
            Some(ResizeEdge::Top)
        );
        // Along the edge but away from the grip: just canvas.
        assert_eq!(hit_resize_edge(rect, egui::pos2(100.0, 20.0)), None);
        assert_eq!(hit_resize_edge(rect, egui::pos2(10.0, 0.0)), None);
    }

    #[test]
    fn object_snap_reaches_the_interior_end_of_an_existing_line() {
        // Item 22: only points on the tile border were snap targets, so a new
        // line could never land exactly on a vertex inside the tile.
        let mut state = PatternEditorState::default();
        state.assists = DrawingAssists {
            angle_snap: false,
            object_snap: true,
            ..DrawingAssists::default()
        };
        state.set_tool(PatternEditorTool::Line);
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(0.0, 50.0),
                p1: Coordinate::new(40.0, 30.0),
            })
            .unwrap();
        let near = Coordinate::new(40.5, 30.4);
        let snapped = state.assist_point(near);
        assert!((snapped.x() - 40.0).abs() < 1e-9 && (snapped.y() - 30.0).abs() < 1e-9);
        // Through the line tool end to end.
        state.click_tile(Coordinate::new(70.0, 80.0));
        state.click_tile(near);
        let TileElement::Line { p1, .. } = state.tile.elements()[1].clone() else {
            panic!("a line")
        };
        assert!((p1.x() - 40.0).abs() < 1e-9 && (p1.y() - 30.0).abs() < 1e-9);
        // Out of reach: not snapped.
        let far = Coordinate::new(45.0, 30.0);
        assert_eq!(state.assist_point(far), far);
    }

    #[test]
    fn object_snap_reaches_an_existing_line_midpoint() {
        let mut state = PatternEditorState::default();
        state.assists = DrawingAssists {
            angle_snap: false,
            object_snap: true,
            ..DrawingAssists::default()
        };
        state.set_tool(PatternEditorTool::Line);
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(20.0, 30.0),
                p1: Coordinate::new(60.0, 30.0),
            })
            .unwrap();

        let near = Coordinate::new(40.4, 30.2);
        let snapped = state.assist_point(near);
        assert_eq!(snapped, Coordinate::new(40.0, 30.0));

        state.click_tile(Coordinate::new(70.0, 70.0));
        state.click_tile(near);
        let TileElement::Line { p1, .. } = state.tile.elements()[1].clone() else {
            panic!("a line")
        };
        assert_eq!(p1, Coordinate::new(40.0, 30.0));
    }

    #[test]
    fn the_untileable_lines_warning_is_plain_and_counts_lines() {
        let many = untileable_lines_message(4);
        assert_eq!(
            many,
            "4 red lines are at angles that can't repeat cleanly across the tile, so the pattern can't be exported yet. Redraw them with POLAR on (it snaps to angles that do repeat), or change the tile size."
        );
        assert_eq!(
            untileable_lines_message(1),
            "1 red line is at an angle that can't repeat cleanly across the tile, so the pattern can't be exported yet. Redraw it with POLAR on (it snaps to angles that do repeat), or change the tile size."
        );
    }

    #[test]
    fn apply_pressed_twice_before_the_answer_sends_one_request() {
        // Item 23: a second Apply before the first answer went out as a
        // "new pattern" again and the app refused it as a name clash.
        let mut state = PatternEditorState::default();
        assert!(state.try_begin_apply().is_some());
        assert!(state.try_begin_apply().is_none());
    }

    #[test]
    fn drawing_may_start_and_end_outside_the_tile_and_keeps_the_inside_part() {
        let mut state = PatternEditorState::default();
        state.assists = DrawingAssists {
            angle_snap: false,
            object_snap: false,
            ..DrawingAssists::default()
        };
        state.set_tool(PatternEditorTool::Line);
        state.click_tile(Coordinate::new(-50.0, -50.0));
        state.click_tile(Coordinate::new(150.0, 150.0));
        let [TileElement::Line { p0, p1 }] = state.tile.elements() else {
            panic!("one clipped line, got {:?}", state.tile.elements());
        };
        assert!(p0.x().abs() < 1e-6 && p0.y().abs() < 1e-6);
        assert!((p1.x() - 100.0).abs() < 1e-6 && (p1.y() - 100.0).abs() < 1e-6);
        // Both ends land on corners, and a corner touches two edges, so each
        // gives two boundary points plus their mirrors.
        assert_eq!(state.tile.boundary_points().len(), 8);

        // A circle centred on a corner keeps its quarter inside.
        let mut state = PatternEditorState::default();
        state.set_tool(PatternEditorTool::Circle);
        state.click_tile(Coordinate::new(100.0, 100.0));
        state.click_tile(Coordinate::new(140.0, 100.0));
        assert_eq!(state.tile.elements().len(), 1);

        // Entirely outside: nothing added, and it says so.
        let mut state = PatternEditorState::default();
        state.set_tool(PatternEditorTool::Line);
        state.click_tile(Coordinate::new(-30.0, 10.0));
        state.click_tile(Coordinate::new(-10.0, 90.0));
        assert!(state.tile.elements().is_empty());
        assert!(state.error.is_some());
    }

    #[test]
    fn grips_move_ends_bend_arcs_and_keep_the_line_type() {
        let c = |x: f64, y: f64| Coordinate::new(x, y);
        let line = TileElement::Line {
            p0: c(20.0, 20.0),
            p1: c(60.0, 20.0),
        };
        // A line has two end grips and a middle one.
        assert_eq!(element_grips(&line).len(), 3);
        assert_eq!(
            apply_grip(
                &line,
                GripKind::End,
                c(60.0, 20.0),
                c(80.0, 50.0),
                100.0,
                100.0
            ),
            Some(TileElement::Line {
                p0: c(20.0, 20.0),
                p1: c(80.0, 50.0)
            })
        );
        assert_eq!(
            apply_grip(
                &line,
                GripKind::Mid,
                c(40.0, 20.0),
                c(40.0, 30.0),
                100.0,
                100.0
            ),
            Some(TileElement::Line {
                p0: c(20.0, 30.0),
                p1: c(60.0, 30.0)
            })
        );
        // Dragging an arc's middle bends it through the dragged point.
        let arc = TileElement::Arc {
            center: c(50.0, 50.0),
            radius: 30.0,
            start_angle: 0.0,
            end_angle: std::f64::consts::PI,
        };
        let top = c(50.0, 80.0);
        let flatter = c(50.0, 60.0);
        let Some(TileElement::Arc { radius, .. }) =
            apply_grip(&arc, GripKind::Mid, top, flatter, 100.0, 100.0)
        else {
            panic!("an arc bends to an arc");
        };
        assert!(
            radius > 30.0,
            "a flatter arc has a bigger radius, got {radius}"
        );
        // A whole circle's one grip changes its radius.
        let circle = TileElement::Arc {
            center: c(50.0, 50.0),
            radius: 10.0,
            start_angle: 0.0,
            end_angle: std::f64::consts::TAU,
        };
        assert_eq!(element_grips(&circle).len(), 1);

        // Through the state: the line's type survives a grip move, and moving
        // an end out of the tile clips it at the edge.
        let mut state = PatternEditorState::default();
        state.tile.try_add(line.clone()).unwrap();
        let dashed = test_lines()
            .into_iter()
            .find(|p| !p.elements.is_empty())
            .expect("a built-in dashed pattern");
        state.tile.set_style(0, dashed.clone());
        state.selected = vec![0];
        state.grip_drag = Some(GripDrag {
            index: 0,
            kind: GripKind::End,
            original: line,
            from: c(60.0, 20.0),
            to: c(160.0, 20.0),
        });
        state.finish_grip_drag();
        assert_eq!(
            state.tile.elements(),
            &[TileElement::Line {
                p0: c(20.0, 20.0),
                p1: c(100.0, 20.0)
            }]
        );
        assert_eq!(state.tile.style(0), dashed);
    }

    #[test]
    fn middle_grip_keeps_edge_to_edge_lines_on_their_edges() {
        let c = |x: f64, y: f64| Coordinate::new(x, y);
        let (w, h) = (100.0, 100.0);
        let on = |v: f64, edge: f64| (v - edge).abs() <= crate::model::editor::BOUNDARY_EPSILON_MM;

        // Left edge to right edge, dragged diagonally: only up or down moves.
        let lr = TileElement::Line {
            p0: c(0.0, 30.0),
            p1: c(w, 30.0),
        };
        let Some(TileElement::Line { p0, p1 }) =
            apply_grip(&lr, GripKind::Mid, c(50.0, 30.0), c(70.0, 45.0), w, h)
        else {
            panic!("a line moves to a line");
        };
        assert!(
            on(p0.x(), 0.0) && on(p1.x(), w),
            "ends stay on left and right"
        );
        assert_eq!((p0.y(), p1.y()), (45.0, 45.0));

        // Bottom edge to top edge, dragged diagonally: only sideways moves.
        let bt = TileElement::Line {
            p0: c(30.0, 0.0),
            p1: c(30.0, h),
        };
        let Some(TileElement::Line { p0, p1 }) =
            apply_grip(&bt, GripKind::Mid, c(30.0, 50.0), c(45.0, 70.0), w, h)
        else {
            panic!("a line moves to a line");
        };
        assert!(
            on(p0.y(), 0.0) && on(p1.y(), h),
            "ends stay on bottom and top"
        );
        assert_eq!((p0.x(), p1.x()), (45.0, 45.0));

        // A slanted edge-to-edge line keeps both ends on their edges.
        let slant = TileElement::Line {
            p0: c(0.0, 20.0),
            p1: c(w, 60.0),
        };
        let Some(TileElement::Line { p0, p1 }) =
            apply_grip(&slant, GripKind::Mid, c(50.0, 40.0), c(60.0, 55.0), w, h)
        else {
            panic!("a line moves to a line");
        };
        assert!(on(p0.x(), 0.0), "start stays on the left edge");
        assert!(on(p1.x(), w), "end stays on the right edge");

        // An interior line moves freely in both directions.
        let inner = TileElement::Line {
            p0: c(20.0, 20.0),
            p1: c(60.0, 20.0),
        };
        assert_eq!(
            apply_grip(&inner, GripKind::Mid, c(40.0, 20.0), c(50.0, 35.0), w, h),
            Some(TileElement::Line {
                p0: c(30.0, 35.0),
                p1: c(70.0, 35.0)
            })
        );

        // Corner to opposite corner keeps the whole move.
        let diag = TileElement::Line {
            p0: c(0.0, 0.0),
            p1: c(w, h),
        };
        assert_eq!(
            apply_grip(&diag, GripKind::Mid, c(50.0, 50.0), c(60.0, 40.0), w, h),
            Some(TileElement::Line {
                p0: c(10.0, -10.0),
                p1: c(110.0, 90.0)
            })
        );

        // The committed line matches the live preview.
        let mut state = PatternEditorState::default();
        state.tile.try_add(lr.clone()).unwrap();
        let (from, to) = (c(50.0, 30.0), c(70.0, 45.0));
        let preview = apply_grip(&lr, GripKind::Mid, from, to, w, h);
        state.selected = vec![0];
        state.grip_drag = Some(GripDrag {
            index: 0,
            kind: GripKind::Mid,
            original: lr,
            from,
            to,
        });
        state.finish_grip_drag();
        assert_eq!(Some(state.tile.elements()[0].clone()), preview);
    }

    #[test]
    fn editor_opens_in_select_and_delete_removes_the_selected_line() {
        let mut state = PatternEditorState::default();
        assert_eq!(state.tool, PatternEditorTool::Select);
        for y in [20.0, 60.0] {
            state
                .tile
                .try_add(TileElement::Line {
                    p0: Coordinate::new(20.0, y),
                    p1: Coordinate::new(40.0, y),
                })
                .unwrap();
        }
        state.click_tile(Coordinate::new(30.0, 60.0));
        assert_eq!(state.selected, vec![1]);
        state.delete_selected();
        assert_eq!(state.tile.elements().len(), 1);
        assert!(state.selected.is_empty());
        state.delete_selected();
        assert_eq!(state.tile.elements().len(), 1);
    }

    #[test]
    fn the_ribbon_has_a_select_item_that_arms_select() {
        let mut state = PatternEditorState::default();
        state.set_tool(PatternEditorTool::Line);
        let groups = state.ribbon_groups();
        let items: Vec<&MiniRibbonItem<RibbonAction>> =
            groups.iter().flat_map(|group| group.items.iter()).collect();
        let select_at = items
            .iter()
            .position(|item| item.id == "hatch_editor.select")
            .expect("Select item");
        let line_at = items
            .iter()
            .position(|item| item.id == "hatch_editor.line")
            .expect("Line item");
        assert!(select_at < line_at, "Select sits left of the drawing tools");
        let select = items[select_at];
        assert_eq!(select.glyph, "select");
        assert_eq!(select.label, "Select");
        assert_eq!(select.action, RibbonAction::Tool(PatternEditorTool::Select));
        assert!(!select.selected);
        if let RibbonAction::Tool(tool) = select.action {
            state.set_tool(tool);
        }
        assert_eq!(state.tool, PatternEditorTool::Select);
        let groups = state.ribbon_groups();
        let select = groups
            .iter()
            .flat_map(|group| group.items.iter())
            .find(|item| item.id == "hatch_editor.select")
            .expect("Select item");
        assert!(select.selected, "Select shows as the armed tool");
    }

    #[test]
    fn footer_messages_put_an_error_in_the_footer_only() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let library = library_with_tile();
        let req = request_for(Some("Drawn Tile"), false);
        let host = footer_host(false);
        run_footer_frames(&ctx, &req, &library, &host, 3);
        edit_open_state(&ctx, |state| {
            state.error = Some("The pattern was refused.".into());
        });
        let out = run_footer_frames(&ctx, &req, &library, &host, 2);
        let rows = text_rows(&out);
        let found: Vec<_> = rows
            .iter()
            .filter(|(text, _, _)| text.contains("The pattern was refused."))
            .collect();
        assert_eq!(found.len(), 1, "{rows:?}");
        let layout = drawn(&ctx);
        assert!(
            layout.parts.footer.contains_rect(found[0].1),
            "{:?}",
            found[0].1
        );
        assert!(
            !found[0].1.intersects(layout.canvas),
            "not over the drawing"
        );
        assert!(
            !found[0].1.intersects(layout.preview),
            "not under the settings"
        );
    }

    #[test]
    fn footer_messages_put_the_red_line_status_in_the_left_column_only() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let library = library_with_tile();
        let req = request_for(Some("Drawn Tile"), false);
        let host = footer_host(true);
        run_footer_frames(&ctx, &req, &library, &host, 3);
        edit_open_state(&ctx, |state| {
            state.tile = PatternTile::new_square(100.0);
            state
                .tile
                .try_add(TileElement::Line {
                    p0: Coordinate::new(10.0, 10.0),
                    p1: Coordinate::new(79.282_032_302_755, 50.0),
                })
                .unwrap();
            state.clear_history();
            state.drop_angle_note();
            state.refresh_untileable_lines();
        });
        let out = run_footer_frames(&ctx, &req, &library, &host, 2);
        let rows = text_rows(&out);
        let found: Vec<_> = rows
            .iter()
            .filter(|(text, _, _)| text.contains("cannot repeat in a hatch"))
            .collect();
        assert_eq!(found.len(), 1, "{rows:?}");
        let layout = drawn(&ctx);
        assert!(
            layout.parts.side.contains_rect(found[0].1),
            "in the side: {:?}",
            found[0].1
        );
        assert!(!layout.parts.footer.contains_rect(found[0].1));
        assert!(
            !found[0].1.intersects(layout.canvas),
            "not over the drawing"
        );
        assert!(
            found[0].1.center().x < layout.canvas.left(),
            "in the left column: {:?}",
            found[0].1
        );
        let use_row: Vec<_> = rows
            .iter()
            .filter(|(text, _, _)| text.starts_with("Use "))
            .collect();
        assert_eq!(use_row.len(), 1, "{rows:?}");
        assert!(layout.parts.side.contains_rect(use_row[0].1));
        assert!(!layout.parts.footer.contains_rect(use_row[0].1));
        assert!(use_row[0].1.top() >= found[0].1.bottom());
    }

    #[test]
    fn footer_messages_put_the_angle_note_in_the_left_column_only() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let library = library_with_tile();
        let req = request_for(Some("Drawn Tile"), false);
        let host = footer_host(true);
        run_footer_frames(&ctx, &req, &library, &host, 3);
        edit_open_state(&ctx, |state| {
            state.tile = PatternTile::new_square(100.0);
            state.clear_history();
            state.assists.object_snap = false;
            state.assists.angle_snap = false;
            state.hatch_angles = Some(HatchAngles::AfterDrawing);
            state.set_tool(PatternEditorTool::Line);
            state.click_tile(Coordinate::new(10.0, 10.0));
            state.click_tile(Coordinate::new(79.282_032_302_755, 50.0));
        });
        let out = run_footer_frames(&ctx, &req, &library, &host, 2);
        let rows = text_rows(&out);
        let found: Vec<_> = rows
            .iter()
            .filter(|(text, _, _)| text.contains("30° became 29.7°"))
            .collect();
        assert_eq!(found.len(), 1, "{rows:?}");
        let layout = drawn(&ctx);
        assert!(
            layout.parts.side.contains_rect(found[0].1),
            "in the side: {:?}",
            found[0].1
        );
        assert!(!layout.parts.footer.contains_rect(found[0].1));
        assert!(
            !found[0].1.intersects(layout.canvas),
            "not over the drawing"
        );
        let hatch_angles = text_named(&rows, "Hatch Angles");
        assert!(
            found[0].1.top() >= hatch_angles.bottom(),
            "below Hatch Angles: {:?} vs {:?}",
            found[0].1,
            hatch_angles
        );
        for label in ["OK", "Put It Back", "Why?"] {
            let rect = text_named(&rows, label);
            assert!(
                layout.parts.side.contains_rect(rect),
                "{label} in the side: {rect:?}"
            );
            assert!(
                !layout.parts.footer.contains_rect(rect),
                "{label} not in footer"
            );
            assert!(rect.top() >= found[0].1.bottom(), "{label} under the note");
        }
        edit_open_state(&ctx, |state| {
            state.why_open = true;
        });
        let out = run_footer_frames(&ctx, &req, &library, &host, 1);
        let rows = text_rows(&out);
        let why = text_named(&rows, "Why?");
        let explain = rows
            .iter()
            .find(|(text, _, _)| text.contains("It works like roof pitch"))
            .expect("the explanation is shown");
        assert!(
            explain.1.top() >= why.bottom(),
            "the explanation sits under Why?: {:?} vs {:?}",
            explain.1,
            why
        );
        assert!(
            explain.1.left() >= layout.parts.side.left()
                && explain.1.right() <= layout.canvas.left(),
            "the explanation is in the left column: {:?}",
            explain.1
        );
        assert!(!layout.parts.footer.contains_rect(explain.1));
    }

    #[test]
    fn footer_messages_show_one_newest_first_and_the_next_when_it_clears() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let library = library_with_tile();
        let req = request_for(Some("Drawn Tile"), false);
        let host = footer_host(false);
        run_footer_frames(&ctx, &req, &library, &host, 3);
        edit_open_state(&ctx, |state| {
            state.error = Some("The older refusal.".into());
        });
        let out = run_footer_frames(&ctx, &req, &library, &host, 1);
        assert!(visible_text(&out).contains("The older refusal."));
        edit_open_state(&ctx, |state| {
            state.note = Some("The newer note.".into());
        });
        let out = run_footer_frames(&ctx, &req, &library, &host, 1);
        let text = visible_text(&out);
        assert!(text.contains("The newer note."), "{text}");
        assert!(!text.contains("The older refusal."), "only newest: {text}");
        edit_open_state(&ctx, |state| {
            state.note = None;
        });
        let out = run_footer_frames(&ctx, &req, &library, &host, 1);
        let text = visible_text(&out);
        assert!(text.contains("The older refusal."), "{text}");
        assert!(!text.contains("The newer note."), "{text}");
    }

    #[test]
    fn a_long_copy_notice_keeps_its_buttons_in_the_left_column_at_the_narrowest_window() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let library = TestCatalog {
            patterns: vec![FillPatternDefData {
                name: "Solid Fill".into(),
                def: FillPatternDef { lines: Vec::new() },
                source_tile: None,
                solid: true,
                meta: Default::default(),
            }],
            drawing: None,
        };
        let req = request_for(Some("Solid Fill"), false);
        let host = footer_host(false);
        let out = run_footer_frames_at(&ctx, &req, &library, &host, 3, egui::vec2(1060.0, 700.0));
        let rows = text_rows(&out);
        let layout = drawn(&ctx);
        for label in ["New pattern", "Edit a copy", "Dismiss"] {
            let rect = text_named(&rows, label);
            assert!(
                layout.parts.side.contains_rect(rect),
                "{label}: {rect:?} in {:?}",
                layout.parts.side
            );
            assert!(
                !layout.parts.footer.contains_rect(rect),
                "{label} is not in the footer: {rect:?}"
            );
            assert!(
                rect.center().x < layout.canvas.left(),
                "{label} is in the left column: {rect:?}"
            );
        }
    }

    #[test]
    fn default_host_draws_no_pane_borders_and_keeps_the_surface_corners() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        ctx.set_visuals(egui::Visuals::dark());
        let library = library_with_tile();
        let output = run_mock(
            &ctx,
            request_for(Some("Drawn Tile"), false),
            &library,
            3,
            Vec::new(),
        );
        let layout = drawn(&ctx);
        let surface = test_host(false).theme().surface;
        let mut border_rects = 0;
        let mut mesh_colors = Vec::new();
        fn walk(
            shape: &egui::Shape,
            preview: egui::Rect,
            canvas: egui::Rect,
            border_rects: &mut usize,
            mesh_colors: &mut Vec<egui::Color32>,
        ) {
            match shape {
                egui::Shape::Rect(r) => {
                    if (r.rect == preview || r.rect == canvas) && r.stroke.width > 0.0 {
                        *border_rects += 1;
                    }
                }
                egui::Shape::Mesh(mesh) => {
                    let corners = |rect: egui::Rect| {
                        [
                            rect.left_top(),
                            rect.right_top(),
                            rect.right_bottom(),
                            rect.left_bottom(),
                        ]
                        .iter()
                        .all(|corner| mesh.vertices.iter().any(|v| v.pos == *corner))
                    };
                    let corner_mesh =
                        mesh.vertices.len() == 40 && (corners(preview) || corners(canvas));
                    if corner_mesh {
                        mesh_colors.extend(mesh.vertices.iter().map(|v| v.color));
                    }
                }
                egui::Shape::Vec(v) => v
                    .iter()
                    .for_each(|s| walk(s, preview, canvas, border_rects, mesh_colors)),
                _ => {}
            }
        }
        for clipped in &output.shapes {
            walk(
                &clipped.shape,
                layout.preview,
                layout.canvas,
                &mut border_rects,
                &mut mesh_colors,
            );
        }
        drop(output);
        assert_eq!(border_rects, 0, "no pane border by default");
        assert!(!mesh_colors.is_empty());
        assert!(
            mesh_colors.iter().all(|color| *color == surface),
            "the default corners stay the pane surface: {mesh_colors:?}"
        );
    }

    #[test]
    fn pane_borders_stroke_both_panes_and_show_the_side_at_the_corners() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        ctx.set_visuals(egui::Visuals::dark());
        let library = library_with_tile();
        let host = BorderHost {
            lines: test_lines(),
        };
        let output = run_footer_frames(
            &ctx,
            &request_for(Some("Drawn Tile"), false),
            &library,
            &host,
            3,
        );
        let layout = drawn(&ctx);
        let visuals = egui::Visuals::dark();
        let stroke = egui::Stroke::new(1.0, visuals.widgets.noninteractive.bg_stroke.color);
        let behind = visuals.panel_fill;
        let mut preview_border = false;
        let mut canvas_border = false;
        let mut mesh_colors = Vec::new();
        fn walk(
            shape: &egui::Shape,
            preview: egui::Rect,
            canvas: egui::Rect,
            stroke: egui::Stroke,
            preview_border: &mut bool,
            canvas_border: &mut bool,
            mesh_colors: &mut Vec<egui::Color32>,
        ) {
            match shape {
                egui::Shape::Rect(r) => {
                    let rounded = r.corner_radius == egui::CornerRadius::same(PANE_RADIUS);
                    if r.stroke == stroke && rounded {
                        if r.rect == preview {
                            *preview_border = true;
                        }
                        if r.rect == canvas {
                            *canvas_border = true;
                        }
                    }
                }
                egui::Shape::Mesh(mesh) => {
                    let corners = |rect: egui::Rect| {
                        [
                            rect.left_top(),
                            rect.right_top(),
                            rect.right_bottom(),
                            rect.left_bottom(),
                        ]
                        .iter()
                        .all(|corner| mesh.vertices.iter().any(|v| v.pos == *corner))
                    };
                    let corner_mesh =
                        mesh.vertices.len() == 40 && (corners(preview) || corners(canvas));
                    if corner_mesh {
                        mesh_colors.extend(mesh.vertices.iter().map(|v| v.color));
                    }
                }
                egui::Shape::Vec(v) => v.iter().for_each(|s| {
                    walk(
                        s,
                        preview,
                        canvas,
                        stroke,
                        preview_border,
                        canvas_border,
                        mesh_colors,
                    )
                }),
                _ => {}
            }
        }
        for clipped in &output.shapes {
            walk(
                &clipped.shape,
                layout.preview,
                layout.canvas,
                stroke,
                &mut preview_border,
                &mut canvas_border,
                &mut mesh_colors,
            );
        }
        drop(output);
        assert!(preview_border, "the preview pane has the border");
        assert!(canvas_border, "the drawing pane has the border");
        assert!(!mesh_colors.is_empty());
        assert!(
            mesh_colors.iter().all(|color| *color == behind),
            "the corners show the color behind the pane: {mesh_colors:?}"
        );
    }

    #[test]
    fn footer_status_is_centered_between_the_zoom_words_and_close() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let library = library_with_tile();
        let req = request_for(Some("Drawn Tile"), false);
        let host = footer_host(false);
        let out = run_footer_frames(&ctx, &req, &library, &host, 3);
        let rows = text_rows(&out);
        let status = text_named(&rows, "Saved");
        let zoom = text_named(&rows, "100%  ·  Ctrl +/− or Ctrl+wheel");
        let close = text_named(&rows, "Close");
        let close_button_left = close.center().x - 60.0;
        let room_center = (zoom.right() + close_button_left) / 2.0;
        assert!(
            (status.center().x - room_center).abs() <= 1.0,
            "status at {:?} in room centered {room_center}",
            status
        );
    }

    #[test]
    fn footer_plain_message_centers_with_status_sixteen_apart() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let library = library_with_tile();
        let req = request_for(Some("Drawn Tile"), false);
        let host = footer_host(false);
        run_footer_frames(&ctx, &req, &library, &host, 3);
        edit_open_state(&ctx, |state| {
            state.error = Some("The pattern was refused.".into());
        });
        let out = run_footer_frames(&ctx, &req, &library, &host, 1);
        let rows = text_rows(&out);
        let status = text_named(&rows, "Saved");
        let message = text_named(&rows, "The pattern was refused.");
        let _dismiss = text_named(&rows, "Dismiss");
        let layout = drawn(&ctx);
        assert!(layout.parts.footer.contains_rect(message), "{message:?}");
        assert!(
            (message.left() - status.right() - 16.0).abs() <= 0.5,
            "status {:?} and message {:?} are 16 apart",
            status,
            message
        );
    }

    #[test]
    fn a_long_footer_message_keeps_its_button_inside_the_footer_room() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let library = library_with_tile();
        let req = request_for(Some("Drawn Tile"), false);
        let host = footer_host(false);
        run_footer_frames(&ctx, &req, &library, &host, 3);
        let long = "This refusal is too long for the footer room and must be cut off before the Dismiss button. ".repeat(8);
        edit_open_state(&ctx, |state| {
            state.error = Some(long.clone());
        });
        let out = run_footer_frames(&ctx, &req, &library, &host, 1);
        let rows = text_rows(&out);
        let message = rows
            .iter()
            .find(|(text, _, _)| text.starts_with("This refusal is too long"))
            .expect("the long refusal is shown");
        let dismiss = text_named(&rows, "Dismiss");
        let zoom = text_named(&rows, "100%  ·  Ctrl +/− or Ctrl+wheel");
        let close = text_named(&rows, "Close");
        let close_button_left = close.center().x - 60.0;
        let gap_to_close = ctx.global_style().spacing.item_spacing.x;
        let original_room_right = close_button_left - gap_to_close;
        let original_room_width = original_room_right - zoom.right();
        assert!(
            message.1.width() <= original_room_width + 0.5
                && message.1.right() <= original_room_right + 0.5,
            "the long message is cut to the room: {:?}",
            message.1
        );
        assert!(
            dismiss.left() >= zoom.right() - 0.5,
            "Dismiss starts inside the room: {dismiss:?} after {zoom:?}"
        );
        assert!(
            dismiss.right() <= original_room_right + 0.5,
            "Dismiss ends inside the footer room: {dismiss:?}, room ends {original_room_right}"
        );
        let footer = drawn(&ctx).parts.footer;
        assert!(footer.contains_rect(dismiss), "{dismiss:?} in {footer:?}");
    }

    #[test]
    fn a_footer_error_and_an_angle_note_show_together() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let library = library_with_tile();
        let req = request_for(Some("Drawn Tile"), false);
        let host = footer_host(true);
        run_footer_frames(&ctx, &req, &library, &host, 3);
        edit_open_state(&ctx, |state| {
            state.tile = PatternTile::new_square(100.0);
            state.clear_history();
            state.assists.object_snap = false;
            state.assists.angle_snap = false;
            state.hatch_angles = Some(HatchAngles::AfterDrawing);
            state.set_tool(PatternEditorTool::Line);
            state.click_tile(Coordinate::new(10.0, 10.0));
            state.click_tile(Coordinate::new(79.282_032_302_755, 50.0));
            state.error = Some("The pattern was refused.".into());
        });
        let out = run_footer_frames(&ctx, &req, &library, &host, 2);
        let rows = text_rows(&out);
        let layout = drawn(&ctx);
        let error = text_named(&rows, "The pattern was refused.");
        assert!(
            layout.parts.footer.contains_rect(error),
            "the error is in the footer: {error:?}"
        );
        let note = rows
            .iter()
            .find(|(text, _, _)| text.contains("30° became 29.7°"))
            .expect("the angle note is shown");
        assert!(
            layout.parts.side.contains_rect(note.1),
            "the note is in the left column: {:?}",
            note.1
        );
        assert!(!layout.parts.footer.contains_rect(note.1));
    }

    #[test]
    fn geometry_tone_keeps_a_dark_surface_and_goes_dark_on_white() {
        let ctx = egui::Context::default();
        ctx.set_visuals(egui::Visuals::dark());
        let surface = egui::Color32::from_gray(30);
        let mut before = egui::Color32::PLACEHOLDER;
        let mut dark = egui::Color32::PLACEHOLDER;
        let mut light = egui::Color32::PLACEHOLDER;
        let mut preview_light = egui::Color32::PLACEHOLDER;
        ctx.run_ui(egui::RawInput::default(), |ui| {
            let fg = ui.visuals().strong_text_color();
            let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * 0.85).round() as u8;
            before = egui::Color32::from_rgb(
                mix(surface.r(), fg.r()),
                mix(surface.g(), fg.g()),
                mix(surface.b(), fg.b()),
            );
            dark = geometry_tone(ui, surface, 0.85);
            light = geometry_tone(ui, egui::Color32::WHITE, 0.85);
            preview_light = geometry_tone(ui, egui::Color32::WHITE, 0.6);
        })
        .drop_without_applying_deltas();
        assert_eq!(dark, before);
        assert!(
            light.r() < 80 && light.g() < 80 && light.b() < 80,
            "{light:?}"
        );
        assert!(
            preview_light.r() < 128 && preview_light.g() < 128 && preview_light.b() < 128,
            "{preview_light:?}"
        );
    }

    #[test]
    fn selected_line_can_move_copy_rotate_and_mirror_without_leaving_tile() {
        let mut state = PatternEditorState::default();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(20.0, 20.0),
                p1: Coordinate::new(40.0, 20.0),
            })
            .unwrap();
        state.set_tool(PatternEditorTool::Select);
        state.click_tile(Coordinate::new(30.0, 20.0));
        assert_eq!(state.selected, vec![0]);
        state.set_tool(PatternEditorTool::Move);
        state.click_tile(Coordinate::new(20.0, 20.0));
        state.click_tile(Coordinate::new(30.0, 30.0));
        assert_eq!(
            state.tile.elements()[0],
            TileElement::Line {
                p0: Coordinate::new(30.0, 30.0),
                p1: Coordinate::new(50.0, 30.0)
            }
        );
        assert_eq!(state.tool, PatternEditorTool::Select);
        state.selected = vec![0];
        state.set_tool(PatternEditorTool::Copy);
        state.click_tile(Coordinate::new(30.0, 30.0));
        state.click_tile(Coordinate::new(30.0, 40.0));
        assert_eq!(state.tile.elements().len(), 2);
        state.finish_command();
        state.selected = vec![0];
        state.set_tool(PatternEditorTool::Rotate);
        state.click_tile(Coordinate::new(30.0, 30.0));
        state.click_tile(Coordinate::new(30.0, 50.0));
        let (a, b) = state.tile.elements()[0].endpoints().unwrap();
        assert!(
            a.distance_to(&Coordinate::new(30.0, 30.0)) < 1e-9
                && b.distance_to(&Coordinate::new(30.0, 50.0)) < 1e-9
        );
        assert_eq!(state.tool, PatternEditorTool::Select);
        state.selected = vec![0];
        state.set_tool(PatternEditorTool::Mirror);
        state.click_tile(Coordinate::new(50.0, 0.0));
        state.click_tile(Coordinate::new(50.0, 100.0));
        state.answer_mirror(true);
        let (a, b) = state.tile.elements()[0].endpoints().unwrap();
        assert!(
            a.distance_to(&Coordinate::new(70.0, 30.0)) < 1e-9
                && b.distance_to(&Coordinate::new(70.0, 50.0)) < 1e-9
        );
    }

    #[test]
    fn headless_pointer_drag_commits_a_native_sketch_stroke() {
        let ctx = egui::Context::default();
        let mut state = PatternEditorState::default();
        state.set_tool(PatternEditorTool::Sketch);
        let host = test_host(true);
        let rect = egui::Rect::from_min_size(egui::pos2(20.0, 20.0), egui::vec2(500.0, 400.0));
        let frames = [
            vec![egui::Event::PointerMoved(egui::pos2(200.0, 150.0))],
            vec![egui::Event::PointerButton {
                pos: egui::pos2(200.0, 150.0),
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
            vec![egui::Event::PointerMoved(egui::pos2(240.0, 200.0))],
            vec![egui::Event::PointerMoved(egui::pos2(280.0, 180.0))],
            vec![egui::Event::PointerButton {
                pos: egui::pos2(280.0, 180.0),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        ];
        for events in frames {
            ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    let response = ui.allocate_rect(rect, egui::Sense::click_and_drag());
                    state.tile_canvas(ui, &host, rect, &response, TileUnitPreference::Centimeters);
                },
            )
            .drop_without_applying_deltas();
        }
        assert!(
            matches!(&state.tile.elements()[0], TileElement::Sketch { points } if points.len() >= 3)
        );
        assert!(state.pending_points.is_empty());
    }

    #[test]
    fn editor_trim_extend_gestures_and_creation_styles_reach_native_tile() {
        let mut state = PatternEditorState::default();
        state.assists = DrawingAssists {
            angle_snap: false,
            object_snap: false,
            ..DrawingAssists::default()
        };
        state.creation_style = find_line(&test_lines(), "Hidden").unwrap().clone();
        state.set_tool(PatternEditorTool::Line);
        state.click_tile(Coordinate::new(20.0, 50.0));
        state.click_tile(Coordinate::new(60.0, 50.0));
        assert_eq!(state.tile.style(0).name, "Hidden");
        state.selected.clear();
        state.set_tool(PatternEditorTool::Extend);
        assert!(state.trim_selecting_edges);
        state.command_confirm();
        assert!(state.trim_all_edges);
        assert!(!state.trim_selecting_edges);
        state.click_tile(Coordinate::new(60.0, 50.0));
        assert!(
            state.tile.elements()[0]
                .endpoints()
                .unwrap()
                .1
                .distance_to(&Coordinate::new(100.0, 50.0))
                < 1e-6
        );
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(40.0, 10.0),
                p1: Coordinate::new(40.0, 90.0),
            })
            .unwrap();
        state.selected = vec![1];
        state.set_tool(PatternEditorTool::Trim);
        state.click_tile(Coordinate::new(80.0, 50.0));
        assert!(
            state.tile.elements()[0]
                .endpoints()
                .unwrap()
                .1
                .distance_to(&Coordinate::new(40.0, 50.0))
                < 1e-6
        );
        assert_eq!(
            state.tile.elements()[0].endpoints().unwrap().0,
            Coordinate::new(20.0, 50.0)
        );
        assert_eq!(state.tile.style(0).name, "Hidden");
        assert!(state.pending_points.is_empty());
    }

    #[test]
    fn circle_and_spline_creation_preserve_native_geometry() {
        let mut state = PatternEditorState::default();
        state.set_tool(PatternEditorTool::Circle);
        state.click_tile(Coordinate::new(50.0, 50.0));
        state.click_tile(Coordinate::new(60.0, 50.0));
        assert!(
            matches!(state.tile.elements()[0], TileElement::Arc { radius, end_angle, .. } if radius == 10.0 && end_angle == std::f64::consts::TAU)
        );
        state.set_tool(PatternEditorTool::Spline);
        let control = [
            Coordinate::new(10.0, 10.0),
            Coordinate::new(30.0, 80.0),
            Coordinate::new(70.0, 20.0),
            Coordinate::new(90.0, 90.0),
        ];
        for point in control {
            state.click_tile(point);
        }
        assert_eq!(state.tile.elements()[1], TileElement::Spline { control });
        assert!(state.pending_points.is_empty());
    }

    #[test]
    fn point_tool_places_dots_selects_them_and_refuses_the_edge() {
        let mut state = PatternEditorState::default();
        state.set_tool(PatternEditorTool::Point);
        state.click_tile(Coordinate::new(25.0, 25.0));
        state.click_tile(Coordinate::new(75.0, 60.0));
        assert_eq!(
            state.tile.elements(),
            &[
                TileElement::Point {
                    at: Coordinate::new(25.0, 25.0)
                },
                TileElement::Point {
                    at: Coordinate::new(75.0, 60.0)
                }
            ]
        );
        assert!(state.error.is_none());
        // Each click commits at once; nothing is left pending.
        assert!(state.pending_points.is_empty());
        // The tile edge is refused (it would double across repeats).
        state.click_tile(Coordinate::new(0.0, 40.0));
        assert_eq!(state.tile.elements().len(), 2);
        assert!(state.error.is_some());
        // Select can pick a lone point.
        state.set_tool(PatternEditorTool::Select);
        state.click_tile(Coordinate::new(76.0, 61.0));
        assert_eq!(state.selected, vec![1]);
        // Trim/Extend refuse it rather than corrupting the tile.
        state.selected = vec![0];
        state.set_tool(PatternEditorTool::Trim);
        state.click_tile(Coordinate::new(75.0, 60.0));
        assert!(state.error.is_some());
        assert_eq!(state.tile.elements().len(), 2);
    }

    /// Footer buttons read Cancel, Apply, OK (OK rightmost), and the status text
    /// follows the draft: Saved for an applied, unchanged pattern.
    #[test]
    fn footer_offers_close_apply_and_says_saved() {
        let ctx = egui::Context::default();
        let library = library_with_tile();
        let text = visible_text(&render(&ctx, Some("Drawn Tile"), &library));
        for word in ["Close", "Apply", "Saved"] {
            assert!(text.contains(word), "missing {word}: {text}");
        }
        assert!(!text.contains("Unsaved"), "{text}");
        let mut draft = state(&ctx);
        draft.tile = PatternTile::new_square(25.0);
        assert_eq!(draft.save_status(), SaveStatus::Unsaved);
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::unique(SESSION_ID),
                ("Drawn Tile".to_string(), draft),
            )
        });
        let text = visible_text(&render(&ctx, Some("Drawn Tile"), &library));
        assert!(text.contains("Unsaved changes"), "{text}");
    }

    #[test]
    fn ok_on_an_unchanged_pattern_just_closes() {
        let mut state = PatternEditorState::default();
        state.mark_saved();
        assert_eq!(state.press_ok(), vec![HatchEvent::Close]);
    }

    /// OK on a saved pattern picked from the list, with no edits, tells the host
    /// which pattern was chosen, then closes.
    #[test]
    fn ok_on_an_unchanged_saved_pattern_reports_it_as_used_then_closes() {
        let mut state = PatternEditorState::default();
        state.document_name = Some("Brick".into());
        state.name = "Brick".into();
        state.mark_saved();
        assert_eq!(
            state.press_ok(),
            vec![
                HatchEvent::Use {
                    name: "Brick".into()
                },
                HatchEvent::Close
            ]
        );
    }

    #[test]
    fn ok_applies_then_closes_only_when_the_apply_worked() {
        let mut state = PatternEditorState::default();
        state.mark_saved();
        state.tile = PatternTile::new_square(25.0);
        let [HatchEvent::Apply { .. }] = state.press_ok().as_slice() else {
            panic!("a changed draft must send Apply first");
        };
        // The answer has not come back: nothing closes yet, and a second OK is ignored.
        assert_eq!(state.finish_ok(), None);
        assert!(state.press_ok().is_empty());
        state.apply_in_flight = false;
        state.mark_saved();
        assert_eq!(state.finish_ok(), Some(HatchEvent::Close));
        assert_eq!(state.finish_ok(), None, "the close is sent once");

        // A refused Apply keeps the window open.
        state.tile = PatternTile::new_square(30.0);
        assert!(!state.press_ok().is_empty());
        state.apply_in_flight = false;
        state.error = Some("There is already a pattern named \"X\"".into());
        assert_eq!(state.finish_ok(), None);
        assert!(!state.close_after_apply);
    }

    /// OK does not close when the person kept editing while the Apply was in
    /// flight: the answer records the submitted tile as saved, the newer draft
    /// stays, and the next OK sends Apply again.
    #[test]
    fn ok_keeps_a_draft_changed_while_the_apply_was_in_flight() {
        let mut draft = PatternEditorState::default();
        draft.mark_saved();
        draft.tile = PatternTile::new_square(25.0);
        let submitted = draft.tile.clone();
        let [HatchEvent::Apply { .. }] = draft.press_ok().as_slice() else {
            panic!("a changed draft must send Apply first");
        };
        let changed = PatternTile::new_square(35.0);
        draft.tile = changed.clone();
        let ctx = egui::Context::default();
        let session_id = draft.session_id;
        let name = draft.name.clone();
        let tolerance = draft.chord_tolerance_mm;
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::unique(SESSION_ID), (name.clone(), draft));
        });
        apply_result(&ctx, session_id, &submitted, tolerance, Ok(name));
        let mut draft = state(&ctx);
        assert_eq!(draft.tile, changed, "the success keeps the newer draft");
        assert_eq!(draft.finish_ok(), None, "the newer edit must not close");
        let events = draft.press_ok();
        let [HatchEvent::Apply { tile, .. }] = events.as_slice() else {
            panic!("a second OK must send Apply again: {events:?}");
        };
        assert_eq!(tile, &changed);
    }

    /// Going back to the saved version while an Apply is in flight is still
    /// unsaved: closing asks first instead of discarding the incoming save.
    #[test]
    fn going_back_to_the_saved_version_during_an_apply_is_still_dirty() {
        let ctx = egui::Context::default();
        let library = library_with_tile();
        let mut time = 0.0;
        let req = request_for(Some("Drawn Tile"), false);
        settle_list(&ctx, &req, &library, &mut time, 3);
        let saved_tile = state(&ctx).tile.clone();
        make_dirty(&ctx);
        let (out, _) = frame_with(&ctx, &req, &library, &mut time, Vec::new());
        let apply = text_center(&out, "Apply");
        out.drop_without_applying_deltas();
        let asked = click_at(&ctx, &req, &library, &mut time, apply);
        assert!(
            asked
                .iter()
                .any(|event| matches!(event, HatchEvent::Apply { .. })),
            "Apply was sent: {asked:?}"
        );
        assert!(state(&ctx).apply_in_flight());
        // The person undoes or Resets to the saved tile before the answer.
        edit_open_state(&ctx, |draft| draft.tile = saved_tile);
        let draft = state(&ctx);
        assert_eq!(
            draft.tile,
            *library.patterns[0].source_tile.as_ref().unwrap()
        );
        assert!(
            draft.is_dirty(),
            "the submitted tile differs from the draft, so it is still unsaved"
        );
        assert!(
            !request_close(&ctx),
            "the incoming save would be lost: ask first"
        );
    }

    #[test]
    fn closing_with_unsaved_changes_asks_and_a_clean_editor_closes() {
        let ctx = egui::Context::default();
        let library = library_with_tile();
        render(&ctx, Some("Drawn Tile"), &library);
        assert!(request_close(&ctx), "nothing changed: close at once");
        let mut draft = state(&ctx);
        draft.tile = PatternTile::new_square(25.0);
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::unique(SESSION_ID),
                ("Drawn Tile".to_string(), draft),
            )
        });
        assert!(!request_close(&ctx), "unsaved changes: ask first");
        // A new popup spends its first pass measuring itself, unseen.
        render(&ctx, Some("Drawn Tile"), &library);
        let text = visible_text(&render(&ctx, Some("Drawn Tile"), &library));
        for word in ["Unsaved changes", "Save", "Discard", "Keep editing"] {
            assert!(text.contains(word), "missing {word}: {text}");
        }
    }

    #[test]
    fn apply_acknowledgment_controls_reset_baseline_and_ignores_old_sessions() {
        let ctx = egui::Context::default();
        let library = library_with_tile();
        let output = render(&ctx, Some("Drawn Tile"), &library);
        let labels = visible_text(&output);
        assert!(
            labels.contains("Close")
                && labels.contains("Apply")
                && !labels.contains("Reset")
                && !labels.contains("Cancel")
        );
        let initial = state(&ctx);
        let mut draft = initial.clone();
        draft.tile = PatternTile::new_square(25.0);
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::unique(SESSION_ID),
                ("Drawn Tile".to_string(), draft.clone()),
            )
        });
        apply_result(
            &ctx,
            draft.session_id + 1,
            &draft.tile,
            draft.chord_tolerance_mm,
            Ok("Wrong session".into()),
        );
        assert_eq!(state(&ctx).name, "Drawn Tile");
        apply_result(
            &ctx,
            draft.session_id,
            &draft.tile,
            draft.chord_tolerance_mm,
            Err("Rejected".into()),
        );
        let mut rejected = state(&ctx);
        rejected.restore_saved();
        assert_eq!(rejected.tile, initial.tile);
        // Simulate another edit after enqueueing Apply but before its acknowledgment.
        ctx.data_mut(|data| {
            let mut newer = draft.clone();
            newer.tile = PatternTile::new_square(35.0);
            data.insert_temp(
                egui::Id::unique(SESSION_ID),
                ("Drawn Tile".to_string(), newer),
            );
        });
        apply_result(
            &ctx,
            draft.session_id,
            &draft.tile,
            draft.chord_tolerance_mm,
            Ok("Drawn Tile".into()),
        );
        let mut accepted = state(&ctx);
        assert_eq!(accepted.tile, PatternTile::new_square(35.0));
        accepted.tile = PatternTile::new_square(50.0);
        accepted.restore_saved();
        assert_eq!(accepted.tile, draft.tile);
    }

    /// A solid entry has nothing to edit, so the editor must say so plainly and
    /// offer a way out -- not report a tile-conversion failure for geometry that
    /// was never missing, and not open a draft that would overwrite Solid.
    #[test]
    fn a_solid_entry_says_it_has_no_tile_and_never_mutates_the_original() {
        let ctx = egui::Context::default();
        let library = TestCatalog {
            patterns: vec![FillPatternDefData {
                name: "Solid".into(),
                def: FillPatternDef { lines: Vec::new() },
                source_tile: None,
                solid: true,
                meta: Default::default(),
            }],
            drawing: None,
        };
        let before = library.clone();
        let output = render(&ctx, Some("Solid"), &library);

        let text = visible_text(&output);
        assert!(
            text.contains("Solid has no tile to edit"),
            "the note must say why there is nothing to edit: {text}"
        );
        assert!(
            text.contains("New pattern"),
            "offers a fresh pattern: {text}"
        );
        assert!(
            text.contains("Edit a copy"),
            "offers an editable copy: {text}"
        );

        let editor = state(&ctx);
        assert_eq!(
            editor.document_name, None,
            "Apply must ADD a pattern; retargeting Solid would overwrite it"
        );
        assert_ne!(
            editor.name, "Solid",
            "the draft carries a copy name, not the original's"
        );
        assert_eq!(library, before, "opening Solid never mutates the library");
    }

    /// The Export to menu lists DWG only when the host can write one.
    #[test]
    fn no_dwg_item_without_host_support() {
        let ctx = egui::Context::default();
        let host = test_host(false);
        let mut state = PatternEditorState::default();
        let output = spatial_ui_kit::layout_output(ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| state.export_menu(ui, &host));
        }));
        let text = visible_text(&output);
        assert!(!text.contains("AutoCAD drawing"), "no DWG item: {text}");
        assert!(!text.contains("DWG:"), "no DWG note either: {text}");
        assert!(text.contains("SVG  scalable"), "other formats stay: {text}");
    }

    #[test]
    fn dwg_item_is_listed_when_the_host_can_write_one() {
        let ctx = egui::Context::default();
        let host = test_host(true);
        let mut state = PatternEditorState::default();
        let output = spatial_ui_kit::layout_output(ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| state.export_menu(ui, &host));
        }));
        let text = visible_text(&output);
        assert!(text.contains("AutoCAD drawing"), "DWG item: {text}");
    }

    /// Export to DWG asks the app for the write. The event carries the drawn
    /// tile, the name, the tolerance and the path; the editor compiles nothing.
    #[test]
    fn dwg_export_request_carries_the_tile_not_compiled_hatch() {
        assert!(
            PatternEditorState::default().dwg_export_name().is_none(),
            "an empty tile cannot export"
        );
        let mut state = PatternEditorState::default();
        state.name = "Brick".into();
        state.chord_tolerance_mm = 0.02;
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(0.0, 0.0),
                p1: Coordinate::new(10.0, 0.0),
            })
            .unwrap();
        let name = state
            .dwg_export_name()
            .expect("a named, drawn tile can export");
        let path = PathBuf::from("brick.dwg");
        assert_eq!(
            state.dwg_event(name, path.clone()),
            HatchEvent::ExportDwg {
                name: "Brick".into(),
                tile: state.tile.clone(),
                chord_tolerance_mm: 0.02,
                path,
            },
        );
    }

    fn library_with_tile() -> TestCatalog {
        let mut tile = PatternTile::new_rectangular(80.0, 40.0);
        tile.try_add(TileElement::Line {
            p0: Coordinate::new(0.0, 20.0),
            p1: Coordinate::new(80.0, 20.0),
        })
        .unwrap();
        tile.try_add(TileElement::Arc {
            center: Coordinate::new(40.0, 20.0),
            radius: 10.0,
            start_angle: 0.0,
            end_angle: std::f64::consts::PI,
        })
        .unwrap();
        TestCatalog {
            patterns: vec![FillPatternDefData {
                name: "Drawn Tile".into(),
                def: crate::model::editor::to_fill_pattern_def(&tile, 0.05),
                source_tile: Some(tile),

                solid: false,
                meta: Default::default(),
            }],
            drawing: None,
        }
    }

    fn render(
        ctx: &egui::Context,
        editing: Option<&str>,
        library: &TestCatalog,
    ) -> egui::FullOutput {
        let host = test_host(false);
        spatial_ui_kit::layout_output(ctx.run_ui(egui::RawInput::default(), |ui| {
            render_viewport(
                ui,
                &HatchEditorRequest {
                    editing: editing.map(str::to_owned),
                    copy: false,
                    retargets: false,
                },
                &host,
                library,
                TileUnitPreference::Centimeters,
            );
        }))
    }

    fn run_footer_frames(
        ctx: &egui::Context,
        request: &HatchEditorRequest,
        library: &TestCatalog,
        host: &dyn HatchHost,
        frames: usize,
    ) -> egui::FullOutput {
        run_footer_frames_at(ctx, request, library, host, frames, MOCK_SCREEN)
    }

    fn run_footer_frames_at(
        ctx: &egui::Context,
        request: &HatchEditorRequest,
        library: &TestCatalog,
        host: &dyn HatchHost,
        frames: usize,
        screen_size: egui::Vec2,
    ) -> egui::FullOutput {
        run_frames_at(ctx, request, library, host, frames, screen_size, &[])
    }

    /// Runs the editor viewport for `frames` frames with the chosen host and
    /// screen, feeding `events[frame]` on the matching frame. Returns the last
    /// frame's output; earlier frames are dropped without applying deltas.
    fn run_frames_at(
        ctx: &egui::Context,
        request: &HatchEditorRequest,
        library: &TestCatalog,
        host: &dyn HatchHost,
        frames: usize,
        screen_size: egui::Vec2,
        events: &[Vec<egui::Event>],
    ) -> egui::FullOutput {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, screen_size);
        spatial_ui_kit::theme::apply_text_scale(ctx, spatial_ui_kit::theme::TextScale::default());
        // Later than any earlier frame: input time must not go back.
        let start = ctx.input(|input| input.time);
        let mut out: Option<egui::FullOutput> = None;
        for frame in 0..frames {
            if let Some(previous) = out.take() {
                previous.drop_without_applying_deltas();
            }
            out = Some(spatial_ui_kit::layout_output(ctx.run_ui(
                egui::RawInput {
                    time: Some(start + (frame as f64 + 1.0) / 60.0),
                    screen_rect: Some(screen),
                    events: events.get(frame).cloned().unwrap_or_default(),
                    ..Default::default()
                },
                |ui| {
                    render_viewport(ui, request, host, library, TileUnitPreference::Centimeters);
                },
            )));
        }
        out.expect("at least one frame")
    }

    fn edit_open_state(ctx: &egui::Context, edit: impl FnOnce(&mut PatternEditorState)) {
        ctx.data_mut(|data| {
            let id = egui::Id::unique(SESSION_ID);
            if let Some((key, mut state)) = data.get_temp::<(String, PatternEditorState)>(id) {
                edit(&mut state);
                data.insert_temp(id, (key, state));
            }
        });
    }

    /// SDB TASK-488 step 6: the pattern list's List / Thumbnails choice is the
    /// kit's one view switch (a 56 x 24 track, THE BLUE chip on the chosen
    /// segment), never the folder tabs it once had.
    #[test]
    fn the_pattern_list_has_the_one_view_switch() {
        let library = library_with_tile();
        let ctx = egui::Context::default();
        ctx.set_visuals(egui::Visuals::dark());
        let output = render(&ctx, Some("Drawn Tile"), &library);
        let dark = spatial_ui_kit::interface_tokens::InterfaceColors::DARK;
        let mut chips = Vec::new();
        let mut tracks = Vec::new();
        fn walk(shape: &egui::Shape, out: &mut Vec<(egui::Rect, egui::Color32)>) {
            match shape {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                egui::Shape::Rect(r) => out.push((r.rect, r.fill)),
                _ => {}
            }
        }
        let mut rects = Vec::new();
        for clipped in &output.shapes {
            walk(&clipped.shape, &mut rects);
        }
        for (rect, fill) in &rects {
            let ratio = rect.width() / rect.height();
            // The chip is the 26 x 20 segment grown by 1, so it sits 1 inside
            // the frame (One Look, Chris 2026-12-12).
            let segment = rect.shrink(1.0);
            let segment = segment.width() / segment.height();
            if *fill == dark.pill_active && (segment - 26.0 / 20.0).abs() < 0.02 {
                chips.push(*rect);
            }
            if *fill == dark.well && (ratio - 56.0 / 24.0).abs() < 0.02 {
                tracks.push(*rect);
            }
        }
        assert_eq!(chips.len(), 1, "{rects:?}");
        assert_eq!(tracks.len(), 1, "{rects:?}");
        assert!(tracks[0].contains_rect(chips[0]));
        let text = visible_text(&output);
        assert!(!text.contains("Thumbnail"), "{text}");
    }

    fn state(ctx: &egui::Context) -> PatternEditorState {
        ctx.data(|data| {
            data.get_temp::<(String, PatternEditorState)>(egui::Id::unique(SESSION_ID))
                .unwrap()
                .1
        })
    }

    fn visible_text(output: &egui::FullOutput) -> String {
        fn append(shape: &egui::Shape, text: &mut String) {
            match shape {
                egui::Shape::Text(shape) => {
                    text.push_str(shape.galley.text());
                    text.push('\n');
                }
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        append(shape, text);
                    }
                }
                _ => {}
            }
        }
        let mut text = String::new();
        for shape in &output.shapes {
            append(&shape.shape, &mut text);
        }
        text
    }

    // ---- The pattern list: one list behaviour with the style managers ----

    /// One frame of the editor viewport with `events`, returning what it asked
    /// the host to do.
    fn frame_with(
        ctx: &egui::Context,
        req: &HatchEditorRequest,
        library: &TestCatalog,
        time: &mut f64,
        events: Vec<egui::Event>,
    ) -> (egui::FullOutput, Vec<HatchEvent>) {
        frame_with_host(ctx, req, library, time, events, &test_host(false))
    }

    fn frame_with_host(
        ctx: &egui::Context,
        req: &HatchEditorRequest,
        library: &TestCatalog,
        time: &mut f64,
        events: Vec<egui::Event>,
        host: &dyn HatchHost,
    ) -> (egui::FullOutput, Vec<HatchEvent>) {
        *time += 1.0 / 60.0;
        let mut asked = Vec::new();
        let out = spatial_ui_kit::layout_output(ctx.run_ui(
            egui::RawInput {
                time: Some(*time),
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1400.0, 900.0),
                )),
                ..Default::default()
            },
            |ui| {
                asked = render_viewport(ui, req, host, library, TileUnitPreference::Centimeters);
            },
        ));
        (out, asked)
    }

    fn settle_list(
        ctx: &egui::Context,
        req: &HatchEditorRequest,
        library: &TestCatalog,
        time: &mut f64,
        n: usize,
    ) {
        for _ in 0..n {
            frame_with(ctx, req, library, time, Vec::new());
        }
    }

    fn key_event(key: egui::Key, pressed: bool) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn press_key(
        ctx: &egui::Context,
        req: &HatchEditorRequest,
        library: &TestCatalog,
        time: &mut f64,
        key: egui::Key,
    ) {
        for pressed in [true, false] {
            frame_with(ctx, req, library, time, vec![key_event(key, pressed)]);
        }
        settle_list(ctx, req, library, time, 2);
    }

    fn pointer_button(at: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    /// Moves the pointer to `at`, then presses and releases the primary button
    /// there, one frame each. Returns the events the editor asked for.
    fn click_at(
        ctx: &egui::Context,
        req: &HatchEditorRequest,
        library: &TestCatalog,
        time: &mut f64,
        at: egui::Pos2,
    ) -> Vec<HatchEvent> {
        frame_with(ctx, req, library, time, vec![egui::Event::PointerMoved(at)]);
        let mut asked = Vec::new();
        for pressed in [true, false] {
            let (_, events) =
                frame_with(ctx, req, library, time, vec![pointer_button(at, pressed)]);
            asked.extend(events);
        }
        asked
    }

    /// Where the text `label` is painted.
    fn text_rect(output: &egui::FullOutput, label: &str) -> egui::Rect {
        fn find(shape: &egui::Shape, label: &str) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    Some(t.galley.rect.translate(t.pos.to_vec2()))
                }
                egui::Shape::Vec(v) => v.iter().find_map(|s| find(s, label)),
                _ => None,
            }
        }
        output
            .shapes
            .iter()
            .find_map(|s| find(&s.shape, label))
            .unwrap_or_else(|| panic!("{label} not painted"))
    }

    /// The centre of the text `label`.
    fn text_center(output: &egui::FullOutput, label: &str) -> egui::Pos2 {
        text_rect(output, label).center()
    }

    fn request_for(editing: Option<&str>, copy: bool) -> HatchEditorRequest {
        HatchEditorRequest {
            editing: editing.map(str::to_owned),
            copy,
            retargets: false,
        }
    }

    /// Chris, 2026-10-19: the list's copy button reads "Copy" ("Duplicate" is
    /// too wide for the row); Duplicate stays the menu entry and event name.
    #[test]
    fn the_list_copy_button_reads_copy() {
        let ctx = egui::Context::default();
        let library = library_with_tile();
        let mut time = 0.0;
        let req = request_for(Some("Drawn Tile"), false);
        settle_list(&ctx, &req, &library, &mut time, 3);
        let (out, _) = frame_with(&ctx, &req, &library, &mut time, Vec::new());
        let text = visible_text(&out);
        assert!(text.lines().any(|l| l == "Copy"), "{text}");
        assert!(!text.lines().any(|l| l == "Duplicate"), "{text}");
    }

    /// F2 on the draft row opens the in-place editor, and Enter gives the
    /// draft its new name.
    #[test]
    fn f2_renames_the_draft_in_place() {
        let ctx = egui::Context::default();
        let library = library_with_tile();
        let mut time = 0.0;
        let req = request_for(None, false);
        let over_list = egui::Event::PointerMoved(egui::pos2(60.0, 200.0));
        settle_list(&ctx, &req, &library, &mut time, 3);
        frame_with(&ctx, &req, &library, &mut time, vec![over_list]);
        press_key(&ctx, &req, &library, &mut time, egui::Key::F2);
        assert!(spatial_ui_kit::style_list::rename_is_open(
            &ctx,
            crate::ui::list::RENAME_KEY
        ));
        frame_with(
            &ctx,
            &req,
            &library,
            &mut time,
            vec![egui::Event::Text("Zebra".into())],
        );
        press_key(&ctx, &req, &library, &mut time, egui::Key::Enter);
        assert_eq!(state(&ctx).name, "Zebra");
        assert!(!spatial_ui_kit::style_list::rename_is_open(
            &ctx,
            crate::ui::list::RENAME_KEY
        ));
    }

    /// A saved pattern keeps its name: F2 on it explains, and opens nothing.
    #[test]
    fn f2_on_a_saved_pattern_explains_instead_of_renaming() {
        let ctx = egui::Context::default();
        let library = library_with_tile();
        let mut time = 0.0;
        let req = request_for(Some("Drawn Tile"), false);
        settle_list(&ctx, &req, &library, &mut time, 3);
        frame_with(
            &ctx,
            &req,
            &library,
            &mut time,
            vec![egui::Event::PointerMoved(egui::pos2(60.0, 200.0))],
        );
        press_key(&ctx, &req, &library, &mut time, egui::Key::F2);
        assert!(!spatial_ui_kit::style_list::rename_is_open(
            &ctx,
            crate::ui::list::RENAME_KEY
        ));
        let (out, _) = frame_with(&ctx, &req, &library, &mut time, Vec::new());
        assert!(visible_text(&out).contains("A saved pattern keeps its name"));
        assert_eq!(state(&ctx).name, "Drawn Tile");
    }

    #[derive(Default)]
    struct NativeListHost {
        menu: std::cell::RefCell<Option<crate::ui::MenuRequest>>,
        renames: std::cell::RefCell<Vec<(String, String)>>,
    }

    impl HatchHost for NativeListHost {
        fn theme(&self) -> HatchTheme {
            test_host(true).theme()
        }
        fn line_patterns(&self) -> &[LinePattern] {
            &[]
        }
        fn pattern_unit(&self) -> PatternUnit {
            PatternUnit::Millimeters
        }
        fn pat_description(&self) -> &str {
            "Native menu test"
        }
        fn can_export_dwg(&self) -> bool {
            true
        }
        fn show_pattern_menu(&self, request: &crate::ui::MenuRequest) -> bool {
            self.menu.replace(Some(request.clone()));
            true
        }
        fn can_rename_pattern(&self, _name: &str) -> bool {
            true
        }
        fn rename_pattern(&self, old: &str, new: &str) -> Result<(), String> {
            self.renames.borrow_mut().push((old.into(), new.into()));
            if new == "Taken" {
                Err("The host found a name clash".into())
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn native_pattern_menu_has_hatch_actions_and_handles_late_choices() {
        use crate::ui::{MenuAction, MenuItem, reply_to_pattern_menu};
        let host = NativeListHost::default();
        let ctx = egui::Context::default();
        let library = library_with_tile();
        let req = request_for(Some("Drawn Tile"), false);
        let mut time = 0.0;
        let mut frame = |input| frame_with_host(&ctx, &req, &library, &mut time, input, &host);
        for _ in 0..3 {
            frame(vec![]);
        }
        let owned_row = |out: &egui::FullOutput| {
            let list = drawn(&ctx).parts.list;
            text_rows(out)
                .iter()
                .find_map(|(text, rect, _)| {
                    (text == "Drawn Tile" && list.contains(rect.center())).then_some(rect.center())
                })
                .unwrap()
        };
        let (out, _) = frame(vec![]);
        let at = owned_row(&out);
        let menu = {
            frame(vec![egui::Event::PointerMoved(at)]);
            for pressed in [true, false] {
                let (_, events) = frame(vec![egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Secondary,
                    pressed,
                    modifiers: Default::default(),
                }]);
                assert!(events.is_empty());
            }
            host.menu.borrow_mut().take().expect("host menu")
        };
        assert_eq!(menu.row, "Drawn Tile");
        let actions = |items: &[MenuItem]| -> Vec<(MenuAction, String)> {
            items
                .iter()
                .filter_map(|item| match item {
                    MenuItem::Action {
                        action,
                        label,
                        enabled: true,
                    } => Some((*action, label.clone())),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(
            actions(&menu.items),
            [
                (MenuAction::Rename, "Rename".to_owned()),
                (MenuAction::Duplicate, "Duplicate".to_owned()),
                (MenuAction::Delete, "Delete".to_owned()),
                (MenuAction::Extra(0), "New".to_owned()),
            ]
        );
        let exports = menu
            .items
            .iter()
            .find_map(|item| match item {
                MenuItem::Submenu {
                    label,
                    enabled: true,
                    items,
                } if label == "Export to…" => Some(items),
                _ => None,
            })
            .expect("export submenu");
        assert_eq!(
            actions(exports),
            [
                (
                    MenuAction::Extra(PatternExport::Pat as u32),
                    PatternExport::Pat.label().to_owned()
                ),
                (
                    MenuAction::Extra(PatternExport::Svg as u32),
                    PatternExport::Svg.label().to_owned()
                ),
                (
                    MenuAction::Extra(PatternExport::Dwg as u32),
                    PatternExport::Dwg.label().to_owned()
                ),
                (
                    MenuAction::Extra(crate::ui::list::IMPORT_SVG_ACTION),
                    IMPORT_SVG_LABEL.to_owned(),
                ),
            ]
        );
        assert!(reply_to_pattern_menu(
            &ctx,
            menu.id(),
            Some(MenuAction::Rename)
        ));
        assert!(!spatial_ui_kit::style_list::rename_is_open(
            &ctx,
            crate::ui::list::RENAME_KEY
        ));
        frame(vec![]);
        assert!(spatial_ui_kit::style_list::rename_is_open(
            &ctx,
            crate::ui::list::RENAME_KEY
        ));
        frame(vec![key_event(egui::Key::Escape, true)]);
        assert!(host.renames.borrow().is_empty());

        // Leaving the rename returns the row to its usual action menu.
        frame(vec![]);
        let (out, _) = frame(vec![]);
        let at = owned_row(&out);
        frame(vec![egui::Event::PointerMoved(at)]);
        for pressed in [true, false] {
            frame(vec![egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: Default::default(),
            }]);
        }
        let menu = host.menu.borrow_mut().take().unwrap();
        assert!(reply_to_pattern_menu(
            &ctx,
            menu.id(),
            Some(MenuAction::Extra(0))
        ));
        let (_, events) = frame(vec![]);
        assert_eq!(events, [HatchEvent::Open(request_for(None, false))]);
    }

    #[test]
    fn saved_pattern_rename_keeps_the_session_and_dirty_tile() {
        for dirty in [false, true] {
            let ctx = egui::Context::default();
            let host = NativeListHost::default();
            let mut library = library_with_tile();
            let req = request_for(Some("Drawn Tile"), false);
            let mut time = 0.0;
            let mut frame = |library: &TestCatalog, request: &HatchEditorRequest, input| {
                frame_with_host(&ctx, request, library, &mut time, input, &host)
            };
            for _ in 0..3 {
                frame(&library, &req, vec![]);
            }
            if dirty {
                edit_open_state(&ctx, |state| state.tile = PatternTile::new_square(32.0));
            }
            let before = state(&ctx);
            assert_eq!(before.is_dirty(), dirty);
            frame(
                &library,
                &req,
                vec![egui::Event::PointerMoved(egui::pos2(60.0, 200.0))],
            );
            for name in ["Taken", "Renamed pattern"] {
                frame(&library, &req, vec![key_event(egui::Key::F2, true)]);
                frame(&library, &req, vec![key_event(egui::Key::F2, false)]);
                assert!(spatial_ui_kit::style_list::rename_is_open(
                    &ctx,
                    crate::ui::list::RENAME_KEY
                ));
                frame(&library, &req, vec![egui::Event::Text(name.into())]);
                let (_, mut events) =
                    frame(&library, &req, vec![key_event(egui::Key::Enter, true)]);
                let (out, after) = frame(&library, &req, vec![key_event(egui::Key::Enter, false)]);
                events.extend(after);
                if name == "Taken" {
                    assert!(events.is_empty());
                    assert!(visible_text(&out).contains("The host found a name clash"));
                    assert_eq!(state(&ctx).name, "Drawn Tile");
                    assert!(spatial_ui_kit::style_list::rename_is_open(
                        &ctx,
                        crate::ui::list::RENAME_KEY
                    ));
                    frame(&library, &req, vec![key_event(egui::Key::Escape, true)]);
                    frame(&library, &req, vec![key_event(egui::Key::Escape, false)]);
                    frame(&library, &req, vec![]);
                } else {
                    assert_eq!(
                        events,
                        [HatchEvent::Renamed {
                            old: "Drawn Tile".into(),
                            new: name.into()
                        }]
                    );
                    assert_eq!(state(&ctx).name, name);
                }
            }
            assert_eq!(host.renames.borrow().len(), 2);
            library.patterns[0].name = "Renamed pattern".into();
            for request in [&req, &request_for(Some("Renamed pattern"), false)] {
                let (_, events) = frame(&library, request, vec![]);
                assert!(events.is_empty());
                let current = state(&ctx);
                assert_eq!(current.session_id(), before.session_id());
                assert_eq!(current.document_name.as_deref(), Some("Renamed pattern"));
                assert_eq!(current.tile, before.tile);
                assert_eq!(current.is_dirty(), dirty);
            }
        }
    }

    #[test]
    fn applied_new_pattern_keeps_unsaved_edits_when_renamed_and_named_by_the_host() {
        let ctx = egui::Context::default();
        let mut library = TestCatalog {
            patterns: Vec::new(),
            drawing: None,
        };
        let mut time = 0.0;
        let new_req = request_for(None, false);
        for _ in 0..3 {
            frame_with(&ctx, &new_req, &library, &mut time, Vec::new());
        }
        let session = state(&ctx).session_id();
        // Apply the new pattern, then keep editing it.
        let brick = PatternTile::new_square(32.0);
        library.patterns.push(FillPatternDefData {
            name: "Brick".into(),
            def: crate::model::editor::to_fill_pattern_def(&brick, 0.05),
            source_tile: Some(brick),
            solid: false,
            meta: Default::default(),
        });
        edit_open_state(&ctx, |state| {
            state.name = "Brick".into();
            state.document_name = Some("Brick".into());
            state.mark_saved();
            state.tile = PatternTile::new_square(48.0);
        });
        frame_with(&ctx, &request_for(Some("Brick"), false), &library, &mut time, Vec::new());
        // Rename it, then the host sets its open request to the new name.
        library.patterns[0].name = "Brick Two".into();
        edit_open_state(&ctx, |state| state.follow_saved_rename("Brick", "Brick Two"));
        let renamed_req = request_for(Some("Brick Two"), false);
        frame_with(&ctx, &renamed_req, &library, &mut time, Vec::new());
        let after = state(&ctx);
        assert_eq!(after.session_id(), session, "the session was rebuilt");
        assert_eq!(after.tile, PatternTile::new_square(48.0), "the edits were lost");
        assert!(after.is_dirty());
        assert_eq!(after.document_name.as_deref(), Some("Brick Two"));
    }

    fn rename_source_from_row(
        ctx: &egui::Context,
        req: &HatchEditorRequest,
        library: &TestCatalog,
        time: &mut f64,
        host: &NativeListHost,
        old: &str,
        new: &str,
    ) {
        use crate::ui::{MenuAction, reply_to_pattern_menu};

        let mut frame = |events| frame_with_host(ctx, req, library, time, events, host);
        let (out, _) = frame(vec![]);
        let list = drawn(ctx).parts.list;
        let at = text_rows(&out)
            .iter()
            .find_map(|(text, rect, _)| {
                (text == old && list.contains(rect.center())).then_some(rect.center())
            })
            .expect("the saved source row is visible");
        frame(vec![egui::Event::PointerMoved(at)]);
        for pressed in [true, false] {
            frame(vec![egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: Default::default(),
            }]);
        }
        let menu = host
            .menu
            .borrow_mut()
            .take()
            .expect("the source row offered a native menu");
        assert_eq!(menu.row, old);
        assert!(reply_to_pattern_menu(
            ctx,
            menu.id(),
            Some(MenuAction::Rename)
        ));
        frame(vec![]);
        frame(vec![]);
        frame(vec![egui::Event::Text(new.into())]);
        let (_, mut events) = frame(vec![key_event(egui::Key::Enter, true)]);
        let (_, after) = frame(vec![key_event(egui::Key::Enter, false)]);
        events.extend(after);
        assert_eq!(
            events,
            [HatchEvent::Renamed {
                old: old.into(),
                new: new.into()
            }]
        );
    }

    #[test]
    fn renaming_the_source_keeps_the_unsaved_copy_open() {
        let ctx = egui::Context::default();
        let host = NativeListHost::default();
        let mut library = library_with_tile();
        let original = request_for(Some("Drawn Tile"), false);
        let mut time = 0.0;
        settle_list(&ctx, &original, &library, &mut time, 3);
        let (out, _) = frame_with(&ctx, &original, &library, &mut time, vec![]);
        let copy = text_center(&out, "Copy");
        let asked = click_at(&ctx, &original, &library, &mut time, copy);
        let [HatchEvent::Open(request)] = asked.as_slice() else {
            panic!("Copy must open a copy request: {asked:?}");
        };
        assert!(request.copy);
        for _ in 0..3 {
            frame_with_host(&ctx, request, &library, &mut time, vec![], &host);
        }
        edit_open_state(&ctx, |state| state.tile = PatternTile::new_square(32.0));
        let before = state(&ctx);
        assert_eq!(before.name, "Drawn Tile copy");
        assert!(before.is_dirty());

        rename_source_from_row(
            &ctx,
            request,
            &library,
            &mut time,
            &host,
            "Drawn Tile",
            "New source",
        );
        library.patterns[0].name = "New source".into();
        let updated = request_for(Some("New source"), true);
        for request in [request, &updated] {
            let (_, events) = frame_with_host(&ctx, request, &library, &mut time, vec![], &host);
            assert!(events.is_empty());
            let current = state(&ctx);
            assert_eq!(current.session_id(), before.session_id());
            assert_eq!(current.document_name, None);
            assert_eq!(current.name, before.name);
            assert_eq!(current.tile, before.tile);
            assert!(current.is_dirty());
        }
        let in_place = request_for(Some("New source"), false);
        frame_with_host(&ctx, &in_place, &library, &mut time, vec![], &host);
        assert_ne!(state(&ctx).session_id(), before.session_id());
    }

    #[test]
    fn renaming_an_imported_source_keeps_edits_to_the_applied_copy() {
        let ctx = egui::Context::default();
        let host = NativeListHost::default();
        let mut library = TestCatalog {
            patterns: vec![hatch_entry("Imported")],
            ..Default::default()
        };
        let original = request_for(Some("Imported"), false);
        let mut time = 0.0;
        settle_list(&ctx, &original, &library, &mut time, 3);
        let opened = state(&ctx);
        assert_eq!(opened.document_name, None);
        assert_eq!(opened.name, "Imported copy");
        let edited = library_with_tile().patterns.remove(0).source_tile.unwrap();
        edit_open_state(&ctx, |state| state.tile = edited);
        let (out, _) = frame_with(&ctx, &original, &library, &mut time, vec![]);
        let apply = text_center(&out, "Apply");
        let asked = click_at(&ctx, &original, &library, &mut time, apply);
        let [
            HatchEvent::Apply {
                session_id,
                editing,
                name,
                tile,
                chord_tolerance_mm,
            },
        ] = asked.as_slice()
        else {
            panic!("Apply must save the imported pattern's copy: {asked:?}");
        };
        assert_eq!(editing, &None);
        let mut saved_copy = hatch_entry(name);
        saved_copy.source_tile = Some(tile.clone());
        saved_copy.def = crate::model::editor::to_fill_pattern_def(tile, *chord_tolerance_mm);
        library.patterns.push(saved_copy);
        apply_result(
            &ctx,
            *session_id,
            tile,
            *chord_tolerance_mm,
            Ok(name.clone()),
        );
        assert!(!state(&ctx).is_dirty());
        edit_open_state(&ctx, |state| {
            state.tile = PatternTile::new_rectangular(120.0, 44.0)
        });
        let before = state(&ctx);
        assert!(before.is_dirty());

        rename_source_from_row(
            &ctx,
            &original,
            &library,
            &mut time,
            &host,
            "Imported",
            "Renamed import",
        );
        library.patterns[0].name = "Renamed import".into();
        let updated = request_for(Some("Renamed import"), false);
        let (_, events) = frame_with_host(&ctx, &updated, &library, &mut time, vec![], &host);
        assert!(events.is_empty());
        let current = state(&ctx);
        assert_eq!(current.session_id(), before.session_id());
        assert_eq!(current.document_name.as_deref(), Some("Imported copy"));
        assert_eq!(current.name, before.name);
        assert_eq!(current.saved, before.saved);
        assert_eq!(current.tile, before.tile);
        assert!(current.is_dirty());
    }

    /// A draft cannot take another pattern's name (any case), or none: the editor
    /// stays open with the reason.
    #[test]
    fn a_draft_rename_to_an_existing_or_empty_name_is_refused_inline() {
        let ctx = egui::Context::default();
        let library = library_with_tile();
        let mut time = 0.0;
        let req = request_for(None, false);
        settle_list(&ctx, &req, &library, &mut time, 3);
        for typed in ["drawn tile", "   "] {
            spatial_ui_kit::style_list::start_rename(
                &ctx,
                crate::ui::list::RENAME_KEY,
                &state(&ctx).name,
            );
            settle_list(&ctx, &req, &library, &mut time, 3);
            let before = state(&ctx).name;
            frame_with(
                &ctx,
                &req,
                &library,
                &mut time,
                vec![egui::Event::Text(typed.into())],
            );
            press_key(&ctx, &req, &library, &mut time, egui::Key::Enter);
            assert_eq!(state(&ctx).name, before, "{typed:?} must not rename");
            assert!(spatial_ui_kit::style_list::rename_is_open(
                &ctx,
                crate::ui::list::RENAME_KEY
            ));
            let (out, _) = frame_with(&ctx, &req, &library, &mut time, Vec::new());
            let text = visible_text(&out);
            assert!(
                text.contains("already exists") || text.contains("cannot be empty"),
                "{typed:?}: {text}"
            );
            press_key(&ctx, &req, &library, &mut time, egui::Key::Escape);
        }
    }

    /// A draft cannot be renamed while its Apply waits for an answer: the edit
    /// box stays open with the reason, and the name sent is kept.
    #[test]
    fn a_rename_is_refused_while_an_apply_is_in_flight() {
        let ctx = egui::Context::default();
        let library = library_with_tile();
        let mut time = 0.0;
        let req = request_for(None, false);
        settle_list(&ctx, &req, &library, &mut time, 3);
        edit_open_state(&ctx, |draft| draft.tile = PatternTile::new_square(25.0));
        let original = state(&ctx).name;
        let (out, _) = frame_with(&ctx, &req, &library, &mut time, Vec::new());
        let apply = text_center(&out, "Apply");
        out.drop_without_applying_deltas();
        let asked = click_at(&ctx, &req, &library, &mut time, apply);
        assert!(
            asked
                .iter()
                .any(|event| matches!(event, HatchEvent::Apply { .. })),
            "Apply was sent: {asked:?}"
        );
        assert!(state(&ctx).apply_in_flight());
        spatial_ui_kit::style_list::start_rename(&ctx, crate::ui::list::RENAME_KEY, &original);
        settle_list(&ctx, &req, &library, &mut time, 3);
        frame_with(
            &ctx,
            &req,
            &library,
            &mut time,
            vec![egui::Event::Text("Zebra".into())],
        )
        .0
        .drop_without_applying_deltas();
        press_key(&ctx, &req, &library, &mut time, egui::Key::Enter);
        assert_eq!(state(&ctx).name, original, "the rename must be refused");
        assert!(spatial_ui_kit::style_list::rename_is_open(
            &ctx,
            crate::ui::list::RENAME_KEY
        ));
        let (out, _) = frame_with(&ctx, &req, &library, &mut time, Vec::new());
        assert!(
            visible_text(&out).contains("Still saving. Try again in a moment."),
            "{}",
            visible_text(&out)
        );
        out.drop_without_applying_deltas();
    }

    /// Copy opens a draft of the pattern and starts renaming its row at once.
    #[test]
    fn copy_starts_a_rename_on_the_new_draft() {
        let ctx = egui::Context::default();
        let library = library_with_tile();
        let mut time = 0.0;
        let req = request_for(Some("Drawn Tile"), false);
        settle_list(&ctx, &req, &library, &mut time, 3);
        let (out, _) = frame_with(&ctx, &req, &library, &mut time, Vec::new());
        let at = text_center(&out, "Copy");
        frame_with(
            &ctx,
            &req,
            &library,
            &mut time,
            vec![egui::Event::PointerMoved(at)],
        );
        let mut asked = Vec::new();
        for pressed in [true, false] {
            let (_, events) = frame_with(
                &ctx,
                &req,
                &library,
                &mut time,
                vec![egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            asked.extend(events);
        }
        assert!(
            asked.iter().any(|e| matches!(
                e,
                HatchEvent::Open(r) if r.copy && r.editing.as_deref() == Some("Drawn Tile")
            )),
            "{asked:?}"
        );
        // The host opens the copy; its draft row is being renamed.
        let copy = request_for(Some("Drawn Tile"), true);
        settle_list(&ctx, &copy, &library, &mut time, 4);
        assert!(spatial_ui_kit::style_list::rename_is_open(
            &ctx,
            crate::ui::list::RENAME_KEY
        ));
        // Enter keeps the suggested name, and the editor closes.
        press_key(&ctx, &copy, &library, &mut time, egui::Key::Enter);
        assert!(!spatial_ui_kit::style_list::rename_is_open(
            &ctx,
            crate::ui::list::RENAME_KEY
        ));
    }

    #[test]
    fn existing_request_draws_the_exact_source_tile_and_both_canvases() {
        let ctx = egui::Context::default();
        let library = library_with_tile();
        let output = render(&ctx, Some("drawn tile"), &library);
        let loaded = state(&ctx);
        assert_eq!(loaded.name, "Drawn Tile");
        assert_eq!(
            loaded.tile,
            *library.patterns[0].source_tile.as_ref().unwrap()
        );
        assert_eq!(loaded.preview_tile(), &loaded.tile);
        assert!(loaded.continuation_ready_at.iter().any(Option::is_some));
        let text = visible_text(&output);
        assert!(!text.contains("Pattern Editor"), "{text}");
        assert!(text.contains("Tiled Pattern Preview"), "{text}");
        assert!(!text.contains("Pattern source geometry unavailable"));
        // Opening and drawing never changes the document library.
        assert_eq!(library, library_with_tile());
    }

    fn render_request(ctx: &egui::Context, request: HatchEditorRequest, library: &TestCatalog) {
        let host = test_host(false);
        ctx.run_ui(egui::RawInput::default(), |ui| {
            render_viewport(
                ui,
                &request,
                &host,
                library,
                TileUnitPreference::Centimeters,
            );
        })
        .drop_without_applying_deltas();
    }

    #[test]
    fn list_copy_opens_an_unsaved_copy_of_the_drawn_tile_under_a_fresh_name() {
        let ctx = egui::Context::default();
        let library = library_with_tile();
        render_request(
            &ctx,
            HatchEditorRequest {
                editing: Some("Drawn Tile".into()),
                retargets: false,
                copy: true,
            },
            &library,
        );
        let copy = state(&ctx);
        assert_eq!(copy.name, "Drawn Tile copy");
        assert_eq!(copy.document_name, None, "Apply must add it, not overwrite");
        assert_eq!(
            copy.tile,
            *library.patterns[0].source_tile.as_ref().unwrap()
        );
        assert!(
            !copy.is_dirty(),
            "a freshly opened copy has nothing to lose"
        );
        // A copy and an in-place edit of the same pattern are different sessions.
        render_request(
            &ctx,
            HatchEditorRequest {
                editing: Some("Drawn Tile".into()),
                retargets: false,
                copy: false,
            },
            &library,
        );
        assert_eq!(state(&ctx).document_name.as_deref(), Some("Drawn Tile"));
    }

    #[test]
    fn list_new_opens_a_blank_tile_with_a_unique_name_and_edits_make_it_dirty() {
        let ctx = egui::Context::default();
        let mut library = library_with_tile();
        library.patterns[0].name = "New Pattern".into();
        render_request(
            &ctx,
            HatchEditorRequest {
                editing: None,
                retargets: false,
                copy: false,
            },
            &library,
        );
        let mut fresh = state(&ctx);
        assert_eq!(fresh.name, "New Pattern 2");
        assert!(fresh.tile.elements().is_empty());
        assert!(!fresh.is_dirty());
        fresh.set_tool(PatternEditorTool::Line);
        fresh.click_tile(Coordinate::new(10.0, 10.0));
        fresh.click_tile(Coordinate::new(40.0, 40.0));
        assert!(fresh.is_dirty());
        fresh.mark_saved();
        assert!(!fresh.is_dirty());
    }

    #[test]
    fn pattern_without_source_opens_an_editable_exact_copy() {
        let ctx = egui::Context::default();
        // Tile-less, built from line families only: the path a `.pat` import
        // takes, which has no drawn source to reopen.
        let library = TestCatalog {
            patterns: vec![hatch_entry("Brick")],
            drawing: None,
        };
        let before = library.clone();
        let output = render(&ctx, Some("Brick"), &library);
        let copy = state(&ctx);
        assert_eq!(copy.name, "Brick copy");
        assert_eq!(copy.document_name, None, "Apply must add a new pattern");
        assert!(!copy.tile.elements().is_empty());
        assert_eq!(
            crate::model::editor::validate_exportable(
                &copy.tile,
                copy.tile.width,
                copy.tile.height
            ),
            Vec::<usize>::new()
        );
        let text = visible_text(&output);
        assert!(text.contains("editing a copy"), "{text}");
        assert!(!text.contains("Pattern Editor"), "{text}");
        assert!(text.contains("Tiled Pattern Preview"), "{text}");
        assert!(!text.contains("unavailable"), "{text}");
        assert_eq!(library, before, "the original is never mutated");
    }

    #[test]
    fn copy_name_avoids_existing_names() {
        let ctx = egui::Context::default();
        let mut library = TestCatalog {
            patterns: vec![hatch_entry("Brick")],
            drawing: None,
        };
        library.patterns.push(hatch_entry("Brick copy"));
        render(&ctx, Some("Brick"), &library);
        assert_eq!(state(&ctx).name, "Brick copy 2");
    }

    #[test]
    fn unconvertible_pattern_falls_back_to_a_blank_editor_with_a_message() {
        let ctx = egui::Context::default();
        let mut library = library_with_tile();
        library.patterns[0].source_tile = None;
        // The old fixture became convertible once the arc families were fixed, so use two families that share no tile.
        let angle = 2f64.sqrt().atan2(1.0);
        library.patterns[0].def = crate::model::fill::FillPatternDef {
            lines: vec![
                crate::model::fill::FillPatternLine {
                    angle: 0.0,
                    origin: Coordinate::new(0.0, 0.0),
                    offset: Coordinate::new(0.0, 1.0),
                    dash_lengths: Vec::new(),
                },
                crate::model::fill::FillPatternLine {
                    angle,
                    origin: Coordinate::new(0.0, 0.0),
                    offset: Coordinate::new(-angle.sin(), angle.cos()),
                    dash_lengths: Vec::new(),
                },
            ],
        };
        for name in ["Drawn Tile", "Missing"] {
            reset(&ctx);
            let output = render(&ctx, Some(name), &library);
            let text = visible_text(&output);
            assert!(
                text.contains("cannot be turned into a drawn tile"),
                "{text}"
            );
            assert!(text.contains("New pattern"), "{text}");
            assert!(!text.contains("Pattern Editor"), "{text}");
            let blank = state(&ctx);
            assert_eq!(blank.tile, PatternTile::new_square(100.0));
            assert_eq!(blank.document_name, None);
        }
    }

    #[test]
    fn new_pattern_button_state_clears_the_draft_and_picks_a_free_name() {
        let mut draft = PatternEditorState::new_square("Old", 40.0);
        draft
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(0.0, 0.0),
                p1: Coordinate::new(10.0, 0.0),
            })
            .unwrap();
        draft.reset_to_blank("New Pattern".into());
        assert_eq!(draft.tile, PatternTile::new_square(100.0));
        assert_eq!(draft.name, "New Pattern");
    }

    #[test]
    fn repeated_frames_keep_draft_edits_and_reset_reloads_the_source() {
        let ctx = egui::Context::default();
        let library = library_with_tile();
        render(&ctx, Some("Drawn Tile"), &library);
        let mut draft = state(&ctx);
        draft.preview_zoom = 2.0;
        draft
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(10.0, 10.0),
                p1: Coordinate::new(20.0, 10.0),
            })
            .unwrap();
        let expected = draft.tile.clone();
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::unique(SESSION_ID),
                ("Drawn Tile".to_owned(), draft),
            );
        });
        render(&ctx, Some("Drawn Tile"), &library);
        assert_eq!(state(&ctx).tile, expected);
        assert_eq!(state(&ctx).preview_zoom, 2.0);
        reset(&ctx);
        render(&ctx, Some("Drawn Tile"), &library);
        assert_eq!(
            state(&ctx).tile,
            *library.patterns[0].source_tile.as_ref().unwrap()
        );
        render(&ctx, None, &library);
        let new = state(&ctx);
        assert_eq!(new.name, "New Pattern");
        assert_eq!(new.tile, PatternTile::new_square(100.0));
    }

    // ---- The approved look (HE-BRIEF, Chris 2026-12-16) ----
    //
    // The mock is drawn at 1100 x 700 points (render.py): window margin 24,
    // list column 248, 14 between columns, footer 56. The shared manager
    // window computes exactly those numbers, so the test reads back what the
    // editor drew and compares it with the mock.

    const MOCK_SCREEN: egui::Vec2 = egui::vec2(1100.0, 700.0);

    /// Every text drawn, as (text, screen rect, font size).
    fn text_rows(output: &egui::FullOutput) -> Vec<(String, egui::Rect, f32)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect, f32)>) {
            match shape {
                egui::Shape::Text(t) => out.push((
                    t.galley.text().to_owned(),
                    t.galley.rect.translate(t.pos.to_vec2()),
                    t.galley
                        .job
                        .sections
                        .first()
                        .map_or(0.0, |s| s.format.font_id.size),
                )),
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &output.shapes {
            walk(&clipped.shape, &mut out);
        }
        out
    }

    /// The color of the one text `label`.
    fn text_ink(output: &egui::FullOutput, label: &str) -> egui::Color32 {
        fn find(shape: &egui::Shape, label: &str) -> Option<egui::Color32> {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == label => t
                    .galley
                    .job
                    .sections
                    .first()
                    .map(|section| section.format.color),
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| find(s, label)),
                _ => None,
            }
        }
        output
            .shapes
            .iter()
            .find_map(|s| find(&s.shape, label))
            .unwrap_or_else(|| panic!("{label} not painted"))
    }

    /// The one text `label`, whatever its size.
    fn text_named(rows: &[(String, egui::Rect, f32)], label: &str) -> egui::Rect {
        let found: Vec<&(String, egui::Rect, f32)> =
            rows.iter().filter(|(text, _, _)| text == label).collect();
        assert_eq!(found.len(), 1, "one {label:?}: {rows:?}");
        found[0].1
    }

    /// Runs the editor on the mock's 1100 x 700 screen for `frames` frames,
    /// with `events` on the first, and returns the last frame's output.
    fn run_mock(
        ctx: &egui::Context,
        request: HatchEditorRequest,
        library: &TestCatalog,
        frames: usize,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, MOCK_SCREEN);
        // The app applies its text scale on the first frame; without it the
        // shared measures would be drawn at egui's own default body size.
        spatial_ui_kit::theme::apply_text_scale(&ctx, spatial_ui_kit::theme::TextScale::default());
        let mut out = None;
        for frame in 0..frames {
            drop(out.take());
            let host = test_host(false);
            out = Some(spatial_ui_kit::layout_output(ctx.run_ui(
                egui::RawInput {
                    time: Some(frame as f64 / 60.0),
                    screen_rect: Some(screen),
                    events: if frame == 0 {
                        events.clone()
                    } else {
                        Vec::new()
                    },
                    ..Default::default()
                },
                |ui| {
                    render_viewport(
                        ui,
                        &request,
                        &host,
                        library,
                        TileUnitPreference::Centimeters,
                    );
                },
            )));
        }
        out.expect("at least one frame")
    }

    /// What the editor recorded it drew.
    fn drawn(ctx: &egui::Context) -> DrawnLayout {
        ctx.data(|d| d.get_temp::<DrawnLayout>(drawn_layout_id()))
            .expect("the editor records what it drew")
    }

    #[test]
    fn the_window_is_the_shared_manager_window_at_the_mocks_measures() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        run_mock(
            &ctx,
            request_for(Some("Drawn Tile"), false),
            &library_with_tile(),
            3,
            Vec::new(),
        );
        let parts = drawn(&ctx).parts;
        assert_eq!(
            parts.list,
            egui::Rect::from_min_max(egui::pos2(24.0, 42.0), egui::pos2(272.0, 630.0)),
            "the list column: 24 margin, 248 wide, frame top 42, 14 over the footer"
        );
        assert_eq!(
            parts.side,
            egui::Rect::from_min_max(egui::pos2(286.0, 42.0), egui::pos2(1076.0, 630.0)),
            "the right side: 14 after the list, 24 from the right"
        );
        assert_eq!(
            parts.footer,
            egui::Rect::from_min_max(egui::pos2(0.0, 644.0), egui::pos2(1100.0, 700.0)),
            "the footer is the window's bottom 56"
        );
    }

    #[test]
    fn the_library_window_widens_its_list_and_puts_the_heading_above_search() {
        struct CatalogWithLibrary;
        impl PatternCatalog for CatalogWithLibrary {
            fn patterns(&self) -> &[FillPatternDefData] {
                &[]
            }
            fn library(&self) -> Option<&[crate::model::catalog::LibraryFolder]> {
                Some(&[])
            }
        }

        let without = TestCatalog::default();
        let with = CatalogWithLibrary;
        for (catalog, width) in [
            (&with as &dyn PatternCatalog, 340.0),
            (&without as &dyn PatternCatalog, 248.0),
        ] {
            let ctx = egui::Context::default();
            spatial_ui_kit::theme::apply_text_scale(
                &ctx,
                spatial_ui_kit::theme::TextScale::default(),
            );
            let output = spatial_ui_kit::layout_output(ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1200.0, 720.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    render_viewport(
                        ui,
                        &request_for(None, false),
                        &test_host(false),
                        catalog,
                        TileUnitPreference::Centimeters,
                    );
                },
            ));
            assert_eq!(drawn(&ctx).parts.list.width(), width);
            if catalog.library().is_some() {
                let labels = text_rows(&output);
                let title = text_named(&labels, "Hatch Patterns");
                let search = text_named(&labels, "Search all patterns");
                assert!(title.bottom() < search.top());
            }
        }
    }

    /// With even margins on, the two frames and the last footer button sit 14
    /// from the window's edges, and the footer is 62 high.
    fn assert_even_window_edges(layout: &DrawnLayout, output: &egui::FullOutput) {
        let parts = layout.parts;
        assert!(
            (parts.list.left() - 14.0).abs() < 0.5,
            "the left frame is 14 from the window's left edge: {:?}",
            parts.list
        );
        assert!(
            (parts.side.right() - (MOCK_SCREEN.x - 14.0)).abs() < 0.5,
            "the right frame is 14 from the window's right edge: {:?}",
            parts.side
        );
        assert!(
            (parts.footer.top() - (MOCK_SCREEN.y - 62.0)).abs() < 0.5,
            "the footer is 62 high: {:?}",
            parts.footer
        );
        let rows = text_rows(output);
        let apply = text_named(&rows, "Apply");
        assert!(
            (apply.center().x - (MOCK_SCREEN.x - 14.0 - 60.0)).abs() < 1.0,
            "Apply's right edge is 14 from the right: {apply:?}"
        );
        assert!(
            (apply.center().y - (MOCK_SCREEN.y - 14.0 - 17.0)).abs() < 1.0,
            "Apply's bottom edge is 14 from the bottom: {apply:?}"
        );
    }

    #[test]
    fn even_margins_put_the_frames_and_the_panes_evenly_inside_the_window() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let library = library_with_tile();
        let host = even_margins_host();
        let out = run_footer_frames(
            &ctx,
            &request_for(Some("Drawn Tile"), false),
            &library,
            &host,
            3,
        );
        let layout = drawn(&ctx);
        assert_even_window_edges(&layout, &out);
        out.drop_without_applying_deltas();
        let side = layout.parts.side;
        let left_gap = layout.preview.left() - side.left();
        let right_gap = side.right() - layout.canvas.right();
        assert!(
            (left_gap - right_gap).abs() < 0.5,
            "the drawing panes sit {left_gap} from the side frame at the left and {right_gap} at the right: {:?} in {side:?}",
            layout.canvas
        );
    }

    #[test]
    fn even_margins_keep_the_large_view_drawing_pane_even_in_the_side() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let mut library = library_with_tile();
        library.drawing = Some(vec![hatch_entry("ANSI31")]);
        let host = even_margins_host();
        let req = request_for(Some("Drawn Tile"), false);
        let setup = run_frames_at(&ctx, &req, &library, &host, 3, MOCK_SCREEN, &[]);
        let at = text_named(&text_rows(&setup), "ANSI31").center();
        setup.drop_without_applying_deltas();
        let click = [
            vec![egui::Event::PointerMoved(at)],
            vec![pointer_button(at, true)],
            vec![pointer_button(at, false)],
        ];
        let clicked = run_frames_at(&ctx, &req, &library, &host, 3, MOCK_SCREEN, &click);
        clicked.drop_without_applying_deltas();
        let out = run_frames_at(&ctx, &req, &library, &host, 3, MOCK_SCREEN, &[]);
        assert!(
            visible_text(&out).contains("From this drawing. Look only."),
            "the drawing's pattern opens large"
        );
        let layout = drawn(&ctx);
        assert_even_window_edges(&layout, &out);
        out.drop_without_applying_deltas();
        let side = layout.parts.side;
        let left_gap = layout.canvas.left() - side.left();
        let right_gap = side.right() - layout.canvas.right();
        assert!(
            (left_gap - right_gap).abs() < 0.5,
            "the large drawing pane sits {left_gap} from the side frame at the left and {right_gap} at the right: {:?} in {side:?}",
            layout.canvas
        );
    }

    #[test]
    fn the_preview_and_the_tile_canvas_share_the_side_as_the_mock_draws_them() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        run_mock(
            &ctx,
            request_for(Some("Drawn Tile"), false),
            &library_with_tile(),
            3,
            Vec::new(),
        );
        let drawn = drawn(&ctx);
        let side = drawn.parts.side;
        assert!(
            (drawn.preview.left() - (side.left() + 14.0)).abs() < 0.5,
            "the preview starts 14 in from the side's frame: {:?}",
            drawn.preview
        );
        assert!(
            (drawn.preview.width() - 230.0).abs() < 0.5,
            "the preview column is 230 wide: {:?}",
            drawn.preview
        );
        assert!(
            (drawn.canvas.left() - (drawn.preview.right() + 14.0)).abs() < 0.5,
            "the canvas follows the preview after the 14 gap: {:?} then {:?}",
            drawn.preview,
            drawn.canvas
        );
        assert!(
            drawn.canvas.right() <= side.right() - 6.0,
            "the canvas keeps the scroll bar's room: {:?} in {:?}",
            drawn.canvas,
            side
        );
        assert!(
            drawn.canvas.top() >= side.top() + 13.5
                && drawn.canvas.bottom() <= side.bottom() - 13.5,
            "the canvas sits 14 inside the side: {:?} in {:?}",
            drawn.canvas,
            side
        );
    }

    /// A notice above the canvas used to push the canvas down, so a click made
    /// right after the notice appeared could land in the wrong place. The
    /// notice now floats over the canvas's top edge, so the canvas is in the
    /// same place with and without one.
    #[test]
    fn a_notice_does_not_move_the_tile_canvas() {
        let plain_ctx = egui::Context::default();
        plain_ctx.set_pixels_per_point(1.0);
        run_mock(
            &plain_ctx,
            request_for(Some("Drawn Tile"), false),
            &library_with_tile(),
            3,
            Vec::new(),
        );
        let without = drawn(&plain_ctx).canvas;

        // Same pattern with no drawn tile: the editor shows its copy notice.
        // Two families that share no tile, as in the fallback test above.
        let mut library = library_with_tile();
        library.patterns[0].source_tile = None;
        let angle = 2f64.sqrt().atan2(1.0);
        library.patterns[0].def = crate::model::fill::FillPatternDef {
            lines: vec![
                crate::model::fill::FillPatternLine {
                    angle: 0.0,
                    origin: Coordinate::new(0.0, 0.0),
                    offset: Coordinate::new(0.0, 1.0),
                    dash_lengths: Vec::new(),
                },
                crate::model::fill::FillPatternLine {
                    angle,
                    origin: Coordinate::new(0.0, 0.0),
                    offset: Coordinate::new(-angle.sin(), angle.cos()),
                    dash_lengths: Vec::new(),
                },
            ],
        };
        let noticed_ctx = egui::Context::default();
        noticed_ctx.set_pixels_per_point(1.0);
        let output = run_mock(
            &noticed_ctx,
            request_for(Some("Drawn Tile"), false),
            &library,
            3,
            Vec::new(),
        );
        assert!(
            visible_text(&output).contains("cannot be turned into a drawn tile"),
            "the notice is on screen"
        );
        let with = drawn(&noticed_ctx).canvas;
        assert_eq!(
            without, with,
            "the canvas must not move when a notice appears"
        );
    }

    #[test]
    fn the_name_heads_the_side_at_seventeen() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let output = run_mock(
            &ctx,
            request_for(Some("Drawn Tile"), false),
            &library_with_tile(),
            3,
            Vec::new(),
        );
        let rows = text_rows(&output);
        let names: Vec<&(String, egui::Rect, f32)> = rows
            .iter()
            .filter(|(text, _, _)| text == "Drawn Tile")
            .collect();
        let heading = names
            .iter()
            .find(|(_, _, size)| (*size - 17.0).abs() < 0.1)
            .unwrap_or_else(|| panic!("the name at 17: {names:?}"));
        assert!(
            (heading.1.left() - 292.0).abs() < 1.0,
            "6 in from the side's frame: {:?}",
            heading.1
        );
        assert!(
            (heading.1.center().y - 24.0).abs() < 1.0,
            "centred on the heading row: {:?}",
            heading.1
        );
    }

    #[test]
    fn the_footer_is_the_shared_manager_footer() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let output = run_mock(
            &ctx,
            request_for(Some("Drawn Tile"), false),
            &library_with_tile(),
            3,
            Vec::new(),
        );
        let rows = text_rows(&output);
        let apply = text_named(&rows, "Apply");
        let close = text_named(&rows, "Close");
        assert!(
            (apply.center().x - (1100.0 - 24.0 - 60.0)).abs() < 1.0,
            "Apply's centre 24 + half a button from the right: {:?}",
            apply
        );
        assert!(
            (apply.center().y - (700.0 - 12.0 - 17.0)).abs() < 1.0,
            "Apply's centre 12 + half a button from the bottom: {:?}",
            apply
        );
        assert!(
            (close.center().x - (apply.center().x - 128.0)).abs() < 1.0,
            "Close sits one button and its 8 gap left of Apply: {:?} {:?}",
            close,
            apply
        );
        let zoom = text_named(&rows, "100%  ·  Ctrl +/− or Ctrl+wheel");
        assert!(
            (zoom.left() - 24.0).abs() < 1.0,
            "the zoom text starts at the margin: {zoom:?}"
        );
    }

    #[test]
    fn the_view_switch_sits_in_the_list_frames_first_row() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        ctx.set_visuals(egui::Visuals::dark());
        let output = run_mock(
            &ctx,
            request_for(Some("Drawn Tile"), false),
            &library_with_tile(),
            3,
            Vec::new(),
        );
        let dark = spatial_ui_kit::interface_tokens::InterfaceColors::DARK;
        let mut tracks = Vec::new();
        fn walk(shape: &egui::Shape, out: &mut Vec<(egui::Rect, egui::Color32)>) {
            match shape {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                egui::Shape::Rect(r) => out.push((r.rect, r.fill)),
                _ => {}
            }
        }
        let mut rects = Vec::new();
        for clipped in &output.shapes {
            walk(&clipped.shape, &mut rects);
        }
        for (rect, fill) in &rects {
            let ratio = rect.width() / rect.height();
            if *fill == dark.well && (ratio - 56.0 / 24.0).abs() < 0.02 {
                tracks.push(*rect);
            }
        }
        assert_eq!(tracks.len(), 1, "{rects:?}");
        assert!(
            (tracks[0].right() - 264.0).abs() < 0.5,
            "8 in from the list frame's right: {:?}",
            tracks[0]
        );
        assert!(
            (tracks[0].center().y - 61.0).abs() < 0.5,
            "centred in the frame's first row: {:?}",
            tracks[0]
        );
    }

    #[test]
    fn a_zoom_change_is_reported_to_the_host() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let library = library_with_tile();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, MOCK_SCREEN);
        let host = test_host(false);
        let request = request_for(Some("Drawn Tile"), false);
        let run = |events: Vec<egui::Event>| -> Option<f32> {
            let mut zoom = None;
            spatial_ui_kit::layout_output(ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: {
                        // The zoom keys only count while the pointer is over
                        // the window.
                        let mut all = vec![egui::Event::PointerMoved(egui::pos2(500.0, 300.0))];
                        all.extend(events);
                        all
                    },
                    ..Default::default()
                },
                |ui| {
                    zoom = render_viewport_at_zoom(
                        ui,
                        &request,
                        &host,
                        &library,
                        TileUnitPreference::Centimeters,
                        1.0,
                    )
                    .zoom;
                },
            ));
            zoom
        };
        assert_eq!(run(Vec::new()), None, "no key: the zoom is unchanged");
        let plus = egui::Event::Key {
            key: egui::Key::Equals,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        };
        let zoom = run(vec![plus]).expect("Ctrl + reports the new zoom");
        assert!((zoom - 1.1).abs() < 0.001, "one step up from 100%: {zoom}");
    }

    /// The export menu is a popup: egui drops one that is not drawn every
    /// frame, so it must be shown from the button's response each frame, not
    /// only the frame of the click. Its rows must keep working while it stays.
    #[test]
    fn the_export_menu_stays_open_and_its_rows_work() {
        let ctx = egui::Context::default();
        let library = library_with_tile();
        let mut time = 0.0;
        let req = request_for(Some("Drawn Tile"), false);
        settle_list(&ctx, &req, &library, &mut time, 3);
        let (out, _) = frame_with(&ctx, &req, &library, &mut time, Vec::new());
        let export = text_center(&out, "Export to…");
        click_at(&ctx, &req, &library, &mut time, export);
        // Several frames after the click, with no input at all, it is still
        // open: a popup drawn only on the click frame would be gone here.
        for frame in 0..5 {
            let (out, _) = frame_with(&ctx, &req, &library, &mut time, Vec::new());
            let text = visible_text(&out);
            assert!(
                text.contains("Export the pattern shown here"),
                "the export menu closed by frame {frame}: {text}"
            );
            assert!(text.contains(IMPORT_SVG_LABEL), "{text}");
        }
        // A row works: dragging the curve tolerance changes the draft.
        let (out, _) = frame_with(&ctx, &req, &library, &mut time, Vec::new());
        let label = text_rect(&out, "Curve tolerance (mm)");
        let at = egui::pos2(label.right() + 14.0, label.center().y);
        let before = state(&ctx).chord_tolerance_mm;
        frame_with(
            &ctx,
            &req,
            &library,
            &mut time,
            vec![egui::Event::PointerMoved(at)],
        );
        frame_with(
            &ctx,
            &req,
            &library,
            &mut time,
            vec![pointer_button(at, true)],
        );
        let dragged = at + egui::vec2(10.0, 0.0);
        frame_with(
            &ctx,
            &req,
            &library,
            &mut time,
            vec![egui::Event::PointerMoved(dragged)],
        );
        frame_with(
            &ctx,
            &req,
            &library,
            &mut time,
            vec![pointer_button(dragged, false)],
        );
        let after = state(&ctx).chord_tolerance_mm;
        assert!(
            after > before,
            "the tolerance row did not take the drag: {before} -> {after}"
        );
    }

    /// Makes the open session's draft differ from what was saved.
    fn make_dirty(ctx: &egui::Context) {
        let mut draft = state(ctx);
        draft.tile = PatternTile::new_square(25.0);
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::unique(SESSION_ID),
                ("Drawn Tile".to_string(), draft),
            )
        });
    }

    /// Exactly one unsaved-changes question, and it is the editor's own
    /// (Save / Discard / Keep editing), never the manager window's card
    /// (Discard / Keep Editing) as well.
    fn assert_one_editor_question(out: &egui::FullOutput) {
        let text = visible_text(out);
        assert_eq!(
            text.matches("Save them, discard them, or keep editing?")
                .count(),
            1,
            "exactly one question: {text}"
        );
        assert!(
            !text.contains("Discard unapplied changes?"),
            "the manager window's question must not appear too: {text}"
        );
        assert!(
            !text.lines().any(|line| line == "Keep Editing"),
            "the manager window's Keep Editing must not appear: {text}"
        );
        for button in ["Save", "Discard", "Keep editing"] {
            assert!(
                text.lines().any(|line| line == button),
                "missing {button}: {text}"
            );
        }
    }

    /// The X on a window with unsaved changes: one question, the editor's.
    /// Escape answers it Keep editing, keeping the draft.
    #[test]
    fn the_x_on_a_dirty_editor_asks_one_question_and_escape_keeps_editing() {
        let ctx = egui::Context::default();
        let library = library_with_tile();
        let mut time = 0.0;
        let req = request_for(Some("Drawn Tile"), false);
        settle_list(&ctx, &req, &library, &mut time, 3);
        make_dirty(&ctx);
        assert!(!request_close(&ctx), "unsaved changes: ask first");
        // A new question spends its first frame measuring itself, unseen.
        frame_with(&ctx, &req, &library, &mut time, Vec::new());
        for frame in 0..3 {
            let (out, events) = frame_with(&ctx, &req, &library, &mut time, Vec::new());
            assert_one_editor_question(&out);
            assert!(
                !events.contains(&HatchEvent::Close),
                "frame {frame}: the question must not close the window"
            );
        }
        press_key(&ctx, &req, &library, &mut time, egui::Key::Escape);
        let (out, events) = frame_with(&ctx, &req, &library, &mut time, Vec::new());
        assert!(
            !visible_text(&out).contains("Save them, discard them"),
            "Escape answers the question: {}",
            visible_text(&out)
        );
        assert!(state(&ctx).is_dirty(), "Escape keeps the draft");
        assert!(
            !events.contains(&HatchEvent::Close),
            "Escape does not close"
        );
    }

    /// The Close button on a window with unsaved changes: the same one
    /// editor's question, and Keep editing leaves the draft open.
    #[test]
    fn the_close_button_on_a_dirty_editor_asks_one_question() {
        let ctx = egui::Context::default();
        let library = library_with_tile();
        let mut time = 0.0;
        let req = request_for(Some("Drawn Tile"), false);
        settle_list(&ctx, &req, &library, &mut time, 3);
        make_dirty(&ctx);
        let (out, _) = frame_with(&ctx, &req, &library, &mut time, Vec::new());
        let close = text_center(&out, "Close");
        let asked = click_at(&ctx, &req, &library, &mut time, close);
        assert!(
            !asked.contains(&HatchEvent::Close),
            "the question holds the close: {asked:?}"
        );
        // A new question spends its first frame measuring itself, unseen.
        frame_with(&ctx, &req, &library, &mut time, Vec::new());
        for frame in 0..3 {
            let (out, events) = frame_with(&ctx, &req, &library, &mut time, Vec::new());
            assert_one_editor_question(&out);
            assert!(!events.contains(&HatchEvent::Close), "frame {frame}");
        }
        let (out, _) = frame_with(&ctx, &req, &library, &mut time, Vec::new());
        let keep = text_center(&out, "Keep editing");
        click_at(&ctx, &req, &library, &mut time, keep);
        let (out, events) = frame_with(&ctx, &req, &library, &mut time, Vec::new());
        assert!(
            !visible_text(&out).contains("Save them, discard them"),
            "Keep editing answers the question"
        );
        assert!(state(&ctx).is_dirty(), "Keep editing keeps the draft");
        assert!(!events.contains(&HatchEvent::Close));
    }

    /// Choosing Save on the unsaved-changes question never throws away edits
    /// made after the Apply was sent: the pending close is dropped, and the
    /// newer draft stays.
    #[test]
    fn save_from_the_unsaved_question_keeps_edits_made_before_the_answer() {
        let ctx = egui::Context::default();
        let library = library_with_tile();
        let mut time = 0.0;
        let req = request_for(Some("Drawn Tile"), false);
        settle_list(&ctx, &req, &library, &mut time, 3);
        make_dirty(&ctx);
        assert!(!request_close(&ctx), "unsaved changes: ask first");
        // A new question spends its first frames measuring itself, unseen.
        settle_list(&ctx, &req, &library, &mut time, 3);
        let (out, _) = frame_with(&ctx, &req, &library, &mut time, Vec::new());
        let save = text_center(&out, "Save");
        out.drop_without_applying_deltas();
        let asked = click_at(&ctx, &req, &library, &mut time, save);
        let (session_id, submitted, tolerance) = asked
            .iter()
            .find_map(|event| match event {
                HatchEvent::Apply {
                    session_id,
                    tile,
                    chord_tolerance_mm,
                    ..
                } => Some((*session_id, tile.clone(), *chord_tolerance_mm)),
                _ => None,
            })
            .expect("Save sends Apply");
        // The person keeps editing before the host answers.
        let changed = PatternTile::new_square(35.0);
        edit_open_state(&ctx, |state| state.tile = changed.clone());
        apply_result(
            &ctx,
            session_id,
            &submitted,
            tolerance,
            Ok("Drawn Tile".into()),
        );
        let (out, events) = frame_with(&ctx, &req, &library, &mut time, Vec::new());
        out.drop_without_applying_deltas();
        assert!(
            !events.iter().any(|event| matches!(
                event,
                HatchEvent::Open(_) | HatchEvent::Close | HatchEvent::SaveCopy { .. }
            )),
            "a newer edit must drop the pending switch: {events:?}"
        );
        let draft = state(&ctx);
        assert_eq!(draft.tile, changed, "the newer edit stays in the draft");
        assert!(draft.is_dirty(), "the newer edit is still unsaved");
    }

    fn paste_line(x0: f64, y0: f64, x1: f64, y1: f64) -> TileElement {
        TileElement::Line {
            p0: Coordinate::new(x0, y0),
            p1: Coordinate::new(x1, y1),
        }
    }

    #[derive(Default)]
    struct ClipboardTestHost {
        reads: usize,
        shapes: Option<Vec<TileElement>>,
        queue_direct: Option<egui::Context>,
    }

    impl HatchHost for ClipboardTestHost {
        fn theme(&self) -> HatchTheme {
            test_host(false).theme()
        }

        fn line_patterns(&self) -> &[LinePattern] {
            &[]
        }

        fn pattern_unit(&self) -> PatternUnit {
            PatternUnit::Millimeters
        }

        fn pat_description(&self) -> &str {
            ""
        }

        fn footer_messages(&self) -> bool {
            true
        }

        fn clipboard_shapes(&mut self) -> Option<Vec<TileElement>> {
            self.reads += 1;
            if let Some(ctx) = &self.queue_direct {
                paste_into_tile(ctx, vec![paste_line(0.0, 0.0, 7.0, 0.0)]);
            }
            self.shapes.clone()
        }
    }

    fn clipboard_frame(
        ctx: &egui::Context,
        host: &mut ClipboardTestHost,
        time: f64,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let catalog = library_with_tile();
        spatial_ui_kit::layout_output(ctx.run_ui(
            egui::RawInput {
                time: Some(time),
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1400.0, 900.0),
                )),
                ..Default::default()
            },
            |ui| {
                render_viewport_with_clipboard(
                    ui,
                    &request_for(None, false),
                    host,
                    &catalog,
                    TileUnitPreference::Centimeters,
                );
            },
        ))
    }

    #[test]
    fn svg_clipboard_paste_shows_the_import_notice_while_placing() {
        let ctx = egui::Context::default();
        let mut host = ClipboardTestHost {
            shapes: Some(vec![paste_line(0.0, 0.0, 50.0, 0.0)]),
            ..Default::default()
        };
        let svg = r#"<svg width="96" height="96"><text>Omitted</text><line x2="96"/></svg>"#;
        clipboard_frame(
            &ctx,
            &mut host,
            1.0,
            vec![egui::Event::Paste(svg.to_owned())],
        )
        .drop_without_applying_deltas();
        clipboard_frame(&ctx, &mut host, 1.02, Vec::new()).drop_without_applying_deltas();
        let out = clipboard_frame(&ctx, &mut host, 1.04, Vec::new());
        let shown = visible_text(&out);
        out.drop_without_applying_deltas();
        assert!(shown.contains("Skipped 1 text item."), "{shown}");
        assert!(shown.contains("Sizes assumed at 96 units per inch."), "{shown}");
        assert!(shown.contains("Click to place the shapes."), "{shown}");
        assert_eq!(host.reads, 0);
        edit_open_state(&ctx, |draft| {
            draft.assists.grid_snap = false;
            draft.assists.object_snap = false;
            draft.click_tile(Coordinate::new(10.0, 10.0));
            let TileElement::Line { p0, p1 } = draft.tile.elements()[0] else {
                panic!("the SVG line should be placed");
            };
            assert_eq!(p0, Coordinate::new(10.0, 10.0));
            assert!(p1.distance_to(&Coordinate::new(35.4, 10.0)) < 1e-9);
            assert!(draft.undo());
            assert!(draft.tile.elements().is_empty());
            assert!(!draft.can_undo());
        });
    }

    #[test]
    fn a_click_on_the_placing_note_places_the_shapes() {
        let ctx = egui::Context::default();
        let mut host = ClipboardTestHost {
            shapes: Some(vec![paste_line(0.0, 0.0, 50.0, 0.0)]),
            ..Default::default()
        };
        let svg = r#"<svg width="96" height="96"><line x2="96"/></svg>"#;
        clipboard_frame(
            &ctx,
            &mut host,
            1.0,
            vec![egui::Event::Paste(svg.to_owned())],
        )
        .drop_without_applying_deltas();
        clipboard_frame(&ctx, &mut host, 1.02, Vec::new()).drop_without_applying_deltas();
        let waiting = clipboard_frame(&ctx, &mut host, 1.04, Vec::new());
        let note = text_rect(&waiting, "Click to place the shapes. Press Esc to cancel.");
        let canvas = drawn(&ctx).canvas;
        waiting.drop_without_applying_deltas();
        let (top_inset, width, height, zoom, pan, mm_per_px) = {
            let mut values = None;
            edit_open_state(&ctx, |draft| {
                values = Some((
                    draft.tile_fit_top_inset,
                    draft.tile.width,
                    draft.tile.height,
                    draft.tile_zoom,
                    draft.tile_pan,
                    draft.mm_per_px,
                ));
            });
            values.expect("the editor is open")
        };
        // The tile's real lower-left corner at the normal view, as the canvas
        // fits it (same bounds as the canvas uses).
        let mut fit = canvas;
        fit.min.y = (canvas.min.y + top_inset).min(canvas.max.y - 40.0);
        let tile = fitted_tile_rect(fit, width, height, zoom, pan);
        let at = tile.left_bottom() + egui::vec2(1.0, -1.0);
        assert!(
            note.expand(6.0).contains(at),
            "the note should cover the tile corner: note {note:?}, corner {at:?}"
        );
        let tolerance = 2.0 * mm_per_px;
        clipboard_frame(
            &ctx,
            &mut host,
            1.06,
            vec![egui::Event::PointerMoved(at)],
        )
        .drop_without_applying_deltas();
        edit_open_state(&ctx, |draft| {
            let hover = draft.hover_point.expect("the pointer is over the tile");
            assert!(
                hover.distance_to(&Coordinate::new(0.0, 0.0)) < tolerance,
                "hover should be near the tile origin, was {hover:?}"
            );
        });
        clipboard_frame(
            &ctx,
            &mut host,
            1.08,
            vec![egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        )
        .drop_without_applying_deltas();
        clipboard_frame(
            &ctx,
            &mut host,
            1.10,
            vec![egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        )
        .drop_without_applying_deltas();
        clipboard_frame(&ctx, &mut host, 1.12, Vec::new()).drop_without_applying_deltas();
        edit_open_state(&ctx, |draft| {
            assert!(draft.paste.is_none(), "the click should end the placing");
            assert_eq!(draft.tile.elements().len(), 1, "the click should place the shapes");
            let TileElement::Line { p0, .. } = draft.tile.elements()[0] else {
                panic!("the placed shape should be the pasted line");
            };
            assert!(
                p0.distance_to(&Coordinate::new(0.0, 0.0)) < tolerance,
                "the line should start near the tile origin, started at {p0:?}"
            );
        });
    }

    #[test]
    fn plain_clipboard_text_is_silent_when_the_host_has_no_shapes() {
        let ctx = egui::Context::default();
        let mut host = ClipboardTestHost::default();
        clipboard_frame(
            &ctx,
            &mut host,
            1.0,
            vec![egui::Event::Paste("Plain text".into())],
        )
        .drop_without_applying_deltas();
        clipboard_frame(&ctx, &mut host, 1.02, Vec::new()).drop_without_applying_deltas();
        assert_eq!(host.reads, 1);
        let draft = state(&ctx);
        assert!(draft.paste.is_none());
        assert!(draft.error.is_none() && draft.note.is_none());
        assert!(draft.tile.elements().is_empty());
    }

    #[test]
    fn focused_text_field_gets_svg_text_without_placing_it() {
        let ctx = egui::Context::default();
        let id = egui::Id::unique("clipboard_test_text_field");
        let mut draft = plain_state();
        let mut text = String::new();
        let mut host = ClipboardTestHost::default();
        let svg = "<svg><line x2='12'/></svg>";
        ctx.memory_mut(|memory| memory.request_focus(id));
        for events in [vec![], vec![egui::Event::Paste(svg.into())], vec![]] {
            ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                ui.add(egui::TextEdit::singleline(&mut text).id(id));
                draft.show_with_clipboard(ui, &mut host, TileUnitPreference::Centimeters);
            }).drop_without_applying_deltas();
        }
        assert_eq!(text, svg);
        assert_eq!(host.reads, 0);
        assert!(draft.paste.is_none());
        assert!(draft.tile.elements().is_empty());
    }

    #[test]
    fn each_identical_paste_extends_the_half_second_window() {
        let ctx = egui::Context::default();
        let mut host = ClipboardTestHost {
            shapes: Some(vec![paste_line(0.0, 0.0, 7.0, 0.0)]),
            ..Default::default()
        };
        let paste = egui::Event::Paste("host clipboard".into());
        clipboard_frame(&ctx, &mut host, 1.0, vec![paste.clone(), paste.clone()])
            .drop_without_applying_deltas();
        clipboard_frame(&ctx, &mut host, 1.02, Vec::new()).drop_without_applying_deltas();
        edit_open_state(&ctx, |draft| draft.click_tile(Coordinate::new(10.0, 10.0)));
        for time in [1.375, 1.75] {
            clipboard_frame(&ctx, &mut host, time, vec![paste.clone()])
                .drop_without_applying_deltas();
            assert_eq!(host.reads, 1);
            assert!(state(&ctx).paste.is_none());
        }
        assert_eq!(state(&ctx).tile.elements().len(), 1);
        clipboard_frame(&ctx, &mut host, 2.25, vec![paste]).drop_without_applying_deltas();
        assert_eq!(
            host.reads, 2,
            "an identical event after a half-second pause is new"
        );
        clipboard_frame(
            &ctx,
            &mut host,
            2.3,
            vec![egui::Event::Paste("different text".into())],
        )
        .drop_without_applying_deltas();
        assert_eq!(
            host.reads, 3,
            "different contents are not a held-key repeat"
        );
    }

    #[test]
    fn image_paste_repeats_compare_pixels_and_dimensions() {
        let ctx = egui::Context::default();
        let mut host = ClipboardTestHost::default();
        let image = |size: [usize; 2], red: u8| {
            let pixels = [red, 0, 0, 255].repeat(size[0] * size[1]);
            egui::Event::PasteImage(egui::ColorImage::from_rgba_unmultiplied(size, &pixels).into())
        };
        for (time, size, red, expected_reads) in [
            (1.0, [1, 2], 0, 1),
            (1.125, [1, 2], 0, 1),
            (1.25, [1, 2], 255, 2),
            (1.375, [2, 1], 255, 3),
        ] {
            clipboard_frame(&ctx, &mut host, time, vec![image(size, red)])
                .drop_without_applying_deltas();
            assert_eq!(host.reads, expected_reads);
        }
    }

    #[test]
    fn host_request_suppresses_events_for_half_a_second_even_after_placement() {
        let ctx = egui::Context::default();
        let mut host = ClipboardTestHost::default();
        clipboard_frame(&ctx, &mut host, 1.0, Vec::new()).drop_without_applying_deltas();
        paste_into_tile(&ctx, vec![paste_line(0.0, 0.0, 7.0, 0.0)]);
        clipboard_frame(
            &ctx,
            &mut host,
            1.125,
            vec![egui::Event::Paste("same pass".into())],
        )
        .drop_without_applying_deltas();
        edit_open_state(&ctx, |draft| {
            draft.assists.grid_snap = false;
            draft.assists.object_snap = false;
            draft.click_tile(Coordinate::new(10.0, 10.0));
            assert_eq!(draft.tile.elements(), &[paste_line(10.0, 10.0, 17.0, 10.0)]);
        });
        clipboard_frame(
            &ctx,
            &mut host,
            1.6,
            vec![egui::Event::Paste("still suppressed".into())],
        )
        .drop_without_applying_deltas();
        assert_eq!(host.reads, 0);
        assert!(state(&ctx).paste.is_none());
        clipboard_frame(
            &ctx,
            &mut host,
            1.625,
            vec![egui::Event::Paste("window ended".into())],
        )
        .drop_without_applying_deltas();
        assert_eq!(host.reads, 1);
    }

    #[test]
    fn host_callback_can_queue_direct_shapes_without_adding_returned_shapes() {
        let ctx = egui::Context::default();
        let mut host = ClipboardTestHost {
            queue_direct: Some(ctx.clone()),
            shapes: Some(vec![paste_line(0.0, 0.0, 50.0, 0.0)]),
            ..Default::default()
        };
        clipboard_frame(
            &ctx,
            &mut host,
            1.0,
            vec![egui::Event::Paste("host clipboard".into())],
        )
        .drop_without_applying_deltas();
        clipboard_frame(&ctx, &mut host, 1.02, Vec::new()).drop_without_applying_deltas();
        assert_eq!(host.reads, 1);
        edit_open_state(&ctx, |draft| {
            draft.assists.grid_snap = false;
            draft.assists.object_snap = false;
            draft.click_tile(Coordinate::new(10.0, 10.0));
            assert_eq!(draft.tile.elements(), &[paste_line(10.0, 10.0, 17.0, 10.0)]);
        });
    }

    #[test]
    fn host_request_queued_after_render_replaces_an_svg_clipboard_request() {
        let ctx = egui::Context::default();
        let mut host = ClipboardTestHost::default();
        let mut source = PatternTile::new_rectangular(20.0, 30.0);
        source.try_add(paste_line(5.0, 5.0, 15.0, 5.0)).unwrap();
        let svg = crate::model::editor::tile_to_svg(&source, "Saved Tile");
        ctx.run_ui(
            egui::RawInput {
                time: Some(1.0),
                events: vec![egui::Event::Paste(svg)],
                ..Default::default()
            },
            |ui| {
                render_viewport_with_clipboard(
                    ui,
                    &request_for(None, false),
                    &mut host,
                    &library_with_tile(),
                    TileUnitPreference::Centimeters,
                );
                paste_into_tile(&ctx, vec![paste_line(0.0, 0.0, 7.0, 0.0)]);
            },
        )
        .drop_without_applying_deltas();
        clipboard_frame(&ctx, &mut host, 1.02, Vec::new()).drop_without_applying_deltas();
        assert_eq!(host.reads, 0);
        edit_open_state(&ctx, |draft| {
            assert!(draft.paste.is_some());
            assert!(draft.tile.elements().is_empty());
            assert_eq!((draft.tile.width, draft.tile.height), (100.0, 100.0));
            draft.assists.grid_snap = false;
            draft.assists.object_snap = false;
            draft.click_tile(Coordinate::new(10.0, 10.0));
            assert_eq!(draft.tile.elements(), &[paste_line(10.0, 10.0, 17.0, 10.0)]);
        });
    }

    #[test]
    fn invalid_svg_clipboard_text_reports_the_error_without_calling_the_host() {
        let ctx = egui::Context::default();
        let mut host = ClipboardTestHost::default();
        clipboard_frame(
            &ctx,
            &mut host,
            1.0,
            vec![egui::Event::Paste("<svg><line></svg>".into())],
        )
        .drop_without_applying_deltas();
        let out = clipboard_frame(&ctx, &mut host, 1.02, Vec::new());
        let shown = visible_text(&out);
        out.drop_without_applying_deltas();
        assert!(state(&ctx).error.as_deref().unwrap().starts_with("Invalid SVG XML"));
        assert!(shown.contains("Invalid SVG XML"), "{shown}");
        assert!(state(&ctx).paste.is_none());
        assert_eq!(host.reads, 0);
    }

    #[test]
    fn host_paste_waits_for_the_next_frame_and_the_latest_nonempty_call_wins() {
        struct PastingHost {
            ctx: egui::Context,
            send: std::cell::Cell<bool>,
        }

        impl HatchHost for PastingHost {
            fn theme(&self) -> HatchTheme {
                if self.send.replace(false) {
                    crate::ui::paste_into_tile(&self.ctx, vec![paste_line(0.0, 0.0, 4.0, 0.0)]);
                    crate::ui::paste_into_tile(&self.ctx, vec![paste_line(0.0, 0.0, 8.0, 0.0)]);
                    crate::ui::paste_into_tile(&self.ctx, Vec::new());
                    self.ctx.request_discard("exercise paste through an extra layout pass");
                }
                test_host(false).theme()
            }

            fn line_patterns(&self) -> &[LinePattern] {
                &[]
            }

            fn pattern_unit(&self) -> PatternUnit {
                PatternUnit::Millimeters
            }

            fn pat_description(&self) -> &str {
                ""
            }
        }

        let ctx = egui::Context::default();
        let host = PastingHost { ctx: ctx.clone(), send: std::cell::Cell::new(true) };
        let catalog = library_with_tile();
        let request = request_for(None, false);
        let mut time = 0.0;
        frame_with_host(&ctx, &request, &catalog, &mut time, Vec::new(), &host)
            .0
            .drop_without_applying_deltas();
        assert!(state(&ctx).paste.is_none());
        frame_with_host(&ctx, &request, &catalog, &mut time, Vec::new(), &host)
            .0
            .drop_without_applying_deltas();
        let mut draft = state(&ctx);
        assert!(draft.paste.is_some());
        assert!(draft.tile.elements().is_empty());
        draft.assists.object_snap = false;
        draft.click_tile(Coordinate::new(10.0, 10.0));
        assert_eq!(draft.tile.elements(), &[paste_line(10.0, 10.0, 18.0, 10.0)]);
    }

    #[test]
    fn reset_clears_a_queued_paste_before_any_editor_takes_it() {
        let ctx = egui::Context::default();
        let catalog = library_with_tile();
        paste_into_tile(&ctx, vec![paste_line(0.0, 0.0, 8.0, 0.0)]);
        reset(&ctx);
        render(&ctx, Some("Drawn Tile"), &catalog).drop_without_applying_deltas();
        assert!(state(&ctx).paste.is_none());
    }

    #[test]
    fn unclaimed_paste_expires_after_two_rendered_passes() {
        let catalog = library_with_tile();
        for (passes, should_arrive) in [(1, true), (2, false)] {
            let ctx = egui::Context::default();
            paste_into_tile(&ctx, vec![paste_line(0.0, 0.0, 8.0, 0.0)]);
            for _ in 0..passes {
                ctx.run_ui(egui::RawInput::default(), |_| {}).drop_without_applying_deltas();
            }
            render(&ctx, Some("Drawn Tile"), &catalog).drop_without_applying_deltas();
            assert_eq!(state(&ctx).paste.is_some(), should_arrive, "after {passes} passes");
        }
    }

    #[test]
    fn switching_patterns_drops_a_paste_queued_for_the_previous_session() {
        let ctx = egui::Context::default();
        let catalog = library_with_tile();
        render(&ctx, Some("Drawn Tile"), &catalog).drop_without_applying_deltas();
        let old_session = state(&ctx).session_id;
        paste_into_tile(&ctx, vec![paste_line(0.0, 0.0, 8.0, 0.0)]);
        render(&ctx, None, &catalog).drop_without_applying_deltas();
        assert_ne!(state(&ctx).session_id, old_session);
        assert!(state(&ctx).paste.is_none());
    }

    #[test]
    fn queuing_paste_wakes_an_idle_viewport() {
        let ctx = egui::Context::default();
        for _ in 0..3 {
            ctx.run_ui(egui::RawInput::default(), |_| {}).drop_without_applying_deltas();
        }
        let wakeups = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let called = wakeups.clone();
        ctx.set_request_repaint_callback(move |_| {
            called.fetch_add(1, Ordering::Relaxed);
        });
        paste_into_tile(&ctx, Vec::new());
        assert_eq!(wakeups.load(Ordering::Relaxed), 0);
        paste_into_tile(&ctx, vec![paste_line(0.0, 0.0, 8.0, 0.0)]);
        assert!(wakeups.load(Ordering::Relaxed) > 0);
    }

    #[test]
    fn read_only_library_view_reports_and_drops_the_paste_request() {
        struct ReadOnlyCatalog;
        impl PatternCatalog for ReadOnlyCatalog {
            fn patterns(&self) -> &[FillPatternDefData] {
                &[]
            }
            fn library(&self) -> Option<&[crate::model::catalog::LibraryFolder]> {
                Some(&[])
            }
        }

        let ctx = egui::Context::default();
        let host = test_host(false);
        let run = || {
            ctx.run_ui(egui::RawInput::default(), |ui| {
                render_viewport(
                    ui, &request_for(None, false), &host, &ReadOnlyCatalog,
                    TileUnitPreference::Centimeters,
                );
            })
        };
        crate::ui::list::select_library(&ctx, crate::ui::library::Selection::Folder(Vec::new()));
        paste_into_tile(&ctx, vec![paste_line(0.0, 0.0, 10.0, 0.0)]);
        run().drop_without_applying_deltas();
        let draft = state(&ctx);
        assert!(draft.paste.is_none());
        assert_eq!(draft.error.as_deref(), Some(paste::READ_ONLY));
        assert!(draft.tile.elements().is_empty());
        crate::ui::list::leave_library(&ctx);
        run().drop_without_applying_deltas();
        assert!(state(&ctx).paste.is_none(), "leaving the library cannot revive the request");
    }

    #[test]
    fn clipboard_paste_in_a_read_only_view_does_not_carry_into_the_editor() {
        struct ReadOnlyCatalog;
        impl PatternCatalog for ReadOnlyCatalog {
            fn patterns(&self) -> &[FillPatternDefData] {
                &[]
            }
            fn library(&self) -> Option<&[crate::model::catalog::LibraryFolder]> {
                Some(&[])
            }
        }

        let ctx = egui::Context::default();
        let mut host = ClipboardTestHost::default();
        let mut run = |events| {
            ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                render_viewport_with_clipboard(
                    ui, &request_for(None, false), &mut host, &ReadOnlyCatalog,
                    TileUnitPreference::Centimeters,
                );
            }).drop_without_applying_deltas();
        };
        crate::ui::list::select_library(&ctx, crate::ui::library::Selection::Folder(Vec::new()));
        run(vec![egui::Event::Paste("<svg><line x2='10'/></svg>".into())]);
        crate::ui::list::leave_library(&ctx);
        run(Vec::new());
        assert_eq!(host.reads, 0);
        assert!(state(&ctx).paste.is_none());
        assert!(state(&ctx).tile.elements().is_empty());
    }

    #[test]
    fn canvas_click_places_a_paste_at_the_snapped_anchor_and_selects_the_batch() {
        let ctx = egui::Context::default();
        let mut draft = plain_state();
        draft.assists.grid_snap = true;
        let style = find_line(&test_lines(), "Hidden").unwrap().clone();
        draft.creation_style = style.clone();
        draft.begin_paste(std::sync::Arc::new(vec![
            paste_line(0.0, 0.0, 10.0, 0.0),
            paste_line(0.0, 5.0, 10.0, 5.0),
        ]));
        let mut time = 0.0;
        let canvas = egui::Rect::from_min_size(egui::pos2(20.0, 40.0), egui::vec2(700.0, 480.0));
        let tile = fitted_tile_rect(canvas, 100.0, 100.0, 1.0, egui::Vec2::ZERO);
        let pointer = model_to_screen(tile, 100.0, 100.0, Coordinate::new(26.0, 31.0));
        canvas_click(&ctx, &mut draft, canvas, pointer, &mut time);
        assert!(draft.paste.is_none());
        assert_eq!(draft.tool, PatternEditorTool::Select);
        assert_eq!(draft.selected, vec![0, 1]);
        assert_eq!(draft.tile.elements(), &[
            paste_line(25.0, 30.0, 35.0, 30.0),
            paste_line(25.0, 35.0, 35.0, 35.0),
        ]);
        assert_eq!(draft.tile.style(0), style);
        assert_eq!(draft.tile.style(1), style);
        editor_frame(&ctx, &mut draft);
        assert_eq!(draft.selected, vec![0, 1], "ending the command retains the selection");
        assert!(draft.undo());
        assert!(draft.tile.elements().is_empty());
        assert!(!draft.can_undo());
    }

    #[test]
    fn escape_and_switching_tools_drop_a_waiting_paste() {
        let ctx = egui::Context::default();
        let mut draft = plain_state();
        let before = draft.tile.clone();
        for use_escape in [true, false] {
            draft.begin_paste(std::sync::Arc::new(vec![paste_line(0.0, 0.0, 10.0, 0.0)]));
            if use_escape {
                editor_shortcut(&ctx, &mut draft, egui::Key::Escape, egui::Modifiers::NONE);
            } else {
                draft.set_tool(PatternEditorTool::Circle);
            }
            assert!(draft.paste.is_none());
            assert_eq!(draft.tile, before);
            assert!(!draft.can_undo());
        }
    }

    #[test]
    fn ctrl_z_cancels_placement_before_touching_history() {
        let ctx = egui::Context::default();
        let mut draft = plain_state();
        draw_line(&mut draft, (5.0, 6.0), (15.0, 6.0));
        let before = draft.tile.clone();
        draft.begin_paste(std::sync::Arc::new(vec![paste_line(0.0, 0.0, 150.0, 0.0)]));
        draft.answer_paste_size(paste::ResizeChoice::Tile, TileUnitPreference::Centimeters);
        editor_shortcut(&ctx, &mut draft, egui::Key::Z, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT);
        assert!(draft.paste.is_some(), "the redo shortcut must leave placement active");
        editor_shortcut(&ctx, &mut draft, egui::Key::Z, egui::Modifiers::COMMAND);
        assert!(draft.paste.is_none());
        assert_eq!(draft.tile, before);
        editor_shortcut(&ctx, &mut draft, egui::Key::Z, egui::Modifiers::COMMAND);
        assert!(draft.tile.elements().is_empty());
    }

    #[test]
    fn paste_reports_outside_and_trimmed_shapes_and_allows_another_attempt() {
        let mut draft = plain_state();
        draft.begin_paste(std::sync::Arc::new(vec![
            paste_line(0.0, 0.0, 20.0, 0.0),
            paste_line(25.0, 5.0, 30.0, 5.0),
            paste_line(0.0, 7.0, 5.0, 7.0),
        ]));
        let before = draft.tile.clone();
        draft.click_tile(Coordinate::new(110.0, 10.0));
        assert!(draft.paste.is_some());
        assert_eq!(draft.tile, before);
        assert!(!draft.history.can_undo());
        assert!(draft.error.as_deref().unwrap().contains("3 left out"));
        draft.click_tile(Coordinate::new(90.0, 10.0));
        assert_eq!(draft.note.as_deref(), Some("Pasted shapes. 1 trimmed, 1 left out."));
        assert_eq!(draft.tile.elements(), &[
            paste_line(90.0, 10.0, 100.0, 10.0),
            paste_line(90.0, 17.0, 95.0, 17.0),
        ]);
        assert_eq!(draft.selected, vec![0, 1]);
    }

    #[test]
    fn all_pieces_of_a_split_shape_remain_selected() {
        let mut draft = plain_state();
        draft.begin_paste(std::sync::Arc::new(vec![TileElement::Arc {
            center: Coordinate::new(0.0, 0.0),
            radius: 10.0,
            start_angle: 0.0,
            end_angle: std::f64::consts::TAU,
        }]));
        draft.click_tile(Coordinate::new(0.0, 50.0));
        assert_eq!(draft.tile.elements().len(), 2);
        assert_eq!(draft.selected, vec![0, 1]);
        assert_eq!(draft.note.as_deref(), Some("Pasted shapes. 1 trimmed, 0 left out."));
        assert!(draft.undo());
        assert!(draft.tile.elements().is_empty());
    }

    #[test]
    fn paste_measures_a_cubic_at_its_extrema() {
        let mut draft = plain_state();
        let cubic = |control_x| TileElement::Spline {
            control: [
                Coordinate::new(0.0, 0.0),
                Coordinate::new(control_x, 0.0),
                Coordinate::new(control_x, 10.0),
                Coordinate::new(0.0, 10.0),
            ],
        };
        draft.begin_paste(std::sync::Arc::new(vec![cubic(120.0)]));
        assert!(draft.paste_size_question(TileUnitPreference::Centimeters).is_none());
        draft.begin_paste(std::sync::Arc::new(vec![cubic(160.0)]));
        assert_eq!(
            draft.paste_size_question(TileUnitPreference::Centimeters).as_deref(),
            Some("The shapes are 12.000 x 1.000 cm. The tile is 10.000 x 10.000 cm."),
        );
        draft.answer_paste_size(paste::ResizeChoice::Cancel, TileUnitPreference::Centimeters);
        assert!(draft.paste.is_none() && !draft.can_undo());
    }

    #[test]
    fn resize_shapes_button_scales_about_the_anchor_and_keeps_circles() {
        let ctx = egui::Context::default();
        let mut draft = plain_state();
        draft.begin_paste(std::sync::Arc::new(vec![
            TileElement::Arc {
                center: Coordinate::new(100.0, 100.0),
                radius: 100.0,
                start_angle: 0.0,
                end_angle: std::f64::consts::TAU,
            },
            paste_line(0.0, 10.0, 30.0, 10.0),
        ]));
        let mut time = 0.0;
        command_frame(&ctx, &mut draft, &mut time, Vec::new()).drop_without_applying_deltas();
        let out = command_frame(&ctx, &mut draft, &mut time, Vec::new());
        let button = text_center(&out, "Resize Shapes");
        out.drop_without_applying_deltas();
        command_click(&ctx, &mut draft, &mut time, button);
        assert!(draft.paste_size_question(TileUnitPreference::Centimeters).is_none());
        assert!(draft.tile.elements().is_empty());
        draft.click_tile(Coordinate::new(0.0, 0.0));
        let [TileElement::Arc { center, radius, .. }, line] = draft.tile.elements() else {
            panic!("resizing should retain the circle and line");
        };
        assert_eq!((*center, *radius), (Coordinate::new(50.0, 50.0), 50.0));
        assert_eq!(*line, paste_line(0.0, 5.0, 15.0, 5.0));
        assert!(draft.undo());
        assert!(!draft.can_undo());
    }

    #[test]
    fn resize_tile_button_previews_growth_and_escape_leaves_tile_and_history_alone() {
        let ctx = egui::Context::default();
        let mut draft = plain_state();
        draft.tile.height = 103.0;
        draft.clear_history();
        let before = draft.tile.clone();
        draft.begin_paste(std::sync::Arc::new(vec![paste_line(0.0, 0.0, 121.0, 0.0)]));
        let mut time = 0.0;
        command_frame(&ctx, &mut draft, &mut time, Vec::new()).drop_without_applying_deltas();
        let out = command_frame(&ctx, &mut draft, &mut time, Vec::new());
        let button = text_center(&out, "Resize Tile");
        out.drop_without_applying_deltas();
        command_click(&ctx, &mut draft, &mut time, button);
        assert_eq!(draft.paste_growth_size(), Some((130.0, 103.0)));
        let bounds = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 400.0));
        let current = fitted_tile_rect(bounds, 100.0, 103.0, draft.tile_zoom, draft.tile_pan);
        let outline = draft.paste_growth_outline(current).unwrap();
        assert!(outline.width() > current.width());
        assert_eq!(current.left_bottom(), outline.left_bottom());
        assert_eq!(draft.tile, before);
        command_key(&ctx, &mut draft, &mut time, egui::Key::Escape);
        assert!(draft.paste.is_none());
        assert_eq!(draft.tile, before);
        assert!(!draft.can_undo());
    }

    #[test]
    fn resize_tile_fits_once_and_keeps_wheel_zoom_and_middle_pan() {
        let ctx = egui::Context::default();
        let mut draft = plain_state();
        let canvas = egui::Rect::from_min_size(egui::pos2(20.0, 40.0), egui::vec2(700.0, 480.0));
        draft.tile_zoom = 2.0;
        draft.begin_paste(std::sync::Arc::new(vec![paste_line(0.0, 0.0, 320.0, 0.0)]));
        draft.answer_paste_size(paste::ResizeChoice::Tile, TileUnitPreference::Centimeters);
        let middle = canvas.center();
        let mut time = 0.0;
        let mut frame = |draft: &mut PatternEditorState, events| {
            time += 1.0 / 60.0;
            canvas_frame(&ctx, draft, canvas, time, events).drop_without_applying_deltas();
        };
        frame(&mut draft, vec![egui::Event::PointerMoved(middle)]);
        let base = fitted_tile_rect(canvas, 100.0, 100.0, draft.tile_zoom, draft.tile_pan);
        assert!(canvas.contains_rect(draft.paste_growth_outline(base).unwrap()));
        let fitted_scale = draft.mm_per_px;
        frame(&mut draft, vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, 1_200.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::NONE,
        }]);
        for _ in 0..8 {
            frame(&mut draft, Vec::new());
        }
        assert!(draft.mm_per_px < fitted_scale * 0.9, "the actual drawing stays zoomed in");
        let pan_before = draft.tile_pan;
        let dragged = middle + egui::vec2(130.0, 35.0);
        for (pos, pressed) in [(middle, true), (dragged, false)] {
            frame(&mut draft, vec![egui::Event::PointerMoved(pos)]);
            frame(&mut draft, vec![egui::Event::PointerButton {
                pos, pressed, button: egui::PointerButton::Middle, modifiers: egui::Modifiers::NONE,
            }]);
        }
        assert!(draft.tile_pan.x > pan_before.x + 40.0);
        let panned = fitted_tile_rect(canvas, 100.0, 100.0, draft.tile_zoom, draft.tile_pan);
        assert!(!canvas.contains_rect(draft.paste_growth_outline(panned).unwrap()));
        frame(&mut draft, vec![egui::Event::PointerMoved(middle)]);
        let expected = screen_to_model(panned, 100.0, 100.0, middle);
        assert!(draft.hover_point.unwrap().distance_to(&expected) < 1e-5, "the canvas uses the panned view");
        assert!(draft.paste.is_some());
        assert!(draft.tile.elements().is_empty());
    }

    #[test]
    fn resized_tile_and_pasted_shapes_undo_together() {
        let mut draft = plain_state();
        draft.tile.width = 40.0;
        draft.clear_history();
        let before = draft.tile.clone();
        draft.begin_paste(std::sync::Arc::new(vec![paste_line(0.0, 0.0, 50.9, 0.0)]));
        draft.answer_paste_size(paste::ResizeChoice::Tile, TileUnitPreference::Inches);
        let (width, height) = draft.paste_growth_size().unwrap();
        assert!((width - 76.2).abs() < 1e-9);
        assert_eq!(height, 100.0);
        draft.click_tile(Coordinate::new(100.0, 5.0));
        assert_eq!(draft.tile, before, "an outside click does not grow the tile");
        draft.click_tile(Coordinate::new(5.0, 5.0));
        assert_eq!((draft.tile.width, draft.tile.height), (width, height));
        assert_eq!(draft.tile.elements(), &[paste_line(5.0, 5.0, 55.9, 5.0)]);
        assert!(draft.undo());
        assert_eq!(draft.tile, before);
        assert!(!draft.can_undo());
    }

    #[test]
    fn has_unsaved_changes_tracks_placement_and_save_acknowledgment() {
        let ctx = egui::Context::default();
        assert!(!crate::ui::has_unsaved_changes(&ctx));
        let catalog = library_with_tile();
        render(&ctx, Some("Drawn Tile"), &catalog).drop_without_applying_deltas();
        assert!(!crate::ui::has_unsaved_changes(&ctx));
        paste_into_tile(&ctx, vec![paste_line(0.0, 0.0, 10.0, 0.0)]);
        render(&ctx, Some("Drawn Tile"), &catalog).drop_without_applying_deltas();
        assert!(!crate::ui::has_unsaved_changes(&ctx));
        edit_open_state(&ctx, |draft| {
            assert!(draft.paste.is_some());
            draft.assists.object_snap = false;
            draft.click_tile(Coordinate::new(10.0, 10.0));
            let _ = draft.begin_apply();
        });
        assert!(crate::ui::has_unsaved_changes(&ctx));
        let draft = state(&ctx);
        apply_result(
            &ctx, draft.session_id, &draft.tile, draft.chord_tolerance_mm, Ok(draft.name),
        );
        assert!(!crate::ui::has_unsaved_changes(&ctx));
        assert!(request_close(&ctx));
    }

    #[test]
    fn five_thousand_lines_share_one_warning_refresh_and_undo_step() {
        let mut draft = plain_state();
        draft.begin_paste(std::sync::Arc::new(
            (0..5_000).map(|i| {
                let y = 1.0 + f64::from(i) / 100.0;
                paste_line(0.0, y, 10.0, y)
            }).collect(),
        ));
        let refreshes = draft.warning_refreshes;
        draft.click_tile(Coordinate::new(0.0, 0.0));
        assert_eq!(draft.tile.elements().len(), 5_000);
        assert_eq!(draft.selected.len(), 5_000);
        assert_eq!(draft.warning_refreshes, refreshes + 1);
        assert_eq!(draft.continuation_ready_at.len(), 10_000);
        assert!(draft.undo());
        assert!(draft.tile.elements().is_empty());
        assert!(!draft.can_undo());
    }

    #[test]
    fn canvas_paints_highlights_for_all_five_thousand_pasted_lines() {
        let ctx = egui::Context::default();
        let mut draft = plain_state();
        draft.begin_paste(std::sync::Arc::new(
            (0..5_000).map(|i| {
                let y = 10.0 + f64::from(i) / 100.0;
                paste_line(10.0, y, 20.0, y)
            }).collect(),
        ));
        draft.click_tile(Coordinate::new(0.0, 0.0));
        draft.selected.reverse();
        let canvas = egui::Rect::from_min_size(egui::pos2(20.0, 40.0), egui::vec2(700.0, 480.0));
        let out = canvas_frame(&ctx, &mut draft, canvas, 0.0, Vec::new());
        let highlights = flat_shapes(&out).iter().filter(|shape| match shape {
            egui::Shape::Path(path) => path.stroke.width == LINE_WIDTH + 0.5,
            egui::Shape::LineSegment { stroke, .. } => stroke.width == LINE_WIDTH + 0.5,
            _ => false,
        }).count();
        assert_eq!(highlights, 5_000);
        out.drop_without_applying_deltas();
    }

    // ---- Undo and redo of the tile ----

    /// A drafting state with the snaps off, so the clicks in these tests land
    /// exactly where they are placed.
    fn plain_state() -> PatternEditorState {
        let mut state = PatternEditorState::default();
        state.assists = DrawingAssists {
            grid_snap: false,
            ortho: false,
            angle_snap: false,
            object_snap: false,
            ..DrawingAssists::default()
        };
        state
    }

    /// Draws one line with the Line tool: two clicks, one step.
    fn draw_line(state: &mut PatternEditorState, from: (f64, f64), to: (f64, f64)) {
        state.set_tool(PatternEditorTool::Line);
        state.click_tile(Coordinate::new(from.0, from.1));
        state.click_tile(Coordinate::new(to.0, to.1));
    }

    /// One editor frame with no input, so the frame's own bookkeeping runs.
    fn editor_frame(ctx: &egui::Context, state: &mut PatternEditorState) {
        let host = test_host(false);
        ctx.run_ui(egui::RawInput::default(), |ui| {
            state.show(ui, &host, TileUnitPreference::Centimeters);
        })
        .drop_without_applying_deltas();
    }

    /// One key press and release through the editor frame, with `modifiers`
    /// held, so the shortcut code in `show` answers it.
    fn editor_shortcut(
        ctx: &egui::Context,
        state: &mut PatternEditorState,
        key: egui::Key,
        modifiers: egui::Modifiers,
    ) {
        let host = test_host(false);
        for pressed in [true, false] {
            ctx.run_ui(
                egui::RawInput {
                    events: vec![egui::Event::Key {
                        key,
                        physical_key: Some(key),
                        pressed,
                        repeat: false,
                        modifiers,
                    }],
                    ..Default::default()
                },
                |ui| {
                    state.show(ui, &host, TileUnitPreference::Centimeters);
                },
            )
            .drop_without_applying_deltas();
        }
    }

    /// One tile-canvas frame on `canvas` with `events` and input `time`, for
    /// the chosen host.
    fn canvas_frame_with_host(
        ctx: &egui::Context,
        state: &mut PatternEditorState,
        host: &dyn HatchHost,
        canvas: egui::Rect,
        time: f64,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run_ui(
            egui::RawInput {
                time: Some(time),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 600.0),
                )),
                events,
                ..Default::default()
            },
            |ui| {
                let response = ui.allocate_rect(canvas, egui::Sense::click_and_drag());
                state.tile_canvas(ui, host, canvas, &response, TileUnitPreference::Centimeters);
            },
        )
    }

    /// One tile-canvas frame on `canvas` with `events` and input `time`.
    fn canvas_frame(
        ctx: &egui::Context,
        state: &mut PatternEditorState,
        canvas: egui::Rect,
        time: f64,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let host = test_host(false);
        canvas_frame_with_host(ctx, state, &host, canvas, time, events)
    }

    /// Moves the pointer to `at` and clicks the primary button there, through
    /// the tile canvas, for the chosen host.
    fn canvas_click_with_host(
        ctx: &egui::Context,
        state: &mut PatternEditorState,
        host: &dyn HatchHost,
        canvas: egui::Rect,
        at: egui::Pos2,
        time: &mut f64,
    ) {
        *time += 1.0 / 60.0;
        canvas_frame_with_host(
            ctx,
            state,
            host,
            canvas,
            *time,
            vec![egui::Event::PointerMoved(at)],
        )
        .drop_without_applying_deltas();
        for pressed in [true, false] {
            *time += 1.0 / 60.0;
            canvas_frame_with_host(
                ctx,
                state,
                host,
                canvas,
                *time,
                vec![egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
            )
            .drop_without_applying_deltas();
        }
    }

    /// Moves the pointer to `at` and clicks the primary button there, through
    /// the tile canvas.
    fn canvas_click(
        ctx: &egui::Context,
        state: &mut PatternEditorState,
        canvas: egui::Rect,
        at: egui::Pos2,
        time: &mut f64,
    ) {
        let host = test_host(false);
        canvas_click_with_host(ctx, state, &host, canvas, at, time);
    }

    /// Presses the primary button at `from`, drags to `to` over `steps` frames,
    /// and releases, through the tile canvas for the chosen host.
    fn canvas_drag_with_host(
        ctx: &egui::Context,
        state: &mut PatternEditorState,
        host: &dyn HatchHost,
        canvas: egui::Rect,
        from: egui::Pos2,
        to: egui::Pos2,
        steps: u32,
        time: &mut f64,
    ) {
        *time += 1.0 / 60.0;
        canvas_frame_with_host(
            ctx,
            state,
            host,
            canvas,
            *time,
            vec![egui::Event::PointerMoved(from)],
        )
        .drop_without_applying_deltas();
        *time += 1.0 / 60.0;
        canvas_frame_with_host(
            ctx,
            state,
            host,
            canvas,
            *time,
            vec![egui::Event::PointerButton {
                pos: from,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        )
        .drop_without_applying_deltas();
        for step in 1..=steps {
            *time += 1.0 / 60.0;
            let at = from.lerp(to, step as f32 / steps as f32);
            canvas_frame_with_host(
                ctx,
                state,
                host,
                canvas,
                *time,
                vec![egui::Event::PointerMoved(at)],
            )
            .drop_without_applying_deltas();
        }
        *time += 1.0 / 60.0;
        canvas_frame_with_host(
            ctx,
            state,
            host,
            canvas,
            *time,
            vec![egui::Event::PointerButton {
                pos: to,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        )
        .drop_without_applying_deltas();
    }

    fn command_frame(
        ctx: &egui::Context,
        state: &mut PatternEditorState,
        time: &mut f64,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        *time += 1.0 / 60.0;
        let host = test_host(false);
        ctx.run_ui(
            egui::RawInput {
                time: Some(*time),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 700.0),
                )),
                events,
                ..Default::default()
            },
            |ui| {
                state.show(ui, &host, TileUnitPreference::Centimeters);
            },
        )
    }

    fn command_key(
        ctx: &egui::Context,
        state: &mut PatternEditorState,
        time: &mut f64,
        key: egui::Key,
    ) {
        for pressed in [true, false] {
            command_frame(
                ctx,
                state,
                time,
                vec![egui::Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            )
            .drop_without_applying_deltas();
        }
    }

    fn command_click(
        ctx: &egui::Context,
        state: &mut PatternEditorState,
        time: &mut f64,
        pos: egui::Pos2,
    ) {
        command_frame(ctx, state, time, vec![egui::Event::PointerMoved(pos)])
            .drop_without_applying_deltas();
        for pressed in [true, false] {
            command_frame(
                ctx,
                state,
                time,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
            )
            .drop_without_applying_deltas();
        }
    }

    fn command_right_click(
        ctx: &egui::Context,
        state: &mut PatternEditorState,
        time: &mut f64,
        pos: egui::Pos2,
    ) {
        command_frame(ctx, state, time, vec![egui::Event::PointerMoved(pos)])
            .drop_without_applying_deltas();
        for pressed in [true, false] {
            command_frame(
                ctx,
                state,
                time,
                vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Secondary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }],
            )
            .drop_without_applying_deltas();
        }
    }

    /// The cursor the tile canvas asks for while the pointer is at `at`.
    fn canvas_cursor(
        ctx: &egui::Context,
        state: &mut PatternEditorState,
        canvas: egui::Rect,
        at: egui::Pos2,
    ) -> egui::CursorIcon {
        // Later than any earlier frame: input time must not go back.
        let start = ctx.input(|input| input.time) + 1.0;
        let mut icon = egui::CursorIcon::Default;
        for frame in 0..2 {
            let out = canvas_frame(
                ctx,
                state,
                canvas,
                start + frame as f64 / 60.0,
                vec![egui::Event::PointerMoved(at)],
            );
            icon = out.platform_output.cursor_icon;
            out.drop_without_applying_deltas();
        }
        icon
    }

    /// Runs two tile-canvas frames with the pointer at `at` for `host`, drops
    /// the first output, and returns the second for shape checks. Input time
    /// never goes back.
    fn look_canvas_output(
        ctx: &egui::Context,
        state: &mut PatternEditorState,
        host: &dyn HatchHost,
        canvas: egui::Rect,
        at: egui::Pos2,
    ) -> egui::FullOutput {
        let start = ctx.input(|input| input.time) + 1.0;
        let mut last = None;
        for frame in 0..2 {
            let out = canvas_frame_with_host(
                ctx,
                state,
                host,
                canvas,
                start + frame as f64 / 60.0,
                vec![egui::Event::PointerMoved(at)],
            );
            if frame == 0 {
                out.drop_without_applying_deltas();
            } else {
                last = Some(out);
            }
        }
        last.expect("the second frame runs")
    }

    fn collect_shapes(shape: &egui::Shape, out: &mut Vec<egui::Shape>) {
        match shape {
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect_shapes(shape, out);
                }
            }
            other => out.push(other.clone()),
        }
    }

    /// The flat shapes of a frame output, with nested shape groups unpacked.
    fn flat_shapes(out: &egui::FullOutput) -> Vec<egui::Shape> {
        let mut shapes = Vec::new();
        for clipped in &out.shapes {
            collect_shapes(&clipped.shape, &mut shapes);
        }
        shapes
    }

    /// The custom cursor lines and boxes in a frame output, split by the
    /// horizontal and vertical colors.
    fn cursor_parts(
        out: &egui::FullOutput,
        x: egui::Color32,
        y: egui::Color32,
    ) -> (Vec<[egui::Pos2; 2]>, Vec<[egui::Pos2; 2]>, Vec<egui::Rect>) {
        let mut x_lines = Vec::new();
        let mut y_lines = Vec::new();
        let mut boxes = Vec::new();
        for shape in flat_shapes(out) {
            match shape {
                egui::Shape::LineSegment { points, stroke } if stroke.width == 1.0 => {
                    if stroke.color == x && (points[0].y - points[1].y).abs() < 1e-4 {
                        x_lines.push(points);
                    } else if stroke.color == y && (points[0].x - points[1].x).abs() < 1e-4 {
                        y_lines.push(points);
                    }
                }
                egui::Shape::Rect(rect) if rect.stroke.width == 1.0 && rect.stroke.color == x => {
                    boxes.push(rect.rect);
                }
                _ => {}
            }
        }
        (x_lines, y_lines, boxes)
    }

    /// Undoes each recorded action in turn, checking the tile after each one
    /// against the snapshot taken right after that action, then checks the
    /// tile is empty again (the tests start from an empty tile).
    fn assert_steps_back(state: &mut PatternEditorState, snapshots: &[Vec<TileElement>]) {
        for (step, expected) in snapshots.iter().enumerate().rev().skip(1) {
            assert!(state.undo(), "undo for step {step} should do something");
            assert_eq!(
                state.tile.elements(),
                expected.as_slice(),
                "after undoing step {step}"
            );
        }
        assert!(state.undo(), "the first step undoes too");
        assert!(state.tile.elements().is_empty());
        assert!(!state.can_undo());
    }

    #[test]
    fn each_drawn_element_is_one_undo_step_and_redo_replays_it() {
        let mut state = plain_state();
        draw_line(&mut state, (20.0, 20.0), (40.0, 20.0));
        state.set_tool(PatternEditorTool::Point);
        state.click_tile(Coordinate::new(50.0, 50.0));
        assert_eq!(state.tile.elements().len(), 2);
        assert!(state.undo());
        assert_eq!(state.tile.elements().len(), 1, "the point undoes alone");
        assert!(state.undo());
        assert!(state.tile.elements().is_empty(), "then the line");
        assert!(!state.can_undo());
        assert!(!state.undo(), "nothing left to undo");
        assert!(state.redo());
        assert_eq!(state.tile.elements().len(), 1);
        assert!(state.redo());
        assert_eq!(state.tile.elements().len(), 2);
        assert!(!state.can_redo());
        assert!(!state.redo(), "nothing left to redo");
    }

    /// A drafting state for the free-start tests: object snap and Polar on,
    /// Ortho and grid off, the host allowing a free start to move, and a 40 by
    /// 30 tile holding one line whose ends are the snap points.
    fn free_start_state() -> PatternEditorState {
        let mut state = plain_state();
        state.assists.object_snap = true;
        state.assists.angle_snap = true;
        state.mm_per_px = 0.1;
        state.free_line_start_moves = true;
        state.tile = PatternTile::new_rectangular(40.0, 30.0);
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(5.0, 25.0),
                p1: Coordinate::new(35.0, 5.0),
            })
            .unwrap();
        state
    }

    /// The endpoints of the newest element, which must be a line.
    fn last_line(state: &PatternEditorState) -> (Coordinate, Coordinate) {
        match state.tile.elements().last() {
            Some(TileElement::Line { p0, p1 }) => (*p0, *p1),
            other => panic!("expected a committed line, got {other:?}"),
        }
    }

    /// The direction from `p0` to `p1`, as the export check sees it.
    fn direction_of(p0: Coordinate, p1: Coordinate) -> (f64, f64) {
        (p1.x() - p0.x(), p1.y() - p0.y())
    }

    #[test]
    fn free_start_moves_so_a_snapped_end_runs_at_a_repeating_angle() {
        let mut state = free_start_state();
        state.set_tool(PatternEditorTool::Line);
        let raw = Coordinate::new(2.0, 12.0);
        let cursor = Coordinate::new(35.1, 5.05);
        assert!(
            !crate::model::editor::is_exportable_direction(
                (35.0 - raw.x(), 5.0 - raw.y()),
                40.0,
                30.0
            ),
            "the test needs a line that cannot repeat as drawn"
        );
        state.click_tile(raw);
        state.click_tile(cursor);
        let (p0, p1) = last_line(&state);
        assert_eq!(p1, Coordinate::new(35.0, 5.0), "the snap point stays exact");
        assert_ne!(p0, raw, "the free start moved");
        assert!(crate::model::editor::is_exportable_direction(
            direction_of(p0, p1),
            40.0,
            30.0
        ));
        let before = raw.distance_to(&p1);
        let after = p0.distance_to(&p1);
        assert!((before - after).abs() < 1e-9, "the length is kept");
    }

    #[test]
    fn snapped_start_stays_where_the_object_snap_put_it() {
        let mut state = free_start_state();
        state.set_tool(PatternEditorTool::Line);
        state.click_tile(Coordinate::new(5.05, 24.95));
        state.click_tile(Coordinate::new(35.1, 5.05));
        let (p0, p1) = last_line(&state);
        assert_eq!(p0, Coordinate::new(5.0, 25.0));
        assert_eq!(p1, Coordinate::new(35.0, 5.0));
    }

    #[test]
    fn start_clicked_exactly_on_a_line_end_stays_there() {
        let mut state = free_start_state();
        state.set_tool(PatternEditorTool::Line);
        state.click_tile(Coordinate::new(5.0, 25.0));
        state.click_tile(Coordinate::new(35.1, 5.05));
        let (p0, _) = last_line(&state);
        assert_eq!(p0, Coordinate::new(5.0, 25.0));
    }

    #[test]
    fn default_host_keeps_the_start_where_it_was_clicked() {
        let mut state = free_start_state();
        state.free_line_start_moves = false;
        state.set_tool(PatternEditorTool::Line);
        let raw = Coordinate::new(2.0, 12.0);
        state.click_tile(raw);
        state.click_tile(Coordinate::new(35.1, 5.05));
        let (p0, p1) = last_line(&state);
        assert_eq!(p0, raw);
        assert_eq!(p1, Coordinate::new(35.0, 5.0));
    }

    #[test]
    fn polar_off_or_ortho_on_keeps_the_start_where_it_was_clicked() {
        let raw = Coordinate::new(2.0, 12.0);
        for (angle_snap, ortho) in [(false, false), (true, true)] {
            let mut state = free_start_state();
            state.assists.angle_snap = angle_snap;
            state.assists.ortho = ortho;
            state.set_tool(PatternEditorTool::Line);
            state.click_tile(raw);
            state.click_tile(Coordinate::new(35.1, 5.05));
            let (p0, _) = last_line(&state);
            assert_eq!(p0, raw, "angle snap {angle_snap}, ortho {ortho}");
        }
    }

    #[test]
    fn line_preview_matches_the_committed_line_with_a_moved_start() {
        let mut state = free_start_state();
        state.set_tool(PatternEditorTool::Line);
        let cursor = Coordinate::new(35.1, 5.05);
        state.click_tile(Coordinate::new(2.0, 12.0));
        let preview = state.pending_element_preview(cursor, TileUnitPreference::Centimeters);
        state.click_tile(cursor);
        assert_eq!(preview, state.tile.elements().last().cloned());
    }

    #[test]
    fn free_start_near_an_edge_whose_moved_start_falls_outside_still_clips() {
        let mut state = free_start_state();
        state.mm_per_px = 0.05;
        state.assists.angle_cone_deg = 10.0;
        state.set_tool(PatternEditorTool::Line);
        let raw = Coordinate::new(38.5, 28.5);
        let end = Coordinate::new(35.0, 5.0);
        let moved = repeating_line_start(&state.tile, raw, end, state.assists.angle_cone_deg);
        assert!(
            moved.is_some_and(|m| !state.tile.contains(m)),
            "the test needs a moved start outside the tile"
        );
        state.click_tile(raw);
        state.click_tile(Coordinate::new(35.1, 5.05));
        let (p0, p1) = last_line(&state);
        assert_eq!(p1, end, "the end stays exact");
        assert!(state.tile.contains(p0), "the clipped start is inside");
        assert!(crate::model::editor::is_exportable_direction(
            direction_of(p0, p1),
            40.0,
            30.0
        ));
    }

    #[test]
    fn one_undo_press_cancels_a_half_drawn_line_before_any_step() {
        let mut state = plain_state();
        draw_line(&mut state, (20.0, 20.0), (40.0, 20.0));
        state.set_tool(PatternEditorTool::Line);
        state.click_tile(Coordinate::new(60.0, 60.0));
        assert!(
            state.can_undo(),
            "a half-drawn line is something undo can take back"
        );
        assert!(state.undo());
        assert!(
            state.pending_points.is_empty(),
            "the half-drawn line goes first"
        );
        assert_eq!(state.tile.elements().len(), 1, "the finished line stays");
        assert!(state.undo());
        assert!(state.tile.elements().is_empty());
    }

    #[test]
    fn selection_and_view_changes_add_no_undo_step() {
        let ctx = egui::Context::default();
        let mut state = plain_state();
        draw_line(&mut state, (20.0, 20.0), (40.0, 20.0));
        state.set_tool(PatternEditorTool::Select);
        state.click_tile(Coordinate::new(30.0, 20.0));
        assert_eq!(state.selected, vec![0]);
        state.tile_zoom = 2.0;
        state.tile_pan = egui::vec2(10.0, 5.0);
        state.assists.grid_snap = true;
        editor_frame(&ctx, &mut state);
        assert!(state.undo());
        assert!(state.tile.elements().is_empty());
        assert!(!state.can_undo(), "only the line was a step");
    }

    #[test]
    fn creation_tools_are_one_step_each() {
        let mut state = plain_state();
        let mut snapshots = Vec::new();
        draw_line(&mut state, (20.0, 20.0), (40.0, 20.0));
        snapshots.push(state.tile.elements().to_vec());
        state.set_tool(PatternEditorTool::Circle);
        state.click_tile(Coordinate::new(50.0, 50.0));
        state.click_tile(Coordinate::new(60.0, 50.0));
        snapshots.push(state.tile.elements().to_vec());
        state.set_tool(PatternEditorTool::Spline);
        for point in [(10.0, 10.0), (30.0, 80.0), (70.0, 20.0), (90.0, 90.0)] {
            state.click_tile(Coordinate::new(point.0, point.1));
        }
        snapshots.push(state.tile.elements().to_vec());
        state.set_tool(PatternEditorTool::Arc);
        for point in [(50.0, 50.0), (60.0, 50.0), (50.0, 60.0)] {
            state.click_tile(Coordinate::new(point.0, point.1));
        }
        snapshots.push(state.tile.elements().to_vec());
        state.set_tool(PatternEditorTool::Point);
        state.click_tile(Coordinate::new(25.0, 25.0));
        snapshots.push(state.tile.elements().to_vec());
        assert_eq!(snapshots.len(), 5);
        for pair in snapshots.windows(2) {
            assert_ne!(pair[0], pair[1], "each creation tool changed the tile");
        }
        assert_steps_back(&mut state, &snapshots);
    }

    #[test]
    fn a_sketch_stroke_is_one_step() {
        let ctx = egui::Context::default();
        let mut state = plain_state();
        state.set_tool(PatternEditorTool::Sketch);
        let host = test_host(false);
        let rect = egui::Rect::from_min_size(egui::pos2(20.0, 20.0), egui::vec2(500.0, 400.0));
        let frames = [
            vec![egui::Event::PointerMoved(egui::pos2(200.0, 150.0))],
            vec![egui::Event::PointerButton {
                pos: egui::pos2(200.0, 150.0),
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
            vec![egui::Event::PointerMoved(egui::pos2(240.0, 200.0))],
            vec![egui::Event::PointerMoved(egui::pos2(280.0, 180.0))],
            vec![egui::Event::PointerButton {
                pos: egui::pos2(280.0, 180.0),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        ];
        for events in frames {
            ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    let response = ui.allocate_rect(rect, egui::Sense::click_and_drag());
                    state.tile_canvas(ui, &host, rect, &response, TileUnitPreference::Centimeters);
                },
            )
            .drop_without_applying_deltas();
        }
        assert!(matches!(
            state.tile.elements(),
            [TileElement::Sketch { .. }]
        ));
        assert!(state.undo());
        assert!(
            state.tile.elements().is_empty(),
            "the whole stroke undoes at once"
        );
        assert!(!state.can_undo());
    }

    #[test]
    fn modify_tools_are_one_step_each() {
        let mut state = plain_state();
        let mut snapshots = Vec::new();
        draw_line(&mut state, (20.0, 20.0), (40.0, 20.0));
        snapshots.push(state.tile.elements().to_vec());
        state.set_tool(PatternEditorTool::Select);
        state.click_tile(Coordinate::new(30.0, 20.0));
        state.set_tool(PatternEditorTool::Move);
        state.click_tile(Coordinate::new(20.0, 20.0));
        state.click_tile(Coordinate::new(30.0, 30.0));
        snapshots.push(state.tile.elements().to_vec());
        state.selected = vec![0];
        state.set_tool(PatternEditorTool::Copy);
        state.click_tile(Coordinate::new(30.0, 30.0));
        state.click_tile(Coordinate::new(30.0, 40.0));
        snapshots.push(state.tile.elements().to_vec());
        state.finish_command();
        state.selected = vec![0];
        state.set_tool(PatternEditorTool::Rotate);
        for point in [(30.0, 30.0), (30.0, 50.0)] {
            state.click_tile(Coordinate::new(point.0, point.1));
        }
        snapshots.push(state.tile.elements().to_vec());
        state.selected = vec![0];
        state.set_tool(PatternEditorTool::Mirror);
        state.click_tile(Coordinate::new(50.0, 0.0));
        state.click_tile(Coordinate::new(50.0, 100.0));
        state.answer_mirror(false);
        snapshots.push(state.tile.elements().to_vec());
        for pair in snapshots.windows(2) {
            assert_ne!(pair[0], pair[1], "each modify tool changed the tile");
        }
        assert_steps_back(&mut state, &snapshots);
    }

    #[test]
    fn move_prompts_and_previews_then_moves_and_undoes() {
        let mut state = plain_state();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(20.0, 20.0),
                p1: Coordinate::new(40.0, 20.0),
            })
            .unwrap();
        state.clear_history();
        state.selected = vec![0];
        state.set_tool(PatternEditorTool::Move);
        assert_eq!(state.modify_prompt_text(), Some("Move: Specify base point"));
        assert!(
            state
                .modify_preview(TileUnitPreference::Centimeters)
                .is_none()
        );
        state.click_tile(Coordinate::new(20.0, 20.0));
        assert_eq!(
            state.modify_prompt_text(),
            Some("Move: Specify second point")
        );
        state.hover_point = Some(Coordinate::new(30.0, 30.0));
        let preview = state
            .modify_preview(TileUnitPreference::Centimeters)
            .expect("a move preview");
        assert!(preview.fade_originals);
        assert_eq!(
            preview.guide,
            Some([Coordinate::new(20.0, 20.0), Coordinate::new(30.0, 30.0)])
        );
        assert_eq!(
            preview.pieces,
            vec![TileElement::Line {
                p0: Coordinate::new(30.0, 30.0),
                p1: Coordinate::new(50.0, 30.0),
            }]
        );
        state.click_tile(Coordinate::new(30.0, 30.0));
        assert_eq!(state.tool, PatternEditorTool::Select);
        assert!(state.selected.is_empty());
        assert_eq!(
            state.tile.elements()[0],
            TileElement::Line {
                p0: Coordinate::new(30.0, 30.0),
                p1: Coordinate::new(50.0, 30.0),
            }
        );
        assert!(state.undo());
        assert_eq!(
            state.tile.elements()[0],
            TileElement::Line {
                p0: Coordinate::new(20.0, 20.0),
                p1: Coordinate::new(40.0, 20.0),
            }
        );
    }

    #[test]
    fn copy_from_one_base_makes_three_copies_and_three_undos() {
        let mut state = plain_state();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(20.0, 20.0),
                p1: Coordinate::new(40.0, 20.0),
            })
            .unwrap();
        state.clear_history();
        state.selected = vec![0];
        state.set_tool(PatternEditorTool::Copy);
        assert_eq!(state.modify_prompt_text(), Some("Copy: Specify base point"));
        state.click_tile(Coordinate::new(20.0, 20.0));
        assert_eq!(
            state.modify_prompt_text(),
            Some("Copy: Specify second point")
        );
        state.hover_point = Some(Coordinate::new(30.0, 30.0));
        let preview = state
            .modify_preview(TileUnitPreference::Centimeters)
            .expect("a copy preview");
        assert!(!preview.fade_originals);
        assert_eq!(preview.pieces.len(), 1);
        assert_eq!(
            preview.guide,
            Some([Coordinate::new(20.0, 20.0), Coordinate::new(30.0, 30.0)])
        );
        for (index, dest) in [(30.0, 30.0), (30.0, 40.0), (30.0, 50.0)]
            .into_iter()
            .enumerate()
        {
            state.click_tile(Coordinate::new(dest.0, dest.1));
            assert_eq!(state.tile.elements().len(), index + 2);
            assert_eq!(state.pending_points.len(), 1, "the base stays");
            assert_eq!(state.selected, vec![0], "the copies are not selected");
        }
        let ctx = egui::Context::default();
        let mut time = ctx.input(|input| input.time) + 1.0;
        command_key(&ctx, &mut state, &mut time, egui::Key::Enter);
        assert_eq!(state.tool, PatternEditorTool::Select);
        assert!(state.selected.is_empty());
        for expected in [3, 2, 1] {
            assert!(state.undo());
            assert_eq!(state.tile.elements().len(), expected);
        }
        assert!(!state.undo(), "three copies are three steps");
    }

    fn typed_entry_state(tool: PatternEditorTool, base: Coordinate) -> PatternEditorState {
        let mut state = plain_state();
        if matches!(
            tool,
            PatternEditorTool::Move | PatternEditorTool::Copy | PatternEditorTool::Rotate
        ) {
            state
                .tile
                .try_add(TileElement::Line {
                    p0: base,
                    p1: Coordinate::new(base.x() + 10.0, base.y()),
                })
                .unwrap();
            state.clear_history();
            state.selected = vec![0];
        }
        state.set_tool(tool);
        state.pending_points.push(base);
        state
    }

    #[test]
    fn typed_line_distance_uses_the_assisted_mouse_direction_and_centimeters() {
        let base = Coordinate::new(50.0, 50.0);
        let mut state = typed_entry_state(PatternEditorTool::Line, base);
        state.assists.angle_snap = false;
        state.assists.object_snap = false;
        state.hover_point = Some(Coordinate::new(50.0, 60.0));
        state.typed_value = "2".into();
        assert!(state.accept_typed_value(TileUnitPreference::Centimeters));
        let TileElement::Line { p0, p1 } = state.tile.elements().last().unwrap() else {
            panic!("line")
        };
        assert!((p0.distance_to(p1) - 20.0).abs() < 1e-8);
        assert!(p1.y() > p0.y());
    }

    #[test]
    fn typed_line_uses_live_mouse_and_keyboard_events_in_the_editor() {
        let ctx = egui::Context::default();
        let library = library_with_tile();
        let request = request_for(Some("Drawn Tile"), false);
        let mut time = 0.0;
        settle_list(&ctx, &request, &library, &mut time, 3);
        let mut draft = state(&ctx);
        draft.set_tool(PatternEditorTool::Line);
        draft.tile = PatternTile::new_square(100.0);
        draft.clear_history();
        draft.pending_points.push(Coordinate::new(50.0, 50.0));
        draft.assists.angle_snap = false;
        draft.assists.object_snap = false;
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::unique(SESSION_ID),
                (String::from("Drawn Tile"), draft),
            );
        });
        frame_with(&ctx, &request, &library, &mut time, Vec::new())
            .0
            .drop_without_applying_deltas();
        let layout = drawn(&ctx);
        let current = state(&ctx);
        let mut fit_bounds = layout.canvas;
        fit_bounds.min.y =
            (fit_bounds.min.y + current.tile_fit_top_inset).min(fit_bounds.max.y - 40.0);
        let tile_rect = fitted_tile_rect(
            fit_bounds,
            current.tile.width,
            current.tile.height,
            current.tile_zoom,
            current.tile_pan,
        );
        let mouse = model_to_screen(tile_rect, 100.0, 100.0, Coordinate::new(50.0, 60.0));
        frame_with(
            &ctx,
            &request,
            &library,
            &mut time,
            vec![egui::Event::PointerMoved(mouse)],
        )
        .0
        .drop_without_applying_deltas();
        let (typed, _) = frame_with(
            &ctx,
            &request,
            &library,
            &mut time,
            vec![egui::Event::Text("2".into())],
        );
        assert!(visible_text(&typed).contains("2"));
        assert_eq!(state(&ctx).typed_value, "2");
        typed.drop_without_applying_deltas();
        frame_with(
            &ctx,
            &request,
            &library,
            &mut time,
            vec![key_event(egui::Key::Enter, true)],
        )
        .0
        .drop_without_applying_deltas();
        let drawn = state(&ctx);
        let TileElement::Line { p0, p1 } = drawn.tile.elements().last().unwrap() else {
            panic!("typed point committed a line")
        };
        assert!((p0.distance_to(p1) - 20.0).abs() < 1e-8);
        assert_eq!(drawn.pending_points.last().copied(), Some(*p1));
    }

    #[test]
    fn typed_move_distance_follows_the_preview_direction() {
        let base = Coordinate::new(30.0, 30.0);
        let mut state = typed_entry_state(PatternEditorTool::Move, base);
        state.hover_point = Some(Coordinate::new(30.0, 40.0));
        state.typed_value = "1".into();
        assert!(state.accept_typed_value(TileUnitPreference::Centimeters));
        let (p0, _) = state.tile.elements()[0].endpoints().unwrap();
        assert!((p0.y() - 40.0).abs() < 1e-8, "{p0:?}");
    }

    #[test]
    fn typed_copy_distance_follows_the_preview_direction() {
        let base = Coordinate::new(30.0, 30.0);
        let mut state = typed_entry_state(PatternEditorTool::Copy, base);
        state.hover_point = Some(Coordinate::new(30.0, 40.0));
        state.typed_value = "1".into();
        assert!(state.accept_typed_value(TileUnitPreference::Centimeters));
        let (p0, _) = state.tile.elements().last().unwrap().endpoints().unwrap();
        assert!((p0.y() - 40.0).abs() < 1e-8, "{p0:?}");
        assert_eq!(state.tile.elements().len(), 2);
    }

    #[test]
    fn typed_circle_radius_is_in_inches() {
        let center = Coordinate::new(50.0, 50.0);
        let mut state = typed_entry_state(PatternEditorTool::Circle, center);
        state.typed_value = "0.5".into();
        assert!(state.accept_typed_value(TileUnitPreference::Inches));
        assert!(
            matches!(state.tile.elements().last(), Some(TileElement::Arc { radius, .. }) if (*radius - 12.7).abs() < 1e-8)
        );
    }

    #[test]
    fn typed_rotate_angle_uses_degrees_and_allows_negative_values() {
        let base = Coordinate::new(50.0, 50.0);
        let mut state = typed_entry_state(PatternEditorTool::Rotate, base);
        state.hover_point = Some(Coordinate::new(60.0, 50.0));
        state.typed_value = "-90".into();
        assert!(state.accept_typed_value(TileUnitPreference::Centimeters));
        let (p0, p1) = state.tile.elements()[0].endpoints().unwrap();
        assert!((p0.x() - base.x()).abs() < 1e-8 && (p0.y() - base.y()).abs() < 1e-8);
        assert!((p1.x() - base.x()).abs() < 1e-8 && (p1.y() - 40.0).abs() < 1e-8);
    }

    #[test]
    fn typed_points_stay_exact_with_grid_object_and_angle_snaps_enabled() {
        let enable_assists = |state: &mut PatternEditorState| {
            state.assists.grid_snap = true;
            state.assists.object_snap = true;
            state.assists.angle_snap = true;
        };

        let mut line = typed_entry_state(PatternEditorTool::Line, Coordinate::new(50.0, 50.0));
        enable_assists(&mut line);
        line.hatch_angles = Some(HatchAngles::WhileDrawing);
        line.hover_point = Some(Coordinate::new(50.1, 60.2));
        line.typed_value = "2.03".into();
        let line_preview = line
            .pending_element_preview(line.hover_point.unwrap(), TileUnitPreference::Centimeters)
            .unwrap();
        assert!(line.accept_typed_value(TileUnitPreference::Centimeters));
        assert_eq!(line.tile.elements().last(), Some(&line_preview));
        let TileElement::Line { p0, p1 } = line.tile.elements().last().unwrap() else {
            panic!("typed line")
        };
        assert!((p0.distance_to(p1) - 20.3).abs() < 1e-8);

        let base = Coordinate::new(50.0, 50.0);
        let mut rotate = typed_entry_state(PatternEditorTool::Rotate, base);
        enable_assists(&mut rotate);
        rotate.hover_point = Some(Coordinate::new(60.0, 50.0));
        rotate.typed_value = "17".into();
        let rotate_preview = rotate
            .modify_preview(TileUnitPreference::Centimeters)
            .unwrap()
            .pieces;
        assert!(rotate.accept_typed_value(TileUnitPreference::Centimeters));
        assert_eq!(rotate_preview, vec![rotate.tile.elements()[0].clone()]);
        let (_, end) = rotate.tile.elements()[0].endpoints().unwrap();
        assert!((end.x() - (base.x() + 10.0 * 17_f64.to_radians().cos())).abs() < 1e-8);
        assert!((end.y() - (base.y() + 10.0 * 17_f64.to_radians().sin())).abs() < 1e-8);

        let mut circle = typed_entry_state(PatternEditorTool::Circle, base);
        enable_assists(&mut circle);
        circle.typed_value = "0.53".into();
        let circle_preview = circle
            .pending_element_preview(base, TileUnitPreference::Inches)
            .unwrap();
        assert!(circle.accept_typed_value(TileUnitPreference::Inches));
        assert_eq!(circle.tile.elements().last(), Some(&circle_preview));
        assert!(
            matches!(circle.tile.elements().last(), Some(TileElement::Arc { radius, .. }) if (*radius - 0.53 * 25.4).abs() < 1e-8)
        );

        let move_base = Coordinate::new(30.0, 30.0);
        let mut movement = typed_entry_state(PatternEditorTool::Move, move_base);
        enable_assists(&mut movement);
        movement.hover_point = Some(Coordinate::new(30.1, 40.2));
        movement.typed_value = "1.03".into();
        let move_preview = movement
            .modify_preview(TileUnitPreference::Centimeters)
            .unwrap()
            .pieces;
        assert!(movement.accept_typed_value(TileUnitPreference::Centimeters));
        assert_eq!(move_preview, vec![movement.tile.elements()[0].clone()]);
        let (start, _) = movement.tile.elements()[0].endpoints().unwrap();
        assert!((start.y() - 40.3).abs() < 1e-8);
    }

    #[test]
    fn typed_input_events_support_backspace_bad_values_and_escape_clears() {
        let ctx = egui::Context::default();
        let mut state = typed_entry_state(PatternEditorTool::Line, Coordinate::new(50.0, 50.0));
        let key_event = |key, pressed| egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        for (time, events) in [
            (0.01, vec![egui::Event::Text("12".into())]),
            (0.02, vec![key_event(egui::Key::Backspace, true)]),
        ] {
            ctx.run_ui(
                egui::RawInput {
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ui| state.collect_typed_input(ui.ctx()),
            )
            .drop_without_applying_deltas();
        }
        assert_eq!(state.typed_value, "1");
        let before = state.tile.clone();
        state.typed_value = "0".into();
        state.hover_point = Some(Coordinate::new(60.0, 50.0));
        assert!(state.accept_typed_value(TileUnitPreference::Centimeters));
        assert_eq!(state.tile, before);
        assert_eq!(state.pending_points.len(), 1);
        assert_eq!(state.error.as_deref(), Some(INVALID_TYPED_LENGTH_HINT));
        let host = test_host(false);
        let output = ctx.run_ui(
            egui::RawInput {
                time: Some(ctx.input(|input| input.time) + 1.0 / 60.0),
                ..Default::default()
            },
            |ui| state.status_lines(ui, &host),
        );
        let painted_text = visible_text(&output);
        let painted_ink = text_ink(&output, INVALID_TYPED_LENGTH_HINT);
        let warning_ink = ctx.global_style().visuals.warn_fg_color;
        output.drop_without_applying_deltas();
        assert_eq!(painted_text, format!("{INVALID_TYPED_LENGTH_HINT}\n"));
        assert_eq!(painted_ink, warning_ink);
        state.typed_value = ".".into();
        state.hover_point = Some(Coordinate::new(50.0, 50.0));
        assert!(state.accept_typed_value(TileUnitPreference::Centimeters));
        assert_eq!(state.tile, before);
        assert_eq!(state.pending_points.len(), 1);
        assert_eq!(state.error.as_deref(), Some(INVALID_TYPED_LENGTH_HINT));
        state.typed_value = "3".into();
        state.finish_command();
        assert!(state.typed_value.is_empty());
    }

    #[test]
    fn typed_distance_refuses_enter_and_space_without_a_preview_direction() {
        for key in [egui::Key::Enter, egui::Key::Space] {
            let ctx = egui::Context::default();
            let mut state = typed_entry_state(PatternEditorTool::Line, Coordinate::new(51.0, 51.0));
            state.assists.grid_snap = true;
            state.typed_value = "2".into();
            state.hover_point = None;
            let before = state.tile.clone();
            let mut time = ctx.input(|input| input.time) + 1.0;
            command_key(&ctx, &mut state, &mut time, key);
            assert_eq!(state.tile, before, "{key:?} changes no geometry");
            assert_eq!(state.pending_points, vec![Coordinate::new(51.0, 51.0)]);
            assert_eq!(state.typed_value, "2");
            assert_eq!(state.error.as_deref(), Some(INVALID_TYPED_LENGTH_HINT));
        }
    }

    #[test]
    fn typed_length_events_accept_fractions_and_feet_in_inches() {
        for (entry, expected_inches) in [
            ("1/2", 0.5),
            ("1-1/2", 1.5),
            ("3\"", 3.0),
            ("1'", 12.0),
            ("1'-6\"", 18.0),
        ] {
            let ctx = egui::Context::default();
            let mut state = typed_entry_state(PatternEditorTool::Line, Coordinate::new(50.0, 50.0));
            state.tile = PatternTile::new_square(1000.0);
            state.hover_point = Some(Coordinate::new(60.0, 50.0));
            let mut time = ctx.input(|input| input.time) + 1.0;
            time += 1.0 / 60.0;
            ctx.run_ui(
                egui::RawInput {
                    time: Some(time),
                    events: vec![egui::Event::Text(entry.into())],
                    ..Default::default()
                },
                |ui| state.collect_typed_input(ui.ctx()),
            )
            .drop_without_applying_deltas();
            assert_eq!(state.typed_value, entry);
            let preview = state
                .pending_element_preview(state.hover_point.unwrap(), TileUnitPreference::Inches)
                .unwrap();
            time += 1.0 / 60.0;
            let host = test_host(false);
            ctx.run_ui(
                egui::RawInput {
                    time: Some(time),
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(900.0, 700.0),
                    )),
                    events: vec![key_event(egui::Key::Enter, true)],
                    ..Default::default()
                },
                |ui| {
                    state.show(ui, &host, TileUnitPreference::Inches);
                },
            )
            .drop_without_applying_deltas();
            assert_eq!(state.tile.elements().last(), Some(&preview));
            let TileElement::Line { p0, p1 } = state.tile.elements().last().unwrap() else {
                panic!("typed length creates a line")
            };
            assert!((p0.distance_to(p1) - expected_inches * 25.4).abs() < 1e-8);
        }
    }

    #[test]
    fn typed_fraction_uses_centimeters_for_a_bare_length() {
        let ctx = egui::Context::default();
        let mut state = typed_entry_state(PatternEditorTool::Circle, Coordinate::new(50.0, 50.0));
        let mut time = ctx.input(|input| input.time) + 1.0;
        time += 1.0 / 60.0;
        ctx.run_ui(
            egui::RawInput {
                time: Some(time),
                events: vec![egui::Event::Text("1/2".into())],
                ..Default::default()
            },
            |ui| state.collect_typed_input(ui.ctx()),
        )
        .drop_without_applying_deltas();
        assert_eq!(state.typed_value, "1/2");
        let preview = state
            .pending_element_preview(Coordinate::new(50.0, 50.0), TileUnitPreference::Centimeters)
            .unwrap();
        time += 1.0 / 60.0;
        let host = test_host(false);
        ctx.run_ui(
            egui::RawInput {
                time: Some(time),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 700.0),
                )),
                events: vec![key_event(egui::Key::Enter, true)],
                ..Default::default()
            },
            |ui| {
                state.show(ui, &host, TileUnitPreference::Centimeters);
            },
        )
        .drop_without_applying_deltas();
        assert_eq!(state.tile.elements().last(), Some(&preview));
        assert!(
            matches!(state.tile.elements().last(), Some(TileElement::Arc { radius, .. }) if (*radius - 5.0).abs() < 1e-8)
        );
    }

    #[test]
    fn typed_length_keeps_units_and_refuses_an_unknown_suffix() {
        let ctx = egui::Context::default();
        let mut time = ctx.input(|input| input.time) + 1.0;
        let mut millimeters =
            typed_entry_state(PatternEditorTool::Line, Coordinate::new(50.0, 50.0));
        millimeters.hover_point = Some(Coordinate::new(60.0, 50.0));
        time += 1.0 / 60.0;
        ctx.run_ui(
            egui::RawInput {
                time: Some(time),
                events: vec![egui::Event::Text("5mm".into())],
                ..Default::default()
            },
            |ui| millimeters.collect_typed_input(ui.ctx()),
        )
        .drop_without_applying_deltas();
        assert_eq!(millimeters.typed_value, "5mm");
        assert!(millimeters.accept_typed_value(TileUnitPreference::Inches));
        let TileElement::Line { p0, p1 } = millimeters.tile.elements().last().unwrap() else {
            panic!("millimeter entry creates a line")
        };
        assert!((p0.distance_to(p1) - 5.0).abs() < 1e-8);

        let mut invalid = typed_entry_state(PatternEditorTool::Line, Coordinate::new(50.0, 50.0));
        invalid.hover_point = Some(Coordinate::new(60.0, 50.0));
        let before = invalid.tile.clone();
        time += 1.0 / 60.0;
        ctx.run_ui(
            egui::RawInput {
                time: Some(time),
                events: vec![egui::Event::Text("5x".into())],
                ..Default::default()
            },
            |ui| invalid.collect_typed_input(ui.ctx()),
        )
        .drop_without_applying_deltas();
        assert_eq!(invalid.typed_value, "5x");
        assert!(invalid.accept_typed_value(TileUnitPreference::Inches));
        assert_eq!(invalid.tile, before);
        assert_eq!(invalid.error.as_deref(), Some(INVALID_TYPED_LENGTH_HINT));
    }

    #[test]
    fn typed_line_length_letters_do_not_close_the_command() {
        let ctx = egui::Context::default();
        let mut state = plain_state();
        state.set_tool(PatternEditorTool::Line);
        let points = [
            Coordinate::new(20.0, 20.0),
            Coordinate::new(40.0, 20.0),
            Coordinate::new(40.0, 40.0),
        ];
        for &point in &points {
            state.click_tile(point);
        }
        assert_eq!(state.tile.elements().len(), 2);
        let mut time = ctx.input(|input| input.time) + 1.0;
        for (text, key) in [
            ("5", egui::Key::Num5),
            ("c", egui::Key::C),
            ("m", egui::Key::M),
        ] {
            command_frame(
                &ctx,
                &mut state,
                &mut time,
                vec![egui::Event::Text(text.into()), key_event(key, true)],
            )
            .drop_without_applying_deltas();
        }
        assert_eq!(state.typed_value, "5cm");
        state.hover_point = Some(Coordinate::new(40.0, 50.0));
        command_frame(
            &ctx,
            &mut state,
            &mut time,
            vec![key_event(egui::Key::Enter, true)],
        )
        .drop_without_applying_deltas();
        assert_eq!(state.tool, PatternEditorTool::Line);
        assert_eq!(
            state.tile.elements().len(),
            3,
            "no closing segment was added"
        );
        let (start, end) = state.tile.elements().last().unwrap().endpoints().unwrap();
        assert!((start.distance_to(&points[2])).abs() < 1e-8);
        assert!((start.distance_to(&end) - 50.0).abs() < 1e-8);
    }

    #[test]
    fn c_without_typed_text_still_closes_a_line() {
        let ctx = egui::Context::default();
        let mut state = plain_state();
        state.set_tool(PatternEditorTool::Line);
        let points = [
            Coordinate::new(20.0, 20.0),
            Coordinate::new(40.0, 20.0),
            Coordinate::new(40.0, 40.0),
        ];
        for &point in &points {
            state.click_tile(point);
        }
        let mut time = ctx.input(|input| input.time) + 1.0;
        command_frame(
            &ctx,
            &mut state,
            &mut time,
            vec![egui::Event::Text("c".into()), key_event(egui::Key::C, true)],
        )
        .drop_without_applying_deltas();
        assert_eq!(state.tile.elements().len(), 3);
        let (start, end) = state.tile.elements().last().unwrap().endpoints().unwrap();
        assert_eq!(start, points[2]);
        assert_eq!(end, points[0]);
    }

    #[test]
    fn circle_prompt_is_the_only_lower_left_circle_hint_at_each_step() {
        let ctx = egui::Context::default();
        let library = library_with_tile();
        let request = request_for(Some("Drawn Tile"), false);
        let host = test_host(false);
        run_frames_at(
            &ctx,
            &request,
            &library,
            &host,
            2,
            egui::vec2(1400.0, 900.0),
            &[],
        )
        .drop_without_applying_deltas();

        edit_open_state(&ctx, |state| {
            state.set_tool(PatternEditorTool::Circle);
            state.pending_points.clear();
        });
        let idle = run_frames_at(
            &ctx,
            &request,
            &library,
            &host,
            2,
            egui::vec2(1400.0, 900.0),
            &[],
        );
        let idle_text = visible_text(&idle);
        let idle_circle: Vec<_> = idle_text
            .lines()
            .filter(|line| line.starts_with("Circle:"))
            .collect();
        idle.drop_without_applying_deltas();
        assert_eq!(idle_circle, ["Circle: Specify center point"]);

        edit_open_state(&ctx, |state| {
            state.pending_points.push(Coordinate::new(50.0, 50.0))
        });
        let radius = run_frames_at(
            &ctx,
            &request,
            &library,
            &host,
            2,
            egui::vec2(1400.0, 900.0),
            &[],
        );
        let radius_text = visible_text(&radius);
        let radius_circle: Vec<_> = radius_text
            .lines()
            .filter(|line| line.starts_with("Circle:"))
            .collect();
        radius.drop_without_applying_deltas();
        assert_eq!(radius_circle, ["Circle: Specify radius"]);
    }

    #[test]
    fn delete_and_backspace_without_typed_text_still_delete_move_and_copy_selection() {
        for tool in [PatternEditorTool::Move, PatternEditorTool::Copy] {
            for key in [egui::Key::Delete, egui::Key::Backspace] {
                let ctx = egui::Context::default();
                let base = Coordinate::new(30.0, 30.0);
                let mut state = plain_state();
                state
                    .tile
                    .try_add(TileElement::Line {
                        p0: base,
                        p1: Coordinate::new(40.0, 30.0),
                    })
                    .unwrap();
                state.clear_history();
                state.selected = vec![0];
                state.set_tool(tool);
                state.pending_points.push(base);
                let mut time = ctx.input(|input| input.time) + 1.0;
                command_key(&ctx, &mut state, &mut time, key);
                assert!(state.tile.elements().is_empty(), "{tool:?} with {key:?}");
            }
        }
    }

    #[test]
    fn line_undo_commands_and_button_clear_typed_text() {
        let mut state = plain_state();
        state.set_tool(PatternEditorTool::Line);
        let p1 = Coordinate::new(20.0, 20.0);
        let p2 = Coordinate::new(60.0, 20.0);
        let p3 = Coordinate::new(60.0, 60.0);
        state.click_tile(p1);
        state.click_tile(p2);
        state.click_tile(p3);
        state.typed_value = "7".into();
        state.undo_line_segment();
        assert!(
            state.typed_value.is_empty(),
            "the Undo action clears typed text"
        );
        state.typed_value = "8".into();
        state.command_line_letter(false);
        assert!(state.typed_value.is_empty(), "U clears typed text");

        let mut state = plain_state();
        state.set_tool(PatternEditorTool::Line);
        state.click_tile(p1);
        state.click_tile(p2);
        state.click_tile(p3);
        state.typed_value = "9".into();
        let ctx = egui::Context::default();
        editor_shortcut(&ctx, &mut state, egui::Key::Z, egui::Modifiers::COMMAND);
        assert!(state.typed_value.is_empty(), "Ctrl+Z clears typed text");
    }

    #[test]
    fn typed_rotate_guide_keeps_the_cursor_length_or_last_guide_length() {
        let base = Coordinate::new(50.0, 50.0);
        let mut state = typed_entry_state(PatternEditorTool::Rotate, base);
        state.hover_point = Some(Coordinate::new(50.0, 75.0));
        state.typed_value = "17".into();
        let preview = state
            .modify_preview(TileUnitPreference::Centimeters)
            .unwrap();
        let [guide_base, guide_end] = preview.guide.unwrap();
        assert!((guide_base.distance_to(&guide_end) - 25.0).abs() < 1e-8);
        assert!(
            ((guide_end.y() - base.y())
                .atan2(guide_end.x() - base.x())
                .to_degrees()
                - 17.0)
                .abs()
                < 1e-8
        );

        state.last_rotation_guide_length = 37.0;
        state.hover_point = None;
        let preview = state
            .modify_preview(TileUnitPreference::Centimeters)
            .unwrap();
        let [guide_base, guide_end] = preview.guide.unwrap();
        assert!((guide_base.distance_to(&guide_end) - 37.0).abs() < 1e-8);
    }

    #[test]
    fn space_text_events_keep_the_existing_empty_and_typed_confirm_behavior() {
        let ctx = egui::Context::default();
        let mut line = typed_entry_state(PatternEditorTool::Line, Coordinate::new(20.0, 20.0));
        let mut time = ctx.input(|input| input.time) + 1.0;
        command_frame(
            &ctx,
            &mut line,
            &mut time,
            vec![
                egui::Event::Text(" ".into()),
                key_event(egui::Key::Space, true),
            ],
        )
        .drop_without_applying_deltas();
        assert!(line.typed_value.is_empty());
        assert_eq!(
            line.tool,
            PatternEditorTool::Select,
            "empty Space ends Line"
        );

        let mut circle = typed_entry_state(PatternEditorTool::Circle, Coordinate::new(50.0, 50.0));
        command_frame(
            &ctx,
            &mut circle,
            &mut time,
            vec![egui::Event::Text("2".into())],
        )
        .drop_without_applying_deltas();
        assert_eq!(circle.typed_value, "2");
        command_frame(
            &ctx,
            &mut circle,
            &mut time,
            vec![
                egui::Event::Text(" ".into()),
                key_event(egui::Key::Space, true),
            ],
        )
        .drop_without_applying_deltas();
        assert!(circle.typed_value.is_empty());
        assert!(
            matches!(circle.tile.elements(), [TileElement::Arc { radius, .. }] if (*radius - 20.0).abs() < 1e-8)
        );
    }

    #[test]
    fn command_letter_text_does_not_poison_a_later_enter() {
        let ctx = egui::Context::default();
        let mut state = plain_state();
        state.set_tool(PatternEditorTool::Line);
        state.click_tile(Coordinate::new(20.0, 20.0));
        state.click_tile(Coordinate::new(60.0, 20.0));
        assert_eq!(state.tile.elements().len(), 1);
        let mut time = ctx.input(|input| input.time) + 1.0;
        command_frame(
            &ctx,
            &mut state,
            &mut time,
            vec![egui::Event::Text("c".into()), key_event(egui::Key::C, true)],
        )
        .drop_without_applying_deltas();
        assert!(state.typed_value.is_empty());
        command_key(&ctx, &mut state, &mut time, egui::Key::Enter);
        assert_eq!(state.tool, PatternEditorTool::Select);
        assert_eq!(state.tile.elements().len(), 1);
    }

    #[test]
    fn rotate_by_pointing_up_turns_ninety_degrees() {
        let mut state = plain_state();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(10.0, 10.0),
                p1: Coordinate::new(30.0, 10.0),
            })
            .unwrap();
        state.clear_history();
        state.selected = vec![0];
        state.set_tool(PatternEditorTool::Rotate);
        assert_eq!(
            state.modify_prompt_text(),
            Some("Rotate: Specify base point")
        );
        state.click_tile(Coordinate::new(10.0, 10.0));
        assert_eq!(
            state.modify_prompt_text(),
            Some("Rotate: Specify rotation angle")
        );
        state.hover_point = Some(Coordinate::new(10.0, 30.0));
        let preview = state
            .modify_preview(TileUnitPreference::Centimeters)
            .expect("a rotate preview");
        assert_eq!(preview.pieces.len(), 1);
        let (a, b) = preview.pieces[0].endpoints().unwrap();
        assert!(
            a.distance_to(&Coordinate::new(10.0, 10.0)) < 1e-9
                && b.distance_to(&Coordinate::new(10.0, 30.0)) < 1e-9,
            "{preview:?}"
        );
        state.click_tile(Coordinate::new(10.0, 30.0));
        let (a, b) = state.tile.elements()[0].endpoints().unwrap();
        assert!(
            a.distance_to(&Coordinate::new(10.0, 10.0)) < 1e-9
                && b.distance_to(&Coordinate::new(10.0, 30.0)) < 1e-9,
            "rotated to {a:?} {b:?}"
        );
        assert_eq!(state.tool, PatternEditorTool::Select);
        assert!(state.undo());
        assert_eq!(
            state.tile.elements()[0],
            TileElement::Line {
                p0: Coordinate::new(10.0, 10.0),
                p1: Coordinate::new(30.0, 10.0),
            }
        );
    }

    #[test]
    fn mirror_asks_erase_and_enter_keeps_both_while_y_and_yes_erase() {
        let source = TileElement::Line {
            p0: Coordinate::new(20.0, 20.0),
            p1: Coordinate::new(40.0, 20.0),
        };
        let mirror_state = || {
            let mut state = plain_state();
            state.tile.try_add(source.clone()).unwrap();
            state.clear_history();
            state.selected = vec![0];
            state.set_tool(PatternEditorTool::Mirror);
            state.click_tile(Coordinate::new(50.0, 0.0));
            state.click_tile(Coordinate::new(50.0, 100.0));
            state
        };
        let is_mirrored = |state: &PatternEditorState, index: usize| {
            let (a, b) = state.tile.elements()[index].endpoints().unwrap();
            a.distance_to(&Coordinate::new(80.0, 20.0)) < 1e-9
                && b.distance_to(&Coordinate::new(60.0, 20.0)) < 1e-9
        };

        // Enter takes the default <No>: keep the originals and the mirrors.
        let ctx = egui::Context::default();
        let mut time = ctx.input(|input| input.time) + 1.0;
        let mut state = mirror_state();
        assert_eq!(
            state.modify_prompt_text(),
            Some("Mirror: Erase source objects? [Yes/No] <No>")
        );
        assert_eq!(state.pending_points.len(), 2);
        assert_eq!(
            state
                .modify_preview(TileUnitPreference::Centimeters)
                .expect("a mirror preview")
                .guide,
            Some([Coordinate::new(50.0, 0.0), Coordinate::new(50.0, 100.0)])
        );
        command_key(&ctx, &mut state, &mut time, egui::Key::Enter);
        assert_eq!(state.tile.elements().len(), 2);
        assert_eq!(state.tile.elements()[0], source);
        assert!(is_mirrored(&state, 1));
        assert_eq!(state.tool, PatternEditorTool::Select);
        assert!(state.selected.is_empty());

        // Y erases the source and keeps only the mirrored line.
        let mut state = mirror_state();
        command_key(&ctx, &mut state, &mut time, egui::Key::Y);
        assert_eq!(state.tile.elements().len(), 1);
        assert!(is_mirrored(&state, 0));
        assert_eq!(state.tool, PatternEditorTool::Select);
        assert!(state.selected.is_empty());

        // The No button in the prompt also keeps both.
        let mut state = mirror_state();
        for _ in 0..2 {
            command_frame(&ctx, &mut state, &mut time, vec![]).drop_without_applying_deltas();
        }
        let out = command_frame(&ctx, &mut state, &mut time, vec![]);
        let rows = text_rows(&out);
        let no = text_named(&rows, "No").center();
        out.drop_without_applying_deltas();
        command_click(&ctx, &mut state, &mut time, no);
        assert_eq!(state.tile.elements().len(), 2);
        assert_eq!(state.tile.elements()[0], source);
        assert!(is_mirrored(&state, 1));
        assert_eq!(state.tool, PatternEditorTool::Select);

        // The Yes button erases the source.
        let mut state = mirror_state();
        for _ in 0..2 {
            command_frame(&ctx, &mut state, &mut time, vec![]).drop_without_applying_deltas();
        }
        let out = command_frame(&ctx, &mut state, &mut time, vec![]);
        let rows = text_rows(&out);
        let yes = text_named(&rows, "Yes").center();
        out.drop_without_applying_deltas();
        command_click(&ctx, &mut state, &mut time, yes);
        assert_eq!(state.tile.elements().len(), 1);
        assert!(is_mirrored(&state, 0));
        assert_eq!(state.tool, PatternEditorTool::Select);
    }

    #[test]
    fn ctrl_y_and_ctrl_n_never_answer_the_mirror_question() {
        let source = TileElement::Line {
            p0: Coordinate::new(20.0, 20.0),
            p1: Coordinate::new(40.0, 20.0),
        };
        let ctx = egui::Context::default();
        let mut state = plain_state();
        state.tile.try_add(source.clone()).unwrap();
        state.clear_history();
        state.set_tool(PatternEditorTool::Point);
        state.click_tile(Coordinate::new(70.0, 70.0));
        assert_eq!(state.tile.elements().len(), 2);
        assert!(state.undo());
        assert_eq!(state.tile.elements().len(), 1);
        assert!(state.can_redo());
        state.selected = vec![0];
        state.set_tool(PatternEditorTool::Mirror);
        assert_eq!(
            state.modify_prompt_text(),
            Some("Mirror: Specify first point of mirror line")
        );
        state.click_tile(Coordinate::new(50.0, 0.0));
        assert_eq!(
            state.modify_prompt_text(),
            Some("Mirror: Specify second point of mirror line")
        );
        state.click_tile(Coordinate::new(50.0, 100.0));
        assert_eq!(state.pending_points.len(), 2);
        editor_shortcut(&ctx, &mut state, egui::Key::Y, egui::Modifiers::COMMAND);
        assert_eq!(state.tile.elements().len(), 2, "Ctrl+Y redoes the point");
        assert!(
            state
                .tile
                .elements()
                .iter()
                .any(|element| matches!(element, TileElement::Point { .. }))
        );
        assert_eq!(
            state.tile.elements()[0],
            source,
            "Ctrl+Y did not answer Yes"
        );

        // Ctrl+N must not answer No either.
        let mut state = plain_state();
        state.tile.try_add(source.clone()).unwrap();
        state.clear_history();
        state.selected = vec![0];
        state.set_tool(PatternEditorTool::Mirror);
        state.click_tile(Coordinate::new(50.0, 0.0));
        state.click_tile(Coordinate::new(50.0, 100.0));
        editor_shortcut(&ctx, &mut state, egui::Key::N, egui::Modifiers::COMMAND);
        assert_eq!(
            state.pending_points.len(),
            2,
            "Ctrl+N leaves the question waiting"
        );
        assert_eq!(state.tile.elements().len(), 1);
        assert_eq!(
            state.modify_prompt_text(),
            Some("Mirror: Erase source objects? [Yes/No] <No>")
        );
    }

    #[test]
    fn modify_tools_without_a_selection_collect_clicks_and_shift_removes() {
        let mut state = plain_state();
        for y in [20.0, 60.0] {
            state
                .tile
                .try_add(TileElement::Line {
                    p0: Coordinate::new(20.0, y),
                    p1: Coordinate::new(40.0, y),
                })
                .unwrap();
        }
        state.clear_history();
        state.set_tool(PatternEditorTool::Move);
        assert!(state.modify_selecting);
        assert_eq!(state.modify_prompt_text(), Some("Move: Select objects"));
        state.click_tile(Coordinate::new(30.0, 20.0));
        assert_eq!(state.selected, vec![0]);
        assert!(state.modify_selecting, "one click no longer starts points");
        state.click_tile(Coordinate::new(30.0, 60.0));
        assert_eq!(state.selected, vec![0, 1]);
        state.click_tile_with_shift(Coordinate::new(30.0, 60.0), true);
        assert_eq!(state.selected, vec![0]);
        assert!(state.modify_selecting);
        state.command_confirm();
        assert!(!state.modify_selecting);
        assert_eq!(state.modify_prompt_text(), Some("Move: Specify base point"));
        state.click_tile(Coordinate::new(20.0, 20.0));
        state.click_tile(Coordinate::new(30.0, 30.0));
        assert_eq!(
            state.tile.elements()[0],
            TileElement::Line {
                p0: Coordinate::new(30.0, 30.0),
                p1: Coordinate::new(50.0, 30.0),
            }
        );
        assert_eq!(
            state.tile.elements()[1],
            TileElement::Line {
                p0: Coordinate::new(20.0, 60.0),
                p1: Coordinate::new(40.0, 60.0),
            }
        );
    }

    #[test]
    fn enter_space_and_right_click_start_the_last_tool_again() {
        for trigger in ["enter", "space", "right"] {
            let ctx = egui::Context::default();
            let mut time = ctx.input(|input| input.time) + 1.0;
            let mut state = plain_state();
            state.set_tool(PatternEditorTool::Move);
            state.finish_command();
            assert_eq!(state.tool, PatternEditorTool::Select);
            match trigger {
                "enter" => command_key(&ctx, &mut state, &mut time, egui::Key::Enter),
                "space" => command_key(&ctx, &mut state, &mut time, egui::Key::Space),
                _ => command_right_click(&ctx, &mut state, &mut time, egui::pos2(450.0, 300.0)),
            }
            assert_eq!(state.tool, PatternEditorTool::Move, "{trigger}");
            assert!(state.modify_selecting, "{trigger}");
            assert_eq!(state.tile_pan, egui::Vec2::ZERO, "{trigger} does not pan");
        }
    }

    #[test]
    fn command_keys_wait_for_text_fields_menus_modals_and_only_the_canvas_takes_right_click() {
        let host = test_host(false);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0));
        let key_event = |key: egui::Key| egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };

        // A right click on the preview column is not the drawing canvas.
        let ctx = egui::Context::default();
        let mut state = plain_state();
        state.set_tool(PatternEditorTool::Move);
        state.finish_command();
        let mut time = ctx.input(|input| input.time) + 1.0;
        command_right_click(&ctx, &mut state, &mut time, egui::pos2(50.0, 300.0));
        assert_eq!(state.tool, PatternEditorTool::Select);

        // Enter that commits a text field must not reach the editor, even
        // when the field gives up focus before the editor draws.
        let ctx = egui::Context::default();
        let mut state = plain_state();
        state.set_tool(PatternEditorTool::Move);
        state.finish_command();
        let id = egui::Id::unique("rename_field");
        let mut text = String::from("Draft");
        let mut frame = 0u32;
        let mut run = |state: &mut PatternEditorState, events: Vec<egui::Event>, edit: bool| {
            frame += 1;
            ctx.run_ui(
                egui::RawInput {
                    time: Some(f64::from(frame) / 60.0),
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    if edit {
                        let response = ui.add(egui::TextEdit::singleline(&mut text).id(id));
                        if ui.input(|input| input.key_pressed(egui::Key::Enter)) {
                            response.surrender_focus();
                        }
                    }
                    state.show(ui, &host, TileUnitPreference::Centimeters);
                },
            )
            .drop_without_applying_deltas();
        };
        ctx.memory_mut(|memory| memory.request_focus(id));
        run(&mut state, Vec::new(), true);
        state.set_tool(PatternEditorTool::Line);
        state.pending_points.push(Coordinate::new(20.0, 20.0));
        run(&mut state, vec![egui::Event::Text("7".into())], true);
        assert!(
            state.typed_value.is_empty(),
            "the focused text field owns digits"
        );
        state.set_tool(PatternEditorTool::Move);
        state.finish_command();
        run(&mut state, vec![key_event(egui::Key::Enter)], true);
        assert_eq!(
            state.tool,
            PatternEditorTool::Select,
            "the rename Enter does not leak"
        );
        drop(run);
        assert!(
            text.ends_with('7'),
            "the text field receives the digit: {text}"
        );
        frame += 1;
        ctx.run_ui(
            egui::RawInput {
                time: Some(f64::from(frame) / 60.0),
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                state.show(ui, &host, TileUnitPreference::Centimeters);
            },
        )
        .drop_without_applying_deltas();
        frame += 1;
        ctx.run_ui(
            egui::RawInput {
                time: Some(f64::from(frame) / 60.0),
                screen_rect: Some(screen),
                events: vec![key_event(egui::Key::Enter)],
                ..Default::default()
            },
            |ui| {
                state.show(ui, &host, TileUnitPreference::Centimeters);
            },
        )
        .drop_without_applying_deltas();
        assert_eq!(
            state.tool,
            PatternEditorTool::Move,
            "Enter works again once the field is gone"
        );

        // An open menu keeps Enter away from the editor.
        let ctx = egui::Context::default();
        let mut state = plain_state();
        state.set_tool(PatternEditorTool::Move);
        state.finish_command();
        let mut frame = 0u32;
        for _ in 0..2 {
            frame += 1;
            ctx.run_ui(
                egui::RawInput {
                    time: Some(f64::from(frame) / 60.0),
                    screen_rect: Some(screen),
                    events: vec![key_event(egui::Key::Enter)],
                    ..Default::default()
                },
                |ui| {
                    let response =
                        ui.allocate_response(egui::vec2(30.0, 20.0), egui::Sense::click());
                    let _ = egui::Popup::from_response(&response).open(true).show(|ui| {
                        ui.label("Menu item");
                    });
                    state.show(ui, &host, TileUnitPreference::Centimeters);
                },
            )
            .drop_without_applying_deltas();
        }
        assert_eq!(
            state.tool,
            PatternEditorTool::Select,
            "Enter is ignored while a menu is open"
        );

        // An open modal does the same.
        let ctx = egui::Context::default();
        let mut state = plain_state();
        state.set_tool(PatternEditorTool::Move);
        state.finish_command();
        let mut frame = 0u32;
        let mut run = |state: &mut PatternEditorState, events: Vec<egui::Event>| {
            frame += 1;
            ctx.run_ui(
                egui::RawInput {
                    time: Some(f64::from(frame) / 60.0),
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    state.show(ui, &host, TileUnitPreference::Centimeters);
                    let _ = egui::Modal::new(egui::Id::unique("test_modal")).show(ui.ctx(), |ui| {
                        ui.label("Question");
                    });
                },
            )
            .drop_without_applying_deltas();
        };
        run(&mut state, Vec::new());
        run(&mut state, vec![key_event(egui::Key::Enter)]);
        assert_eq!(
            state.tool,
            PatternEditorTool::Select,
            "Enter is ignored while a modal is open"
        );
    }

    #[test]
    fn copy_works_edge_to_edge_at_an_angle_and_clicks_outside_the_tile() {
        let mut state = plain_state();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(0.0, 20.0),
                p1: Coordinate::new(100.0, 20.0),
            })
            .unwrap();
        state.clear_history();
        state.selected = vec![0];
        state.set_tool(PatternEditorTool::Copy);
        state.click_tile(Coordinate::new(0.0, 20.0));
        state.click_tile(Coordinate::new(0.0, 50.0));
        let copied = state.tile.elements()[1].endpoints().unwrap();
        assert!(
            copied.0.distance_to(&Coordinate::new(0.0, 50.0)) < 1e-9
                && copied.1.distance_to(&Coordinate::new(100.0, 50.0)) < 1e-9
        );

        // Slanted edge-to-edge line: the copy is clipped at the tile edge.
        let mut state = plain_state();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(0.0, 0.0),
                p1: Coordinate::new(100.0, 100.0),
            })
            .unwrap();
        state.clear_history();
        state.selected = vec![0];
        state.set_tool(PatternEditorTool::Copy);
        state.click_tile(Coordinate::new(0.0, 0.0));
        state.click_tile(Coordinate::new(0.0, 20.0));
        let copied = state.tile.elements()[1].endpoints().unwrap();
        assert!(
            copied.0.distance_to(&Coordinate::new(0.0, 20.0)) < 1e-6
                && copied.1.distance_to(&Coordinate::new(80.0, 100.0)) < 1e-6,
            "{copied:?}"
        );

        // A click outside the tile still moves and clips the line.
        let ctx = egui::Context::default();
        let canvas = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 500.0));
        let mut state = plain_state();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(80.0, 20.0),
                p1: Coordinate::new(95.0, 20.0),
            })
            .unwrap();
        state.clear_history();
        state.selected = vec![0];
        state.set_tool(PatternEditorTool::Move);
        let tile_rect = fitted_tile_rect(
            canvas,
            state.tile.width,
            state.tile.height,
            state.tile_zoom,
            state.tile_pan,
        );
        let base = model_to_screen(
            tile_rect,
            state.tile.width,
            state.tile.height,
            Coordinate::new(95.0, 20.0),
        );
        let outside = model_to_screen(
            tile_rect,
            state.tile.width,
            state.tile.height,
            Coordinate::new(101.0, 20.0),
        );
        assert!(canvas.contains(outside) && !tile_rect.contains(outside));
        let mut time = 0.0;
        canvas_click(&ctx, &mut state, canvas, base, &mut time);
        canvas_click(&ctx, &mut state, canvas, outside, &mut time);
        let moved = state.tile.elements()[0].endpoints().unwrap();
        assert!(
            moved.0.distance_to(&Coordinate::new(86.0, 20.0)) < 1e-3
                && moved.1.distance_to(&Coordinate::new(100.0, 20.0)) < 1e-3,
            "{moved:?}"
        );
    }

    #[test]
    fn undo_and_delete_during_a_command_return_to_selecting_and_copies_undo_one_by_one() {
        // Delete during Move gives up the point and goes back to selecting.
        let mut state = plain_state();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(20.0, 20.0),
                p1: Coordinate::new(40.0, 20.0),
            })
            .unwrap();
        state.clear_history();
        state.selected = vec![0];
        state.set_tool(PatternEditorTool::Move);
        state.click_tile(Coordinate::new(20.0, 20.0));
        assert_eq!(state.pending_points.len(), 1);
        state.delete_selected();
        assert!(state.tile.elements().is_empty());
        assert!(state.selected.is_empty());
        assert_eq!(state.tool, PatternEditorTool::Move);
        assert!(state.modify_selecting, "goes back to selecting objects");
        assert_eq!(state.modify_prompt_text(), Some("Move: Select objects"));
        assert!(state.undo());
        assert_eq!(state.tile.elements().len(), 1);
        assert_eq!(state.modify_prompt_text(), Some("Move: Select objects"));
        state.click_tile(Coordinate::new(30.0, 20.0));
        assert_eq!(state.selected, vec![0]);
        state.command_confirm();
        assert_eq!(state.modify_prompt_text(), Some("Move: Specify base point"));
        state.click_tile(Coordinate::new(20.0, 20.0));
        state.click_tile(Coordinate::new(25.0, 20.0));
        assert_eq!(state.error, None);
        let (a, b) = state.tile.elements()[0].endpoints().unwrap();
        assert!(a.distance_to(&Coordinate::new(25.0, 20.0)) < 1e-6);
        assert!(b.distance_to(&Coordinate::new(45.0, 20.0)) < 1e-6);

        // Each placed copy is one Ctrl+Z, even while Copy still runs.
        let mut state = plain_state();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(20.0, 20.0),
                p1: Coordinate::new(40.0, 20.0),
            })
            .unwrap();
        state.clear_history();
        state.selected = vec![0];
        state.set_tool(PatternEditorTool::Copy);
        state.click_tile(Coordinate::new(20.0, 20.0));
        for y in [30.0, 40.0, 50.0] {
            state.click_tile(Coordinate::new(20.0, y));
        }
        assert_eq!(state.tile.elements().len(), 4);
        for remaining in [3, 2, 1] {
            assert!(state.undo(), "each copy undoes while Copy still runs");
            assert_eq!(state.tile.elements().len(), remaining);
            assert_eq!(state.tool, PatternEditorTool::Copy);
            assert!(state.selected.is_empty());
            assert_eq!(state.modify_prompt_text(), Some("Copy: Select objects"));
        }
        assert!(!state.can_undo(), "only the three copies were steps");
        state.click_tile(Coordinate::new(30.0, 20.0));
        assert_eq!(state.selected, vec![0]);
        state.command_confirm();
        assert_eq!(state.modify_prompt_text(), Some("Copy: Specify base point"));
        state.click_tile(Coordinate::new(20.0, 20.0));
        state.click_tile(Coordinate::new(20.0, 30.0));
        assert_eq!(state.error, None, "later points do not ask for a selection");
        assert_eq!(state.tile.elements().len(), 2);
    }

    #[test]
    fn move_of_three_elements_is_one_undo_and_a_refused_group_changes_nothing() {
        let mut state = plain_state();
        for y in [20.0, 40.0, 60.0] {
            state
                .tile
                .try_add(TileElement::Line {
                    p0: Coordinate::new(10.0, y),
                    p1: Coordinate::new(30.0, y),
                })
                .unwrap();
        }
        state.clear_history();
        state.selected = vec![0, 1, 2];
        state.set_tool(PatternEditorTool::Move);
        state.click_tile(Coordinate::new(0.0, 0.0));
        state.click_tile(Coordinate::new(5.0, 5.0));
        for (index, y) in [25.0, 45.0, 65.0].into_iter().enumerate() {
            let (a, b) = state.tile.elements()[index].endpoints().unwrap();
            assert!(a.distance_to(&Coordinate::new(15.0, y)) < 1e-9);
            assert!(b.distance_to(&Coordinate::new(35.0, y)) < 1e-9);
        }
        assert!(state.undo());
        for (index, y) in [20.0, 40.0, 60.0].into_iter().enumerate() {
            let (a, _) = state.tile.elements()[index].endpoints().unwrap();
            assert!(a.distance_to(&Coordinate::new(10.0, y)) < 1e-9);
        }
        assert!(!state.can_undo(), "one undo moved all three back");

        let mut bad = plain_state();
        for y in [20.0, 30.0] {
            bad.tile
                .try_add(TileElement::Line {
                    p0: Coordinate::new(80.0, y),
                    p1: Coordinate::new(95.0, y),
                })
                .unwrap();
        }
        bad.clear_history();
        let before = bad.tile.clone();
        bad.selected = vec![0, 1];
        bad.set_tool(PatternEditorTool::Move);
        bad.click_tile(Coordinate::new(90.0, 25.0));
        bad.click_tile(Coordinate::new(120.0, 25.0));
        assert_eq!(bad.tile, before, "a refused move changes nothing");
        assert!(bad.error.as_deref().is_some_and(|e| e.contains("inside")));
        assert!(!bad.can_undo(), "a refusal adds no undo step");
    }

    #[test]
    fn undo_and_redo_never_leave_a_selection_pointing_at_a_gone_element() {
        let mut state = plain_state();
        for y in [20.0, 60.0] {
            state
                .tile
                .try_add(TileElement::Line {
                    p0: Coordinate::new(20.0, y),
                    p1: Coordinate::new(40.0, y),
                })
                .unwrap();
        }
        state.clear_history();
        state.selected = vec![1];
        state.delete_selected();
        assert_eq!(state.tile.elements().len(), 1);
        assert!(state.selected.is_empty());
        assert!(state.undo());
        assert_eq!(state.tile.elements().len(), 2);
        assert!(state.selected.is_empty());
        assert!(state.redo());
        assert_eq!(state.tile.elements().len(), 1);
        assert!(state.selected.is_empty());
    }

    #[test]
    fn trim_and_extend_are_one_step_each() {
        let mut state = plain_state();
        let mut snapshots = Vec::new();
        draw_line(&mut state, (20.0, 50.0), (60.0, 50.0));
        snapshots.push(state.tile.elements().to_vec());
        state.selected.clear();
        state.set_tool(PatternEditorTool::Extend);
        state.command_confirm();
        state.click_tile(Coordinate::new(60.0, 50.0));
        snapshots.push(state.tile.elements().to_vec());
        assert_ne!(snapshots[0], snapshots[1], "the extend changed the line");
        assert_eq!(state.tool, PatternEditorTool::Extend);
        state.finish_command();
        // A crossing line is the cutting edge for the trim.
        draw_line(&mut state, (40.0, 10.0), (40.0, 90.0));
        snapshots.push(state.tile.elements().to_vec());
        state.set_tool(PatternEditorTool::Select);
        state.click_tile(Coordinate::new(40.0, 30.0));
        assert_eq!(state.selected, vec![1], "the vertical line is selected");
        state.set_tool(PatternEditorTool::Trim);
        state.click_tile(Coordinate::new(80.0, 50.0));
        snapshots.push(state.tile.elements().to_vec());
        assert_ne!(snapshots[2], snapshots[3], "the trim changed the line");
        state.finish_command();
        assert_steps_back(&mut state, &snapshots);
    }

    #[test]
    fn line_runs_on_until_closed_and_close_makes_a_loop() {
        let mut state = plain_state();
        state.set_tool(PatternEditorTool::Line);
        assert_eq!(
            state.modify_prompt_text(),
            Some("Line: Specify first point")
        );
        let p1 = Coordinate::new(20.0, 20.0);
        let p2 = Coordinate::new(80.0, 20.0);
        let p3 = Coordinate::new(80.0, 80.0);
        let p4 = Coordinate::new(20.0, 80.0);
        state.click_tile(p1);
        assert_eq!(state.pending_points.len(), 1);
        assert_eq!(state.modify_prompt_text(), Some("Line: Specify next point"));
        state.hover_point = Some(p2);
        let preview = state
            .pending_element_preview(p2, TileUnitPreference::Centimeters)
            .expect("a line from the last point");
        let (a, b) = preview.endpoints().unwrap();
        assert!(a.distance_to(&p1) < 1e-9 && b.distance_to(&p2) < 1e-9);
        state.click_tile(p2);
        state.click_tile(p3);
        state.click_tile(p4);
        assert_eq!(state.tile.elements().len(), 3);
        assert_eq!(state.pending_points.len(), 4);
        assert_eq!(state.tool, PatternEditorTool::Line);

        let ctx = egui::Context::default();
        let mut time = ctx.input(|input| input.time) + 1.0;
        for _ in 0..2 {
            command_frame(&ctx, &mut state, &mut time, vec![]).drop_without_applying_deltas();
        }
        let out = command_frame(&ctx, &mut state, &mut time, vec![]);
        let rows = text_rows(&out);
        let close = text_named(&rows, "Close").center();
        let _undo = text_named(&rows, "Undo");
        out.drop_without_applying_deltas();
        command_click(&ctx, &mut state, &mut time, close);
        assert_eq!(state.tile.elements().len(), 4, "Close makes the loop");
        assert_eq!(state.tool, PatternEditorTool::Select);
        assert!(state.selected.is_empty());
        assert!(state.pending_points.is_empty());
        let expected = [p1, p2, p3, p4];
        for (index, line) in state.tile.elements().iter().enumerate() {
            let (a, b) = line.endpoints().unwrap();
            assert!(a.distance_to(&expected[index]) < 1e-6, "{line:?}");
            assert!(b.distance_to(&expected[(index + 1) % 4]) < 1e-6, "{line:?}");
        }
    }

    #[test]
    fn line_undo_takes_back_the_last_segment_by_button_or_letter() {
        let mut state = plain_state();
        state.set_tool(PatternEditorTool::Line);
        let p1 = Coordinate::new(20.0, 20.0);
        let p2 = Coordinate::new(60.0, 20.0);
        let p3 = Coordinate::new(60.0, 60.0);
        state.click_tile(p1);
        state.click_tile(p2);
        state.click_tile(p3);
        assert_eq!(state.tile.elements().len(), 2);
        state.typed_value = "6".into();
        state.typed_value = "6".into();
        let ctx = egui::Context::default();
        let mut time = ctx.input(|input| input.time) + 1.0;
        for _ in 0..2 {
            command_frame(&ctx, &mut state, &mut time, vec![]).drop_without_applying_deltas();
        }
        let out = command_frame(&ctx, &mut state, &mut time, vec![]);
        let rows = text_rows(&out);
        let undo = text_named(&rows, "Undo").center();
        out.drop_without_applying_deltas();
        command_click(&ctx, &mut state, &mut time, undo);
        assert!(
            state.typed_value.is_empty(),
            "the Undo button clears typed text"
        );
        assert!(
            state.typed_value.is_empty(),
            "the Undo button clears typed text"
        );
        assert_eq!(
            state.tile.elements().len(),
            1,
            "the button drops the last segment"
        );
        assert_eq!(state.pending_points.len(), 2);
        assert!(state.pending_points.last().unwrap().distance_to(&p2) < 1e-9);

        state.typed_value = "7".into();
        state.typed_value = "7".into();
        command_key(&ctx, &mut state, &mut time, egui::Key::U);
        assert!(state.typed_value.is_empty(), "U clears typed text");
        assert!(state.typed_value.is_empty(), "U clears typed text");
        assert!(state.tile.elements().is_empty(), "U drops the next segment");
        assert_eq!(state.pending_points.len(), 1);
        state.click_tile(p2);
        assert_eq!(state.tile.elements().len(), 1);
        command_key(&ctx, &mut state, &mut time, egui::Key::C);
        assert_eq!(
            state.tile.elements().len(),
            1,
            "Close needs at least two segments"
        );
        assert_eq!(state.tool, PatternEditorTool::Line);
        assert_eq!(state.pending_points.len(), 2);
        state.click_tile(p3);
        assert_eq!(state.tile.elements().len(), 2);
        command_key(&ctx, &mut state, &mut time, egui::Key::C);
        assert_eq!(state.tile.elements().len(), 3, "C closes the run");
        assert_eq!(state.tool, PatternEditorTool::Select);
        assert!(state.selected.is_empty());
        assert!(state.pending_points.is_empty());
    }

    #[test]
    fn line_close_needs_two_segments_and_goes_straight_to_the_stored_first_point() {
        let mut state = plain_state();
        state.assists = DrawingAssists {
            grid_snap: true,
            ortho: true,
            angle_snap: true,
            object_snap: true,
            ..Default::default()
        };
        let p1 = Coordinate::new(13.0, 21.0);
        let p2 = Coordinate::new(68.0, 24.0);
        let p3 = Coordinate::new(57.0, 79.0);
        state
            .tile
            .try_add(TileElement::Line { p0: p1, p1: p2 })
            .unwrap();
        state
            .tile
            .try_add(TileElement::Line { p0: p2, p1: p3 })
            .unwrap();
        state.clear_history();
        state.set_tool(PatternEditorTool::Line);
        state.pending_points = vec![p1, p2];
        state.close_line_run();
        assert_eq!(state.tile.elements().len(), 2, "one segment is not enough");
        assert_eq!(state.tool, PatternEditorTool::Line);
        assert_eq!(state.pending_points.len(), 2);
        state.pending_points.push(p3);
        state.close_line_run();
        assert_eq!(state.tile.elements().len(), 3);
        let (a, b) = state.tile.elements()[2].endpoints().unwrap();
        assert!(
            a.distance_to(&p3) < 1e-9 && b.distance_to(&p1) < 1e-9,
            "close went straight from the last point to the stored first: {a:?} {b:?}"
        );
        assert_eq!(state.tool, PatternEditorTool::Select);
        assert!(state.pending_points.is_empty());
    }

    #[test]
    fn line_continues_from_the_end_after_hatch_angles_turns_it() {
        let mut state = plain_state();
        state.hatch_angles = Some(HatchAngles::AfterDrawing);
        state.set_tool(PatternEditorTool::Line);
        state.click_tile(Coordinate::new(10.0, 10.0));
        state.click_tile(Coordinate::new(79.282_032_302_755, 50.0));
        let (_, turned_end) = state.tile.elements()[0].endpoints().unwrap();
        assert!(
            state
                .pending_points
                .last()
                .is_some_and(|last| last.distance_to(&turned_end) < 1e-9),
            "the run continues from the turned end"
        );
        state.click_tile(Coordinate::new(turned_end.x(), 90.0));
        assert_eq!(state.tile.elements().len(), 2);
        let (next_start, _) = state.tile.elements()[1].endpoints().unwrap();
        assert!(
            next_start.distance_to(&turned_end) < 1e-9,
            "{next_start:?} vs {turned_end:?}"
        );
    }

    #[test]
    fn trim_between_two_crossings_leaves_both_outer_parts() {
        let mut state = plain_state();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(20.0, 50.0),
                p1: Coordinate::new(80.0, 50.0),
            })
            .unwrap();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(40.0, 10.0),
                p1: Coordinate::new(40.0, 90.0),
            })
            .unwrap();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(60.0, 10.0),
                p1: Coordinate::new(60.0, 90.0),
            })
            .unwrap();
        state.clear_history();
        state.selected = vec![1, 2];
        state.set_tool(PatternEditorTool::Trim);
        assert!(!state.trim_selecting_edges);
        assert_eq!(
            state.modify_prompt_text(),
            Some("Trim: Select object to trim, or Shift-select to extend")
        );
        state.click_tile(Coordinate::new(50.0, 50.0));
        let mut horizontal: Vec<_> = state
            .tile
            .elements()
            .iter()
            .filter_map(|element| match element {
                TileElement::Line { p0, p1 }
                    if (p0.y() - 50.0).abs() < 1e-6 && (p1.y() - 50.0).abs() < 1e-6 =>
                {
                    Some((*p0, *p1))
                }
                _ => None,
            })
            .collect();
        horizontal.sort_by(|a, b| a.0.x().total_cmp(&b.0.x()));
        assert_eq!(horizontal.len(), 2, "only the middle was removed");
        assert!(horizontal[0].0.distance_to(&Coordinate::new(20.0, 50.0)) < 1e-6);
        assert!(horizontal[0].1.distance_to(&Coordinate::new(40.0, 50.0)) < 1e-6);
        assert!(horizontal[1].0.distance_to(&Coordinate::new(60.0, 50.0)) < 1e-6);
        assert!(horizontal[1].1.distance_to(&Coordinate::new(80.0, 50.0)) < 1e-6);
        assert_eq!(state.tool, PatternEditorTool::Trim);
        assert!(state.undo());
        assert_eq!(state.tile.elements().len(), 3, "the trim is one undo step");
    }

    #[test]
    fn trimming_an_object_that_nothing_crosses_removes_it() {
        let mut state = plain_state();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(20.0, 50.0),
                p1: Coordinate::new(80.0, 50.0),
            })
            .unwrap();
        state.clear_history();
        state.selected.clear();
        state.set_tool(PatternEditorTool::Trim);
        assert!(state.trim_selecting_edges);
        assert_eq!(
            state.modify_prompt_text(),
            Some("Trim: Select cutting edges or <select all>")
        );
        state.command_confirm();
        assert!(state.trim_all_edges && !state.trim_selecting_edges);
        state.click_tile(Coordinate::new(50.0, 50.0));
        assert!(state.tile.elements().is_empty());
        assert!(state.undo());
        assert_eq!(state.tile.elements().len(), 1, "one undo brings it back");
    }

    #[test]
    fn trim_and_extend_preview_and_shift_modes_work() {
        let mut state = plain_state();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(20.0, 50.0),
                p1: Coordinate::new(60.0, 50.0),
            })
            .unwrap();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(80.0, 10.0),
                p1: Coordinate::new(80.0, 90.0),
            })
            .unwrap();
        state.clear_history();
        state.selected = vec![1];
        state.set_tool(PatternEditorTool::Extend);
        assert_eq!(
            state.modify_prompt_text(),
            Some("Extend: Select object to extend, or Shift-select to trim")
        );
        state.hover_point = Some(Coordinate::new(60.0, 50.0));
        let preview = state
            .trim_extend_preview(false)
            .expect("the extension preview");
        let (a, b) = preview.endpoints().unwrap();
        assert!(a.distance_to(&Coordinate::new(60.0, 50.0)) < 1e-6);
        assert!(b.distance_to(&Coordinate::new(80.0, 50.0)) < 1e-6);
        state.click_tile(Coordinate::new(60.0, 50.0));
        let (a, b) = state.tile.elements()[0].endpoints().unwrap();
        assert!(a.distance_to(&Coordinate::new(20.0, 50.0)) < 1e-6);
        assert!(b.distance_to(&Coordinate::new(80.0, 50.0)) < 1e-6);

        // Shift with Trim extends the endpoint instead.
        let mut state = plain_state();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(20.0, 50.0),
                p1: Coordinate::new(60.0, 50.0),
            })
            .unwrap();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(80.0, 10.0),
                p1: Coordinate::new(80.0, 90.0),
            })
            .unwrap();
        state.clear_history();
        state.selected = vec![1];
        state.set_tool(PatternEditorTool::Trim);
        state.click_tile_with_shift(Coordinate::new(60.0, 50.0), true);
        let (a, b) = state.tile.elements()[0].endpoints().unwrap();
        assert!(a.distance_to(&Coordinate::new(20.0, 50.0)) < 1e-6);
        assert!(b.distance_to(&Coordinate::new(80.0, 50.0)) < 1e-6);

        // Shift with Extend trims instead.
        let mut state = plain_state();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(20.0, 50.0),
                p1: Coordinate::new(80.0, 50.0),
            })
            .unwrap();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(60.0, 10.0),
                p1: Coordinate::new(60.0, 90.0),
            })
            .unwrap();
        state.clear_history();
        state.selected = vec![1];
        state.set_tool(PatternEditorTool::Extend);
        state.click_tile_with_shift(Coordinate::new(30.0, 50.0), true);
        let (a, b) = state.tile.elements()[0].endpoints().unwrap();
        assert!(a.distance_to(&Coordinate::new(60.0, 50.0)) < 1e-6);
        assert!(b.distance_to(&Coordinate::new(80.0, 50.0)) < 1e-6);

        // The trim preview is the part under the mouse that would go.
        let mut state = plain_state();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(20.0, 50.0),
                p1: Coordinate::new(80.0, 50.0),
            })
            .unwrap();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(40.0, 10.0),
                p1: Coordinate::new(40.0, 90.0),
            })
            .unwrap();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(60.0, 10.0),
                p1: Coordinate::new(60.0, 90.0),
            })
            .unwrap();
        state.selected = vec![1, 2];
        state.set_tool(PatternEditorTool::Trim);
        state.hover_point = Some(Coordinate::new(50.0, 50.0));
        let preview = state.trim_extend_preview(false).expect("the trim preview");
        let (a, b) = preview.endpoints().unwrap();
        assert!(a.distance_to(&Coordinate::new(40.0, 50.0)) < 1e-6);
        assert!(b.distance_to(&Coordinate::new(60.0, 50.0)) < 1e-6);
    }

    #[test]
    fn trim_enter_takes_every_object_as_an_edge() {
        let mut state = plain_state();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(20.0, 50.0),
                p1: Coordinate::new(80.0, 50.0),
            })
            .unwrap();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(60.0, 10.0),
                p1: Coordinate::new(60.0, 90.0),
            })
            .unwrap();
        state.clear_history();
        state.selected.clear();
        state.set_tool(PatternEditorTool::Trim);
        let ctx = egui::Context::default();
        let mut time = ctx.input(|input| input.time) + 1.0;
        command_key(&ctx, &mut state, &mut time, egui::Key::Enter);
        assert!(state.trim_all_edges && !state.trim_selecting_edges);
        state.click_tile(Coordinate::new(30.0, 50.0));
        let (a, b) = state.tile.elements()[0].endpoints().unwrap();
        assert!(a.distance_to(&Coordinate::new(60.0, 50.0)) < 1e-6);
        assert!(b.distance_to(&Coordinate::new(80.0, 50.0)) < 1e-6);
        command_key(&ctx, &mut state, &mut time, egui::Key::Enter);
        assert_eq!(state.tool, PatternEditorTool::Select);
        assert!(state.selected.is_empty());
    }

    #[test]
    fn trim_and_extend_start_at_edges_after_drawing_until_the_person_selects() {
        for tool in [PatternEditorTool::Trim, PatternEditorTool::Extend] {
            let mut state = plain_state();
            draw_line(&mut state, (20.0, 20.0), (40.0, 20.0));
            assert_eq!(state.selected, vec![0], "drawing leaves a highlight");
            state.set_tool(tool);
            assert!(state.trim_selecting_edges, "{tool:?} asks for edges");
            assert!(
                state.selected.is_empty(),
                "{tool:?}: the drawing highlight is not a selection"
            );
            let prompt = state.modify_prompt_text().unwrap();
            assert!(prompt.contains("edges"), "{tool:?}: {prompt}");
            state.command_confirm();
            assert!(state.trim_all_edges, "{tool:?}: Enter takes all edges");
        }
        for tool in [PatternEditorTool::Trim, PatternEditorTool::Extend] {
            let mut state = plain_state();
            draw_line(&mut state, (20.0, 20.0), (40.0, 20.0));
            state.set_tool(PatternEditorTool::Select);
            state.click_tile(Coordinate::new(30.0, 20.0));
            assert_eq!(state.selected, vec![0]);
            state.set_tool(tool);
            assert!(!state.trim_selecting_edges, "{tool:?} keeps the selection");
            assert_eq!(state.selected, vec![0]);
        }
    }

    #[test]
    fn trimming_a_selected_edge_keeps_its_remaining_pieces_as_edges() {
        let mut state = plain_state();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(20.0, 50.0),
                p1: Coordinate::new(80.0, 50.0),
            })
            .unwrap();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(40.0, 10.0),
                p1: Coordinate::new(40.0, 90.0),
            })
            .unwrap();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(60.0, 10.0),
                p1: Coordinate::new(60.0, 90.0),
            })
            .unwrap();
        state.clear_history();
        state.selected = vec![0, 1, 2];
        state.set_tool(PatternEditorTool::Trim);
        assert!(!state.trim_selecting_edges);
        state.click_tile(Coordinate::new(50.0, 50.0));
        assert_eq!(state.tile.elements().len(), 4);
        assert_eq!(
            state.selected,
            vec![0, 1, 2, 3],
            "the two pieces replace the trimmed edge and stay edges"
        );
    }

    #[test]
    fn hatch_angles_after_i_draw_leaves_trim_and_extend_pieces_alone() {
        let tan30 = 30.0_f64.to_radians().tan();
        let mut state = plain_state();
        state.hatch_angles = Some(HatchAngles::AfterDrawing);
        let p0 = Coordinate::new(10.0, 10.0);
        let p1 = Coordinate::new(79.282_032_302_755, 50.0);
        state.tile.try_add(TileElement::Line { p0, p1 }).unwrap();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(40.0, 10.0),
                p1: Coordinate::new(40.0, 90.0),
            })
            .unwrap();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(60.0, 10.0),
                p1: Coordinate::new(60.0, 90.0),
            })
            .unwrap();
        state.clear_history();
        state.selected = vec![1, 2];
        state.set_tool(PatternEditorTool::Trim);
        state.click_tile(Coordinate::new(50.0, 10.0 + 40.0 * tan30));
        assert_eq!(state.tile.elements().len(), 4);
        assert!(state.angle_note.is_none(), "trim pieces were not turned");
        let left_end = Coordinate::new(40.0, 10.0 + 30.0 * tan30);
        let right_start = Coordinate::new(60.0, 10.0 + 50.0 * tan30);
        let (l0, l1) = state.tile.elements()[0].endpoints().unwrap();
        assert!(
            l0.distance_to(&p0) < 1e-6 && l1.distance_to(&left_end) < 1e-6,
            "{l0:?} {l1:?}"
        );
        let (r0, r1) = state.tile.elements()[1].endpoints().unwrap();
        assert!(
            r0.distance_to(&right_start) < 1e-6 && r1.distance_to(&p1) < 1e-6,
            "{r0:?} {r1:?}"
        );
        assert!(state.resize_invalid_lines.contains(&0));
        assert!(state.resize_invalid_lines.contains(&1));

        let mut state = plain_state();
        state.hatch_angles = Some(HatchAngles::AfterDrawing);
        let short_end = Coordinate::new(50.0, 10.0 + 40.0 * tan30);
        state
            .tile
            .try_add(TileElement::Line { p0, p1: short_end })
            .unwrap();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(70.0, 10.0),
                p1: Coordinate::new(70.0, 70.0),
            })
            .unwrap();
        state.clear_history();
        state.selected = vec![1];
        state.set_tool(PatternEditorTool::Extend);
        state.click_tile(short_end);
        assert!(state.angle_note.is_none(), "extend pieces were not turned");
        let (e0, e1) = state.tile.elements()[0].endpoints().unwrap();
        assert!(e0.distance_to(&p0) < 1e-6);
        assert!(
            e1.distance_to(&Coordinate::new(70.0, 10.0 + 60.0 * tan30)) < 1e-6,
            "{e1:?}"
        );
        assert!(state.resize_invalid_lines.contains(&0));
    }

    #[test]
    fn a_grip_drag_is_one_step_and_redo_replays_the_move() {
        let mut state = plain_state();
        draw_line(&mut state, (20.0, 20.0), (40.0, 20.0));
        let before = state.tile.elements().to_vec();
        state.selected = vec![0];
        let original = before[0].clone();
        state.grip_drag = Some(GripDrag {
            index: 0,
            kind: GripKind::End,
            original,
            from: Coordinate::new(40.0, 20.0),
            to: Coordinate::new(60.0, 20.0),
        });
        state.finish_grip_drag();
        let moved = state.tile.elements().to_vec();
        assert_ne!(moved, before);
        assert!(state.undo());
        assert_eq!(state.tile.elements(), before.as_slice());
        assert!(state.redo());
        assert_eq!(state.tile.elements(), moved.as_slice());
    }

    #[test]
    fn delete_is_one_step() {
        let mut state = plain_state();
        draw_line(&mut state, (20.0, 20.0), (40.0, 20.0));
        let drawn = state.tile.elements().to_vec();
        state.set_tool(PatternEditorTool::Select);
        state.click_tile(Coordinate::new(30.0, 20.0));
        state.delete_selected();
        assert!(state.tile.elements().is_empty());
        assert!(state.undo());
        assert_eq!(state.tile.elements(), drawn.as_slice());
    }

    #[test]
    fn a_line_type_change_made_in_a_frame_is_one_step() {
        let ctx = egui::Context::default();
        let mut state = plain_state();
        draw_line(&mut state, (20.0, 20.0), (40.0, 20.0));
        let continuous = state.tile.style(0);
        let hidden = find_line(&test_lines(), "Hidden").unwrap().clone();
        state.selected = vec![0];
        // The Line Type dropdown writes its pick into the tile inside the frame.
        state.tile.set_style(0, hidden.clone());
        editor_frame(&ctx, &mut state);
        assert!(state.undo());
        assert_eq!(state.tile.style(0), continuous);
        assert!(state.redo());
        assert_eq!(state.tile.style(0), hidden);
    }

    #[test]
    fn a_tile_resize_drag_is_one_step_and_undo_mid_drag_cancels_it() {
        let mut state = plain_state();
        state.begin_resize(ResizeEdge::Right);
        state.update_resize(120.0, TileUnitPreference::Centimeters);
        state.update_resize(150.0, TileUnitPreference::Centimeters);
        state.finish_resize();
        let resized = state.tile.width;
        assert!(resized != 100.0, "the drag moved the edge");
        assert!(state.undo());
        assert_eq!(state.tile.width, 100.0, "the whole drag undoes at once");
        assert!(state.redo());
        assert_eq!(state.tile.width, resized);

        let mut state = plain_state();
        state.begin_resize(ResizeEdge::Right);
        state.update_resize(150.0, TileUnitPreference::Centimeters);
        assert!(state.is_resizing());
        assert!(state.undo(), "undo during a drag takes the drag back");
        assert!(!state.is_resizing());
        assert_eq!(state.tile.width, 100.0);
        assert!(!state.can_undo(), "a cancelled drag leaves no step");
    }

    #[test]
    fn a_new_edit_after_undo_clears_redo() {
        let mut state = plain_state();
        draw_line(&mut state, (20.0, 20.0), (40.0, 20.0));
        assert!(state.undo());
        assert!(state.can_redo());
        draw_line(&mut state, (20.0, 60.0), (40.0, 60.0));
        assert!(
            !state.can_redo(),
            "editing after undo forgets the undone step"
        );
    }

    #[test]
    fn ctrl_z_undoes_and_ctrl_y_or_ctrl_shift_z_redo_through_the_frame() {
        let ctx = egui::Context::default();
        let mut state = plain_state();
        state.set_tool(PatternEditorTool::Point);
        state.click_tile(Coordinate::new(25.0, 25.0));
        let command = egui::Modifiers::COMMAND;
        editor_shortcut(&ctx, &mut state, egui::Key::Z, command);
        assert!(state.tile.elements().is_empty(), "Ctrl+Z undoes");
        editor_shortcut(
            &ctx,
            &mut state,
            egui::Key::Z,
            command | egui::Modifiers::SHIFT,
        );
        assert_eq!(state.tile.elements().len(), 1, "Ctrl+Shift+Z redoes");
        editor_shortcut(&ctx, &mut state, egui::Key::Z, command);
        assert!(state.tile.elements().is_empty());
        editor_shortcut(&ctx, &mut state, egui::Key::Y, command);
        assert_eq!(state.tile.elements().len(), 1, "Ctrl+Y redoes");
    }

    #[test]
    fn undo_drops_a_selection_whose_element_is_gone() {
        let mut state = plain_state();
        draw_line(&mut state, (20.0, 20.0), (40.0, 20.0));
        assert_eq!(state.selected, vec![0]);
        assert!(state.undo());
        assert!(state.selected.is_empty());
    }

    #[test]
    fn a_new_pattern_starts_with_an_empty_history() {
        let mut state = plain_state();
        draw_line(&mut state, (20.0, 20.0), (40.0, 20.0));
        state.reset_to_blank("New Pattern".into());
        assert!(!state.can_undo());
        assert!(!state.can_redo());
        assert!(!state.undo());
    }

    #[test]
    fn undo_back_to_the_saved_state_reads_as_not_dirty() {
        let mut state = plain_state();
        state.mark_saved();
        assert!(!state.is_dirty());
        draw_line(&mut state, (20.0, 20.0), (40.0, 20.0));
        assert!(state.is_dirty());
        assert!(state.undo());
        assert!(!state.is_dirty(), "back at the saved tile");
        assert!(state.redo());
        assert!(state.is_dirty());
    }

    #[test]
    fn undo_and_redo_recompute_the_cannot_repeat_warning() {
        let mut state = plain_state();
        draw_line(&mut state, (10.0, 10.0), (13.7, 97.3));
        let steep = validate_exportable(&state.tile, state.tile.width, state.tile.height);
        assert!(
            !steep.is_empty(),
            "the steep line cannot repeat across the tile"
        );
        assert_eq!(state.invalid_line_indices(), steep.as_slice());
        assert!(state.undo());
        assert!(
            state.invalid_line_indices().is_empty(),
            "no line, no warning"
        );
        assert!(state.redo());
        assert_eq!(state.invalid_line_indices(), steep.as_slice());
    }

    #[test]
    fn the_select_ribbon_button_is_lit_when_select_is_armed() {
        let state = PatternEditorState::default();
        assert_eq!(state.tool, PatternEditorTool::Select);
        let groups = state.ribbon_groups();
        let select = groups
            .iter()
            .flat_map(|group| group.items.iter())
            .find(|item| item.id == "hatch_editor.select")
            .expect("Select item");
        assert!(select.selected);
    }

    #[test]
    fn escape_from_line_arms_select_and_clears_the_last_drawn_highlight() {
        let ctx = egui::Context::default();
        let mut state = plain_state();
        // Half-drawn line: one press drops it, arms Select, and clears the
        // highlight left by the earlier finished line.
        draw_line(&mut state, (20.0, 20.0), (40.0, 20.0));
        assert_eq!(state.selected, vec![0]);
        state.set_tool(PatternEditorTool::Line);
        state.click_tile(Coordinate::new(60.0, 60.0));
        assert!(!state.pending_points.is_empty());
        editor_shortcut(&ctx, &mut state, egui::Key::Escape, egui::Modifiers::NONE);
        assert_eq!(state.tool, PatternEditorTool::Select);
        assert!(state.pending_points.is_empty());
        assert!(state.selected.is_empty());

        // After a finished line the same single press arms Select with
        // nothing selected.
        draw_line(&mut state, (60.0, 20.0), (80.0, 20.0));
        assert_eq!(state.tool, PatternEditorTool::Line);
        assert!(!state.selected.is_empty());
        editor_shortcut(&ctx, &mut state, egui::Key::Escape, egui::Modifiers::NONE);
        assert_eq!(state.tool, PatternEditorTool::Select);
        assert!(state.selected.is_empty());
        assert!(state.pending_points.is_empty());
    }

    #[test]
    fn escape_in_select_clears_pending_points_and_selection() {
        let ctx = egui::Context::default();
        let mut state = plain_state();
        draw_line(&mut state, (20.0, 20.0), (40.0, 20.0));
        state.set_tool(PatternEditorTool::Select);
        assert!(
            state.selected.is_empty(),
            "the drawing highlight is dropped"
        );
        state.click_tile(Coordinate::new(30.0, 20.0));
        assert_eq!(state.selected, vec![0]);
        state.pending_points.push(Coordinate::new(10.0, 10.0));
        editor_shortcut(&ctx, &mut state, egui::Key::Escape, egui::Modifiers::NONE);
        assert_eq!(state.tool, PatternEditorTool::Select);
        assert!(state.selected.is_empty());
        assert!(state.pending_points.is_empty());
    }

    #[test]
    fn escape_from_a_modify_tool_ends_the_command_with_nothing_selected() {
        let ctx = egui::Context::default();
        for tool in [
            PatternEditorTool::Move,
            PatternEditorTool::Copy,
            PatternEditorTool::Rotate,
            PatternEditorTool::Mirror,
            PatternEditorTool::Trim,
            PatternEditorTool::Extend,
        ] {
            let mut state = plain_state();
            draw_line(&mut state, (20.0, 20.0), (40.0, 20.0));
            assert_eq!(state.selected, vec![0]);
            state.set_tool(tool);
            state.pending_points.push(Coordinate::new(30.0, 30.0));
            editor_shortcut(&ctx, &mut state, egui::Key::Escape, egui::Modifiers::NONE);
            assert_eq!(state.tool, PatternEditorTool::Select, "{tool:?}");
            assert!(state.selected.is_empty(), "{tool:?} clears its selection");
            assert!(state.pending_points.is_empty(), "{tool:?} drops its points");
        }
    }

    #[test]
    fn select_click_on_empty_space_starts_a_rectangle_and_escape_clears() {
        let ctx = egui::Context::default();
        let mut state = plain_state();
        draw_line(&mut state, (20.0, 80.0), (40.0, 80.0));
        assert_eq!(state.selected, vec![0]);
        state.set_tool(PatternEditorTool::Select);
        assert!(
            state.selected.is_empty(),
            "the drawing highlight is dropped"
        );
        state.click_tile(Coordinate::new(30.0, 80.0));
        assert_eq!(state.selected, vec![0], "the person selected the line");
        let canvas = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 500.0));
        let tile_rect = fitted_tile_rect(
            canvas,
            state.tile.width,
            state.tile.height,
            state.tile_zoom,
            state.tile_pan,
        );
        let inside = model_to_screen(
            tile_rect,
            state.tile.width,
            state.tile.height,
            Coordinate::new(80.0, 20.0),
        );
        // Beside the tile, clear of the resize handle at the middle of its edge.
        let outside = egui::pos2(tile_rect.left() - 6.0, tile_rect.center().y + 40.0);
        assert!(canvas.contains(outside) && !tile_rect.contains(outside));
        let mut time = 0.0;
        canvas_click(&ctx, &mut state, canvas, inside, &mut time);
        assert_eq!(
            state.selected,
            vec![0],
            "a click on empty space no longer deselects"
        );
        assert!(state.selection_box.is_some(), "it starts a rectangle");
        canvas_click(&ctx, &mut state, canvas, inside, &mut time);
        assert_eq!(
            state.selected,
            vec![0],
            "an empty rectangle changes nothing"
        );
        assert!(state.selection_box.is_none());
        let before = state.tile.clone();
        canvas_click(&ctx, &mut state, canvas, outside, &mut time);
        assert_eq!(state.selected, vec![0]);
        assert!(state.selection_box.is_some());
        assert_eq!(state.tile, before, "a Select click adds no geometry");
        // One Esc drops the rectangle and keeps the selection; another clears.
        command_key(&ctx, &mut state, &mut time, egui::Key::Escape);
        assert!(state.selection_box.is_none());
        assert_eq!(state.selected, vec![0]);
        command_key(&ctx, &mut state, &mut time, egui::Key::Escape);
        assert!(state.selected.is_empty());
        assert!(
            state.selection_box.is_none(),
            "no rectangle is left in progress"
        );
        assert_eq!(state.tool, PatternEditorTool::Select);
        assert!(state.pending_points.is_empty());
        // The full frame above kept the tile below the ribbon inset, so use
        // the same fit for the click that follows.
        let mut fit_bounds = canvas;
        fit_bounds.min.y = (canvas.min.y + state.tile_fit_top_inset).min(canvas.max.y - 40.0);
        let tile_rect = fitted_tile_rect(
            fit_bounds,
            state.tile.width,
            state.tile.height,
            state.tile_zoom,
            state.tile_pan,
        );
        let on_line = model_to_screen(
            tile_rect,
            state.tile.width,
            state.tile.height,
            Coordinate::new(30.0, 80.0),
        );
        canvas_click(&ctx, &mut state, canvas, on_line, &mut time);
        assert_eq!(state.selected, vec![0], "a click on the line picks it");
    }

    #[test]
    fn the_canvas_cursor_is_crosshair_for_line_and_none_for_select() {
        let ctx = egui::Context::default();
        let canvas = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 500.0));
        let at = canvas.center();
        let mut state = plain_state();
        state.set_tool(PatternEditorTool::Line);
        assert_eq!(
            canvas_cursor(&ctx, &mut state, canvas, at),
            egui::CursorIcon::Crosshair
        );
        state.set_tool(PatternEditorTool::Select);
        assert_eq!(
            canvas_cursor(&ctx, &mut state, canvas, at),
            egui::CursorIcon::None
        );
    }

    #[test]
    fn escape_cancels_a_grip_drag_and_a_tile_resize() {
        let ctx = egui::Context::default();
        let mut state = plain_state();
        draw_line(&mut state, (20.0, 20.0), (40.0, 20.0));
        let original = state.tile.clone();
        let element = state.tile.elements()[0].clone();
        state.set_tool(PatternEditorTool::Select);
        state.selected = vec![0];
        state.grip_drag = Some(GripDrag {
            index: 0,
            kind: GripKind::End,
            original: element,
            from: Coordinate::new(40.0, 20.0),
            to: Coordinate::new(80.0, 60.0),
        });
        editor_shortcut(&ctx, &mut state, egui::Key::Escape, egui::Modifiers::NONE);
        assert!(state.grip_drag.is_none());
        assert_eq!(state.tile, original);
        state.finish_grip_drag();
        assert_eq!(state.tile, original, "releasing commits nothing");

        let mut state = plain_state();
        draw_line(&mut state, (20.0, 20.0), (40.0, 20.0));
        let original = state.tile.clone();
        state.set_tool(PatternEditorTool::Line);
        state.begin_resize(ResizeEdge::Right);
        state.update_resize(150.0, TileUnitPreference::Centimeters);
        assert!(state.is_resizing());
        assert_ne!(state.tile.width, original.width);
        editor_shortcut(&ctx, &mut state, egui::Key::Escape, egui::Modifiers::NONE);
        assert!(!state.is_resizing());
        assert_eq!(state.tile, original);
        assert_eq!(state.tool, PatternEditorTool::Select);
        state.finish_resize();
        assert_eq!(state.tile, original, "releasing commits nothing");
    }

    #[test]
    fn move_tools_collect_objects_until_enter_then_ask_for_points() {
        for tool in [
            PatternEditorTool::Move,
            PatternEditorTool::Copy,
            PatternEditorTool::Rotate,
            PatternEditorTool::Mirror,
        ] {
            let mut state = plain_state();
            draw_line(&mut state, (20.0, 20.0), (40.0, 20.0));
            let original = state.tile.clone();
            state.set_tool(PatternEditorTool::Select);
            state.selected.clear();
            state.selection_highlight = None;
            state.set_tool(tool);
            assert!(state.modify_selecting, "{tool:?}");
            state.click_tile(Coordinate::new(30.0, 20.0));
            assert_eq!(state.selected, vec![0], "{tool:?}");
            assert!(state.error.is_none(), "{tool:?}: {:?}", state.error);
            assert!(
                state.pending_points.is_empty(),
                "{tool:?}: the pick click is not a point"
            );
            assert_eq!(state.tool, tool, "{tool:?} stays armed");
            assert!(state.modify_selecting, "{tool:?} still collecting");
            state.command_confirm();
            assert!(!state.modify_selecting, "{tool:?} now asks points");
            let points: &[(f64, f64)] = match tool {
                PatternEditorTool::Move | PatternEditorTool::Copy => &[(30.0, 20.0), (30.0, 30.0)],
                PatternEditorTool::Mirror => &[(0.0, 40.0), (100.0, 40.0)],
                PatternEditorTool::Rotate => &[(30.0, 20.0), (30.0, 30.0)],
                _ => unreachable!(),
            };
            for &(x, y) in points {
                state.click_tile(Coordinate::new(x, y));
                if tool == PatternEditorTool::Mirror && state.pending_points.len() >= 2 {
                    state.command_confirm();
                }
            }
            if tool == PatternEditorTool::Copy {
                assert_eq!(state.pending_points.len(), 1, "{tool:?} keeps base");
                state.command_confirm();
            }
            assert!(state.pending_points.is_empty(), "{tool:?} finishes");
            assert!(state.error.is_none(), "{tool:?}: {:?}", state.error);
            assert_eq!(state.tool, PatternEditorTool::Select, "{tool:?} ends");
            assert_ne!(state.tile, original, "{tool:?} changed the line");

            let mut empty = plain_state();
            draw_line(&mut empty, (20.0, 20.0), (40.0, 20.0));
            empty.set_tool(PatternEditorTool::Select);
            empty.selected.clear();
            empty.selection_highlight = None;
            empty.set_tool(tool);
            assert!(empty.modify_selecting, "{tool:?}");
            empty.click_tile(Coordinate::new(80.0, 80.0));
            assert!(empty.selected.is_empty(), "{tool:?} on empty space");
            assert!(
                empty.selection_box.is_some(),
                "{tool:?}: an empty click starts a rectangle"
            );
            assert!(empty.pending_points.is_empty(), "{tool:?}");
        }
    }

    #[test]
    fn trim_and_extend_show_the_pickbox_even_with_a_selection() {
        let ctx = egui::Context::default();
        let canvas = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 500.0));
        let at = canvas.center();
        let mut state = plain_state();
        draw_line(&mut state, (20.0, 80.0), (40.0, 80.0));
        state.set_tool(PatternEditorTool::Select);
        state.click_tile(Coordinate::new(30.0, 80.0));
        assert_eq!(state.selected, vec![0], "the person selected the line");
        for tool in [PatternEditorTool::Trim, PatternEditorTool::Extend] {
            state.set_tool(tool);
            assert_eq!(
                canvas_cursor(&ctx, &mut state, canvas, at),
                egui::CursorIcon::None,
                "{tool:?}"
            );
        }
        state.set_tool(PatternEditorTool::Move);
        assert_eq!(
            canvas_cursor(&ctx, &mut state, canvas, at),
            egui::CursorIcon::Crosshair
        );
    }

    #[test]
    fn pickbox_tools_show_no_object_snap_mark_and_do_not_snap_the_cursor() {
        let canvas = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 500.0));
        let x = egui::Color32::from_rgb(0xE1, 0x22, 0x33);
        let y = egui::Color32::from_rgb(0x22, 0xCC, 0x44);
        let look = CursorLook {
            size_percent: 50.0,
            pick_box: 4.0,
            x,
            y,
            pick_box_color: x,
        };
        let host = look_host(Some(look));
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let mut state = plain_state();
        state.assists.object_snap = true;
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(20.0, 50.0),
                p1: Coordinate::new(60.0, 50.0),
            })
            .unwrap();
        let tile_rect = fitted_tile_rect(
            canvas,
            state.tile.width,
            state.tile.height,
            state.tile_zoom,
            state.tile_pan,
        );
        let raw_model = Coordinate::new(40.5, 50.4);
        let snapped_model = state.assist_point(raw_model);
        assert!(
            snapped_model.distance_to(&Coordinate::new(40.0, 50.0)) < 1e-9,
            "object snap reaches the midpoint"
        );
        let raw = model_to_screen(tile_rect, 100.0, 100.0, raw_model);
        let snapped = model_to_screen(tile_rect, 100.0, 100.0, snapped_model);
        assert!(raw.distance(snapped) > 1.5);
        let snap_marks = |out: &egui::FullOutput| -> usize {
            flat_shapes(out)
                .iter()
                .filter(|shape| {
                    matches!(
                        shape,
                        egui::Shape::Rect(rect)
                            if (rect.stroke.width - 2.0).abs() < 0.01
                                && rect.stroke.color == BOUNDARY_DOT_COLOR
                    )
                })
                .count()
        };
        for tool in [
            PatternEditorTool::Select,
            PatternEditorTool::Trim,
            PatternEditorTool::Extend,
            PatternEditorTool::Move,
        ] {
            state.set_tool(tool);
            let out = look_canvas_output(&ctx, &mut state, &host, canvas, raw);
            let (_, _, boxes) = cursor_parts(&out, x, y);
            assert_eq!(snap_marks(&out), 0, "{tool:?}: no object snap mark");
            assert_eq!(boxes.len(), 1, "{tool:?}: one pickbox");
            assert!(
                boxes[0].center().distance(raw) <= 1.0,
                "{tool:?}: cursor stays at the pointer: {:?} vs {raw:?}",
                boxes[0].center()
            );
            assert!(
                boxes[0].center().distance(snapped) > 1.0,
                "{tool:?}: cursor did not snap"
            );
            out.drop_without_applying_deltas();
        }
        // Asking for points still snaps and marks the snap.
        state.set_tool(PatternEditorTool::Line);
        let out = look_canvas_output(&ctx, &mut state, &host, canvas, raw);
        let (x_lines, y_lines, _) = cursor_parts(&out, x, y);
        assert_eq!(snap_marks(&out), 1, "the point tool shows the mark");
        assert!(
            (x_lines[0][0].y - snapped.y).abs() <= 1.0
                && (y_lines[0][0].x - snapped.x).abs() <= 1.0,
            "the point tool cursor snaps: {x_lines:?} {y_lines:?} vs {snapped:?}"
        );
        out.drop_without_applying_deltas();
    }

    #[test]
    fn cursor_look_draws_each_table_state() {
        let canvas = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 500.0));
        let at = canvas.center();
        let x = egui::Color32::from_rgb(0xE1, 0x22, 0x33);
        let y = egui::Color32::from_rgb(0x22, 0xCC, 0x44);
        let look = CursorLook {
            size_percent: 50.0,
            pick_box: 4.0,
            x,
            y,
            pick_box_color: x,
        };
        let host = look_host(Some(look));

        // Select, nothing going on: crosshair with a box at its middle, the
        // lines stopping at the box.
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let mut state = plain_state();
        state.set_tool(PatternEditorTool::Select);
        let out = look_canvas_output(&ctx, &mut state, &host, canvas, at);
        let icon = out.platform_output.cursor_icon;
        let (x_lines, y_lines, boxes) = cursor_parts(&out, x, y);
        out.drop_without_applying_deltas();
        assert_eq!(icon, egui::CursorIcon::None);
        assert_eq!(boxes.len(), 1);
        assert_eq!(x_lines.len(), 2);
        assert_eq!(y_lines.len(), 2);
        let box_rect = boxes[0];
        assert!((box_rect.center().x - at.x).abs() < 1.0);
        assert!((box_rect.center().y - at.y).abs() < 1.0);
        assert!((box_rect.width() - 9.0).abs() < 1e-4);
        assert!((box_rect.height() - 9.0).abs() < 1e-4);
        for line in &x_lines {
            let left_of_box = line[0].x <= box_rect.left() && line[1].x <= box_rect.left();
            let right_of_box = line[0].x >= box_rect.right() && line[1].x >= box_rect.right();
            assert!(
                left_of_box || right_of_box,
                "horizontal line enters the box: {line:?}"
            );
            assert!((line[0].y - line[1].y).abs() < 1e-4);
        }
        for line in &y_lines {
            let above_box = line[0].y <= box_rect.top() && line[1].y <= box_rect.top();
            let below_box = line[0].y >= box_rect.bottom() && line[1].y >= box_rect.bottom();
            assert!(
                above_box || below_box,
                "vertical line enters the box: {line:?}"
            );
            assert!((line[0].x - line[1].x).abs() < 1e-4);
        }
        let min_x = x_lines
            .iter()
            .flatten()
            .map(|p| p.x)
            .fold(f32::INFINITY, f32::min);
        let max_x = x_lines
            .iter()
            .flatten()
            .map(|p| p.x)
            .fold(f32::NEG_INFINITY, f32::max);
        let min_y = y_lines
            .iter()
            .flatten()
            .map(|p| p.y)
            .fold(f32::INFINITY, f32::min);
        let max_y = y_lines
            .iter()
            .flatten()
            .map(|p| p.y)
            .fold(f32::NEG_INFINITY, f32::max);
        assert!((max_x - min_x - canvas.width() * 0.5).abs() <= 1.0);
        assert!((max_y - min_y - canvas.height() * 0.5).abs() <= 1.0);

        // A tool asking for a point: crosshair only, the lines meeting.
        for (tool, selected) in [
            (PatternEditorTool::Line, None),
            (PatternEditorTool::Arc, None),
            (PatternEditorTool::Circle, None),
            (PatternEditorTool::Spline, None),
            (PatternEditorTool::Sketch, None),
            (PatternEditorTool::Point, None),
            (PatternEditorTool::Move, Some(0)),
            (PatternEditorTool::Copy, Some(0)),
            (PatternEditorTool::Rotate, Some(0)),
            (PatternEditorTool::Mirror, Some(0)),
        ] {
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(1.0);
            let mut state = plain_state();
            state.selected = selected.into_iter().collect::<Vec<_>>();
            state.set_tool(tool);
            let out = look_canvas_output(&ctx, &mut state, &host, canvas, at);
            let icon = out.platform_output.cursor_icon;
            let (x_lines, y_lines, boxes) = cursor_parts(&out, x, y);
            out.drop_without_applying_deltas();
            assert_eq!(icon, egui::CursorIcon::None, "{tool:?} {selected:?}");
            assert!(boxes.is_empty(), "{tool:?} {selected:?}");
            assert_eq!(x_lines.len(), 1, "{tool:?} {selected:?}");
            assert_eq!(y_lines.len(), 1, "{tool:?} {selected:?}");
            let horizontal = x_lines[0];
            let vertical = y_lines[0];
            assert!((horizontal[0].y - horizontal[1].y).abs() < 1e-4);
            assert!((vertical[0].x - vertical[1].x).abs() < 1e-4);
            let h_min = horizontal[0].x.min(horizontal[1].x);
            let h_max = horizontal[0].x.max(horizontal[1].x);
            let v_min = vertical[0].y.min(vertical[1].y);
            let v_max = vertical[0].y.max(vertical[1].y);
            assert!(h_min <= at.x + 1.0 && h_max >= at.x - 1.0);
            assert!(v_min <= at.y + 1.0 && v_max >= at.y - 1.0);
            let h_length = (horizontal[0].x - horizontal[1].x).abs();
            let v_length = (vertical[0].y - vertical[1].y).abs();
            assert!((h_length - canvas.width() * 0.5).abs() <= 1.0);
            assert!((v_length - canvas.height() * 0.5).abs() <= 1.0);
        }

        // A tool asking for an object: the box only.
        for (tool, selected) in [
            (PatternEditorTool::Trim, None),
            (PatternEditorTool::Extend, None),
            (PatternEditorTool::Trim, Some(0)),
            (PatternEditorTool::Move, None),
            (PatternEditorTool::Copy, None),
            (PatternEditorTool::Rotate, None),
            (PatternEditorTool::Mirror, None),
        ] {
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(1.0);
            let mut state = plain_state();
            state.selected = selected.into_iter().collect::<Vec<_>>();
            state.set_tool(tool);
            let out = look_canvas_output(&ctx, &mut state, &host, canvas, at);
            let icon = out.platform_output.cursor_icon;
            let (x_lines, y_lines, boxes) = cursor_parts(&out, x, y);
            out.drop_without_applying_deltas();
            assert_eq!(icon, egui::CursorIcon::None, "{tool:?} {selected:?}");
            assert!(x_lines.is_empty(), "{tool:?} {selected:?}");
            assert!(y_lines.is_empty(), "{tool:?} {selected:?}");
            assert_eq!(boxes.len(), 1, "{tool:?} {selected:?}");
            assert!((boxes[0].width() - 9.0).abs() < 1e-4);
            assert!((boxes[0].height() - 9.0).abs() < 1e-4);
        }

        // Over a grip or a tile edge: today's icons and no custom shapes.
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let mut state = plain_state();
        draw_line(&mut state, (20.0, 20.0), (40.0, 20.0));
        state.set_tool(PatternEditorTool::Select);
        state.click_tile(Coordinate::new(30.0, 20.0));
        assert_eq!(state.selected, vec![0], "the line is selected");
        let tile_rect = fitted_tile_rect(
            canvas,
            state.tile.width,
            state.tile.height,
            state.tile_zoom,
            state.tile_pan,
        );
        let grip = model_to_screen(
            tile_rect,
            state.tile.width,
            state.tile.height,
            Coordinate::new(20.0, 20.0),
        );
        let out = look_canvas_output(&ctx, &mut state, &host, canvas, grip);
        let icon = out.platform_output.cursor_icon;
        let (x_lines, y_lines, boxes) = cursor_parts(&out, x, y);
        out.drop_without_applying_deltas();
        assert_eq!(icon, egui::CursorIcon::Grab);
        assert!(x_lines.is_empty() && y_lines.is_empty() && boxes.is_empty());
        let edge = egui::pos2(tile_rect.left(), tile_rect.center().y);
        let out = look_canvas_output(&ctx, &mut state, &host, canvas, edge);
        let icon = out.platform_output.cursor_icon;
        let (x_lines, y_lines, boxes) = cursor_parts(&out, x, y);
        out.drop_without_applying_deltas();
        assert_eq!(icon, egui::CursorIcon::ResizeHorizontal);
        assert!(x_lines.is_empty() && y_lines.is_empty() && boxes.is_empty());

        // Over the snap buttons: the normal arrow and no custom shapes.
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let host = look_host(Some(look));
        let mut state = plain_state();
        state.set_tool(PatternEditorTool::Line);
        let mut toolbar = egui::Rect::ZERO;
        let start = ctx.input(|input| input.time) + 1.0;
        for frame in 0..2 {
            ctx.run_ui(
                egui::RawInput {
                    time: Some(start + frame as f64 / 60.0),
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1200.0, 800.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    toolbar = state.assist_toolbar(ui.ctx(), &host, canvas);
                },
            )
            .drop_without_applying_deltas();
        }
        let out = look_canvas_output(&ctx, &mut state, &host, canvas, toolbar.center());
        let icon = out.platform_output.cursor_icon;
        let (x_lines, y_lines, boxes) = cursor_parts(&out, x, y);
        out.drop_without_applying_deltas();
        assert_eq!(icon, egui::CursorIcon::Default);
        assert!(x_lines.is_empty() && y_lines.is_empty() && boxes.is_empty());

        // Over the floating tool ribbon: the normal arrow too.
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let host = look_host(Some(look));
        let mut state = plain_state();
        state.set_tool(PatternEditorTool::Line);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0));
        let start = ctx.input(|input| input.time) + 1.0;
        for frame in 0..2 {
            ctx.run_ui(
                egui::RawInput {
                    time: Some(start + frame as f64 / 60.0),
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    state.show(ui, &host, TileUnitPreference::Centimeters);
                },
            )
            .drop_without_applying_deltas();
        }
        let ribbon_center = state
            .ribbon_rect
            .expect("the ribbon reports its area")
            .center();
        let start = ctx.input(|input| input.time) + 1.0;
        let mut last = None;
        for frame in 0..2 {
            let out = ctx.run_ui(
                egui::RawInput {
                    time: Some(start + frame as f64 / 60.0),
                    screen_rect: Some(screen),
                    events: vec![egui::Event::PointerMoved(ribbon_center)],
                    ..Default::default()
                },
                |ui| {
                    state.show(ui, &host, TileUnitPreference::Centimeters);
                },
            );
            if frame == 0 {
                out.drop_without_applying_deltas();
            } else {
                last = Some(out);
            }
        }
        let out = last.expect("the second frame runs");
        let icon = out.platform_output.cursor_icon;
        let (x_lines, y_lines, boxes) = cursor_parts(&out, x, y);
        out.drop_without_applying_deltas();
        assert_eq!(icon, egui::CursorIcon::Default);
        assert!(x_lines.is_empty() && y_lines.is_empty() && boxes.is_empty());
    }

    #[test]
    fn cursor_look_uses_independent_colors_for_lines_and_pick_box() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let canvas = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 500.0));
        let x = egui::Color32::from_rgb(220, 30, 40);
        let y = egui::Color32::from_rgb(20, 210, 60);
        let pick_box_color = egui::Color32::from_rgb(40, 90, 230);
        let look = CursorLook {
            size_percent: 50.0,
            pick_box: 4.0,
            x,
            y,
            pick_box_color,
        };
        let host = LookHost {
            lines: test_lines(),
            look: Some(look),
            surface: egui::Color32::from_gray(30),
        };
        let mut state = plain_state();
        state.set_tool(PatternEditorTool::Select);
        let out = look_canvas_output(&ctx, &mut state, &host, canvas, canvas.center());
        let (x_lines, y_lines, _) = cursor_parts(&out, x, y);
        let pick_boxes = flat_shapes(&out)
            .into_iter()
            .filter(|shape| {
                matches!(shape, egui::Shape::Rect(rect) if rect.stroke.width == 1.0 && rect.stroke.color == pick_box_color)
            })
            .count();
        out.drop_without_applying_deltas();
        assert_eq!(x_lines.len(), 2, "horizontal line keeps its own color");
        assert_eq!(y_lines.len(), 2, "vertical line keeps its own color");
        assert_eq!(pick_boxes, 1, "pick box uses its own color");
    }

    #[test]
    fn cursor_look_pick_reach_is_what_its_box_touches() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let canvas = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 500.0));
        let x = egui::Color32::from_rgb(0xE1, 0x22, 0x33);
        let y = egui::Color32::from_rgb(0x22, 0xCC, 0x44);
        let big_look = CursorLook {
            size_percent: 100.0,
            pick_box: 30.0,
            x,
            y,
            pick_box_color: x,
        };
        let small_look = CursorLook {
            pick_box: 1.0,
            ..big_look
        };
        let big = look_host(Some(big_look));
        let small = look_host(Some(small_look));
        let no_look = look_host(None);
        let mut state = plain_state();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(20.0, 50.0),
                p1: Coordinate::new(30.0, 50.0),
            })
            .unwrap();
        state.set_tool(PatternEditorTool::Select);
        let tile_rect = fitted_tile_rect(
            canvas,
            state.tile.width,
            state.tile.height,
            state.tile_zoom,
            state.tile_pan,
        );
        let mut time = 0.0;
        let far = model_to_screen(
            tile_rect,
            state.tile.width,
            state.tile.height,
            Coordinate::new(25.0, 55.0),
        );
        canvas_click_with_host(&ctx, &mut state, &no_look, canvas, far, &mut time);
        assert!(
            state.selected.is_empty(),
            "without a look three percent does not reach five millimetres"
        );
        state.cancel_pending_element();
        canvas_click_with_host(&ctx, &mut state, &big, canvas, far, &mut time);
        assert_eq!(state.selected, vec![0], "the thirty pixel box reaches it");
        state.selected.clear();
        let near = model_to_screen(
            tile_rect,
            state.tile.width,
            state.tile.height,
            Coordinate::new(25.0, 51.0),
        );
        canvas_click_with_host(&ctx, &mut state, &small, canvas, near, &mut time);
        assert!(
            state.selected.is_empty(),
            "the one pixel box does not reach one millimetre"
        );
        state.cancel_pending_element();
        canvas_click_with_host(&ctx, &mut state, &no_look, canvas, near, &mut time);
        assert_eq!(
            state.selected,
            vec![0],
            "without a look three percent reaches it"
        );
    }

    #[test]
    fn cursor_look_color_falls_back_to_geometry_tone_when_hard_to_see() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let canvas = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 500.0));
        let at = canvas.center();
        let surface = egui::Color32::from_gray(30);
        let x = egui::Color32::from_rgb(0xE1, 0x22, 0x33);
        let y = egui::Color32::from_gray(78);
        let pick_box_color = egui::Color32::from_gray(77);
        let look = CursorLook {
            size_percent: 50.0,
            pick_box: 4.0,
            x,
            y,
            pick_box_color,
        };
        let host = LookHost {
            lines: test_lines(),
            look: Some(look),
            surface,
        };
        let tone = {
            let ctx = egui::Context::default();
            let mut tone = egui::Color32::PLACEHOLDER;
            ctx.run_ui(egui::RawInput::default(), |ui| {
                tone = geometry_tone(ui, surface, 1.0);
            })
            .drop_without_applying_deltas();
            tone
        };
        let mut state = plain_state();
        state.set_tool(PatternEditorTool::Select);
        let out = look_canvas_output(&ctx, &mut state, &host, canvas, at);
        let icon = out.platform_output.cursor_icon;
        let mut tone_lines = 0;
        let mut kept_x_lines = 0;
        let mut kept_lines = 0;
        let mut tone_boxes = 0;
        let mut original_pick_box_color = 0;
        for shape in flat_shapes(&out) {
            match shape {
                egui::Shape::LineSegment { stroke, .. }
                    if stroke.width == 1.0 && stroke.color == tone =>
                {
                    tone_lines += 1;
                }
                egui::Shape::LineSegment { stroke, .. }
                    if stroke.width == 1.0 && stroke.color == x =>
                {
                    kept_x_lines += 1;
                }
                egui::Shape::LineSegment { stroke, .. }
                    if stroke.width == 1.0 && stroke.color == y =>
                {
                    kept_lines += 1;
                }
                egui::Shape::Rect(rect)
                    if rect.stroke.width == 1.0 && rect.stroke.color == tone =>
                {
                    tone_boxes += 1;
                }
                egui::Shape::Rect(rect)
                    if rect.stroke.width == 1.0 && rect.stroke.color == pick_box_color =>
                {
                    original_pick_box_color += 1;
                }
                _ => {}
            }
        }
        out.drop_without_applying_deltas();
        assert_eq!(icon, egui::CursorIcon::None);
        assert_eq!(tone_lines, 0, "visible horizontal line color is kept");
        assert_eq!(kept_x_lines, 2, "both horizontal halves keep their color");
        assert_eq!(
            kept_lines, 2,
            "both vertical halves keep their visible color"
        );
        assert_eq!(tone_boxes, 1, "the low-contrast box uses the fallback tone");
        assert_eq!(
            original_pick_box_color, 0,
            "the low-contrast color is not used"
        );
    }

    #[test]
    fn without_a_cursor_look_cursor_and_shapes_stay_as_today() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let canvas = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 500.0));
        let at = canvas.center();
        let host = look_host(None);
        let x = egui::Color32::from_rgb(0xE1, 0x22, 0x33);
        let y = egui::Color32::from_rgb(0x22, 0xCC, 0x44);
        let mut state = plain_state();
        state.set_tool(PatternEditorTool::Select);
        let out = look_canvas_output(&ctx, &mut state, &host, canvas, at);
        let icon = out.platform_output.cursor_icon;
        let old_boxes: Vec<egui::Rect> = flat_shapes(&out)
            .into_iter()
            .filter_map(|shape| match shape {
                egui::Shape::Rect(rect)
                    if rect.stroke.width == 1.0
                        && (rect.rect.width() - 9.0).abs() < 1e-4
                        && (rect.rect.height() - 9.0).abs() < 1e-4 =>
                {
                    Some(rect.rect)
                }
                _ => None,
            })
            .collect();
        let (x_lines, y_lines, boxes) = cursor_parts(&out, x, y);
        out.drop_without_applying_deltas();
        assert_eq!(icon, egui::CursorIcon::None);
        assert_eq!(old_boxes.len(), 1, "the built-in pick box still draws");
        assert!((old_boxes[0].center() - at).length() < 1e-4);
        assert!(x_lines.is_empty() && y_lines.is_empty() && boxes.is_empty());

        let mut state = plain_state();
        state.set_tool(PatternEditorTool::Line);
        let out = look_canvas_output(&ctx, &mut state, &host, canvas, at);
        let icon = out.platform_output.cursor_icon;
        let has_pickbox = flat_shapes(&out).iter().any(|shape| {
            matches!(
                shape,
                egui::Shape::Rect(rect)
                    if rect.stroke.width == 1.0
                        && (rect.rect.width() - 9.0).abs() < 1e-4
                        && (rect.rect.height() - 9.0).abs() < 1e-4
            )
        });
        let (x_lines, y_lines, boxes) = cursor_parts(&out, x, y);
        out.drop_without_applying_deltas();
        assert_eq!(icon, egui::CursorIcon::Crosshair);
        assert!(!has_pickbox, "a drawing tool has no pick box");
        assert!(x_lines.is_empty() && y_lines.is_empty() && boxes.is_empty());
    }

    #[test]
    fn a_proposed_line_on_a_light_surface_uses_a_dark_ink() {
        let ctx = egui::Context::default();
        ctx.set_visuals(egui::Visuals::dark());
        let host = LightSurfaceHost {
            lines: test_lines(),
        };
        let mut state = plain_state();
        state.hatch_angles = Some(HatchAngles::AfterDrawing);
        state.set_tool(PatternEditorTool::Line);
        state.click_tile(Coordinate::new(5.0, 10.0));
        state.click_tile(Coordinate::new(95.0, 13.6));
        assert!(state.angle_note.is_some(), "a proposed move is waiting");
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0));
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                state.show(ui, &host, TileUnitPreference::Centimeters);
            },
        );
        fn has_dark_dash(shape: &egui::Shape) -> bool {
            match shape {
                egui::Shape::LineSegment { stroke, .. } => {
                    (stroke.width - (LINE_WIDTH + 0.5)).abs() < 0.01
                        && stroke.color == egui::Color32::BLACK
                }
                egui::Shape::Vec(shapes) => shapes.iter().any(has_dark_dash),
                _ => false,
            }
        }
        let found = out.shapes.iter().any(|s| has_dark_dash(&s.shape));
        out.drop_without_applying_deltas();
        assert!(found, "the dashed proposal is dark on a white surface");
    }

    #[test]
    fn footer_shows_selection_hints_in_warning_color() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        ctx.set_visuals(egui::Visuals::dark());
        let library = library_with_tile();
        let req = request_for(Some("Drawn Tile"), false);
        let host = footer_host(false);
        run_footer_frames(&ctx, &req, &library, &host, 2).drop_without_applying_deltas();
        let warn = egui::Visuals::dark().warn_fg_color;
        for text in [SELECT_GEOMETRY_BEFORE_MODIFYING, SELECT_GEOMETRY_FIRST] {
            edit_open_state(&ctx, |state| {
                state.error = Some(text.into());
            });
            let out = run_footer_frames(&ctx, &req, &library, &host, 1);
            let ink = text_ink(&out, text);
            out.drop_without_applying_deltas();
            assert_eq!(ink, warn, "{text}");
        }
        edit_open_state(&ctx, |state| {
            state.error = Some("The pattern was refused.".into());
        });
        let out = run_footer_frames(&ctx, &req, &library, &host, 1);
        let ink = text_ink(&out, "The pattern was refused.");
        out.drop_without_applying_deltas();
        assert_ne!(ink, warn, "a refusal still uses the error color");
    }

    #[test]
    fn footer_shows_trim_and_extend_hints_in_warning_color() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        ctx.set_visuals(egui::Visuals::dark());
        let library = library_with_tile();
        let req = request_for(Some("Drawn Tile"), false);
        let host = footer_host(false);
        run_footer_frames(&ctx, &req, &library, &host, 2).drop_without_applying_deltas();
        let warn = egui::Visuals::dark().warn_fg_color;
        for text in [
            NO_EXTENSION_REACHES,
            POINT_CANNOT_BE_TRIMMED_OR_EXTENDED,
            CLOSED_CIRCLE_HAS_NO_ENDPOINT,
            EDGE_DOES_NOT_CUT,
            CHOOSE_CUTTING_EDGE,
            CHOOSE_CUTTING_EDGE_OR_BOUNDARY,
        ] {
            edit_open_state(&ctx, |state| {
                state.error = Some(text.into());
            });
            let out = run_footer_frames(&ctx, &req, &library, &host, 1);
            let ink = text_ink(&out, text);
            out.drop_without_applying_deltas();
            assert_eq!(ink, warn, "{text}");
        }
        for text in [
            "The trimmed geometry would cross the repeat boundary",
            "The extended geometry would cross the repeat boundary",
            "None of that is inside the tile",
        ] {
            edit_open_state(&ctx, |state| {
                state.error = Some(text.into());
            });
            let out = run_footer_frames(&ctx, &req, &library, &host, 1);
            let ink = text_ink(&out, text);
            out.drop_without_applying_deltas();
            assert_ne!(ink, warn, "{text} is a real refusal");
        }
    }

    #[test]
    fn window_and_crossing_select_lines_by_the_real_curve_not_the_box() {
        let mut state = plain_state();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(25.0, 25.0),
                p1: Coordinate::new(55.0, 35.0),
            })
            .unwrap();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(30.0, 30.0),
                p1: Coordinate::new(80.0, 30.0),
            })
            .unwrap();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(60.0, 60.0),
                p1: Coordinate::new(80.0, 80.0),
            })
            .unwrap();
        state
            .tile
            .try_add(TileElement::Arc {
                center: Coordinate::new(70.0, 70.0),
                radius: 10.0,
                start_angle: 0.0,
                end_angle: std::f64::consts::TAU,
            })
            .unwrap();
        state.clear_history();
        state.set_tool(PatternEditorTool::Select);
        let before = state.tile.clone();
        // Left to right is a window: only the wholly inside line.
        state.click_tile(Coordinate::new(20.0, 20.0));
        assert!(state.selection_box.is_some());
        state.click_tile(Coordinate::new(60.0, 60.0));
        assert!(state.selection_box.is_none());
        assert_eq!(state.selected, vec![0], "window takes only what is inside");
        assert_eq!(state.tile, before, "selection adds no geometry");
        // Right to left is a crossing: whole, part, and touched; not the
        // circle whose box touches the corner but whose curve does not.
        state.selected.clear();
        state.click_tile(Coordinate::new(60.0, 20.0));
        state.click_tile(Coordinate::new(20.0, 60.0));
        assert_eq!(
            state.selected,
            vec![0, 1, 2],
            "crossing takes what the curve touches, not a box"
        );
    }

    #[test]
    fn clicks_rectangles_shift_and_ctrl_a_edit_the_selection_list() {
        let ctx = egui::Context::default();
        let mut state = plain_state();
        for y in [20.0, 60.0] {
            state
                .tile
                .try_add(TileElement::Line {
                    p0: Coordinate::new(20.0, y),
                    p1: Coordinate::new(40.0, y),
                })
                .unwrap();
        }
        state.clear_history();
        state.set_tool(PatternEditorTool::Select);
        state.click_tile(Coordinate::new(30.0, 20.0));
        assert_eq!(state.selected, vec![0]);
        state.click_tile(Coordinate::new(30.0, 60.0));
        assert_eq!(state.selected, vec![0, 1], "another click adds");
        state.click_tile_with_shift(Coordinate::new(30.0, 20.0), true);
        assert_eq!(state.selected, vec![1], "Shift-click removes");
        editor_shortcut(&ctx, &mut state, egui::Key::A, egui::Modifiers::COMMAND);
        assert_eq!(state.selected, vec![0, 1], "Ctrl+A selects all");
        // A Shift crossing rectangle removes only what it touches.
        state.click_tile(Coordinate::new(50.0, 10.0));
        state.click_tile_with_shift(Coordinate::new(10.0, 40.0), true);
        assert_eq!(state.selected, vec![1]);
        // An empty rectangle changes nothing.
        state.click_tile(Coordinate::new(50.0, 10.0));
        state.click_tile(Coordinate::new(50.0, 10.0));
        assert_eq!(state.selected, vec![1]);
        assert!(state.selection_box.is_none());
    }

    #[test]
    fn dragging_a_rectangle_selects_and_uses_crosshair_only() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let canvas = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 500.0));
        let x = egui::Color32::from_rgb(0xE1, 0x22, 0x33);
        let y = egui::Color32::from_rgb(0x22, 0xCC, 0x44);
        let look = CursorLook {
            size_percent: 50.0,
            pick_box: 4.0,
            x,
            y,
            pick_box_color: x,
        };
        let host = look_host(Some(look));
        let mut state = plain_state();
        for line_y in [20.0, 60.0] {
            state
                .tile
                .try_add(TileElement::Line {
                    p0: Coordinate::new(20.0, line_y),
                    p1: Coordinate::new(40.0, line_y),
                })
                .unwrap();
        }
        state.clear_history();
        state.set_tool(PatternEditorTool::Select);
        let tile_rect = fitted_tile_rect(
            canvas,
            state.tile.width,
            state.tile.height,
            state.tile_zoom,
            state.tile_pan,
        );
        let start = model_to_screen(
            tile_rect,
            state.tile.width,
            state.tile.height,
            Coordinate::new(50.0, 70.0),
        );
        let end = model_to_screen(
            tile_rect,
            state.tile.width,
            state.tile.height,
            Coordinate::new(10.0, 10.0),
        );
        let mut time = ctx.input(|input| input.time) + 1.0;
        time += 1.0 / 60.0;
        canvas_frame_with_host(
            &ctx,
            &mut state,
            &host,
            canvas,
            time,
            vec![egui::Event::PointerMoved(start)],
        )
        .drop_without_applying_deltas();
        time += 1.0 / 60.0;
        canvas_frame_with_host(
            &ctx,
            &mut state,
            &host,
            canvas,
            time,
            vec![egui::Event::PointerButton {
                pos: start,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        )
        .drop_without_applying_deltas();
        for step in 1..=5 {
            time += 1.0 / 60.0;
            let at = start.lerp(end, step as f32 / 5.0);
            let out = canvas_frame_with_host(
                &ctx,
                &mut state,
                &host,
                canvas,
                time,
                vec![egui::Event::PointerMoved(at)],
            );
            if step == 3 {
                let icon = out.platform_output.cursor_icon;
                let (x_lines, y_lines, boxes) = cursor_parts(&out, x, y);
                assert_eq!(icon, egui::CursorIcon::None);
                assert_eq!(x_lines.len(), 1, "crosshair only");
                assert_eq!(y_lines.len(), 1, "crosshair only");
                assert!(boxes.is_empty(), "no pickbox while dragging");
            }
            out.drop_without_applying_deltas();
        }
        time += 1.0 / 60.0;
        canvas_frame_with_host(
            &ctx,
            &mut state,
            &host,
            canvas,
            time,
            vec![egui::Event::PointerButton {
                pos: end,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        )
        .drop_without_applying_deltas();
        assert_eq!(state.selected, vec![0, 1], "crossing drag selects both");
        assert!(state.selection_box.is_none());
    }

    #[test]
    fn selection_box_colors_come_from_the_host() {
        let window = (
            egui::Color32::from_rgb(1, 2, 3),
            egui::Color32::from_rgb(4, 5, 6),
        );
        let crossing = (
            egui::Color32::from_rgb(7, 8, 9),
            egui::Color32::from_rgb(10, 11, 12),
        );
        let host = ColorHost { window, crossing };
        let ctx = egui::Context::default();
        let canvas = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 500.0));
        let mut time = ctx.input(|input| input.time) + 1.0;
        let mut state = plain_state();
        state.set_tool(PatternEditorTool::Select);
        state.selection_box = Some(SelectionBox {
            start: Coordinate::new(20.0, 20.0),
            end: Coordinate::new(60.0, 60.0),
            dragging: false,
        });
        time += 1.0 / 60.0;
        let out = canvas_frame_with_host(&ctx, &mut state, &host, canvas, time, vec![]);
        let shapes = flat_shapes(&out);
        assert!(
            shapes.iter().any(|shape| matches!(
                shape,
                egui::Shape::Rect(rect) if rect.fill == window.1 && rect.rect.width() > 10.0
            )),
            "window fill from host"
        );
        assert!(
            shapes.iter().any(|shape| matches!(
                shape,
                egui::Shape::Rect(rect)
                    if rect.stroke.color == window.0 && rect.stroke.width == 1.0
            )),
            "window solid outline from host"
        );
        out.drop_without_applying_deltas();

        state.selection_box = Some(SelectionBox {
            start: Coordinate::new(60.0, 20.0),
            end: Coordinate::new(20.0, 60.0),
            dragging: false,
        });
        time += 1.0 / 60.0;
        let out = canvas_frame_with_host(&ctx, &mut state, &host, canvas, time, vec![]);
        let shapes = flat_shapes(&out);
        assert!(
            shapes.iter().any(|shape| matches!(
                shape,
                egui::Shape::Rect(rect) if rect.fill == crossing.1 && rect.rect.width() > 10.0
            )),
            "crossing fill from host"
        );
        assert!(
            shapes.iter().any(|shape| matches!(
                shape,
                egui::Shape::LineSegment { stroke, .. }
                    if stroke.color == crossing.0 && stroke.width == 1.0
            )),
            "crossing dashed outline from host"
        );
        out.drop_without_applying_deltas();
    }

    #[test]
    fn a_crossing_rectangle_trims_and_extends_every_object_it_touches() {
        let mut state = plain_state();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(20.0, 50.0),
                p1: Coordinate::new(80.0, 50.0),
            })
            .unwrap();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(35.0, 10.0),
                p1: Coordinate::new(35.0, 90.0),
            })
            .unwrap();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(65.0, 10.0),
                p1: Coordinate::new(65.0, 90.0),
            })
            .unwrap();
        state.clear_history();
        state.selected = vec![1, 2];
        state.set_tool(PatternEditorTool::Trim);
        state.click_tile(Coordinate::new(55.0, 60.0));
        state.click_tile(Coordinate::new(45.0, 40.0));
        assert_eq!(state.tile.elements().len(), 4);
        let mut horizontal: Vec<_> = state
            .tile
            .elements()
            .iter()
            .filter_map(|element| match element {
                TileElement::Line { p0, p1 }
                    if (p0.y() - 50.0).abs() < 1e-6 && (p1.y() - 50.0).abs() < 1e-6 =>
                {
                    Some((*p0, *p1))
                }
                _ => None,
            })
            .collect();
        horizontal.sort_by(|a, b| a.0.x().total_cmp(&b.0.x()));
        assert_eq!(horizontal.len(), 2);
        assert!(horizontal[0].0.distance_to(&Coordinate::new(20.0, 50.0)) < 1e-6);
        assert!(horizontal[0].1.distance_to(&Coordinate::new(35.0, 50.0)) < 1e-6);
        assert!(horizontal[1].0.distance_to(&Coordinate::new(65.0, 50.0)) < 1e-6);
        assert!(horizontal[1].1.distance_to(&Coordinate::new(80.0, 50.0)) < 1e-6);
        assert!(state.undo());
        assert_eq!(state.tile.elements().len(), 3, "all trims one step");

        let mut state = plain_state();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(20.0, 50.0),
                p1: Coordinate::new(60.0, 50.0),
            })
            .unwrap();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(80.0, 10.0),
                p1: Coordinate::new(80.0, 90.0),
            })
            .unwrap();
        state.clear_history();
        state.selected = vec![1];
        state.set_tool(PatternEditorTool::Extend);
        state.click_tile(Coordinate::new(65.0, 55.0));
        state.click_tile(Coordinate::new(55.0, 45.0));
        let (a, b) = state.tile.elements()[0].endpoints().unwrap();
        assert!(a.distance_to(&Coordinate::new(20.0, 50.0)) < 1e-6);
        assert!(b.distance_to(&Coordinate::new(80.0, 50.0)) < 1e-6, "{b:?}");
    }

    #[test]
    fn multiple_selection_moves_deletes_and_drags_grips_as_one_step() {
        let ctx = egui::Context::default();
        let mut state = plain_state();
        for y in [20.0, 40.0, 60.0] {
            state
                .tile
                .try_add(TileElement::Line {
                    p0: Coordinate::new(10.0, y),
                    p1: Coordinate::new(30.0, y),
                })
                .unwrap();
        }
        state.clear_history();
        state.set_tool(PatternEditorTool::Select);
        editor_shortcut(&ctx, &mut state, egui::Key::A, egui::Modifiers::COMMAND);
        assert_eq!(state.selected, vec![0, 1, 2]);
        state.set_tool(PatternEditorTool::Move);
        state.click_tile(Coordinate::new(0.0, 0.0));
        state.click_tile(Coordinate::new(5.0, 5.0));
        assert!(
            state.selected.is_empty(),
            "a finished command leaves nothing selected"
        );
        for (index, y) in [25.0, 45.0, 65.0].into_iter().enumerate() {
            let (a, b) = state.tile.elements()[index].endpoints().unwrap();
            assert!(a.distance_to(&Coordinate::new(15.0, y)) < 1e-9);
            assert!(b.distance_to(&Coordinate::new(35.0, y)) < 1e-9);
        }
        assert!(state.undo());
        assert!(state.selected.is_empty(), "undo leaves no stale selection");
        for (index, y) in [20.0, 40.0, 60.0].into_iter().enumerate() {
            let (a, _) = state.tile.elements()[index].endpoints().unwrap();
            assert!(a.distance_to(&Coordinate::new(10.0, y)) < 1e-9);
        }
        assert!(state.redo());
        assert!(state.selected.is_empty());

        state.set_tool(PatternEditorTool::Select);
        editor_shortcut(&ctx, &mut state, egui::Key::A, egui::Modifiers::COMMAND);
        state.delete_selected();
        assert!(state.tile.elements().is_empty());
        assert!(state.selected.is_empty());
        assert!(state.undo());
        assert_eq!(state.tile.elements().len(), 3, "delete of all is one step");
        assert!(state.redo());
        assert!(state.tile.elements().is_empty());

        // Grips show on both selected lines; dragging one changes only it.
        let mut state = plain_state();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(20.0, 20.0),
                p1: Coordinate::new(40.0, 20.0),
            })
            .unwrap();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(20.0, 60.0),
                p1: Coordinate::new(40.0, 60.0),
            })
            .unwrap();
        state.clear_history();
        state.set_tool(PatternEditorTool::Select);
        state.click_tile(Coordinate::new(30.0, 20.0));
        state.click_tile(Coordinate::new(30.0, 60.0));
        assert_eq!(state.selected, vec![0, 1]);
        state.grip_drag = Some(GripDrag {
            index: 0,
            kind: GripKind::End,
            original: state.tile.elements()[0].clone(),
            from: Coordinate::new(40.0, 20.0),
            to: Coordinate::new(55.0, 30.0),
        });
        state.finish_grip_drag();
        assert_eq!(
            state.tile.elements()[0],
            TileElement::Line {
                p0: Coordinate::new(20.0, 60.0),
                p1: Coordinate::new(40.0, 60.0),
            },
            "the other selected line stays put"
        );
        assert_eq!(
            state.tile.elements()[1],
            TileElement::Line {
                p0: Coordinate::new(20.0, 20.0),
                p1: Coordinate::new(55.0, 30.0),
            }
        );
        assert_eq!(state.selected, vec![0, 1], "both stay selected");
    }

    #[test]
    fn a_rectangle_never_starts_on_a_grip_a_resize_handle_or_a_button() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let host = test_host(false);
        let canvas = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 500.0));

        // A grip drag moves the line and starts no rectangle.
        let mut state = plain_state();
        draw_line(&mut state, (20.0, 20.0), (40.0, 20.0));
        state.set_tool(PatternEditorTool::Select);
        state.click_tile(Coordinate::new(30.0, 20.0));
        let tile_rect = fitted_tile_rect(
            canvas,
            state.tile.width,
            state.tile.height,
            state.tile_zoom,
            state.tile_pan,
        );
        let grip = model_to_screen(
            tile_rect,
            state.tile.width,
            state.tile.height,
            Coordinate::new(40.0, 20.0),
        );
        let target = model_to_screen(
            tile_rect,
            state.tile.width,
            state.tile.height,
            Coordinate::new(40.0, 35.0),
        );
        let mut time = ctx.input(|input| input.time) + 1.0;
        canvas_drag_with_host(&ctx, &mut state, &host, canvas, grip, target, 5, &mut time);
        assert!(state.selection_box.is_none(), "a grip is not empty space");
        let (_, moved_end) = state.tile.elements()[0].endpoints().unwrap();
        assert!((moved_end.y() - 35.0).abs() < 0.5, "{moved_end:?}");

        // A resize handle drag resizes and starts no rectangle.
        let mut state = plain_state();
        state.set_tool(PatternEditorTool::Select);
        let tile_rect = fitted_tile_rect(
            canvas,
            state.tile.width,
            state.tile.height,
            state.tile_zoom,
            state.tile_pan,
        );
        let handle = tile_rect.right_center();
        canvas_drag_with_host(
            &ctx,
            &mut state,
            &host,
            canvas,
            handle,
            handle + egui::vec2(50.0, 0.0),
            5,
            &mut time,
        );
        assert!(state.selection_box.is_none());
        assert!(state.tile.width > 100.0, "{}", state.tile.width);

        // A press-drag on the floating ribbon over the canvas starts no
        // rectangle.
        let ctx = egui::Context::default();
        let mut state = plain_state();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(20.0, 20.0),
                p1: Coordinate::new(40.0, 20.0),
            })
            .unwrap();
        state.set_tool(PatternEditorTool::Select);
        let mut time = ctx.input(|input| input.time) + 1.0;
        for _ in 0..3 {
            command_frame(&ctx, &mut state, &mut time, vec![]).drop_without_applying_deltas();
        }
        let ribbon = state.ribbon_rect.expect("the ribbon has a rect");
        let start = ribbon.center();
        let end = start + egui::vec2(40.0, 40.0);
        command_frame(
            &ctx,
            &mut state,
            &mut time,
            vec![egui::Event::PointerMoved(start)],
        )
        .drop_without_applying_deltas();
        command_frame(
            &ctx,
            &mut state,
            &mut time,
            vec![egui::Event::PointerButton {
                pos: start,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        )
        .drop_without_applying_deltas();
        for step in 1..=4 {
            command_frame(
                &ctx,
                &mut state,
                &mut time,
                vec![egui::Event::PointerMoved(
                    start.lerp(end, step as f32 / 4.0),
                )],
            )
            .drop_without_applying_deltas();
        }
        command_frame(
            &ctx,
            &mut state,
            &mut time,
            vec![egui::Event::PointerButton {
                pos: end,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        )
        .drop_without_applying_deltas();
        assert!(state.selection_box.is_none(), "a button is not empty space");
    }

    #[test]
    fn command_confirm_clears_a_pending_rectangle() {
        let ctx = egui::Context::default();
        let mut time = ctx.input(|input| input.time) + 1.0;
        for trigger in ["enter", "space", "right"] {
            let mut state = plain_state();
            state
                .tile
                .try_add(TileElement::Line {
                    p0: Coordinate::new(20.0, 50.0),
                    p1: Coordinate::new(80.0, 50.0),
                })
                .unwrap();
            state.set_tool(PatternEditorTool::Select);
            state.click_tile(Coordinate::new(20.0, 20.0));
            assert!(state.selection_box.is_some());
            match trigger {
                "enter" => command_key(&ctx, &mut state, &mut time, egui::Key::Enter),
                "space" => command_key(&ctx, &mut state, &mut time, egui::Key::Space),
                _ => command_right_click(&ctx, &mut state, &mut time, egui::pos2(450.0, 300.0)),
            }
            assert!(state.selection_box.is_none(), "{trigger}");
            state.click_tile(Coordinate::new(50.0, 50.0));
            assert_eq!(state.selected, vec![0], "{trigger}");
        }
    }

    #[test]
    fn command_confirm_on_a_selection_rectangle_only_drops_it() {
        let ctx = egui::Context::default();
        let mut time = ctx.input(|input| input.time) + 1.0;
        for dragging in [false, true] {
            for trigger in ["enter", "space", "right"] {
                let mut state = plain_state();
                state.set_tool(PatternEditorTool::Line);
                state.set_tool(PatternEditorTool::Select);
                state.selection_box = Some(SelectionBox {
                    start: Coordinate::new(20.0, 20.0),
                    end: Coordinate::new(50.0, 50.0),
                    dragging,
                });
                let press = |state: &mut PatternEditorState, time: &mut f64| match trigger {
                    "enter" => command_key(&ctx, state, time, egui::Key::Enter),
                    "space" => command_key(&ctx, state, time, egui::Key::Space),
                    _ => command_right_click(&ctx, state, time, egui::pos2(450.0, 300.0)),
                };
                press(&mut state, &mut time);
                assert!(state.selection_box.is_none(), "{trigger} {dragging}");
                assert_eq!(
                    state.tool,
                    PatternEditorTool::Select,
                    "first press only drops the rectangle: {trigger} {dragging}"
                );
                press(&mut state, &mut time);
                assert_eq!(
                    state.tool,
                    PatternEditorTool::Line,
                    "next press starts the last tool: {trigger} {dragging}"
                );
            }
        }
    }

    #[test]
    fn pending_rectangle_finishes_on_grip_or_edge_and_blocks_those_drags() {
        let canvas = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 500.0));
        let host = test_host(false);
        // A second click on a grip finishes the pending rectangle.
        let ctx = egui::Context::default();
        let mut state = plain_state();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(20.0, 20.0),
                p1: Coordinate::new(40.0, 20.0),
            })
            .unwrap();
        state.set_tool(PatternEditorTool::Select);
        state.click_tile(Coordinate::new(30.0, 20.0));
        assert_eq!(state.selected, vec![0]);
        state.click_tile(Coordinate::new(10.0, 10.0));
        assert!(state.selection_box.is_some());
        let tile_rect = fitted_tile_rect(
            canvas,
            state.tile.width,
            state.tile.height,
            state.tile_zoom,
            state.tile_pan,
        );
        let grip = model_to_screen(
            tile_rect,
            state.tile.width,
            state.tile.height,
            Coordinate::new(40.0, 20.0),
        );
        let mut time = ctx.input(|input| input.time) + 1.0;
        canvas_click(&ctx, &mut state, canvas, grip, &mut time);
        assert!(state.selection_box.is_none());
        assert!(state.grip_drag.is_none());
        assert_eq!(
            state.tile.elements()[0].endpoints().unwrap().1,
            Coordinate::new(40.0, 20.0)
        );

        // A second click on the tile edge finishes it too.
        let ctx = egui::Context::default();
        let mut state = plain_state();
        state.set_tool(PatternEditorTool::Select);
        state.click_tile(Coordinate::new(10.0, 10.0));
        let tile_rect = fitted_tile_rect(
            canvas,
            state.tile.width,
            state.tile.height,
            state.tile_zoom,
            state.tile_pan,
        );
        let mut time = ctx.input(|input| input.time) + 1.0;
        canvas_click(
            &ctx,
            &mut state,
            canvas,
            tile_rect.right_center(),
            &mut time,
        );
        assert!(state.selection_box.is_none());
        assert!(!state.is_resizing());
        assert_eq!(state.tile.width, 100.0);

        // No grip drag starts under a pending rectangle.
        let ctx = egui::Context::default();
        let mut state = plain_state();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(20.0, 20.0),
                p1: Coordinate::new(40.0, 20.0),
            })
            .unwrap();
        state.set_tool(PatternEditorTool::Select);
        state.click_tile(Coordinate::new(30.0, 20.0));
        state.click_tile(Coordinate::new(10.0, 10.0));
        let tile_rect = fitted_tile_rect(
            canvas,
            state.tile.width,
            state.tile.height,
            state.tile_zoom,
            state.tile_pan,
        );
        let grip = model_to_screen(
            tile_rect,
            state.tile.width,
            state.tile.height,
            Coordinate::new(40.0, 20.0),
        );
        let target = model_to_screen(
            tile_rect,
            state.tile.width,
            state.tile.height,
            Coordinate::new(40.0, 35.0),
        );
        let mut time = ctx.input(|input| input.time) + 1.0;
        canvas_drag_with_host(&ctx, &mut state, &host, canvas, grip, target, 5, &mut time);
        assert!(state.selection_box.is_some());
        assert!(state.grip_drag.is_none());
        assert_eq!(
            state.tile.elements()[0].endpoints().unwrap().1,
            Coordinate::new(40.0, 20.0)
        );

        // No resize drag starts under a pending rectangle.
        let ctx = egui::Context::default();
        let mut state = plain_state();
        state.set_tool(PatternEditorTool::Select);
        state.click_tile(Coordinate::new(10.0, 10.0));
        let tile_rect = fitted_tile_rect(
            canvas,
            state.tile.width,
            state.tile.height,
            state.tile_zoom,
            state.tile_pan,
        );
        let handle = tile_rect.right_center();
        let mut time = ctx.input(|input| input.time) + 1.0;
        canvas_drag_with_host(
            &ctx,
            &mut state,
            &host,
            canvas,
            handle,
            handle + egui::vec2(50.0, 0.0),
            5,
            &mut time,
        );
        assert!(state.selection_box.is_some());
        assert!(!state.is_resizing());
        assert_eq!(state.tile.width, 100.0);
    }

    #[test]
    fn drawing_highlight_is_not_a_selection() {
        let mut state = plain_state();
        draw_line(&mut state, (20.0, 20.0), (40.0, 20.0));
        assert_eq!(state.selected, vec![0]);
        state.set_tool(PatternEditorTool::Select);
        assert!(
            state.selected.is_empty(),
            "Select armed drops the highlight"
        );
        state.delete_selected();
        assert_eq!(
            state.tile.elements().len(),
            1,
            "Delete does not take the drawn line"
        );
        let mut direct = plain_state();
        draw_line(&mut direct, (20.0, 20.0), (40.0, 20.0));
        direct.set_tool(PatternEditorTool::Move);
        assert!(direct.selected.is_empty());
        assert!(direct.modify_selecting, "Move asks for objects");

        // A click that adds drops the drawing highlight first.
        let mut state = plain_state();
        draw_line(&mut state, (20.0, 20.0), (40.0, 20.0));
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(20.0, 60.0),
                p1: Coordinate::new(40.0, 60.0),
            })
            .unwrap();
        state.tool = PatternEditorTool::Select;
        assert_eq!(
            state.selected,
            vec![0],
            "the drawing highlight is still lit"
        );
        state.click_tile(Coordinate::new(30.0, 60.0));
        assert_eq!(state.selected, vec![1], "the click added only its own pick");

        // A rectangle that adds does the same.
        let mut state = plain_state();
        draw_line(&mut state, (20.0, 20.0), (40.0, 20.0));
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(20.0, 60.0),
                p1: Coordinate::new(40.0, 60.0),
            })
            .unwrap();
        state.tool = PatternEditorTool::Select;
        state.click_tile(Coordinate::new(10.0, 50.0));
        state.click_tile(Coordinate::new(50.0, 70.0));
        assert_eq!(
            state.selected,
            vec![1],
            "the rectangle added only its own picks"
        );
    }

    #[test]
    fn crossing_rectangle_picks_a_point_on_a_curved_segment_inside_it() {
        for element in [
            TileElement::Arc {
                center: Coordinate::new(50.0, 50.0),
                radius: 20.0,
                start_angle: 0.0,
                end_angle: std::f64::consts::TAU,
            },
            TileElement::Spline {
                control: [
                    Coordinate::new(10.0, 10.0),
                    Coordinate::new(30.0, 5.0),
                    Coordinate::new(70.0, 15.0),
                    Coordinate::new(90.0, 10.0),
                ],
            },
            TileElement::Sketch {
                points: vec![
                    Coordinate::new(10.0, 10.0),
                    Coordinate::new(50.0, 40.0),
                    Coordinate::new(90.0, 10.0),
                ],
            },
        ] {
            let points = element.stroke_points(0.01);
            let (a, b) = points
                .windows(2)
                .map(|pair| (pair[0], pair[1]))
                .find(|(a, b)| a.distance_to(b) > 1e-6)
                .expect("a sampled segment");
            let mid = Coordinate::new((a.x() + b.x()) / 2.0, (a.y() + b.y()) / 2.0);
            let half = (a.x() - b.x()).abs().max((a.y() - b.y()).abs()) * 0.1;
            let area = spatial_geometry::Area::new(
                Coordinate::new(mid.x() - half, mid.y() - half),
                Coordinate::new(mid.x() + half, mid.y() + half),
            );
            assert!(!area_contains(&area, &a));
            assert!(!area_contains(&area, &b));
            let pick = pick_point_in_area(&element, &area);
            assert!(
                area_contains(&area, &pick),
                "{pick:?} should be inside {area:?} for {element:?}"
            );
        }
    }

    #[test]
    fn shift_click_on_a_middle_grip_removes_the_selected_line() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let host = test_host(false);
        let canvas = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 500.0));
        let mut state = plain_state();
        state
            .tile
            .try_add(TileElement::Line {
                p0: Coordinate::new(10.0, 50.0),
                p1: Coordinate::new(90.0, 50.0),
            })
            .unwrap();
        state.clear_history();
        state.set_tool(PatternEditorTool::Select);
        state.click_tile(Coordinate::new(50.0, 50.0));
        assert_eq!(state.selected, vec![0]);
        let tile_rect = fitted_tile_rect(
            canvas,
            state.tile.width,
            state.tile.height,
            state.tile_zoom,
            state.tile_pan,
        );
        let middle = model_to_screen(
            tile_rect,
            state.tile.width,
            state.tile.height,
            Coordinate::new(50.0, 50.0),
        );
        let before = state.tile.clone();
        let mut time = ctx.input(|input| input.time) + 1.0;
        let mut frame =
            |state: &mut PatternEditorState, mut events: Vec<egui::Event>, shift: bool| {
                time += 1.0 / 60.0;
                events.insert(
                    0,
                    egui::Event::ModifiersChanged(if shift {
                        egui::Modifiers::SHIFT
                    } else {
                        egui::Modifiers::NONE
                    }),
                );
                ctx.run_ui(
                    egui::RawInput {
                        time: Some(time),
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(900.0, 600.0),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        let response = ui.allocate_rect(canvas, egui::Sense::click_and_drag());
                        state.tile_canvas(
                            ui,
                            &host,
                            canvas,
                            &response,
                            TileUnitPreference::Centimeters,
                        );
                    },
                )
                .drop_without_applying_deltas();
            };
        frame(&mut state, vec![egui::Event::PointerMoved(middle)], true);
        for pressed in [true, false] {
            frame(
                &mut state,
                vec![egui::Event::PointerButton {
                    pos: middle,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::SHIFT,
                }],
                true,
            );
        }
        assert!(
            state.selected.is_empty(),
            "Shift-click on the middle grip removes the line"
        );
        assert!(state.grip_drag.is_none(), "no grip drag started");
        assert_eq!(state.tile, before, "the line did not move");

        // A Shift drag on the same grip starts no grip drag either.
        state.click_tile(Coordinate::new(50.0, 50.0));
        assert_eq!(state.selected, vec![0]);
        let target = model_to_screen(
            tile_rect,
            state.tile.width,
            state.tile.height,
            Coordinate::new(50.0, 70.0),
        );
        frame(&mut state, vec![egui::Event::PointerMoved(middle)], true);
        frame(
            &mut state,
            vec![egui::Event::PointerButton {
                pos: middle,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::SHIFT,
            }],
            true,
        );
        for step in 1..=4 {
            frame(
                &mut state,
                vec![egui::Event::PointerMoved(
                    middle.lerp(target, step as f32 / 4.0),
                )],
                true,
            );
        }
        frame(
            &mut state,
            vec![egui::Event::PointerButton {
                pos: target,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::SHIFT,
            }],
            true,
        );
        assert!(state.grip_drag.is_none());
        assert_eq!(state.tile, before, "Shift drag does not grab the grip");
        assert_eq!(state.selected, vec![0]);
    }

    #[test]
    fn shift_drag_on_a_grip_at_a_tile_edge_does_not_resize() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let host = test_host(false);
        let canvas = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 500.0));
        let mut time = ctx.input(|input| input.time) + 1.0;
        for (grip_point, target) in [
            (Coordinate::new(0.0, 50.0), Coordinate::new(-30.0, 50.0)),
            (Coordinate::new(100.0, 50.0), Coordinate::new(130.0, 50.0)),
        ] {
            let mut state = plain_state();
            state
                .tile
                .try_add(TileElement::Line {
                    p0: Coordinate::new(0.0, 50.0),
                    p1: Coordinate::new(100.0, 50.0),
                })
                .unwrap();
            state.set_tool(PatternEditorTool::Select);
            state.click_tile(Coordinate::new(50.0, 50.0));
            assert_eq!(state.selected, vec![0]);
            let tile_rect = fitted_tile_rect(
                canvas,
                state.tile.width,
                state.tile.height,
                state.tile_zoom,
                state.tile_pan,
            );
            let from = model_to_screen(tile_rect, state.tile.width, state.tile.height, grip_point);
            let to = model_to_screen(tile_rect, state.tile.width, state.tile.height, target);
            let before = state.tile.clone();
            let mut frame = |state: &mut PatternEditorState, events: Vec<egui::Event>| {
                time += 1.0 / 60.0;
                let mut events = events;
                events.insert(0, egui::Event::ModifiersChanged(egui::Modifiers::SHIFT));
                ctx.run_ui(
                    egui::RawInput {
                        time: Some(time),
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(900.0, 600.0),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        let response = ui.allocate_rect(canvas, egui::Sense::click_and_drag());
                        state.tile_canvas(
                            ui,
                            &host,
                            canvas,
                            &response,
                            TileUnitPreference::Centimeters,
                        );
                    },
                )
                .drop_without_applying_deltas();
            };
            frame(&mut state, vec![egui::Event::PointerMoved(from)]);
            frame(
                &mut state,
                vec![egui::Event::PointerButton {
                    pos: from,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::SHIFT,
                }],
            );
            for step in 1..=4 {
                frame(
                    &mut state,
                    vec![egui::Event::PointerMoved(from.lerp(to, step as f32 / 4.0))],
                );
            }
            frame(
                &mut state,
                vec![egui::Event::PointerButton {
                    pos: to,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::SHIFT,
                }],
            );
            assert!(
                !state.is_resizing(),
                "Shift dragging {grip_point:?} must not resize the tile"
            );
            assert!(
                state.grip_drag.is_none(),
                "Shift drag must not grab {grip_point:?}"
            );
            assert_eq!(state.tile, before, "the tile is unchanged");
        }
    }

    #[test]
    fn a_select_click_on_a_resize_handle_does_not_deselect() {
        let ctx = egui::Context::default();
        let mut state = plain_state();
        draw_line(&mut state, (20.0, 20.0), (40.0, 20.0));
        state.set_tool(PatternEditorTool::Select);
        state.selected = vec![0];
        let canvas = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 500.0));
        let tile_rect = fitted_tile_rect(
            canvas,
            state.tile.width,
            state.tile.height,
            state.tile_zoom,
            state.tile_pan,
        );
        let at = tile_rect.right_center();
        assert!(hit_resize_edge(tile_rect, at).is_some());
        let mut time = 0.0;
        canvas_click(&ctx, &mut state, canvas, at, &mut time);
        assert_eq!(state.selected, vec![0]);
        assert!(
            !state.is_resizing(),
            "a click without a drag is not a resize"
        );
    }
}

#[cfg(test)]
mod export_comment_tests {
    use super::*;
    use crate::model::editor::{parse_pat_comments, parse_pat_text};

    fn test_tile() -> PatternTile {
        let mut tile = PatternTile::new_square(10.0);
        tile.try_add(TileElement::Line {
            p0: Coordinate::new(0.0, 5.0),
            p1: Coordinate::new(10.0, 5.0),
        })
        .unwrap();
        tile
    }

    #[test]
    fn export_without_comments_equals_todays_bytes() {
        let tile = test_tile();
        let today = pattern_tile_pat_text_for(
            &tile,
            "TEST",
            0.05,
            "test description",
            PatternUnit::Millimeters,
        );
        let exported = pat_text_for_export(
            &tile,
            "TEST",
            0.05,
            "test description",
            PatternUnit::Millimeters,
            None,
        );
        assert_eq!(exported.as_bytes(), today.as_bytes());
        assert!(exported.starts_with(";%UNITS=MM\n*TEST,test description\n"));
    }

    #[test]
    fn export_with_comments_reads_back_same_lines_and_comments() {
        let tile = test_tile();
        let base = pattern_tile_pat_text_for(
            &tile,
            "TEST",
            0.05,
            "test description",
            PatternUnit::Millimeters,
        );
        let text = pat_text_for_export(
            &tile,
            "TEST",
            0.05,
            "test description",
            PatternUnit::Millimeters,
            Some(";% note one\r\n;% note two"),
        );
        let parsed_base = parse_pat_text(&base);
        let parsed = parse_pat_text(&text);
        assert_eq!(parsed.patterns[0].def, parsed_base.patterns[0].def);
        assert_eq!(
            parse_pat_comments(&text),
            vec![(
                "TEST".to_owned(),
                vec![";% note one".to_owned(), ";% note two".to_owned()]
            )]
        );
    }

    #[test]
    fn inch_export_reads_back_same_millimeter_lines() {
        let tile = test_tile();
        let tolerance = 0.05;
        let original = crate::model::editor::to_fill_pattern_def(&tile, tolerance);
        let text = pattern_tile_pat_text_for(
            &tile,
            "TEST",
            tolerance,
            "test description",
            PatternUnit::Inches,
        );
        assert!(text.starts_with(";%UNITS=INCH\n"), "{text}");
        let parsed = parse_pat_text(&text);
        assert_eq!(parsed.patterns[0].unit, Some(PatternUnit::Inches));
        // The same conversion `import_session_from_text` applies.
        let back = parsed.patterns[0]
            .def
            .converted(PatternUnit::Inches, PatternUnit::Millimeters);
        assert_eq!(back.lines.len(), original.lines.len());
        for (a, b) in original.lines.iter().zip(&back.lines) {
            assert!((a.angle - b.angle).abs() < 1e-6);
            assert!(a.origin.distance_to(&b.origin) < 1e-4, "{a:?} vs {b:?}");
            assert!(a.offset.distance_to(&b.offset) < 1e-4, "{a:?} vs {b:?}");
            assert_eq!(a.dash_lengths.len(), b.dash_lengths.len());
            for (x, y) in a.dash_lengths.iter().zip(&b.dash_lengths) {
                assert!((x - y).abs() < 1e-4, "{a:?} vs {b:?}");
            }
        }
    }
}

#[cfg(test)]
mod solid_dash_text_tests {
    use super::*;

    #[test]
    fn counts_and_reasons_read_in_plain_words() {
        assert_eq!(solid_dash_text(&[]), None);
        let too_fine = ImportNote::DashesDrawnSolid {
            family_index: 0,
            reason: SolidDashReason::TooFine,
        };
        let not_exact = ImportNote::DashesDrawnSolid {
            family_index: 1,
            reason: SolidDashReason::NotExact,
        };
        assert_eq!(
            solid_dash_text(&[too_fine.clone()]).as_deref(),
            Some(
                "1 dashed line family was imported as solid lines because their dashes are too fine to edit."
            )
        );
        assert_eq!(
            solid_dash_text(&[too_fine.clone(), too_fine, not_exact]).as_deref(),
            Some(
                "2 dashed line families were imported as solid lines because their dashes are too fine to edit. 1 dashed line family was imported as solid lines because their dashes cannot be represented exactly."
            )
        );
    }
}

#[cfg(test)]
mod host_wake_tests {
    use super::*;
    use std::time::Duration;

    /// Runs one frame in the editor's own (non-root) viewport, calling `wake`,
    /// and returns the root viewport's requested repaint delay, if any.
    fn root_delay_after(events: &[HatchEvent]) -> Option<Duration> {
        let ctx = egui::Context::default();
        let editor = egui::ViewportId::from_hash_of("pattern_editor");
        let input = |id| egui::RawInput {
            viewport_id: id,
            viewports: [
                (egui::ViewportId::ROOT, egui::ViewportInfo::default()),
                (editor, egui::ViewportInfo::default()),
            ]
            .into_iter()
            .collect(),
            ..Default::default()
        };
        // Both viewports run a few frames so their first-frame repaint
        // requests are spent, as in an idle app.
        for _ in 0..3 {
            ctx.run_ui(input(egui::ViewportId::ROOT), |_| {})
                .drop_without_applying_deltas();
            ctx.run_ui(input(editor), |_| {})
                .drop_without_applying_deltas();
        }
        ctx.run_ui(input(egui::ViewportId::ROOT), |_| {})
            .drop_without_applying_deltas();
        let out = spatial_ui_kit::layout_output(
            ctx.run_ui(input(editor), |_| wake_for_events(&ctx, events)),
        );
        out.viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|v| v.repaint_delay)
    }

    /// Duplicate (and Apply, Delete...) lagged by seconds because the host
    /// drains the events in the main viewport, which nothing woke.
    #[test]
    fn events_wake_the_host_viewport_at_once() {
        assert_eq!(root_delay_after(&[HatchEvent::Close]), Some(Duration::ZERO));
    }

    #[test]
    fn no_events_leave_the_host_asleep() {
        assert_ne!(root_delay_after(&[]), Some(Duration::ZERO));
    }
}

#[cfg(test)]
mod boundary_hints_switch {
    /// SDB TASK-768: Boundary Hints is a setting, so it is the shared round
    /// switch, never a checkbox.
    #[test]
    fn boundary_hints_is_the_shared_switch() {
        // Built in pieces so the guard does not flag its own needle.
        let source = include_str!("editor.rs");
        assert!(!source.contains(&format!("checkbox(&mut self.{}", "boundary_hints")));
        // The shared settings row draws the shared switch in its control
        // column (`setting_rows::SettingRow::switch` -> `off_on_switch::switch`).
        assert!(source.contains(&format!(
            "SettingRow::new(\"Boundary Hints\").{}(",
            "switch"
        )));
    }

    /// SDB TASK-768 review: the switch sits in the value column with its label
    /// in the label column, lined up with the Line Type row below it -- and
    /// what is drawn there is the shared switch itself: its painted shapes
    /// are the ones `off_on_switch::switch` paints, not merely a row call.
    #[test]
    fn boundary_hints_switch_is_in_the_value_column_under_its_label() {
        use super::PatternEditorState;
        use egui::{Pos2, RawInput, Rect, Vec2};
        let lines: Vec<crate::model::line_pattern::LinePattern> = Vec::new();
        let mut state = PatternEditorState::default();
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 400.0));
        let mut rects = None;
        let mut reference = None;
        let mut out = None;
        for frame in 0..3u32 {
            out = Some(spatial_ui_kit::layout_output(ctx.run_ui(
                RawInput {
                    time: Some(f64::from(frame) / 60.0),
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let rows = state.preview_controls(ui, &lines);
                    rects = Some(rows);
                    // The shared switch, drawn again in this same frame, style
                    // and text scale, is what the Boundary Hints control must
                    // paint.
                    let at = egui::pos2(0.0, rows.1.bottom() + 30.0);
                    let mut child = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(Rect::from_min_size(at, rows.0.size()))
                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    );
                    let mut on = state.boundary_hints;
                    reference = Some(
                        spatial_ui_kit::off_on_switch::switch(&mut child, &mut on, "Reference")
                            .rect,
                    );
                },
            )));
        }
        let (switch, combo) = rects.expect("drawn");
        let reference = reference.expect("reference drawn");
        let out = out.expect("ran");
        let text_rect = |label: &str| -> Rect {
            fn walk(shape: &egui::Shape, label: &str, found: &mut Option<Rect>) {
                match shape {
                    egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, label, found)),
                    egui::Shape::Text(t) if t.galley.text() == label && found.is_none() => {
                        *found = Some(t.galley.rect.translate(t.pos.to_vec2()))
                    }
                    _ => {}
                }
            }
            let mut found = None;
            out.shapes
                .iter()
                .for_each(|c| walk(&c.shape, label, &mut found));
            found.unwrap_or_else(|| panic!("{label} is drawn"))
        };
        let hints = text_rect("Boundary Hints");
        let line_type = text_rect("Line Type");
        assert!(
            (switch.left() - combo.left()).abs() < 0.5,
            "switch starts where the Line Type box starts: {switch:?} vs {combo:?}"
        );
        assert!(
            hints.right() < switch.left(),
            "the label is left of the switch, in the label column"
        );
        assert!(
            (hints.left() - line_type.left()).abs() < 0.5,
            "both labels start at the label column's edge"
        );
        assert!(
            switch.top() < combo.top(),
            "Boundary Hints is the row above"
        );
        // The identity of the control: every shape painted inside the
        // Boundary Hints switch is the shared switch's, at the same size and
        // in the same colours (translated to the same origin).
        fn painted_in(output: &egui::FullOutput, rect: Rect) -> Vec<egui::Shape> {
            fn walk(shape: &egui::Shape, rect: Rect, out: &mut Vec<egui::Shape>) {
                match shape {
                    egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, rect, out)),
                    s if rect.contains_rect(s.visual_bounding_rect()) => out.push(s.clone()),
                    _ => {}
                }
            }
            let mut shapes = Vec::new();
            for clipped in &output.shapes {
                walk(&clipped.shape, rect, &mut shapes);
            }
            // From the first shape's own corner, so the row control's
            // centring is not compared as if it were the switch's size.
            if let Some(origin) = shapes.first().map(|s| s.visual_bounding_rect().min) {
                for shape in &mut shapes {
                    shape.translate(-origin.to_vec2());
                }
            }
            shapes
        }
        let drawn = painted_in(&out, switch);
        let shared = painted_in(&out, reference);
        assert_eq!(
            drawn.len(),
            shared.len(),
            "the control paints as many shapes as the switch: {drawn:?} vs {shared:?}"
        );
        for (drawn, shared) in drawn.iter().zip(&shared) {
            match (drawn, shared) {
                (egui::Shape::Rect(drawn), egui::Shape::Rect(shared)) => {
                    assert_eq!(drawn.corner_radius, shared.corner_radius, "pill ends");
                    assert_eq!(drawn.fill, shared.fill, "track fill");
                    assert_eq!(drawn.stroke, shared.stroke, "track edge");
                    // A tenth, at most, from the column's width clamp.
                    assert!((drawn.rect.size() - shared.rect.size()).length() < 0.5);
                }
                (egui::Shape::Circle(drawn), egui::Shape::Circle(shared)) => {
                    assert_eq!(drawn.fill, shared.fill, "knob fill");
                    assert_eq!(drawn.radius, shared.radius, "knob radius");
                    assert!((drawn.center.x - shared.center.x).abs() < 0.5);
                }
                (drawn, shared) => {
                    panic!("not the shared switch's shapes: {drawn:?} vs {shared:?}")
                }
            }
        }
    }
}

/// The list column's width: wider whenever the Library or the Shared section
/// is shown, since both carry the folder tree.
fn list_column_width(library: bool, shared: bool) -> f32 {
    if library || shared {
        340.0
    } else {
        spatial_ui_kit::manager_window::LIST_WIDTH
    }
}

#[cfg(test)]
mod list_column_width_tests {
    use super::list_column_width;
    use spatial_ui_kit::manager_window::LIST_WIDTH;

    #[test]
    fn library_or_shared_widens_the_list_column() {
        assert_eq!(list_column_width(false, false), LIST_WIDTH);
        assert_eq!(list_column_width(true, false), 340.0);
        assert_eq!(list_column_width(false, true), 340.0);
        assert_eq!(list_column_width(true, true), 340.0);
    }
}
