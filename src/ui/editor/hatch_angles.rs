//! Hatch Angles: what the editor does about a line whose angle a hatch cannot
//! repeat. A host turns it on with `HatchHost::hatch_angles`; without that,
//! nothing here runs and the plain Polar toggle stays.
//!
//! The rule it follows: **a line never moves without a word.** A small move is
//! made at once and named in a note beside the line. A move large enough to
//! see is only proposed, drawn dashed, until the person agrees. Either way the
//! drawn line is one Undo away.

use super::*;
use crate::model::editor::{RepeatFit, fit_lines_to_repeat, repeat_steps, to_fill_pattern_def};
use crate::model::fill::FillPatternDef;
use crate::ui::thumbnail::segments_in_square;
use spatial_ui_kit::row_button::{row_button, row_button_size};
use spatial_ui_kit::sketch::{ButtonKind, SketchFrame, sketch_button};

/// Moves under this share of the tile's shorter side are made at once; larger
/// ones are proposed first.
const QUIET_SHARE: f64 = 0.01;
/// Radius of the "!" mark on a line that cannot repeat, in points.
const MARK_RADIUS: f32 = 7.0;
const NOTE_WIDTH: f32 = 236.0;
/// Clear space between the note and its line, in points.
const NOTE_GAP: f32 = 22.0;
/// Diameter and ring radius of the Hatch Angles "i" button, in points.
const INFO_SIZE: f32 = 16.0;
const INFO_RADIUS: f32 = 7.5;
/// Width of the Hatch Angles explanation box, in points.
const HELP_WIDTH: f32 = 320.0;
/// Inner margin of the explanation box, in points.
const HELP_MARGIN: f32 = 10.0;
/// The explanation box's egui id.
const HELP_ID: &str = "pattern_editor_hatch_angles_help";

/// When a drawn line is brought to an angle that a hatch can repeat.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HatchAngles {
    /// Never. A line that cannot repeat stays red.
    Off,
    /// While drawing: the pointer is pulled to nearby angles that repeat.
    WhileDrawing,
    /// After drawing: the pointer is free, and the finished line is adjusted.
    #[default]
    AfterDrawing,
}

fn mode_id() -> egui::Id {
    egui::Id::unique("pattern_editor_hatch_angles")
}

/// The person's present choice, for a host that keeps it between runs.
pub fn hatch_angles_mode(ctx: &egui::Context) -> HatchAngles {
    ctx.data(|data| data.get_temp(mode_id()))
        .unwrap_or_default()
}

/// Sets the choice, for a host that kept it.
pub fn set_hatch_angles_mode(ctx: &egui::Context, mode: HatchAngles) {
    ctx.data_mut(|data| data.insert_temp(mode_id(), mode));
}

/// The pattern a tile makes, as the line families a hatch is made of: the ones
/// that repeat, and those of lines that cannot.
#[derive(Clone, Debug)]
pub(super) struct TrueRepeat {
    tile: PatternTile,
    tolerance_mm: f64,
    good: FillPatternDef,
    broken: FillPatternDef,
    waiting: FillPatternDef,
    lost: FillPatternDef,
}

impl TrueRepeat {
    fn new(tile: &PatternTile, tolerance_mm: f64, waiting_lines: &[bool]) -> Self {
        let red = validate_exportable(tile, tile.width, tile.height);
        let mut good = PatternTile::new_rectangular(tile.width, tile.height);
        let mut broken = PatternTile::new_rectangular(tile.width, tile.height);
        let mut waiting = PatternTile::new_rectangular(tile.width, tile.height);
        let mut lost = PatternTile::new_rectangular(tile.width, tile.height);
        for (index, element) in tile.elements().iter().enumerate() {
            if red.contains(&index) {
                if broken.try_add(element.clone()).is_ok() {
                    broken.set_style(broken.elements().len() - 1, tile.style(index));
                }
                let part = if waiting_lines.get(index).copied().unwrap_or(false) {
                    &mut waiting
                } else {
                    &mut lost
                };
                if part.try_add(element.clone()).is_ok() {
                    part.set_style(part.elements().len() - 1, tile.style(index));
                }
            } else if good.try_add(element.clone()).is_ok() {
                good.set_style(good.elements().len() - 1, tile.style(index));
            }
        }
        Self {
            good: to_fill_pattern_def(&good, tolerance_mm),
            broken: to_fill_pattern_def(&broken, tolerance_mm),
            waiting: to_fill_pattern_def(&waiting, tolerance_mm),
            lost: to_fill_pattern_def(&lost, tolerance_mm),
            tile: tile.clone(),
            tolerance_mm,
        }
    }
}

/// Segments one family may add to the preview.
const PREVIEW_SEGMENTS_PER_FAMILY: usize = 4000;
/// Length of a dot in the preview, in points.
const PREVIEW_DOT: f32 = 1.5;

/// What the note beside a line says.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct AngleNote {
    /// The line the note is about, and its angles in radians.
    index: usize,
    old_angle: f64,
    new_angle: f64,
    /// Other lines that turned with it.
    others: usize,
    /// The adjusted tile, while it waits for a yes. `None` once it is made.
    proposal: Option<PatternTile>,
    /// The lines the adjustment is for.
    targets: Vec<usize>,
}

/// Two angles in degrees with as few decimals as tell them apart, up to two.
fn angle_pair(old: f64, new: f64) -> (String, String) {
    let text = |angle: f64, places: usize| {
        let text = format!("{:.places$}", angle.to_degrees());
        // "30.0" reads as "30", and "180" is the same line as "0".
        let text = if text.contains('.') {
            text.trim_end_matches('0').trim_end_matches('.')
        } else {
            &text
        };
        format!("{}°", if text == "180" { "0" } else { text })
    };
    let (a, b) = (text(old, 1), text(new, 1));
    if a == b {
        (text(old, 2), text(new, 2))
    } else {
        (a, b)
    }
}

impl AngleNote {
    fn text(&self) -> String {
        let (old, new) = angle_pair(self.old_angle, self.new_angle);
        let mut text = match (&self.proposal, old == new) {
            (None, false) => format!("{old} became {new} so it can repeat in a hatch."),
            (None, true) => {
                format!("This {old} line turned by less than 0.01° so it can repeat in a hatch.")
            }
            (Some(_), _) => format!(
                "{old} has to become {new} to repeat in a hatch. The dashed {} it.",
                if self.others == 0 {
                    "line shows"
                } else {
                    "lines show"
                }
            ),
        };
        match (self.others, self.proposal.is_some()) {
            (0, _) => {}
            (1, false) => text.push_str(" 1 other line moved too."),
            (n, false) => text.push_str(&format!(" {n} other lines moved too.")),
            (1, true) => text.push_str(" 1 other line moves too."),
            (n, true) => text.push_str(&format!(" {n} other lines move too.")),
        }
        text
    }

    /// The buttons: the yes, then the way to keep the line as it was drawn.
    fn labels(&self) -> [String; 2] {
        let (old, new) = angle_pair(self.old_angle, self.new_angle);
        if self.proposal.is_some() {
            [format!("Use {new}"), format!("Keep {old}")]
        } else {
            ["OK".into(), "Put It Back".into()]
        }
    }
}

/// The theme's error color where the app publishes a theme: the plain one is
/// harsh on a dark background.
pub(super) fn error_ink(ui: &egui::Ui) -> egui::Color32 {
    spatial_ui_kit::interface_tokens::theme_colors(ui)
        .map_or(ui.visuals().error_fg_color, |colors| colors.error)
}

/// A small "!" at the middle of a line that cannot repeat, so that its color is
/// not the only sign.
pub(super) fn cannot_repeat_mark(
    painter: &egui::Painter,
    middle: egui::Pos2,
    ink: egui::Color32,
    surface: egui::Color32,
) {
    painter.circle(middle, MARK_RADIUS, surface, egui::Stroke::new(1.5, ink));
    painter.text(
        middle,
        egui::Align2::CENTER_CENTER,
        "!",
        egui::FontId::proportional(12.0),
        ink,
    );
}

/// Why a line had to turn, in one sentence (Chris, December 24, 2026: roof
/// pitch is what makes it clear).
const WHY: &str = "It works like roof pitch: a hatch can hold a slant only if it goes a whole number of tiles over and a whole number up. We use up to 12.";
/// The most room the roof pitch picture takes, in points. The left column is
/// short, and the note would cover the line it is about.
const PITCH_SIZE: egui::Vec2 = egui::vec2(120.0, 48.0);

/// How a line at `angle` crosses whole tiles.
fn steps_at(angle: f64, tile: (f64, f64)) -> Option<(i32, i32)> {
    repeat_steps((angle.cos(), angle.sin()), tile.0, tile.1)
}

/// "7 tiles over", "1 tile over".
fn tiles_over(over: i32) -> String {
    let over = over.abs();
    format!("{over} tile{} over", if over == 1 { "" } else { "s" })
}

/// The explanation: a picture of the slant across whole tiles, where there is
/// one line to show, and the sentence.
fn explain(ui: &mut egui::Ui, steps: Option<(i32, i32)>, tile: (f64, f64)) {
    ui.add_space(4.0);
    if let Some((over, up)) = steps {
        pitch_picture(ui, over, up, tile);
        ui.add_space(2.0);
    }
    ui.label(WHY);
}

/// The tiles a line crosses before it is back at the same spot of one, with
/// the line from corner to corner, and the two counts.
fn pitch_picture(ui: &mut egui::Ui, over: i32, up: i32, tile: (f64, f64)) {
    // A level or upright line still gets a tile to stand in.
    let (columns, rows) = (over.abs().max(1), up.max(1));
    let (wide, high) = (f64::from(columns) * tile.0, f64::from(rows) * tile.1);
    let max_pitch_width = (ui.available_width() - 60.0).clamp(16.0, PITCH_SIZE.x);
    let scale = (f64::from(max_pitch_width) / wide).min(f64::from(PITCH_SIZE.y) / high);
    let size = egui::vec2((wide * scale) as f32, (high * scale) as f32);
    let font = egui::TextStyle::Body.resolve(ui.style());
    let line = font.size + 4.0;
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), size.y.max(2.0 * line)),
        egui::Sense::hover(),
    );
    let grid = egui::Rect::from_min_size(rect.min, size);
    let faint = egui::Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color);
    let painter = ui.painter();
    for c in 0..=columns {
        let x = grid.left() + size.x * c as f32 / columns as f32;
        painter.vline(x, grid.y_range(), faint);
    }
    for row in 0..=rows {
        let y = grid.top() + size.y * row as f32 / rows as f32;
        painter.hline(grid.x_range(), y, faint);
    }
    // A line that leans left starts at the right.
    let (start, side) = if over < 0 {
        (grid.right_bottom(), -1.0)
    } else {
        (grid.left_bottom(), 1.0)
    };
    let corner = start + egui::vec2(if over == 0 { 0.0 } else { side * size.x }, 0.0);
    let end = corner - egui::vec2(0.0, if up == 0 { 0.0 } else { size.y });
    let leg = egui::Stroke::new(2.0, TILE_BOUNDARY_COLOR);
    painter.line_segment([start, corner], leg);
    painter.line_segment([corner, end], leg);
    let ink = ui.visuals().strong_text_color();
    painter.line_segment([start, end], egui::Stroke::new(2.0, ink));
    let words = ui.visuals().text_color();
    // Beside the picture, which leaves the sentence room below it.
    for (row, count) in [tiles_over(over), format!("{up} up")]
        .into_iter()
        .enumerate()
    {
        painter.text(
            grid.right_top() + egui::vec2(10.0, row as f32 * line),
            egui::Align2::LEFT_TOP,
            count,
            font.clone(),
            words,
        );
    }
}

