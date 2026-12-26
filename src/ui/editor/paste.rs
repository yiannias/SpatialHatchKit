use std::{f64::consts::TAU, sync::Arc, time::Instant};

use crate::model::editor::{BOUNDARY_EPSILON_MM, SvgShapes, clip::clip_to_tile};

use super::{
    BOUNDARY_DOT_COLOR, BOUNDARY_DOT_DELAY, Coordinate, LINE_WIDTH, PatternEditorState,
    PatternEditorTool, PatternTile, TileElement, TileUnitPreference, draw_element, fitted_tile_rect,
    model_to_screen,
};

const REQUEST_KEY: &str = "hatch_kit_pattern_editor_paste_request";
const VIEWPORT_KEY: &str = "hatch_kit_pattern_editor_paste_viewport";
const REQUEST_LIFETIME_PASSES: u64 = 2;
const MIN_TILE_SIDE_MM: f64 = 0.01;
const MAX_TILE_SIDE_MM: f64 = 100_000.0;
const MAX_TILE_ASPECT: f64 = 1_000.0;
pub(super) const READ_ONLY: &str = "This pattern cannot be edited. The shapes were not pasted.";
pub(super) const RESULT_PREFIX: &str = "Pasted shapes.";
pub(super) const TILE_SIZE_MESSAGE: &str =
    "Tile sides must be between 0.01 and 100,000 mm. The longer side can be at most 1,000 times the shorter side.";

pub(super) fn valid_tile_size(width: f64, height: f64) -> bool {
    let allowed = MIN_TILE_SIDE_MM..=MAX_TILE_SIDE_MM;
    allowed.contains(&width)
        && allowed.contains(&height)
        && width.max(height) <= width.min(height) * MAX_TILE_ASPECT
}

#[derive(Clone, Copy)]
struct EditorRender {
    viewport: egui::ViewportId,
    frame: u64,
    session: u64,
}

#[derive(Clone)]
struct PendingPaste {
    contents: PasteRequest,
    viewport: egui::ViewportId,
    pass: u64,
    during_editor: Option<EditorRender>,
    session: Option<u64>,
}

#[derive(Clone)]
pub(super) enum PasteRequest {
    Host(Arc<Vec<TileElement>>),
    ClipboardShapes(Arc<Vec<TileElement>>),
    Svg(Arc<SvgShapes>),
}

impl PasteRequest {
    pub fn is_host_request(&self) -> bool {
        matches!(self, Self::Host(_))
    }
}

/// Hands shapes to the open editor for placement on its next frame.
///
/// Coordinates are tile millimeters, with Y up and (0, 0) on the pointer.
/// The latest nonempty request wins, including calls made while the editor draws.
/// For native clipboard content with no text or image, such as AutoCAD objects,
/// the host handles Ctrl+V and calls this function with the shapes.
pub fn paste_into_tile(ctx: &egui::Context, shapes: Vec<TileElement>) {
    if !shapes.is_empty() {
        queue_request(ctx, PasteRequest::Host(Arc::new(shapes)));
    }
}

pub(super) fn queue_clipboard_shapes(ctx: &egui::Context, shapes: Vec<TileElement>) {
    if !shapes.is_empty() {
        queue_request(ctx, PasteRequest::ClipboardShapes(Arc::new(shapes)));
    }
}

pub(super) fn queue_svg(ctx: &egui::Context, shapes: SvgShapes) {
    queue_request(ctx, PasteRequest::Svg(Arc::new(shapes)));
}

pub(super) fn has_request(ctx: &egui::Context) -> bool {
    ctx.data(|data| data.get_temp::<PendingPaste>(egui::Id::unique(REQUEST_KEY)).is_some())
}

fn host_request_id(viewport: egui::ViewportId) -> egui::Id {
    egui::Id::unique(("hatch_editor_host_paste_time", viewport))
}

pub(super) fn host_request_time(ctx: &egui::Context) -> Option<f64> {
    let id = host_request_id(ctx.viewport_id());
    ctx.data(|data| data.get_temp(id))
}