/// One paragraph of the explanation box, with its lead words stronger and
/// the rest in the ordinary words color.
fn help_paragraph(ui: &mut egui::Ui, lead: &str, rest: &str, max_width: f32) {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = max_width;
    job.append(
        lead,
        0.0,
        egui::text::TextFormat::simple(font.clone(), ui.visuals().strong_text_color()),
    );
    job.append(
        rest,
        0.0,
        egui::text::TextFormat::simple(font, ui.visuals().text_color()),
    );
    ui.label(job);
}

/// The suggested answer: the blue of the window's own Apply, at row height.
pub(super) fn suggested_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(row_button_size(ui, label), egui::Sense::hover());
    // The kit letters this button at 20 sketch units. Scaled, so that they come
    // out at the size of the row button beside it.
    let mut plain = SketchFrame {
        origin: egui::Pos2::ZERO,
        scale: 1.0,
    };
    plain.scale = spatial_ui_kit::spacing::row_text_font(ui).size / plain.font(20.0).size;
    sketch_button(ui, &plain, rect, label, ButtonKind::Primary, true)
}

/// The one message about lines that cannot repeat, with Hatch Angles on.
/// `turn` holds the one line's angle now and the one it can take, where there
/// is just one line and it can turn.
fn red_line_text(count: usize, held: bool, turn: Option<(f64, f64)>) -> String {
    if let Some((old, new)) = turn {
        let (old, _) = angle_pair(old, new);
        return format!("The {old} line cannot repeat in a hatch.");
    }
    match (count, held) {
        (1, _) => "This line's angle cannot repeat in a hatch, and it cannot turn without breaking a joint. Move one of its ends, or draw it again.".into(),
        (n, false) => format!("{n} lines have angles that cannot repeat in a hatch."),
        (n, true) => format!("{n} lines have angles that cannot repeat in a hatch, and they cannot turn without breaking a joint. Move their ends, or draw them again."),
    }
}

/// The label of the red-line status's main button.
fn red_line_action_label(turn: Option<(f64, f64)>) -> String {
    match turn {
        Some((old, new)) => format!("Use {}", angle_pair(old, new).1),
        None => "Adjust Them".into(),
    }
}

/// What the footer shows for the red-line status, with Hatch Angles on.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct RedLineView {
    pub(super) text: String,
    pub(super) turn: Option<(f64, f64)>,
    pub(super) action: Option<String>,
    pub(super) why_angle: Option<f64>,
}

/// What the footer shows for the angle note.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct AngleNoteView {
    pub(super) text: String,
    pub(super) labels: [String; 2],
    pub(super) proposal: bool,
    pub(super) why_angle: f64,
}

impl PatternEditorState {
    /// Reads the host's switch and the person's choice, once a frame.
    pub(super) fn sync_hatch_angles(&mut self, ctx: &egui::Context, host: &dyn HatchHost) {
        let mode = host.hatch_angles().then(|| hatch_angles_mode(ctx));
        if let Some(mode) = mode {
            self.assists.angle_snap = mode == HatchAngles::WhileDrawing;
        } else {
            self.hatch_help_open = false;
        }
        self.hatch_angles = mode;
    }

    /// Called after an edit and its own undo step, with the tile from before
    /// it. Adjusts only lines that this edit drew or changed: one that was
    /// there before may be imported, or kept on purpose.
    pub(super) fn angles_after_edit(&mut self, before: &PatternTile) {
        if self.hatch_angles != Some(HatchAngles::AfterDrawing) {
            return;
        }
        let new: Vec<usize> = self
            .resize_invalid_lines
            .iter()
            .copied()
            .filter(|line| !before.elements().contains(&self.tile.elements()[*line]))
            .collect();
        self.adjust_lines(new);
    }

    /// Adjusts the lines at `targets`, or proposes to when the move would
    /// show. Where some cannot turn, the others still do.
    pub(super) fn adjust_lines(&mut self, mut targets: Vec<usize>) {
        self.drop_angle_note();
        let mut fit = fit_lines_to_repeat(&self.tile, &targets);
        if let RepeatFit::CannotFit { lines } = fit {
            targets.retain(|line| !lines.contains(line));
            self.held_lines = lines;
            fit = fit_lines_to_repeat(&self.tile, &targets);
        }
        let RepeatFit::Fitted {
            tile,
            turns,
            farthest_mm,
        } = fit
        else {
            return;
        };
        // The line just drawn or picked, else the first that turned.
        let Some(about) = turns
            .iter()
            .find(|t| self.selected.contains(&t.index))
            .or_else(|| turns.first())
        else {
            return;
        };
        let quiet = farthest_mm < QUIET_SHARE * tile.width.min(tile.height);
        self.angle_note = Some(AngleNote {
            index: about.index,
            old_angle: about.old_angle,
            new_angle: about.new_angle,
            others: turns.len() - 1,
            proposal: (!quiet).then(|| tile.clone()),
            targets,
        });
        if quiet {
            self.take_adjusted(tile);
        }
    }

    /// Puts the adjusted tile in place, as an undo step of its own.
    fn take_adjusted(&mut self, tile: PatternTile) {
        self.tile = tile;
        self.refresh_untileable_lines();
        self.continuation_ready_at = self
            .tile
            .boundary_points()
            .iter()
            .map(|point| point.is_continuation.then(Instant::now))
            .collect();
        self.record_step();
        self.sync_line_last_vertex();
    }

    /// The yes to a note: makes a proposed move, and closes the note.
    fn accept_angle_note(&mut self) {
        if let Some(note) = self.angle_note.take().filter(|n| n.proposal.is_some()) {
            // Worked out again, not taken from the note: the line type may have
            // changed since, and that change must stay.
            self.record_step();
            if let RepeatFit::Fitted { tile, .. } = fit_lines_to_repeat(&self.tile, &note.targets) {
                self.take_adjusted(tile);
            }
        }
    }

    /// Forgets the note. A proposal that was not taken leaves the line red.
    pub(super) fn drop_angle_note(&mut self) {
        self.angle_note = None;
        self.held_lines.clear();
    }

    /// Called when something else changed the tile this frame, such as a line
    /// type. "Put It Back" would undo that instead, so its note goes.
    pub(super) fn close_note_of_made_move(&mut self) {
        if self
            .angle_note
            .as_ref()
            .is_some_and(|n| n.proposal.is_none())
        {
            self.angle_note = None;
        }
    }

    /// Whether the invalid line at `index` can still be turned, so it only
    /// waits for a proposal and its yes.
    fn line_waits_for_proposal(&self, index: usize) -> bool {
        if self.hatch_angles.is_none() {
            return false;
        }
        if self
            .angle_note
            .as_ref()
            .is_some_and(|note| note.proposal.is_some() && note.targets.contains(&index))
        {
            return true;
        }
        matches!(
            fit_lines_to_repeat(&self.tile, &[index]),
            RepeatFit::Fitted { turns, .. } if turns.iter().any(|turn| turn.index == index)
        )
    }

    /// The color for a line: amber while it only waits for a proposal, and
    /// the error color when it cannot be turned at all.
    pub(super) fn line_color(
        &self,
        index: usize,
        waiting: egui::Color32,
        cannot_turn: egui::Color32,
    ) -> egui::Color32 {
        if self.line_waits_for_proposal(index) {
            waiting
        } else {
            cannot_turn
        }
    }

    /// The red-line status as data for the footer, `None` when there is no
    /// message to show.
    pub(super) fn red_line_view(&mut self) -> Option<RedLineView> {
        let count = self.resize_invalid_lines.len();
        let proposed = self
            .angle_note
            .as_ref()
            .is_some_and(|note| note.proposal.is_some());
        // A proposal says all this beside the line. Once is enough.
        if count == 0 || proposed || self.is_resizing() {
            return None;
        }
        let turn = self.turn_of_the_only_red_line();
        let held = turn.is_none()
            && (count == 1
                || self
                    .resize_invalid_lines
                    .iter()
                    .all(|line| self.held_lines.contains(line)));
        let text = red_line_text(count, held, turn);
        let action = (!held).then(|| red_line_action_label(turn));
        let why_angle = self
            .angle_note
            .as_ref()
            .map(|note| note.new_angle)
            .or(turn.map(|(_, new)| new));
        Some(RedLineView {
            text,
            turn,
            action,
            why_angle,
        })
    }

    /// The red-line status's main button: adjust the red lines, and take the
    /// proposed move when the button named the angle.
    pub(super) fn apply_red_line_action(&mut self, turn: Option<(f64, f64)>) {
        self.record_step();
        self.adjust_lines(self.resize_invalid_lines.clone());
        if turn.is_some() {
            // The button named the angle, so its click is the yes.
            self.make_proposed_move();
        }
    }

    /// The angle note as data for the footer, `None` when there is no note.
    pub(super) fn angle_note_view(&mut self) -> Option<AngleNoteView> {
        let note = self.angle_note.clone()?;
        let has_line = self
            .tile
            .elements()
            .get(note.index)
            .and_then(TileElement::endpoints)
            .is_some();
        if !has_line {
            self.angle_note = None;
            return None;
        }
        Some(AngleNoteView {
            text: note.text(),
            labels: note.labels(),
            proposal: note.proposal.is_some(),
            why_angle: note.new_angle,
        })
    }

    /// A press of the angle note's `which` button from the footer. OK on a
    /// note whose move was already made closes the note.
    pub(super) fn press_angle_note(&mut self, which: usize) {
        if which == 0
            && self
                .angle_note
                .as_ref()
                .is_some_and(|note| note.proposal.is_none())
        {
            self.drop_angle_note();
        } else {
            self.answer_angle_note(Some(which));
        }
    }

    /// The status line about red lines, and the button that adjusts them.
    pub(super) fn red_line_status(&mut self, ui: &mut egui::Ui) {
        if let Some(angle) = self.angle_note.as_ref().map(|note| note.new_angle) {
            self.show_why(ui, Some(angle));
        }
        let count = self.resize_invalid_lines.len();
        let proposed = self
            .angle_note
            .as_ref()
            .is_some_and(|note| note.proposal.is_some());
        // A proposal says all this beside the line. Once is enough.
        if count == 0 || proposed || self.is_resizing() {
            return;
        }
        let turn = self.turn_of_the_only_red_line();
        let held = turn.is_none()
            && (count == 1
                || self
                    .resize_invalid_lines
                    .iter()
                    .all(|line| self.held_lines.contains(line)));
        ui.label(
            egui::RichText::new(red_line_text(count, held, turn)).color(ui.visuals().text_color()),
        );
        ui.add_space(4.0);
        if held {
            self.why_open ^= row_button(ui, WHY_LABEL).clicked();
            if self.angle_note.is_none() {
                self.show_why(ui, None);
            }
            return;
        }
        let label = red_line_action_label(turn);
        let mut adjust = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            adjust = suggested_button(ui, &label).clicked();
            self.why_open ^= row_button(ui, WHY_LABEL).clicked();
        });
        if self.angle_note.is_none() {
            self.show_why(ui, turn.map(|(_, new)| new));
        }
        if adjust {
            self.apply_red_line_action(turn);
        }
    }

    /// The reason, while it is asked for. `angle` is the one line's new angle,
    /// where there is one to show.
    pub(super) fn show_why(&self, ui: &mut egui::Ui, angle: Option<f64>) {
        if self.why_open {
            let size = (self.tile.width, self.tile.height);
            explain(ui, angle.and_then(|a| steps_at(a, size)), size);
        }
    }

    /// The angle of the one red line, and the one it can take. `None` for
    /// several lines, or for one that cannot turn. Worked out once for each
    /// tile, since the status line asks on every frame.
    fn turn_of_the_only_red_line(&mut self) -> Option<(f64, f64)> {
        let [line] = self.resize_invalid_lines[..] else {
            return None;
        };
        if self
            .red_line_turn
            .as_ref()
            .is_none_or(|(t, _)| *t != self.tile)
        {
            let turn = match fit_lines_to_repeat(&self.tile, &[line]) {
                RepeatFit::Fitted { turns, .. } => turns
                    .iter()
                    .find(|t| t.index == line)
                    .map(|t| (t.old_angle, t.new_angle)),
                RepeatFit::CannotFit { .. } | RepeatFit::AlreadyFits => None,
            };
            self.red_line_turn = Some((self.tile.clone(), turn));
        }
        self.red_line_turn.as_ref().and_then(|(_, turn)| *turn)
    }

    /// Makes a proposed move at once, and leaves the note up to name it.
    fn make_proposed_move(&mut self) {
        let Some(mut note) = self.angle_note.clone().filter(|n| n.proposal.is_some()) else {
            return;
        };
        self.accept_angle_note();
        note.proposal = None;
        self.angle_note = Some(note);
    }

    /// The choice, under the preview's other settings: over the canvas it would
    /// cover a corner of the tile. The circled "i" after the words opens the
    /// explanation of the whole idea. Returns the "i" rect while the box is
    /// open, for the pane to show beside the drawing once its left edge is known.
    pub(super) fn hatch_angles_choice(&mut self, ui: &mut egui::Ui) -> Option<egui::Rect> {
        let Some(mode) = self.hatch_angles else {
            return None;
        };
        let mut chosen = mode;
        ui.add_space(8.0);
        let mut info_rect = egui::Rect::ZERO;
        let mut info_clicked = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.label("Hatch Angles");
            let (rect, response) =
                ui.allocate_exact_size(egui::vec2(INFO_SIZE, INFO_SIZE), egui::Sense::click());
            info_rect = rect;
            info_clicked = response.clicked();
            let color = if response.hovered() {
                ui.visuals().strong_text_color()
            } else {
                ui.visuals().text_color()
            };
            let painter = ui.painter();
            painter.circle_stroke(rect.center(), INFO_RADIUS, egui::Stroke::new(1.0, color));
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "i",
                egui::FontId::proportional(12.0),
                color,
            );
        });
        let click_elsewhere = !info_clicked && ui.input(|input| input.pointer.any_click());
        if info_clicked {
            self.hatch_help_open = !self.hatch_help_open;
            ui.ctx().request_repaint();
        } else if click_elsewhere {
            self.hatch_help_open = false;
        }
        let anchor = self.hatch_help_open.then_some(info_rect);
        ui.add_space(2.0);
        spatial_ui_kit::choice_toggle::ChoiceToggle::new(
            &mut chosen,
            &[
                (HatchAngles::Off, "Off"),
                (HatchAngles::WhileDrawing, "While I Draw"),
                (HatchAngles::AfterDrawing, "After I Draw"),
            ],
        )
        .fit_labels()
        .show(ui);
        ui.add_space(8.0);
        if chosen != mode {
            set_hatch_angles_mode(ui.ctx(), chosen);
            self.hatch_angles = Some(chosen);
            self.assists.angle_snap = chosen == HatchAngles::WhileDrawing;
        }
        anchor
    }

    /// The explanation box at the drawing's left edge, level with the circled
    /// "i", cut back to fit when the window is narrow.
    pub(super) fn show_hatch_help(
        &self,
        ctx: &egui::Context,
        anchor: egui::Rect,
        drawing_left: f32,
    ) {
        let x = drawing_left + 8.0;
        let right = ctx.content_rect().right() - 12.0;
        let width = HELP_WIDTH.min((right - x).max(2.0 * HELP_MARGIN + 40.0));
        let inner_width = (width - 2.0 * HELP_MARGIN).max(20.0);
        let pos = egui::pos2(x, anchor.top());
        // Text only, so it lets clicks and hover pass through to the drawing.
        egui::Area::new(egui::Id::unique(HELP_ID))
            .order(spatial_ui_kit::layers::Layer::Floating.order())
            .interactable(false)
            .fixed_pos(pos)
            .constrain(false)
            .show(ctx, |ui| {
                let visuals = ui.visuals().clone();
                egui::Frame::new()
                    .fill(visuals.window_fill)
                    .stroke(visuals.window_stroke)
                    .corner_radius(egui::CornerRadius::same(8))
                    .inner_margin(egui::Margin::same(HELP_MARGIN as i8))
                    .show(ui, |ui| {
                        ui.set_width(inner_width);
                        ui.label(
                            egui::RichText::new("What Hatch Angles Does")
                                .strong()
                                .color(visuals.strong_text_color()),
                        );
                        ui.add_space(6.0);
                        ui.label(
                            "A hatch is one tile, repeated. A slanted line meets itself in the next tiles only if it goes a whole number of tiles over while it goes a whole number up, like a roof pitch: 3 over and 2 up. At any other angle, a hatch cannot draw it.",
                        );
                        ui.add_space(6.0);
                        pitch_picture(ui, 3, 2, (1.0, 1.0));
                        ui.add_space(6.0);
                        help_paragraph(
                            ui,
                            "Off: ",
                            "your line stays as you drew it. If it cannot repeat, it is marked, and Apply waits until you change it.",
                            inner_width,
                        );
                        ui.add_space(4.0);
                        help_paragraph(
                            ui,
                            "While I Draw: ",
                            "your line is pulled to the nearest angle that works.",
                            inner_width,
                        );
                        ui.add_space(4.0);
                        help_paragraph(
                            ui,
                            "After I Draw: ",
                            "draw freely. The line is then turned a little, and you can put it back.",
                            inner_width,
                        );
                    });
            });
    }

    /// The preview, drawn from the hatch's own lines and not from copies of the
    /// tile. A line that cannot repeat then shows as a hatch would really draw
    /// it, missing from most of its places: amber while it only waits for a
    /// proposal, and the error color when it cannot turn at all.
    ///
    /// `cell` is where the tile itself sits on screen.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn draw_true_preview(
        &mut self,
        painter: &egui::Painter,
        rect: egui::Rect,
        cell: egui::Rect,
        inks: [egui::Color32; 2],
    ) {
        self.draw_true_preview_inks(painter, rect, cell, inks[0], inks[1], inks[1]);
    }

    /// The preview with one ink for good lines, one for lines waiting for a
    /// proposal, and one for lines that cannot turn.
    pub(super) fn draw_true_preview_inks(
        &mut self,
        painter: &egui::Painter,
        rect: egui::Rect,
        cell: egui::Rect,
        good_ink: egui::Color32,
        waiting_ink: egui::Color32,
        lost_ink: egui::Color32,
    ) {
        let tolerance = self.chord_tolerance_mm;
        let tile = self.preview_tile().clone();
        let fresh = self
            .true_repeat
            .as_ref()
            .is_some_and(|r| r.tile == tile && r.tolerance_mm == tolerance);
        if !fresh {
            let waiting_lines: Vec<bool> = (0..tile.elements().len())
                .map(|index| self.line_color(index, waiting_ink, lost_ink) == waiting_ink)
                .collect();
            self.true_repeat = Some(TrueRepeat::new(&tile, tolerance, &waiting_lines));
        }
        let Some(repeat) = &self.true_repeat else {
            return;
        };
        let points_per_mm = f64::from(cell.width()) / repeat.tile.width;
        let to_screen = |p: Coordinate| {
            egui::pos2(
                cell.left() + (p.x() * points_per_mm) as f32,
                cell.bottom() - (p.y() * points_per_mm) as f32,
            )
        };
        let corner = Coordinate::new(
            f64::from(rect.left() - cell.left()) / points_per_mm,
            f64::from(cell.bottom() - rect.bottom()) / points_per_mm,
        );
        let size = f64::from(rect.width().max(rect.height())) / points_per_mm;
        let dot = f64::from(PREVIEW_DOT) / points_per_mm;
        debug_assert_eq!(
            repeat.broken.lines.len(),
            repeat.waiting.lines.len() + repeat.lost.lines.len()
        );
        for (def, ink) in [
            (&repeat.good, good_ink),
            (&repeat.waiting, waiting_ink),
            (&repeat.lost, lost_ink),
        ] {
            let stroke = egui::Stroke::new(LINE_WIDTH, ink);
            for (a, b) in segments_in_square(def, corner, size, dot, PREVIEW_SEGMENTS_PER_FAMILY) {
                painter.line_segment([to_screen(a), to_screen(b)], stroke);
            }
        }
    }

    /// The proposed lines, dashed, over the drawn ones.
    pub(super) fn draw_angle_proposal(
        &self,
        painter: &egui::Painter,
        tile_rect: egui::Rect,
        color: egui::Color32,
    ) {
        let Some(tile) = self.angle_note.as_ref().and_then(|n| n.proposal.as_ref()) else {
            return;
        };
        for (new, old) in tile.elements().iter().zip(self.tile.elements()) {
            if let (TileElement::Line { p0, p1 }, true) = (new, new != old) {
                let at = |p| model_to_screen(tile_rect, tile.width, tile.height, p);
                painter.extend(egui::Shape::dashed_line(
                    &[at(*p0), at(*p1)],
                    egui::Stroke::new(LINE_WIDTH + 0.5, color),
                    6.0,
                    4.0,
                ));
            }
        }
    }

    /// The note beside its line, inside `canvas` and clear of the line.
    pub(super) fn show_angle_note(
        &mut self,
        ctx: &egui::Context,
        painter: &egui::Painter,
        canvas: egui::Rect,
        tile_rect: egui::Rect,
    ) {
        if self.footer_messages {
            return;
        }
        let Some(note) = self.angle_note.clone() else {
            return;
        };
        let Some((p0, p1)) = self
            .tile
            .elements()
            .get(note.index)
            .and_then(TileElement::endpoints)
        else {
            self.angle_note = None;
            return;
        };
        let at = |p| model_to_screen(tile_rect, self.tile.width, self.tile.height, p);
        let line = [at(p0), at(p1)];
        let id = egui::Id::unique("pattern_editor_angle_note");
        // Last frame's size; the first frame guesses.
        let size = ctx
            .memory(|memory| memory.area_rect(id))
            .map_or(egui::vec2(NOTE_WIDTH, 96.0), |rect| rect.size());
        let bounds = egui::Rect::from_min_max(
            canvas.min + egui::vec2(8.0, self.tile_fit_top_inset + 8.0),
            canvas.max - egui::vec2(8.0, 44.0),
        );
        let card = note_place(line, size, bounds);
        let ink = ctx.global_style().visuals.warn_fg_color;
        let toward = line[0].lerp(line[1], 0.5);
        let edge = card.clamp(toward);
        if !card.contains(toward) {
            // Up to the "!" mark, where the line has one.
            let stop = if note.proposal.is_some() {
                toward + (edge - toward).normalized() * MARK_RADIUS
            } else {
                toward
            };
            painter.line_segment([edge, stop], egui::Stroke::new(1.0, ink));
        }
        let mut pressed = None;
        egui::Area::new(id)
            .order(spatial_ui_kit::layers::Layer::Floating.order())
            .fixed_pos(card.min)
            .show(ctx, |ui| {
                let visuals = ui.visuals().clone();
                egui::Frame::new()
                    .fill(visuals.window_fill)
                    .stroke(egui::Stroke::new(1.0, ink))
                    .corner_radius(egui::CornerRadius::same(8))
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(NOTE_WIDTH - 22.0);
                        ui.label(
                            egui::RichText::new(note.text()).color(visuals.strong_text_color()),
                        );
                        ui.add_space(4.0);
                        let labels = note.labels();
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            if suggested_button(ui, &labels[0]).clicked() {
                                pressed = Some(0);
                            }
                            if row_button(ui, &labels[1]).clicked() {
                                pressed = Some(1);
                            }
                            if row_button(ui, WHY_LABEL).clicked() {
                                self.why_open = !self.why_open;
                                ui.ctx().request_repaint();
                            }
                        });
                    });
            });
        self.answer_angle_note(pressed);
    }

    /// Acts on the note's button `pressed`, if any.
    fn answer_angle_note(&mut self, pressed: Option<usize>) {
        let proposed = self
            .angle_note
            .as_ref()
            .is_some_and(|note| note.proposal.is_some());
        match pressed {
            Some(0) => self.accept_angle_note(),
            Some(_) if proposed => self.drop_angle_note(),
            // The adjustment is the last step, since any other action closes
            // the note. A running Line keeps its points and picks up the
            // restored end.
            Some(_) => {
                let run = (self.tool == PatternEditorTool::Line && self.pending_points.len() >= 2)
                    .then(|| (self.pending_points.clone(), self.pending_start_free));
                self.undo();
                if let Some((points, start_free)) = run
                    && self.tool == PatternEditorTool::Line
                    && self.pending_points.is_empty()
                {
                    self.pending_points = points;
                    self.pending_start_free = start_free;
                    self.sync_line_last_vertex();
                }
            }
            None => {}
        }
    }
}