fn queue_request(ctx: &egui::Context, contents: PasteRequest) {
    let viewport = ctx.viewport_id();
    let frame = ctx.cumulative_frame_nr();
    let pass = ctx.cumulative_pass_nr();
    let is_host = contents.is_host_request();
    let repaint = ctx.data_mut(|data| {
        let key = egui::Id::unique(REQUEST_KEY);
        if !is_host && data.get_temp::<PendingPaste>(key).is_some() {
            return None;
        }
        let editor = data.get_temp::<EditorRender>(egui::Id::unique(VIEWPORT_KEY));
        data.insert_temp(key, PendingPaste {
            contents,
            viewport,
            pass,
            during_editor: editor.filter(|editor| editor.viewport == viewport && editor.frame == frame),
            session: editor.map(|editor| editor.session),
        });
        Some(editor.map_or(viewport, |editor| editor.viewport))
    });
    if let Some(viewport) = repaint {
        ctx.request_repaint_of(viewport);
    }
}

pub(super) fn take_request(ctx: &egui::Context, session: u64) -> Option<PasteRequest> {
    let render = EditorRender { viewport: ctx.viewport_id(), frame: ctx.cumulative_frame_nr(), session };
    // The guard window starts when the request is taken, not when it was
    // queued: a host request can wait several frames for the editor.
    let taken_at = ctx.input(|input| input.time);
    let request = ctx.data_mut(|data| {
        let viewport_key = egui::Id::unique(VIEWPORT_KEY);
        if data.get_temp::<EditorRender>(viewport_key).is_some_and(|last| {
            last.viewport == render.viewport && last.frame == render.frame
        }) {
            // A second layout pass must not pick up a request posted by a
            // host callback during the first pass.
            return None;
        }
        data.insert_temp(viewport_key, render);
        let id = egui::Id::unique(REQUEST_KEY);
        let request = data.get_temp::<PendingPaste>(id);
        data.remove::<PendingPaste>(id);
        if request.as_ref().is_some_and(|pending| pending.contents.is_host_request()) {
            data.insert_temp(host_request_id(render.viewport), taken_at);
        }
        request
    })?;
    if request.session.is_some_and(|target| target != session) {
        return None;
    }
    let elapsed = ctx.cumulative_pass_nr_for(request.viewport).saturating_sub(request.pass);
    // Layout passes in the editor's own frame still leave callbacks one
    // chance to reach that editor on the next frame.
    let next_editor_frame = request.during_editor.is_some_and(|posted| {
        posted.viewport == render.viewport && posted.frame.saturating_add(1) == render.frame
    });
    (elapsed < REQUEST_LIFETIME_PASSES || next_editor_frame).then_some(request.contents)
}