/// Whether the segment comes within `card`.
fn crosses(card: egui::Rect, [a, b]: [egui::Pos2; 2]) -> bool {
    // The part of the segment between each pair of sides, narrowed twice.
    let (mut from, mut to) = (0.0_f32, 1.0_f32);
    for (start, step, low, high) in [
        (a.x, b.x - a.x, card.left(), card.right()),
        (a.y, b.y - a.y, card.top(), card.bottom()),
    ] {
        if step.abs() < 1e-6 {
            if start < low || start > high {
                return false;
            }
        } else {
            let (p, q) = ((low - start) / step, (high - start) / step);
            from = from.max(p.min(q));
            to = to.min(p.max(q));
        }
    }
    from <= to
}

/// Where the note goes: above its line, else below, else beside it, else in
/// the first corner the line leaves free. Always inside `bounds`.
fn note_place(line: [egui::Pos2; 2], size: egui::Vec2, bounds: egui::Rect) -> egui::Rect {
    let around = egui::Rect::from_two_pos(line[0], line[1]);
    let center = around.center();
    let spots = [
        egui::pos2(center.x - size.x / 2.0, around.top() - NOTE_GAP - size.y),
        egui::pos2(center.x - size.x / 2.0, around.bottom() + NOTE_GAP),
        egui::pos2(around.right() + NOTE_GAP, center.y - size.y / 2.0),
        egui::pos2(around.left() - NOTE_GAP - size.x, center.y - size.y / 2.0),
        bounds.right_bottom(),
        bounds.left_top(),
        bounds.right_top(),
        bounds.left_bottom(),
    ];
    let inside = |min: egui::Pos2| {
        let most = (bounds.max - size).max(bounds.min);
        egui::Rect::from_min_size(min.clamp(bounds.min, most), size)
    };
    spots
        .into_iter()
        .map(inside)
        .find(|card| !crosses(card.expand(2.0), line))
        .unwrap_or_else(|| inside(spots[2]))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Host {
        on: bool,
    }

    impl HatchHost for Host {
        fn theme(&self) -> crate::ui::HatchTheme {
            crate::ui::HatchTheme::from_visuals(&egui::Visuals::dark())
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
        fn hatch_angles(&self) -> bool {
            self.on
        }
    }

    fn state(mode: Option<HatchAngles>) -> PatternEditorState {
        let mut state = PatternEditorState::default();
        state.assists.object_snap = false;
        state.assists.angle_snap = false;
        state.hatch_angles = mode;
        state
    }

    fn draw(state: &mut PatternEditorState, from: (f64, f64), to: (f64, f64)) {
        state.set_tool(PatternEditorTool::Line);
        state.click_tile(Coordinate::new(from.0, from.1));
        state.click_tile(Coordinate::new(to.0, to.1));
    }

    /// 30 degrees, 80 mm long, on a 100 mm tile: the fit moves it 0.18 mm.
    const THIRTY: ((f64, f64), (f64, f64)) = ((10.0, 10.0), (79.282_032_302_755, 50.0));
    /// The fit moves this one more than one percent of the tile.
    const FAR: ((f64, f64), (f64, f64)) = ((5.0, 10.0), (95.0, 13.6));

    fn run_frame(
        ctx: &egui::Context,
        state: &mut PatternEditorState,
        on: bool,
        time: f64,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run_ui(
            egui::RawInput {
                time: Some(time),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 700.0),
                )),
                events,
                ..Default::default()
            },
            |ui| {
                state.show(ui, &Host { on }, TileUnitPreference::Centimeters);
            },
        )
    }

    fn all_text(out: &egui::FullOutput) -> String {
        fn text(shape: &egui::Shape, all: &mut String) {
            match shape {
                egui::Shape::Text(t) => {
                    all.push_str(t.galley.text());
                    all.push('\n');
                }
                egui::Shape::Vec(v) => v.iter().for_each(|s| text(s, all)),
                _ => {}
            }
        }
        let mut all = String::new();
        out.shapes.iter().for_each(|s| text(&s.shape, &mut all));
        all
    }

    fn frame(
        ctx: &egui::Context,
        state: &mut PatternEditorState,
        on: bool,
        at: Vec<egui::Event>,
    ) -> String {
        // Later than any earlier frame: input time never goes back.
        let time = ctx.input(|input| input.time) + 1.0;
        let out = run_frame(ctx, state, on, time, at);
        let all = all_text(&out);
        out.drop_without_applying_deltas();
        all
    }

    /// The circled "i": its center, ring color, and ring radius.
    fn info_circle(out: &egui::FullOutput) -> Option<(egui::Pos2, egui::Color32, f32)> {
        fn find(shape: &egui::Shape) -> Option<(egui::Pos2, egui::Color32, f32)> {
            match shape {
                egui::Shape::Circle(circle)
                    if (circle.stroke.width - 1.0).abs() < 0.01
                        && (circle.radius - INFO_RADIUS).abs() < 0.01
                        && circle.center.x < 240.0 =>
                {
                    Some((circle.center, circle.stroke.color, circle.radius))
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(find),
                _ => None,
            }
        }
        out.shapes.iter().find_map(|s| find(&s.shape))
    }

    /// The ink and rect of the one text `label`.
    fn text_ink_rect(out: &egui::FullOutput, label: &str) -> Option<(egui::Color32, egui::Rect)> {
        fn find(shape: &egui::Shape, label: &str) -> Option<(egui::Color32, egui::Rect)> {
            match shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    let mut ink = text.galley.job.sections.first()?.format.color;
                    if ink == egui::Color32::PLACEHOLDER {
                        ink = text.fallback_color;
                    }
                    if let Some(over) = text.override_text_color {
                        ink = over;
                    }
                    let rect = text.galley.rect.translate(text.pos.to_vec2());
                    Some((ink, rect))
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| find(s, label)),
                _ => None,
            }
        }
        out.shapes.iter().find_map(|s| find(&s.shape, label))
    }

    fn click_at(
        ctx: &egui::Context,
        state: &mut PatternEditorState,
        on: bool,
        time: &mut f64,
        pos: egui::Pos2,
    ) {
        *time += 1.0 / 60.0;
        run_frame(ctx, state, on, *time, vec![egui::Event::PointerMoved(pos)])
            .drop_without_applying_deltas();
        for pressed in [true, false] {
            *time += 1.0 / 60.0;
            run_frame(
                ctx,
                state,
                on,
                *time,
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

    fn press_escape(ctx: &egui::Context, state: &mut PatternEditorState, on: bool, time: &mut f64) {
        for pressed in [true, false] {
            *time += 1.0 / 60.0;
            run_frame(
                ctx,
                state,
                on,
                *time,
                vec![egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: Some(egui::Key::Escape),
                    pressed,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            )
            .drop_without_applying_deltas();
        }
    }

    #[test]
    fn a_small_move_is_made_and_named_and_one_undo_brings_the_drawn_line_back() {
        let mut state = state(Some(HatchAngles::AfterDrawing));
        draw(&mut state, THIRTY.0, THIRTY.1);
        assert!(state.resize_invalid_lines.is_empty());
        let note = state.angle_note.clone().unwrap();
        assert_eq!(note.text(), "30° became 29.7° so it can repeat in a hatch.");
        assert_eq!(note.labels(), ["OK", "Put It Back"]);
        let fitted = state.tile.clone();

        assert!(state.undo());
        assert_eq!(
            state.tile.elements()[0],
            TileElement::Line {
                p0: Coordinate::new(THIRTY.0.0, THIRTY.0.1),
                p1: Coordinate::new(THIRTY.1.0, THIRTY.1.1),
            }
        );
        assert_eq!(state.resize_invalid_lines, vec![0], "red, as it was drawn");
        assert_eq!(state.angle_note, None);
        assert!(state.redo());
        assert_eq!(state.tile, fitted);
        assert!(!state.can_redo(), "redo adds no step of its own");
        assert!(state.undo() && state.undo());
        assert!(state.tile.elements().is_empty());
        assert!(!state.can_undo());
    }

    #[test]
    fn a_move_that_shows_waits_for_a_yes() {
        let mut state = state(Some(HatchAngles::AfterDrawing));
        draw(&mut state, FAR.0, FAR.1);
        let drawn = state.tile.clone();
        assert_eq!(state.resize_invalid_lines, vec![0]);
        let note = state.angle_note.clone().unwrap();
        assert!(note.proposal.is_some());
        assert_eq!(
            note.text(),
            "2.3° has to become 0° to repeat in a hatch. The dashed line shows it."
        );
        assert_eq!(note.labels(), ["Use 0°", "Keep 2.3°"]);

        // Leaving it changes nothing.
        let mut left = state.clone();
        left.drop_angle_note();
        assert_eq!(left.tile, drawn);

        // A line type picked meanwhile is kept.
        let style = LinePattern {
            name: "Mine".into(),
            ..LinePattern::continuous()
        };
        state.tile.set_style(0, style.clone());
        state.accept_angle_note();
        assert!(state.resize_invalid_lines.is_empty());
        assert_ne!(state.tile.elements(), drawn.elements());
        assert_eq!(state.tile.style(0), style);
        assert!(state.undo());
        assert_eq!(state.tile.elements(), drawn.elements());
        assert_eq!(state.tile.style(0), style, "the pick is a step of its own");
    }

    #[test]
    fn without_the_switch_or_with_another_choice_nothing_moves() {
        for mode in [
            None,
            Some(HatchAngles::Off),
            Some(HatchAngles::WhileDrawing),
        ] {
            let mut state = state(mode);
            draw(&mut state, THIRTY.0, THIRTY.1);
            assert_eq!(state.resize_invalid_lines, vec![0], "{mode:?}");
            assert_eq!(state.angle_note, None);
        }
    }

    #[test]
    fn a_drawing_made_click_by_click_ends_with_no_red_line() {
        // Two uprights and three slanted lines that meet at a free point.
        let mut state = state(Some(HatchAngles::AfterDrawing));
        state.tile = PatternTile::new_rectangular(100.0, 178.0);
        state.clear_history();
        state.assists.object_snap = true;
        state.mm_per_px = 0.2;
        let p = (36.6, 74.76);
        for (a, b) in [
            ((18.0, 0.0), (18.0, 178.0)),
            ((82.2, 0.0), (82.2, 178.0)),
            ((18.0, 178.0), p),
            ((82.2, 178.0), p),
            ((18.0, 0.0), p),
        ] {
            draw(&mut state, a, b);
            if state
                .angle_note
                .as_ref()
                .is_some_and(|n| n.proposal.is_some())
            {
                state.accept_angle_note();
            }
            assert!(state.resize_invalid_lines.is_empty());
        }
        assert_eq!(state.tile.elements().len(), 5);
        let end = |i: usize| state.tile.elements()[i].endpoints().unwrap().1;
        assert_eq!(end(2), end(3));
        assert_eq!(end(2), end(4));
    }

    #[test]
    fn a_line_run_follows_the_line_after_hatch_angles_moves_or_puts_it_back() {
        let next_segment = |state: &mut PatternEditorState, from: Coordinate, name: &str| {
            state.click_tile(Coordinate::new(from.x(), 90.0));
            assert_eq!(state.tile.elements().len(), 2, "{name}");
            let (start, _) = state.tile.elements()[1].endpoints().unwrap();
            assert!(
                start.distance_to(&from) < 1e-6,
                "{name}: {start:?} vs {from:?}"
            );
        };

        // Put It Back restores the line and keeps the run going.
        {
            let mut state = state(Some(HatchAngles::AfterDrawing));
            state.set_tool(PatternEditorTool::Line);
            state.click_tile(Coordinate::new(THIRTY.0.0, THIRTY.0.1));
            state.click_tile(Coordinate::new(THIRTY.1.0, THIRTY.1.1));
            let (_, turned_end) = state.tile.elements()[0].endpoints().unwrap();
            assert!(
                state
                    .pending_points
                    .last()
                    .is_some_and(|last| last.distance_to(&turned_end) < 1e-9)
            );
            state.answer_angle_note(Some(1));
            assert_eq!(state.tool, PatternEditorTool::Line);
            assert_eq!(state.pending_points.len(), 2, "the run keeps going");
            let (_, restored_end) = state.tile.elements()[0].endpoints().unwrap();
            assert!(restored_end.distance_to(&Coordinate::new(THIRTY.1.0, THIRTY.1.1)) < 1e-9);
            assert!(
                state
                    .pending_points
                    .last()
                    .is_some_and(|last| last.distance_to(&restored_end) < 1e-9)
            );
            next_segment(&mut state, restored_end, "after Put It Back");
        }

        // Accepting a proposed move continues from the turned end.
        {
            let mut state = state(Some(HatchAngles::AfterDrawing));
            state.set_tool(PatternEditorTool::Line);
            state.click_tile(Coordinate::new(FAR.0.0, FAR.0.1));
            state.click_tile(Coordinate::new(FAR.1.0, FAR.1.1));
            assert!(
                state
                    .angle_note
                    .as_ref()
                    .is_some_and(|note| note.proposal.is_some())
            );
            state.answer_angle_note(Some(0));
            let (_, moved_end) = state.tile.elements()[0].endpoints().unwrap();
            assert!(
                state
                    .pending_points
                    .last()
                    .is_some_and(|last| last.distance_to(&moved_end) < 1e-9)
            );
            next_segment(&mut state, moved_end, "after Use");
        }

        // The red-line button also continues from the moved end.
        {
            let mut state = state(Some(HatchAngles::AfterDrawing));
            state.set_tool(PatternEditorTool::Line);
            state.click_tile(Coordinate::new(FAR.0.0, FAR.0.1));
            state.click_tile(Coordinate::new(FAR.1.0, FAR.1.1));
            state.answer_angle_note(Some(1));
            assert_eq!(state.tool, PatternEditorTool::Line);
            let turn = state.turn_of_the_only_red_line();
            assert!(turn.is_some());
            state.apply_red_line_action(turn);
            let (_, action_end) = state.tile.elements()[0].endpoints().unwrap();
            assert!(
                state
                    .pending_points
                    .last()
                    .is_some_and(|last| last.distance_to(&action_end) < 1e-9)
            );
            next_segment(&mut state, action_end, "after the red-line button");
        }
    }

    #[test]
    fn a_line_held_at_both_ends_says_so() {
        let mut state = state(Some(HatchAngles::AfterDrawing));
        for (x, y) in [(20.0, 20.0), (71.0, 52.3)] {
            state
                .tile
                .try_add(TileElement::Point {
                    at: Coordinate::new(x, y),
                })
                .unwrap();
        }
        state.record_step();
        draw(&mut state, (20.0, 20.0), (71.0, 52.3));
        assert_eq!(state.held_lines, vec![2]);
        assert_eq!(state.angle_note, None);
        let ctx = egui::Context::default();
        let shown = frame(&ctx, &mut state, true, vec![]);
        assert!(shown.contains("cannot turn without"), "{shown}");
        assert!(!shown.contains("Adjust") && !shown.contains("Use "));
        // It still says so later, when no adjustment has just been tried.
        state.cancel_pending_element();
        state.click_tile(Coordinate::new(40.0, 90.0));
        assert!(state.held_lines.is_empty(), "line numbers may change now");
        state.cancel_pending_element();
        let shown = frame(&ctx, &mut state, true, vec![]);
        assert!(shown.contains("cannot turn without"), "{shown}");
        assert!(!shown.contains("Adjust") && !shown.contains("Use "));
    }

    /// What `draw` leaves at `index`, when nothing moved it.
    fn as_drawn(state: &PatternEditorState, index: usize, line: ((f64, f64), (f64, f64))) -> bool {
        let at = |p: (f64, f64)| Coordinate::new(p.0, p.1);
        state.tile.elements()[index].endpoints() == Some((at(line.0), at(line.1)))
    }

    #[test]
    fn a_line_that_was_kept_or_undone_stays_when_another_is_drawn() {
        let other = ((20.0, 60.0), (70.0, 88.9));
        // Kept as drawn, from a proposal.
        let mut kept = state(Some(HatchAngles::AfterDrawing));
        draw(&mut kept, FAR.0, FAR.1);
        kept.answer_angle_note(Some(1));
        // Brought back by Undo.
        let mut undone = state(Some(HatchAngles::AfterDrawing));
        draw(&mut undone, THIRTY.0, THIRTY.1);
        undone.undo();
        // There from the start, as in an imported pattern.
        let mut imported = state(None);
        draw(&mut imported, THIRTY.0, THIRTY.1);
        imported.hatch_angles = Some(HatchAngles::AfterDrawing);
        for (mut state, first) in [(kept, FAR), (undone, THIRTY), (imported, THIRTY)] {
            assert!(as_drawn(&state, 0, first));
            draw(&mut state, other.0, other.1);
            assert!(as_drawn(&state, 0, first), "the first line stays");
            assert_eq!(state.resize_invalid_lines, vec![0], "the new one repeats");
            let note = state.angle_note.clone().unwrap();
            assert_eq!((note.index, note.others), (1, 0));
            assert!(state.undo());
            assert!(as_drawn(&state, 0, first) && as_drawn(&state, 1, other));
        }
    }

    #[test]
    fn a_yes_to_one_line_leaves_a_kept_one_alone() {
        let mut state = state(Some(HatchAngles::AfterDrawing));
        draw(&mut state, FAR.0, FAR.1);
        state.answer_angle_note(Some(1));
        assert_eq!(angle_of_the_turn(&mut state), "2.3° 0°");
        draw(&mut state, (5.0, 40.0), (95.0, 44.2));
        assert!(state.angle_note.as_ref().unwrap().proposal.is_some());
        state.answer_angle_note(Some(0));
        assert!(as_drawn(&state, 0, FAR));
        assert_eq!(state.resize_invalid_lines, vec![0]);
        // The one red line is now another one.
        state.selected = vec![0];
        state.delete_selected();
        draw(&mut state, THIRTY.0, THIRTY.1);
        state.undo();
        assert_eq!(angle_of_the_turn(&mut state), "30° 29.7°");
    }

    fn angle_of_the_turn(state: &mut PatternEditorState) -> String {
        let (old, new) = state.turn_of_the_only_red_line().unwrap();
        let (old, new) = angle_pair(old, new);
        format!("{old} {new}")
    }

    #[test]
    fn a_new_line_joined_to_a_kept_one_waits_for_the_button() {
        let mut state = state(Some(HatchAngles::AfterDrawing));
        draw(&mut state, THIRTY.0, THIRTY.1);
        state.undo();
        draw(&mut state, THIRTY.1, (31.0, 83.0));
        assert_eq!(state.resize_invalid_lines, vec![0, 1]);
        assert_eq!(state.angle_note, None);
        assert!(state.held_lines.is_empty());
        let ctx = egui::Context::default();
        let shown = frame(&ctx, &mut state, true, vec![]);
        assert!(shown.contains("2 lines have angles") && shown.contains("Adjust Them"));
        state.adjust_lines(vec![0, 1]);
        assert_eq!(state.angle_note.as_ref().unwrap().others, 1);
        state.accept_angle_note();
        assert!(state.resize_invalid_lines.is_empty());
    }

    #[test]
    fn a_line_that_cannot_turn_does_not_hold_the_others_back() {
        let mut state = state(None);
        draw(&mut state, (20.0, 20.0), (71.0, 52.3));
        draw(&mut state, (20.0, 60.0), (70.0, 88.9));
        for (x, y) in [(20.0, 20.0), (71.0, 52.3)] {
            let at = Coordinate::new(x, y);
            state.tile.try_add(TileElement::Point { at }).unwrap();
        }
        state.record_step();
        state.hatch_angles = Some(HatchAngles::Off);
        state.adjust_lines(vec![0, 1]);
        state.accept_angle_note();
        assert_eq!(state.resize_invalid_lines, vec![0]);
    }

    #[test]
    fn a_drag_closes_a_note_whose_line_numbers_it_changes() {
        let mut state = state(Some(HatchAngles::Off));
        draw(&mut state, FAR.0, FAR.1);
        draw(&mut state, (10.0, 50.0), (60.0, 100.0));
        state.adjust_lines(vec![0]);
        assert!(state.angle_note.is_some());
        let from = Coordinate::new(FAR.1.0, FAR.1.1);
        state.grip_drag = Some(GripDrag {
            index: 0,
            kind: GripKind::End,
            original: state.tile.elements()[0].clone(),
            from,
            to: Coordinate::new(90.0, 20.0),
        });
        state.finish_grip_drag();
        assert_eq!(state.angle_note, None);
    }

    #[test]
    fn the_next_action_closes_the_note() {
        let mut state = state(Some(HatchAngles::AfterDrawing));
        draw(&mut state, THIRTY.0, THIRTY.1);
        state.cancel_pending_element();
        state.click_tile(Coordinate::new(20.0, 80.0));
        assert_eq!(state.angle_note, None);
        draw(&mut state, FAR.0, FAR.1);
        assert!(state.angle_note.is_some());
        state.delete_selected();
        assert_eq!(state.angle_note, None);
    }

    #[test]
    fn a_dragged_end_is_adjusted_too() {
        let mut state = state(Some(HatchAngles::AfterDrawing));
        draw(&mut state, (10.0, 10.0), (60.0, 60.0));
        assert_eq!(state.angle_note, None, "45 degrees repeats as drawn");
        let from = Coordinate::new(60.0, 60.0);
        state.grip_drag = Some(GripDrag {
            index: 0,
            kind: GripKind::End,
            original: state.tile.elements()[0].clone(),
            from,
            to: Coordinate::new(THIRTY.1.0, THIRTY.1.1),
        });
        state.finish_grip_drag();
        assert!(state.resize_invalid_lines.is_empty());
        assert!(state.angle_note.is_some());
    }

    #[test]
    fn the_window_shows_the_choice_the_note_and_one_red_line_message() {
        let ctx = egui::Context::default();
        let mut state = state(None);
        for _ in 0..3 {
            frame(&ctx, &mut state, true, vec![]);
        }
        let shown = frame(&ctx, &mut state, true, vec![]);
        for word in ["Hatch Angles", "While I Draw", "After I Draw", "OSNAP"] {
            assert!(shown.contains(word), "{word} in {shown}");
        }
        assert!(!shown.contains("POLAR"));
        assert_eq!(state.hatch_angles, Some(HatchAngles::AfterDrawing));

        state.assists.object_snap = false;
        draw(&mut state, THIRTY.0, THIRTY.1);
        frame(&ctx, &mut state, true, vec![]);
        let shown = frame(&ctx, &mut state, true, vec![]);
        assert!(shown.contains("30° became 29.7°"), "{shown}");
        assert!(!shown.contains("cannot repeat"));

        state.undo();
        let shown = frame(&ctx, &mut state, true, vec![]);
        assert_eq!(shown.matches("cannot repeat").count(), 1, "{shown}");
        assert!(shown.contains("The 30° line cannot repeat in a hatch."));
        assert!(shown.contains("Use 29.7°") && !shown.contains("exported"));

        // The host says no: the plain Polar toggle and the old message.
        let shown = frame(&ctx, &mut state, false, vec![]);
        assert!(shown.contains("POLAR") && shown.contains("exported"));
        assert!(!shown.contains("Hatch Angles") && !shown.contains("Use 29.7°"));
    }

    #[test]
    fn a_selected_waiting_line_keeps_its_highlight_around_an_amber_core() {
        let ctx = egui::Context::default();
        let mut warn = egui::Color32::PLACEHOLDER;
        let mut red = egui::Color32::PLACEHOLDER;
        let mut state = state(Some(HatchAngles::AfterDrawing));
        draw(&mut state, THIRTY.0, THIRTY.1);
        state.undo();
        state.selected = vec![0];
        let mut strokes = |on: bool| {
            let out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(900.0, 700.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    warn = ui.visuals().warn_fg_color;
                    red = error_ink(ui);
                    state.show(ui, &Host { on }, TileUnitPreference::Centimeters);
                },
            );
            let mut seen = (0, 0, 0);
            for shape in &out.shapes {
                if let egui::Shape::LineSegment { stroke, points } = &shape.shape {
                    // The canvas only: the preview is in the left column.
                    if points[0].x < PREVIEW_COLUMN_WIDTH + 14.0 {
                        continue;
                    }
                    seen.0 += usize::from(stroke.color == warn);
                    seen.1 += usize::from(stroke.color == red);
                    seen.2 += usize::from(stroke.width == LINE_WIDTH + 3.0);
                }
            }
            out.drop_without_applying_deltas();
            seen
        };
        // The waiting line is amber, with the wide highlight and the line
        // drawn again on top of it.
        assert_eq!(strokes(true), (2, 0, 1));
        // With the switch off: the plain error color, as before, and no extra.
        assert_eq!(strokes(false), (0, 0, 0));
    }

    #[test]
    fn a_waiting_line_is_amber_and_a_line_that_cannot_turn_stays_red() {
        let ctx = egui::Context::default();
        let mut warn = egui::Color32::PLACEHOLDER;
        let mut red = egui::Color32::PLACEHOLDER;
        let mut counts =
            |state: &mut PatternEditorState| -> (usize, usize, usize, usize, usize, usize) {
                let out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(900.0, 700.0),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        warn = ui.visuals().warn_fg_color;
                        red = error_ink(ui);
                        state.show(ui, &Host { on: true }, TileUnitPreference::Centimeters);
                    },
                );
                fn walk(shape: &egui::Shape, f: &mut dyn FnMut(&egui::Shape)) {
                    f(shape);
                    if let egui::Shape::Vec(shapes) = shape {
                        for shape in shapes {
                            walk(shape, f);
                        }
                    }
                }
                let mut seen = [0usize; 6];
                for clipped in &out.shapes {
                    walk(&clipped.shape, &mut |shape| match shape {
                        egui::Shape::LineSegment { stroke, points } => {
                            let preview = points[0].x < PREVIEW_COLUMN_WIDTH + 14.0;
                            let slot = if preview { 2 } else { 0 };
                            if stroke.color == warn {
                                seen[slot] += 1;
                            } else if stroke.color == red {
                                seen[slot + 1] += 1;
                            }
                        }
                        egui::Shape::Circle(circle) if (circle.stroke.width - 1.5).abs() < 0.01 => {
                            if circle.stroke.color == warn {
                                seen[4] += 1;
                            } else if circle.stroke.color == red {
                                seen[5] += 1;
                            }
                        }
                        _ => {}
                    });
                }
                out.drop_without_applying_deltas();
                (seen[0], seen[1], seen[2], seen[3], seen[4], seen[5])
            };

        let mut waiting = state(Some(HatchAngles::AfterDrawing));
        draw(&mut waiting, THIRTY.0, THIRTY.1);
        waiting.undo();
        waiting.selected.clear();
        let seen = counts(&mut waiting);
        assert!(
            seen.0 > 0 && seen.2 > 0,
            "amber drawing and preview: {seen:?}"
        );
        assert!(seen.4 > 0, "amber ! mark: {seen:?}");
        assert_eq!((seen.1, seen.3, seen.5), (0, 0, 0), "{seen:?}");

        let mut held = state(Some(HatchAngles::AfterDrawing));
        for (x, y) in [(20.0, 20.0), (71.0, 52.3)] {
            held.tile
                .try_add(TileElement::Point {
                    at: Coordinate::new(x, y),
                })
                .unwrap();
        }
        held.record_step();
        draw(&mut held, (20.0, 20.0), (71.0, 52.3));
        assert_eq!(held.held_lines, vec![2]);
        held.selected.clear();
        let seen = counts(&mut held);
        assert!(
            seen.1 > 0 && seen.3 > 0,
            "red drawing and preview: {seen:?}"
        );
        assert!(seen.5 > 0, "red ! mark: {seen:?}");
        assert_eq!((seen.0, seen.2, seen.4), (0, 0, 0), "{seen:?}");
    }

    #[test]
    fn the_second_button_keeps_the_line_as_it_was_drawn() {
        let drawn = |to: (f64, f64)| (Coordinate::new(10.0, 10.0), Coordinate::new(to.0, to.1));
        let mut state = state(Some(HatchAngles::AfterDrawing));
        draw(&mut state, THIRTY.0, THIRTY.1);
        state.answer_angle_note(Some(1));
        assert_eq!(state.tile.elements()[0].endpoints(), Some(drawn(THIRTY.1)));
        assert_eq!(state.angle_note, None);
        assert_eq!(state.resize_invalid_lines, vec![0]);
        assert!(state.undo());
        draw(&mut state, (10.0, 10.0), (95.0, 13.4));
        state.answer_angle_note(Some(1));
        assert_eq!(
            state.tile.elements()[0].endpoints(),
            Some(drawn((95.0, 13.4)))
        );
        assert_eq!(state.angle_note, None);
        state.answer_angle_note(None);
        assert_eq!(state.tile.elements().len(), 1);
    }

    #[test]
    fn a_button_that_names_the_angle_makes_even_a_large_move_at_once() {
        let mut state = state(Some(HatchAngles::AfterDrawing));
        draw(&mut state, FAR.0, FAR.1);
        state.answer_angle_note(Some(1));
        let (old, new) = state.turn_of_the_only_red_line().unwrap();
        assert_eq!(angle_pair(old, new), ("2.3°".into(), "0°".into()));
        state.adjust_lines(vec![0]);
        state.make_proposed_move();
        assert!(state.resize_invalid_lines.is_empty());
        let note = state.angle_note.clone().unwrap();
        assert_eq!(note.text(), "2.3° became 0° so it can repeat in a hatch.");
        // And back again with the note's other button.
        state.answer_angle_note(Some(1));
        assert!(as_drawn(&state, 0, FAR));
        assert!(state.turn_of_the_only_red_line().is_some());
        // Two red lines have no single angle to name.
        draw(&mut state, FAR.1, (31.0, 83.0));
        assert_eq!(state.resize_invalid_lines.len(), 2);
        assert_eq!(state.turn_of_the_only_red_line(), None);
    }

    #[test]
    fn put_it_back_never_undoes_a_line_type_picked_since() {
        let ctx = egui::Context::default();
        let mut state = state(Some(HatchAngles::AfterDrawing));
        draw(&mut state, THIRTY.0, THIRTY.1);
        frame(&ctx, &mut state, true, vec![]);
        assert!(state.angle_note.is_some());
        let style = LinePattern {
            name: "Mine".into(),
            ..LinePattern::continuous()
        };
        state.tile.set_style(0, style);
        frame(&ctx, &mut state, true, vec![]);
        assert_eq!(state.angle_note, None);
    }

    #[test]
    fn a_new_choice_is_kept_for_the_next_pattern() {
        let ctx = egui::Context::default();
        set_hatch_angles_mode(&ctx, HatchAngles::WhileDrawing);
        let mut state = state(None);
        frame(&ctx, &mut state, true, vec![]);
        assert_eq!(state.hatch_angles, Some(HatchAngles::WhileDrawing));
        assert!(state.assists.angle_snap);
    }

    #[test]
    fn the_suggested_button_is_lettered_like_the_row_button_and_fits_its_label() {
        let ctx = egui::Context::default();
        let mut rect = egui::Rect::NOTHING;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            rect = suggested_button(ui, "Adjust Them").rect;
            row_button(ui, "Adjust Them");
        });
        out.textures_delta.clear();
        let texts: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.visual_bounding_rect()),
                _ => None,
            })
            .collect();
        assert_eq!(texts.len(), 2);
        assert!(
            (texts[0].width() - texts[1].width()).abs() < 1.0,
            "{texts:?}"
        );
        assert!(rect.contains_rect(texts[0]));
    }

    /// The preview's segments at each of `spots`, in tiles across and up from
    /// the drawn one: whether the middle of the only line shows there.
    fn shown_at(state: &mut PatternEditorState, spots: &[(f64, f64)]) -> Vec<bool> {
        let ctx = egui::Context::default();
        // 40 points to a 100 mm tile, with the drawn one in the middle.
        let rect = egui::Rect::from_min_size(egui::pos2(50.0, 30.0), egui::vec2(200.0, 180.0));
        let cell = egui::Rect::from_center_size(rect.center(), egui::vec2(40.0, 40.0));
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let inks = [egui::Color32::WHITE, egui::Color32::RED];
            state.draw_true_preview(ui.painter(), rect, cell, inks);
        });
        out.textures_delta.clear();
        let (a, b) = state.tile.elements()[0].endpoints().unwrap();
        spots
            .iter()
            .map(|(across, up)| {
                let at = egui::pos2(
                    cell.left() + (((a.x() + b.x()) / 200.0 + across) * 40.0) as f32,
                    cell.bottom() - (((a.y() + b.y()) / 200.0 + up) * 40.0) as f32,
                );
                out.shapes.iter().any(|s| match &s.shape {
                    egui::Shape::LineSegment { points: [p, q], .. } => {
                        let along = *q - *p;
                        let t = ((at - *p).dot(along) / along.length_sq()).clamp(0.0, 1.0);
                        (*p + along * t).distance(at) < 0.1
                    }
                    _ => false,
                })
            })
            .collect()
    }

    #[test]
    fn the_preview_repeats_a_line_only_where_a_hatch_would() {
        let spots = [(0.0, 0.0), (1.0, 0.0), (-2.0, 0.0), (0.0, 1.0), (1.0, -1.0)];
        let mut state = state(Some(HatchAngles::AfterDrawing));
        draw(&mut state, THIRTY.0, THIRTY.1);
        assert_eq!(shown_at(&mut state, &spots), [true; 5], "it was adjusted");
        state.undo();
        assert_eq!(
            shown_at(&mut state, &spots),
            [true, true, true, false, false],
            "as drawn it cannot repeat: one row of it, and no more"
        );
        state.redo();
        assert_eq!(shown_at(&mut state, &spots), [true; 5]);
    }

    #[test]
    fn the_window_marks_a_line_that_cannot_repeat_in_the_preview_too() {
        let ctx = egui::Context::default();
        let mut state = state(Some(HatchAngles::AfterDrawing));
        draw(&mut state, THIRTY.0, THIRTY.1);
        frame(&ctx, &mut state, true, vec![]);
        let repeat = state.true_repeat.clone().unwrap();
        assert_eq!((repeat.good.lines.len(), repeat.broken.lines.len()), (1, 0));
        state.undo();
        frame(&ctx, &mut state, true, vec![]);
        let repeat = state.true_repeat.clone().unwrap();
        assert_eq!((repeat.good.lines.len(), repeat.broken.lines.len()), (0, 1));
        // Not used, and so not worked out, with the switch off.
        state.true_repeat = None;
        frame(&ctx, &mut state, false, vec![]);
        assert!(state.true_repeat.is_none());
    }

    #[test]
    fn why_opens_the_roof_pitch_and_stays_open_for_the_next_line() {
        let ctx = egui::Context::default();
        let mut state = state(Some(HatchAngles::AfterDrawing));
        draw(&mut state, THIRTY.0, THIRTY.1);
        frame(&ctx, &mut state, true, vec![]);
        let shown = frame(&ctx, &mut state, true, vec![]);
        assert!(shown.contains("Why?") && !shown.contains("roof pitch"));
        state.why_open = true;
        let shown = frame(&ctx, &mut state, true, vec![]);
        for word in ["roof pitch", "7 tiles over", "4 up"] {
            assert_eq!(shown.matches(word).count(), 1, "{word} in {shown}");
        }
        // Beside the message, for the line as it was drawn.
        state.undo();
        let shown = frame(&ctx, &mut state, true, vec![]);
        assert!(shown.contains("7 tiles over") && shown.contains("Use 29.7°"));
        // A note for one line, and a message about another: one reason.
        let mut two = state.clone();
        draw(&mut two, (20.0, 60.0), (70.0, 88.9));
        assert!(two.angle_note.is_some() && !two.resize_invalid_lines.is_empty());
        frame(&ctx, &mut two, true, vec![]);
        let shown = frame(&ctx, &mut two, true, vec![]);
        assert_eq!(shown.matches("roof pitch").count(), 1, "{shown}");
        // Two lines have no single picture, but the same sentence.
        draw(&mut state, THIRTY.1, (31.0, 83.0));
        let shown = frame(&ctx, &mut state, true, vec![]);
        assert!(shown.contains("roof pitch") && !shown.contains("over\n"));
    }

    fn run_frame_canvas_sized(
        ctx: &egui::Context,
        state: &mut PatternEditorState,
        on: bool,
        time: f64,
        width: f32,
    ) -> (egui::FullOutput, egui::Rect) {
        let mut canvas = egui::Rect::ZERO;
        let out = ctx.run_ui(
            egui::RawInput {
                time: Some(time),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 700.0),
                )),
                ..Default::default()
            },
            |ui| {
                let (_, rect) = state.show(ui, &Host { on }, TileUnitPreference::Centimeters);
                canvas = rect;
            },
        );
        (out, canvas)
    }

    fn run_frame_canvas(
        ctx: &egui::Context,
        state: &mut PatternEditorState,
        on: bool,
        time: f64,
    ) -> (egui::FullOutput, egui::Rect) {
        run_frame_canvas_sized(ctx, state, on, time, 900.0)
    }

    #[test]
    fn the_hatch_angles_info_circle_is_there_with_each_choice_and_with_a_message() {
        for mode in [
            HatchAngles::Off,
            HatchAngles::WhileDrawing,
            HatchAngles::AfterDrawing,
        ] {
            let ctx = egui::Context::default();
            let mut state = state(Some(mode));
            let mut time = ctx.input(|input| input.time) + 1.0;
            let mut base_ink = egui::Color32::PLACEHOLDER;
            let mut words_ink = egui::Color32::PLACEHOLDER;
            let mut center = egui::Pos2::ZERO;
            for _ in 0..2 {
                time += 1.0 / 60.0;
                let out = run_frame(&ctx, &mut state, true, time, vec![]);
                let text = all_text(&out);
                let (circle_center, ink, radius) =
                    info_circle(&out).expect("the circled i is there");
                base_ink = ink;
                center = circle_center;
                words_ink = text_ink_rect(&out, "Hatch Angles")
                    .expect("the words are drawn")
                    .0;
                assert_eq!(radius, INFO_RADIUS);
                assert!(text.contains("Hatch Angles"), "{mode:?}: {text}");
                assert!(!text.contains("What Hatch Angles Does"), "{mode:?}");
                out.drop_without_applying_deltas();
            }
            assert_eq!(base_ink, words_ink, "{mode:?}: the ring is the words' ink");
            // Under the mouse the ring is brighter.
            let mut hover_ink = base_ink;
            for _ in 0..2 {
                time += 1.0 / 60.0;
                let out = run_frame(
                    &ctx,
                    &mut state,
                    true,
                    time,
                    vec![egui::Event::PointerMoved(center)],
                );
                hover_ink = info_circle(&out).expect("the circled i is still there").1;
                out.drop_without_applying_deltas();
            }
            let luma = |c: egui::Color32| u32::from(c.r()) + u32::from(c.g()) + u32::from(c.b());
            assert!(
                luma(hover_ink) > luma(base_ink),
                "{mode:?}: {hover_ink:?} should be brighter than {base_ink:?}"
            );
        }

        // With a message under it, the circled i is still there.
        let ctx = egui::Context::default();
        let mut state = state(Some(HatchAngles::AfterDrawing));
        draw(&mut state, THIRTY.0, THIRTY.1);
        let mut time = ctx.input(|input| input.time) + 1.0;
        let mut shown = String::new();
        let mut has_circle = false;
        for _ in 0..2 {
            time += 1.0 / 60.0;
            let out = run_frame(&ctx, &mut state, true, time, vec![]);
            shown = all_text(&out);
            has_circle = info_circle(&out).is_some();
            out.drop_without_applying_deltas();
        }
        assert!(shown.contains("30° became 29.7°"), "{shown}");
        assert!(has_circle, "the circled i stays with a message showing");
    }

    #[test]
    fn the_hatch_angles_info_box_opens_and_closes_three_ways() {
        let ctx = egui::Context::default();
        let mut state = state(Some(HatchAngles::Off));
        state.set_tool(PatternEditorTool::Line);
        state.selected = vec![0];
        let mut time = ctx.input(|input| input.time) + 1.0;
        let mut icon = None;
        let mut canvas_closed = egui::Rect::ZERO;
        for _ in 0..2 {
            time += 1.0 / 60.0;
            let (out, canvas) = run_frame_canvas(&ctx, &mut state, true, time);
            icon = info_circle(&out).map(|(center, _, _)| center);
            out.drop_without_applying_deltas();
            canvas_closed = canvas;
        }
        let icon = icon.expect("the circled i is there");
        assert!(!state.hatch_help_open);

        // A click opens it at the drawing's left edge plus 8, level with the
        // circled i, and nothing else moves.
        click_at(&ctx, &mut state, true, &mut time, icon);
        let mut opened = String::new();
        let mut canvas_open = egui::Rect::ZERO;
        for _ in 0..2 {
            time += 1.0 / 60.0;
            let (out, canvas) = run_frame_canvas(&ctx, &mut state, true, time);
            opened = all_text(&out);
            out.drop_without_applying_deltas();
            canvas_open = canvas;
        }
        assert!(state.hatch_help_open);
        for words in [
            "What Hatch Angles Does",
            "A hatch is one tile, repeated. A slanted line meets itself in the next tiles only if it goes a whole number of tiles over while it goes a whole number up, like a roof pitch: 3 over and 2 up. At any other angle, a hatch cannot draw it.",
            "Off: your line stays as you drew it. If it cannot repeat, it is marked, and Apply waits until you change it.",
            "While I Draw: your line is pulled to the nearest angle that works.",
            "After I Draw: draw freely. The line is then turned a little, and you can put it back.",
        ] {
            assert!(opened.contains(words), "{words} in {opened}");
        }
        let help = ctx
            .memory(|memory| memory.area_rect(egui::Id::unique(HELP_ID)))
            .expect("the box has an area");
        assert!(
            (help.width() - HELP_WIDTH).abs() <= 8.0,
            "the box is about 320 wide: {help:?}"
        );
        assert!(
            (help.left() - (canvas_closed.left() + 8.0)).abs() <= 1.0,
            "the box starts at the drawing's left edge plus 8: {help:?} vs {canvas_closed:?}"
        );
        assert!(
            help.left() > canvas_closed.left(),
            "the whole left column stays visible: {help:?} vs {canvas_closed:?}"
        );
        assert!(
            (help.top() - (icon.y - INFO_SIZE / 2.0)).abs() <= 2.0,
            "the box is at the height of the i: {help:?} vs {icon:?}"
        );
        assert!(
            help.right() <= ctx.content_rect().right() + 0.5,
            "the box fits in the window: {help:?}"
        );
        assert_eq!(canvas_closed, canvas_open, "opening the box moves nothing");

        // Another click on the circle closes it.
        click_at(&ctx, &mut state, true, &mut time, icon);
        assert!(!state.hatch_help_open);
        time += 1.0 / 60.0;
        let out = run_frame(&ctx, &mut state, true, time, vec![]);
        let shown = all_text(&out);
        out.drop_without_applying_deltas();
        assert!(!shown.contains("What Hatch Angles Does"));

        // A click elsewhere closes it.
        click_at(&ctx, &mut state, true, &mut time, icon);
        assert!(state.hatch_help_open);
        click_at(&ctx, &mut state, true, &mut time, egui::pos2(20.0, 650.0));
        assert!(!state.hatch_help_open);
        time += 1.0 / 60.0;
        let out = run_frame(&ctx, &mut state, true, time, vec![]);
        let shown = all_text(&out);
        out.drop_without_applying_deltas();
        assert!(!shown.contains("What Hatch Angles Does"));

        // Esc closes it and does nothing else.
        click_at(&ctx, &mut state, true, &mut time, icon);
        assert!(state.hatch_help_open);
        press_escape(&ctx, &mut state, true, &mut time);
        assert!(!state.hatch_help_open);
        assert_eq!(state.tool, PatternEditorTool::Line, "Esc left the tool");
        assert_eq!(state.selected, vec![0], "Esc left the selection");
        time += 1.0 / 60.0;
        let out = run_frame(&ctx, &mut state, true, time, vec![]);
        let shown = all_text(&out);
        out.drop_without_applying_deltas();
        assert!(!shown.contains("What Hatch Angles Does"));
    }

    #[test]
    fn the_info_box_is_cut_back_to_fit_a_narrow_window() {
        let ctx = egui::Context::default();
        let mut state = state(Some(HatchAngles::Off));
        state.hatch_help_open = true;
        let mut time = ctx.input(|input| input.time) + 1.0;
        let width = 360.0;
        let mut canvas = egui::Rect::ZERO;
        for _ in 0..2 {
            time += 1.0 / 60.0;
            let (out, rect) = run_frame_canvas_sized(&ctx, &mut state, true, time, width);
            canvas = rect;
            out.drop_without_applying_deltas();
        }
        let help = ctx
            .memory(|memory| memory.area_rect(egui::Id::unique(HELP_ID)))
            .expect("the box has an area");
        assert!(
            (help.left() - (canvas.left() + 8.0)).abs() <= 1.0,
            "starts at the drawing's left edge plus 8: {help:?} vs {canvas:?}"
        );
        assert!(
            help.width() < HELP_WIDTH - 1.0,
            "cut back from the full width: {help:?}"
        );
        assert!(
            help.right() <= width - 7.0,
            "the box stays inside the narrow window: {help:?}"
        );
        assert!(help.left() > canvas.left(), "left column stays visible");
    }

    #[test]
    fn without_hatch_angles_the_info_circle_and_box_never_show() {
        let ctx = egui::Context::default();
        let mut state = state(None);
        state.hatch_help_open = true;
        state.set_tool(PatternEditorTool::Line);
        let mut time = ctx.input(|input| input.time) + 1.0;
        for _ in 0..2 {
            time += 1.0 / 60.0;
            let out = run_frame(&ctx, &mut state, false, time, vec![]);
            let shown = all_text(&out);
            assert!(!shown.contains("Hatch Angles"), "{shown}");
            assert!(!shown.contains("What Hatch Angles Does"), "{shown}");
            assert!(info_circle(&out).is_none());
            out.drop_without_applying_deltas();
        }
        assert!(!state.hatch_help_open, "the switch clears any open box");
        assert_eq!(state.tool, PatternEditorTool::Line);
    }

    #[test]
    fn a_move_or_mirror_of_several_lines_gives_one_message_for_all() {
        let slanted = |y: f64| TileElement::Line {
            p0: Coordinate::new(10.0, y),
            p1: Coordinate::new(79.282_032_302_755, y + 40.0),
        };
        for tool in [PatternEditorTool::Move, PatternEditorTool::Mirror] {
            let mut state = state(Some(HatchAngles::AfterDrawing));
            state.tile = PatternTile::new_square(100.0);
            state.tile.try_add(slanted(10.0)).unwrap();
            state.tile.try_add(slanted(60.0)).unwrap();
            state.clear_history();
            state.selected = vec![0, 1];
            state.set_tool(tool);
            match tool {
                PatternEditorTool::Move => {
                    state.click_tile(Coordinate::new(0.0, 0.0));
                    state.click_tile(Coordinate::new(2.0, 2.0));
                }
                PatternEditorTool::Mirror => {
                    state.click_tile(Coordinate::new(50.0, 0.0));
                    state.click_tile(Coordinate::new(50.0, 100.0));
                    state.answer_mirror(true);
                }
                _ => unreachable!(),
            }
            let note = state.angle_note.clone().expect("one note for all lines");
            assert_eq!(note.others, 1, "{tool:?}");
            let text = note.text();
            assert!(text.contains("1 other line"), "{tool:?}: {text}");
        }
    }

    #[test]
    fn the_roof_pitch_picture_leans_as_the_line_does() {
        let ends_of = |over: i32, up: i32| {
            let ctx = egui::Context::default();
            let mut ink = egui::Color32::PLACEHOLDER;
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                ink = ui.visuals().strong_text_color();
                pitch_picture(ui, over, up, (100.0, 50.0));
            });
            out.textures_delta.clear();
            out.shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::LineSegment {
                        points: [a, b],
                        stroke,
                    } if stroke.color == ink => Some(*b - *a),
                    _ => None,
                })
                .unwrap()
        };
        let right = ends_of(3, 2);
        assert!(right.x > 0.0 && right.y < 0.0, "up, on screen, is less");
        // To scale: three tiles of 100 over, two of 50 up.
        assert!((right.x / -right.y - 3.0).abs() < 1e-3);
        let left = ends_of(-3, 2);
        assert!((left.x + right.x).abs() < 1e-3 && (left.y - right.y).abs() < 1e-3);
        assert_eq!(ends_of(1, 0).y, 0.0);
        assert_eq!(ends_of(0, 1).x, 0.0);
        assert_eq!(tiles_over(-1), "1 tile over");
        assert_eq!(tiles_over(-7), "7 tiles over");
    }

    #[test]
    fn angles_show_as_few_decimals_as_tell_them_apart() {
        let pair = |a: f64, b: f64| {
            let (a, b) = angle_pair(a.to_radians(), b.to_radians());
            format!("{a} {b}")
        };
        assert_eq!(pair(30.0, 29.745), "30° 29.7°");
        assert_eq!(pair(30.01, 30.04), "30.01° 30.04°");
        assert_eq!(pair(100.0, 90.0), "100° 90°");
        assert_eq!(pair(179.99, 2.0), "0° 2°");
        assert_eq!(pair(45.0, 45.001), "45° 45°");
    }

    #[test]
    fn a_segment_crosses_a_card_only_where_they_meet() {
        let card = egui::Rect::from_min_max(egui::pos2(10.0, 10.0), egui::pos2(20.0, 20.0));
        let seg = |a: f32, b: f32, c: f32, d: f32| [egui::pos2(a, b), egui::pos2(c, d)];
        assert!(crosses(card, seg(0.0, 0.0, 30.0, 30.0)));
        assert!(crosses(card, seg(12.0, 12.0, 14.0, 13.0)), "all inside");
        assert!(crosses(card, seg(15.0, 0.0, 15.0, 30.0)), "upright");
        assert!(!crosses(card, seg(0.0, 15.0, 5.0, 15.0)), "stops short");
        assert!(!crosses(card, seg(25.0, 0.0, 25.0, 30.0)));
        // The box around it covers the card's corner, and it passes by.
        assert!(!crosses(card, seg(0.0, 18.0, 18.0, 0.0)));
    }

    #[test]
    fn the_note_keeps_clear_of_its_line_and_inside_the_canvas() {
        let bounds = egui::Rect::from_min_size(egui::pos2(100.0, 100.0), egui::vec2(600.0, 500.0));
        let size = egui::vec2(236.0, 96.0);
        for (a, b) in [
            ((300.0, 400.0), (500.0, 350.0)),
            ((300.0, 110.0), (500.0, 180.0)),
            ((350.0, 110.0), (360.0, 590.0)),
            ((690.0, 110.0), (680.0, 590.0)),
        ] {
            let line = [egui::pos2(a.0, a.1), egui::pos2(b.0, b.1)];
            let card = note_place(line, size, bounds);
            assert!(bounds.contains_rect(card), "{card:?}");
            assert!(!crosses(card, line), "{card:?} on {line:?}");
        }
        // A long slant leaves a corner free for a tall note, whichever way it
        // leans.
        let tall = egui::vec2(236.0, 230.0);
        for (a, b) in [
            ((150.0, 450.0), (560.0, 220.0)),
            ((150.0, 220.0), (560.0, 450.0)),
        ] {
            let line = [egui::pos2(a.0, a.1), egui::pos2(b.0, b.1)];
            let card = note_place(line, tall, bounds);
            assert!(
                bounds.contains_rect(card) && !crosses(card, line),
                "{card:?}"
            );
        }
        // Too small for the note: still no panic.
        note_place(
            [bounds.min, bounds.max],
            size,
            egui::Rect::from_min_size(bounds.min, egui::vec2(50.0, 20.0)),
        );
    }
}