pub(super) fn clear_request(ctx: &egui::Context) {
    ctx.data_mut(|data| {
        data.remove::<PendingPaste>(egui::Id::unique(REQUEST_KEY));
        data.remove::<EditorRender>(egui::Id::unique(VIEWPORT_KEY));
    });
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Bounds {
    pub min: Coordinate,
    pub max: Coordinate,
}

impl Bounds {
    pub fn of(element: &TileElement) -> Option<Self> {
        let finite = |p: Coordinate| p.x().is_finite() && p.y().is_finite();
        if let TileElement::Spline { control } = element
            && !control.iter().copied().all(finite)
        {
            return None;
        }
        let samples = element.boundary_check_samples();
        let first = *samples.first()?;
        let mut bounds = Self { min: first, max: first };
        for point in samples {
            if !finite(point) {
                return None;
            }
            bounds = bounds.union(Self { min: point, max: point });
        }
        Some(bounds)
    }

    fn union(self, other: Self) -> Self {
        Self {
            min: Coordinate::new(self.min.x().min(other.min.x()), self.min.y().min(other.min.y())),
            max: Coordinate::new(self.max.x().max(other.max.x()), self.max.y().max(other.max.y())),
        }
    }

    fn size(self) -> (f64, f64) {
        (self.max.x() - self.min.x(), self.max.y() - self.min.y())
    }

    fn scaled(self, factor: f64) -> Self {
        let scale = |p: Coordinate| Coordinate::new(p.x() * factor, p.y() * factor);
        Self { min: scale(self.min), max: scale(self.max) }
    }

    fn crosses_tile(self, at: Coordinate, width: f64, height: f64) -> bool {
        let eps = BOUNDARY_EPSILON_MM;
        self.min.x() + at.x() < -eps
            || self.min.y() + at.y() < -eps
            || self.max.x() + at.x() > width + eps
            || self.max.y() + at.y() > height + eps
    }
}

#[derive(Clone, Debug)]
struct PasteShape {
    element: TileElement,
    bounds: Bounds,
    curve_preview: Option<Vec<Coordinate>>,
}

impl PasteShape {
    fn new(mut element: TileElement) -> Option<Self> {
        if let TileElement::Arc { radius, start_angle, end_angle, .. } = &mut element {
            let sweep = *end_angle - *start_angle;
            if !radius.is_finite() || *radius <= 0.0 || !sweep.is_finite() {
                return None;
            }
            if sweep <= 0.0 || sweep > TAU {
                // The clipper expects a forward interval. Wrapped and full
                // circles still use the tile model's counterclockwise sweep.
                let sweep = if sweep <= 0.0 { sweep.rem_euclid(TAU) } else { TAU };
                *start_angle = start_angle.rem_euclid(TAU);
                *end_angle = *start_angle + if sweep == 0.0 { TAU } else { sweep };
            }
        }
        let bounds = Bounds::of(&element)?;
        Some(Self { element, bounds, curve_preview: None })
    }

    fn prepare_preview(&mut self) {
        if matches!(&self.element, TileElement::Arc { .. } | TileElement::Spline { .. }) {
            let (w, h) = self.bounds.size();
            self.curve_preview = Some(self.element.stroke_points_with_limits(w.max(h) / 512.0, 256, 8));
        }
    }

    fn scale(&mut self, factor: f64) {
        let scale = |p: Coordinate| Coordinate::new(p.x() * factor, p.y() * factor);
        match &mut self.element {
            TileElement::Line { p0, p1 } => {
                *p0 = scale(*p0);
                *p1 = scale(*p1);
            }
            TileElement::Arc { center, radius, .. } => {
                *center = scale(*center);
                *radius *= factor;
            }
            TileElement::Spline { control } => *control = control.map(scale),
            TileElement::Sketch { points } => points.iter_mut().for_each(|point| *point = scale(*point)),
            TileElement::Point { at } => *at = scale(*at),
        }
        self.bounds = self.bounds.scaled(factor);
    }

    fn draw(&self, painter: &egui::Painter, rect: egui::Rect, w: f64, h: f64, color: egui::Color32) {
        if let Some(points) = &self.curve_preview {
            let points = points.iter().map(|point| model_to_screen(rect, w, h, *point)).collect();
            painter.add(egui::Shape::line(points, egui::Stroke::new(LINE_WIDTH, color)));
        } else {
            draw_element(painter, rect, w, h, &self.element, color);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Stage {
    ChooseSize,
    Place,
    GrowTo { width: f64, height: f64, fit_pending: bool },
}

#[derive(Clone, Copy)]
pub(super) enum ResizeChoice {
    Shapes,
    Tile,
    Cancel,
}

#[derive(Clone, Debug)]
pub(super) struct PastePlacement {
    // The viewport copies its state out of egui each frame. Keep the same
    // geometry allocation until a resize choice actually changes the shapes.
    shapes: Arc<Vec<PasteShape>>,
    size: (f64, f64),
    stage: Stage,
    invalid: usize,
    pub import_message: Option<String>,
}

impl PastePlacement {
    fn prepare_previews(&mut self) {
        // A size refusal needs only bounds. Tessellate once, after the
        // geometry is small enough to place or the tile has been approved.
        for shape in Arc::make_mut(&mut self.shapes) {
            shape.prepare_preview();
        }
    }
}

impl PatternEditorState {
    pub(super) fn receive_paste(&mut self, request: PasteRequest) {
        match request {
            PasteRequest::Host(shapes) | PasteRequest::ClipboardShapes(shapes) => {
                self.begin_paste(shapes)
            }
            PasteRequest::Svg(shapes) => self.receive_svg(Arc::unwrap_or_clone(shapes)),
        }
    }

    pub(super) fn begin_paste(&mut self, shapes: Arc<Vec<TileElement>>) {
        if self.abandon_gesture() {
            self.after_history_jump();
        }
        self.set_tool(PatternEditorTool::Select);
        self.selected.clear();
        self.error = None;
        if self.note.as_deref().is_some_and(|text| text.starts_with(RESULT_PREFIX)) {
            self.note = None;
        }
        let count = shapes.len();
        let shapes: Vec<_> = Arc::unwrap_or_clone(shapes)
            .into_iter()
            .filter_map(PasteShape::new)
            .collect();
        let Some(bounds) = shapes.iter().map(|shape| shape.bounds).reduce(Bounds::union) else {
            self.error = Some(format!("No shapes could be pasted ({count} left out)."));
            return;
        };
        let size = bounds.size();
        if !size.0.is_finite() || !size.1.is_finite() {
            self.error = Some(TILE_SIZE_MESSAGE.into());
            return;
        }
        let stage = if size.0 > self.tile.width + BOUNDARY_EPSILON_MM
            || size.1 > self.tile.height + BOUNDARY_EPSILON_MM
        {
            Stage::ChooseSize
        } else {
            Stage::Place
        };
        let invalid = count - shapes.len();
        let mut paste = PastePlacement {
            shapes: Arc::new(shapes),
            size,
            stage,
            invalid,
            import_message: None,
        };
        if stage == Stage::Place {
            paste.prepare_previews();
        }
        self.paste = Some(paste);
    }

    pub(super) fn cancel_paste(&mut self) -> bool {
        if self.paste.take().is_some() {
            self.error = None;
            true
        } else {
            false
        }
    }

    pub(super) fn paste_size_question(&self, units: TileUnitPreference) -> Option<String> {
        let paste = self.paste.as_ref().filter(|paste| paste.stage == Stage::ChooseSize)?;
        let suffix = match units {
            TileUnitPreference::Inches => "in",
            TileUnitPreference::Centimeters => "cm",
        };
        let step = units.step_mm();
        Some(format!(
            "The shapes are {:.3} x {:.3} {suffix}. The tile is {:.3} x {:.3} {suffix}.",
            paste.size.0 / step,
            paste.size.1 / step,
            self.tile.width / step,
            self.tile.height / step,
        ))
    }

    pub(super) fn answer_paste_size(&mut self, choice: ResizeChoice, units: TileUnitPreference) {
        let Some(paste) = self.paste.as_mut().filter(|paste| paste.stage == Stage::ChooseSize) else {
            return;
        };
        match choice {
            ResizeChoice::Shapes => {
                let factor = (self.tile.width / paste.size.0)
                    .min(self.tile.height / paste.size.1)
                    .min(1.0);
                for shape in Arc::make_mut(&mut paste.shapes) {
                    shape.scale(factor);
                }
                paste.stage = Stage::Place;
                paste.prepare_previews();
                self.error = None;
            }
            ResizeChoice::Tile => {
                let step = units.step_mm();
                let grow = |old: f64, needed: f64| {
                    if needed > old + BOUNDARY_EPSILON_MM {
                        (needed / step).ceil() * step
                    } else {
                        old
                    }
                };
                let w = grow(self.tile.width, paste.size.0);
                let h = grow(self.tile.height, paste.size.1);
                if !valid_tile_size(w, h) {
                    self.error = Some(TILE_SIZE_MESSAGE.into());
                    return;
                }
                paste.stage = Stage::GrowTo { width: w, height: h, fit_pending: true };
                paste.prepare_previews();
                self.error = None;
            }
            ResizeChoice::Cancel => {
                self.cancel_paste();
            }
        }
    }

    pub(super) fn fit_paste_growth(&mut self, bounds: egui::Rect, current: egui::Rect) -> egui::Rect {
        let Some(paste) = &mut self.paste else {
            return current;
        };
        let Stage::GrowTo { width, height, fit_pending } = &mut paste.stage else {
            return current;
        };
        if !std::mem::take(fit_pending) {
            return current;
        }
        let (w, h) = (*width, *height);
        if bounds.contains_rect(growth_outline(current, (self.tile.width, self.tile.height), (w, h))) {
            return current;
        }
        let fitted = fitted_tile_rect(bounds, w, h, 1.0, egui::Vec2::ZERO);
        let tile_rect = growth_outline(fitted, (w, h), (self.tile.width, self.tile.height));
        self.rebase_paste_view(bounds, tile_rect);
        tile_rect
    }

    pub(super) fn paste_growth_outline(&self, current: egui::Rect) -> Option<egui::Rect> {
        let size = self.paste_growth_size()?;
        Some(growth_outline(current, (self.tile.width, self.tile.height), size))
    }

    pub(super) fn rebase_paste_view(&mut self, bounds: egui::Rect, tile_rect: egui::Rect) {
        let fitted = fitted_tile_rect(bounds, self.tile.width, self.tile.height, 1.0, egui::Vec2::ZERO);
        self.tile_zoom = tile_rect.width().max(tile_rect.height()) / fitted.width().max(fitted.height());
        self.tile_pan = tile_rect.center() - bounds.center();
    }

    pub(super) fn paste_growth_size(&self) -> Option<(f64, f64)> {
        match self.paste.as_ref()?.stage {
            Stage::GrowTo { width, height, .. } => Some((width, height)),
            _ => None,
        }
    }

    pub(super) fn draw_paste(
        &self,
        painter: &egui::Painter,
        tile_rect: egui::Rect,
        outline: egui::Rect,
        pointer: Coordinate,
        color: egui::Color32,
    ) {
        let Some(paste) = self.paste.as_ref().filter(|paste| paste.stage != Stage::ChooseSize) else {
            return;
        };
        let anchor = self.assist_point(pointer);
        let (w, h) = (self.tile.width, self.tile.height);
        let origin = tile_rect.left_bottom();
        let at = model_to_screen(tile_rect, w, h, anchor);
        let shifted = tile_rect.translate(at - origin);
        let inside = painter.with_clip_rect(outline);
        let visible = painter.clip_rect().expand(2.0);
        let faint = color.gamma_multiply(0.35);
        for shape in paste.shapes.iter() {
            let screen = egui::Rect::from_two_pos(
                model_to_screen(shifted, w, h, shape.bounds.min),
                model_to_screen(shifted, w, h, shape.bounds.max),
            );
            if !visible.intersects(screen) {
                continue;
            }
            if outline.contains_rect(screen) {
                shape.draw(painter, shifted, w, h, color);
            } else {
                shape.draw(painter, shifted, w, h, faint);
                if outline.intersects(screen) {
                    shape.draw(&inside, shifted, w, h, color);
                }
            }
        }
        if anchor != pointer && self.assists.object_snap {
            painter.rect_stroke(
                egui::Rect::from_center_size(at, egui::Vec2::splat(12.0)),
                1.0,
                egui::Stroke::new(2.0, BOUNDARY_DOT_COLOR),
                egui::StrokeKind::Middle,
            );
        }
    }

    pub(super) fn place_paste(&mut self, point: Coordinate) {
        let Some(paste) = self.paste.as_ref().filter(|paste| paste.stage != Stage::ChooseSize) else {
            return;
        };
        let at = self.assist_point(point);
        let mut tile = self.tile.clone();
        let growth = if let Stage::GrowTo { width, height, .. } = paste.stage {
            // Growth at the top and right leaves all existing coordinates and
            // styles intact. The candidate is only swapped in on success.
            tile.width = width;
            tile.height = height;
            true
        } else {
            false
        };
        let first = tile.elements().len();
        let (mut trimmed, mut outside) = (0, paste.invalid);
        for shape in paste.shapes.iter() {
            let moved = shape.element.translated(at.x(), at.y());
            let pieces = clip_to_tile(&moved, tile.width, tile.height);
            let count_before = tile.elements().len();
            let offered = pieces.len();
            for piece in pieces {
                if tile.try_add(piece).is_ok() {
                    tile.set_style(tile.elements().len() - 1, self.creation_style.clone());
                }
            }
            let accepted = tile.elements().len() - count_before;
            if accepted == 0 {
                outside += 1;
            } else if accepted != offered
                || offered > 1
                || shape.bounds.crosses_tile(at, tile.width, tile.height)
            {
                trimmed += 1;
            }
        }
        let end = tile.elements().len();
        if end == first {
            self.error = Some(format!(
                "None of the shapes could be placed inside the tile ({outside} left out). Move them and click again."
            ));
            return;
        }
        let result = (trimmed != 0 || outside != 0)
            .then(|| format!("{RESULT_PREFIX} {trimmed} trimmed, {outside} left out."));
        let message = match (result, paste.import_message.as_deref()) {
            (Some(result), Some(import)) => Some(format!("{result} {import}")),
            (Some(result), None) => Some(result),
            (None, import) => import.map(str::to_owned),
        };
        self.finish_paste(tile, first, growth, message);
    }

    pub(super) fn finish_paste(
        &mut self,
        tile: PatternTile,
        first: usize,
        resized: bool,
        message: Option<String>,
    ) {
        let end = tile.elements().len();
        self.tile = tile;
        self.paste = None;
        self.error = None;
        if message.is_some() {
            self.note = message;
        }
        self.selected = (first..end).collect();
        self.selection_highlight = None;
        self.drop_angle_note();
        self.refresh_untileable_lines();
        let ready = Instant::now() + BOUNDARY_DOT_DELAY;
        let points = self.tile.boundary_points();
        let keep = if resized { 0 } else { self.continuation_ready_at.len().min(points.len()) };
        self.continuation_ready_at.truncate(keep);
        self.continuation_ready_at.extend(
            points.iter().skip(keep).map(|point| point.is_continuation.then_some(ready)),
        );
        self.record_step();
    }
}

fn growth_outline(rect: egui::Rect, from: (f64, f64), to: (f64, f64)) -> egui::Rect {
    egui::Rect::from_min_max(
        egui::pos2(rect.left(), rect.bottom() - (to.1 / from.1) as f32 * rect.height()),
        egui::pos2(rect.left() + (to.0 / from.0) as f32 * rect.width(), rect.bottom()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_outsize_curve_does_not_tessellate_before_tile_size_is_accepted() {
        let c = Coordinate::new;
        let mut draft = PatternEditorState::default();
        let before = draft.tile.clone();
        draft.begin_paste(Arc::new(vec![TileElement::Spline {
            control: [c(0.0, 0.0), c(1e307, 1e306), c(-1e307, 1e306), c(0.0, 0.0)],
        }]));
        let paste = draft.paste.as_ref().unwrap();
        assert_eq!(paste.stage, Stage::ChooseSize);
        assert!(paste.size.0 > MAX_TILE_SIDE_MM);
        assert!(paste.shapes[0].curve_preview.is_none());

        draft.answer_paste_size(ResizeChoice::Tile, TileUnitPreference::Centimeters);
        assert_eq!(draft.error.as_deref(), Some(TILE_SIZE_MESSAGE));
        assert_eq!(draft.tile, before);
        assert!(draft.paste_growth_size().is_none());
        assert!(draft.paste.as_ref().unwrap().shapes[0].curve_preview.is_none());

        draft.answer_paste_size(ResizeChoice::Shapes, TileUnitPreference::Centimeters);
        let paste = draft.paste.as_ref().unwrap();
        assert_eq!(paste.stage, Stage::Place);
        let preview = paste.shapes[0].curve_preview.as_ref().unwrap();
        assert!((2..=257).contains(&preview.len()));
        assert!(preview.iter().all(|p| p.x().is_finite() && p.y().is_finite()));
        assert!(draft.error.is_none());
    }

    #[test]
    fn resize_tile_checks_both_the_minimum_side_and_the_aspect_ratio() {
        for height in [0.001, 1.0] {
            let mut draft = PatternEditorState::default();
            draft.tile = PatternTile::new_rectangular(1.0, height);
            draft.clear_history();
            let before = draft.tile.clone();
            draft.begin_paste(Arc::new(vec![TileElement::Line {
                p0: Coordinate::new(0.0, 0.0),
                p1: Coordinate::new(1500.0, 0.0),
            }]));
            draft.answer_paste_size(ResizeChoice::Tile, TileUnitPreference::Centimeters);
            assert_eq!(draft.error.as_deref(), Some(TILE_SIZE_MESSAGE));
            assert_eq!(draft.tile, before);
            assert!(draft.paste_growth_size().is_none());
        }
    }

    #[test]
    fn finite_endpoints_with_an_unrepresentable_span_are_refused() {
        let mut draft = PatternEditorState::default();
        draft.begin_paste(Arc::new(vec![TileElement::Line {
            p0: Coordinate::new(-f64::MAX, 0.0),
            p1: Coordinate::new(f64::MAX, 0.0),
        }]));
        assert_eq!(draft.error.as_deref(), Some(TILE_SIZE_MESSAGE));
        assert!(draft.paste.is_none());
    }

    #[test]
    fn a_host_request_guard_starts_when_the_request_is_taken() {
        let ctx = egui::Context::default();
        let frame = |time: f64, events: Vec<egui::Event>| egui::RawInput {
            time: Some(time),
            events,
            ..Default::default()
        };
        ctx.run_ui(frame(1.0, Vec::new()), |_| {}).drop_without_applying_deltas();
        let line = TileElement::Line {
            p0: Coordinate::new(0.0, 0.0),
            p1: Coordinate::new(1.0, 0.0),
        };
        queue_request(&ctx, PasteRequest::Host(Arc::new(vec![line])));
        let mut taken = false;
        ctx.run_ui(frame(5.0, Vec::new()), |ui| {
            taken = take_request(ui.ctx(), 0).is_some();
        }).drop_without_applying_deltas();
        assert!(taken);
        let mut read_again = true;
        ctx.run_ui(frame(5.02, vec![egui::Event::Paste("x".into())]), |ui| {
            read_again = super::super::clipboard::read_paste(ui.ctx(), false).is_some();
        }).drop_without_applying_deltas();
        assert!(!read_again, "a Paste within 0.5 s of taking a host request must not read the host again");
    }
}
