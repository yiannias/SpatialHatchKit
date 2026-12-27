//! The patterns of the open drawing: a section of pictures under the pattern
//! list, and one of them shown large. For a host whose catalog tells the two
//! apart ([`PatternCatalog::drawing_patterns`]); without that, none of this
//! shows.
//!
//! **Look only.** Nothing here opens the editor or changes a pattern. The one
//! action is a copy into the person's own patterns, which the host makes
//! ([`HatchEvent::SaveCopy`](crate::ui::HatchEvent::SaveCopy)).

use crate::model::Coordinate;
use crate::model::catalog::{FillPatternDefData, PatternCatalog};
use crate::model::fill::FillPatternDef;
use crate::ui::thumbnail::segments_in_square;
use spatial_ui_kit::row_button::row_button_size;
use spatial_ui_kit::sketch::{ButtonKind, SketchFrame, sketch_button};
use spatial_ui_kit::tooltips::ResponseTooltipExt;

/// Heading over the section.
const HEADING: &str = "This Drawing";
/// One tile of the section, in points at text scale 1: the picture's height,
/// and the room for the name under it.
const PICTURE_HEIGHT: f32 = 52.0;
const NAME_HEIGHT: f32 = 20.0;
/// Tiles side by side.
const COLUMNS: usize = 3;
const GAP: f32 = 8.0;
/// Rows of tiles that show before the section scrolls.
const VISIBLE_ROWS: f32 = 1.6;
/// How many times its widest line spacing a pattern is shown across.
const REPEATS: f64 = 5.0;
/// Segments one line family may draw: in a tile, and in the large view.
const TILE_SEGMENTS: usize = 150;
const LARGE_SEGMENTS: usize = 4000;

/// The side of a square that shows `def` at a size the eye can read: a few of
/// its widest line spacings. A brick pattern and a fine diagonal both fill
/// their picture, which one fixed size cannot do.
fn readable_size_mm(def: &FillPatternDef) -> f64 {
    let widest = def
        .lines
        .iter()
        .map(|l| {
            let (sin, cos) = l.angle.sin_cos();
            (l.offset.y() * cos - l.offset.x() * sin).abs()
        })
        .filter(|spacing| spacing.is_finite())
        .fold(0.0, f64::max);
    if widest > 1e-6 { widest * REPEATS } else { 20.0 }
}

/// How the large view is held: zoom, and the pan in points.
#[derive(Clone, Copy, Debug, PartialEq)]
struct View {
    zoom: f32,
    pan: egui::Vec2,
}

impl Default for View {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            pan: egui::Vec2::ZERO,
        }
    }
}

/// Draws `entry` across `rect`, from its own lines.
fn paint(
    painter: &egui::Painter,
    rect: egui::Rect,
    entry: &FillPatternDefData,
    ink: egui::Color32,
    view: View,
    per_family: usize,
) {
    let painter = painter.with_clip_rect(rect.intersect(painter.clip_rect()));
    if entry.is_solid() {
        painter.rect_filled(rect, 6.0, ink);
        return;
    }
    let points_per_mm =
        f64::from(rect.height() * view.zoom) / readable_size_mm(&entry.def);
    let origin = rect.left_bottom() + view.pan;
    let corner = Coordinate::new(
        f64::from(rect.left() - origin.x) / points_per_mm,
        f64::from(origin.y - rect.bottom()) / points_per_mm,
    );
    let size = f64::from(rect.width().max(rect.height())) / points_per_mm;
    let to_screen = |p: Coordinate| {
        egui::pos2(
            origin.x + (p.x() * points_per_mm) as f32,
            origin.y - (p.y() * points_per_mm) as f32,
        )
    };
    let stroke = egui::Stroke::new(1.0, ink);
    for (a, b) in segments_in_square(&entry.def, corner, size, 1.5 / points_per_mm, per_family) {
        painter.line_segment([to_screen(a), to_screen(b)], stroke);
    }
}

/// Paints a list picture of `entry`, sized to the pattern.
pub(super) fn paint_picture(
    painter: &egui::Painter,
    rect: egui::Rect,
    entry: &FillPatternDefData,
    ink: egui::Color32,
) {
    paint(painter, rect, entry, ink, View::default(), TILE_SEGMENTS);
}

/// Whether the pattern's lines have not arrived from the host yet.
fn is_waiting(entry: &FillPatternDefData) -> bool {
    !entry.is_solid() && entry.def.lines.is_empty()
}

/// The section: its heading and a frame of pictures. Returns the name clicked.
pub(super) fn section(
    ui: &mut egui::Ui,
    patterns: &[FillPatternDefData],
    looking_at: Option<&str>,
    headings: &mut super::headings::Headings<'_>,
) -> Option<String> {
    let scale = spatial_ui_kit::theme::current_text_scale(ui);
    let weak = ui.visuals().weak_text_color();
    let mut clicked = None;
    ui.add_space(4.0 * scale);
    let heading = ui.label(egui::RichText::new(HEADING).size(13.7 * scale).color(weak));
    headings.plain(ui, &super::ListHeading::ThisDrawing, HEADING, heading.rect);
    let row_height = (PICTURE_HEIGHT + NAME_HEIGHT + GAP) * scale;
    let (frame, _) = ui.allocate_exact_size(
        egui::vec2(
            ui.available_width(),
            row_height * VISIBLE_ROWS + 2.0 * GAP * scale,
        ),
        egui::Sense::hover(),
    );
    ui.painter().rect_stroke(
        frame,
        12.0 * scale,
        ui.visuals().widgets.noninteractive.bg_stroke,
        egui::StrokeKind::Inside,
    );
    let room = frame.shrink(GAP * scale);
    ui.scope_builder(egui::UiBuilder::new().max_rect(room), |ui| {
        if patterns.is_empty() {
            ui.label(egui::RichText::new("This drawing has no hatches.").color(weak));
            return;
        }
        egui::ScrollArea::vertical()
            .id_salt("hatch_drawing_patterns")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = egui::Vec2::splat(GAP * scale);
                let width = (ui.available_width() - GAP * scale * (COLUMNS - 1) as f32)
                    / COLUMNS as f32;
                for row in patterns.chunks(COLUMNS) {
                    ui.horizontal(|ui| {
                        for entry in row {
                            let on = looking_at.is_some_and(|n| n.eq_ignore_ascii_case(&entry.name));
                            if tile(ui, entry, on, width, scale).clicked() {
                                clicked = Some(entry.name.clone());
                            }
                        }
                    });
                }
            });
    });
    clicked
}

fn tile(
    ui: &mut egui::Ui,
    entry: &FillPatternDefData,
    on: bool,
    width: f32,
    scale: f32,
) -> egui::Response {
    let size = egui::vec2(width, (PICTURE_HEIGHT + NAME_HEIGHT) * scale);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, &entry.name)
    });
    if ui.is_rect_visible(rect) {
        let visuals = ui.visuals();
        if on {
            let fill = spatial_ui_kit::interface_tokens::theme_colors(ui)
                .map_or(visuals.selection.bg_fill, |colors| colors.pill_active);
            ui.painter().rect_filled(rect, 6.0 * scale, fill);
        } else if response.hovered() || response.has_focus() {
            ui.painter()
                .rect_filled(rect, 6.0 * scale, visuals.widgets.hovered.weak_bg_fill);
        }
        let ink = if on {
            visuals.strong_text_color()
        } else {
            visuals.text_color()
        };
        let mut picture = rect.shrink(4.0 * scale);
        picture.max.y = rect.top() + PICTURE_HEIGHT * scale;
        paint_picture(ui.painter(), picture, entry, ink);
        let name = egui::Rect::from_min_max(
            egui::pos2(rect.left() + 3.0, picture.bottom()),
            rect.max - egui::vec2(3.0, 0.0),
        );
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(name)
                .layout(egui::Layout::centered_and_justified(
                    egui::Direction::TopDown,
                )),
            |ui| {
                ui.add(
                    egui::Label::new(egui::RichText::new(&entry.name).size(12.0 * scale).color(ink))
                        .truncate()
                        .selectable(false),
                );
            },
        );
    }
    response.hover_hint(&entry.name)
}

/// The pattern `entry`, shown large in place of the editor. Returns whether the
/// person asked for their own copy, and the drawing pane's rect. `notice` is
/// the list's, such as why a copy could not be made.
pub(super) fn large_view(
    ui: &mut egui::Ui,
    entry: &FillPatternDefData,
    surface: egui::Color32,
    notice: Option<&Result<String, String>>,
    pane_border: Option<(egui::Color32, egui::Stroke)>,
) -> (bool, egui::Rect) {
    let scale = spatial_ui_kit::theme::current_text_scale(ui);
    let weak = ui.visuals().weak_text_color();
    ui.label(egui::RichText::new("From this drawing. Look only.").color(weak));
    if let Some(notice) = notice {
        let (text, ink) = match notice {
            Ok(text) => (text, ui.visuals().text_color()),
            Err(text) => (text, ui.visuals().warn_fg_color),
        };
        ui.label(egui::RichText::new(text).color(ink));
    }
    let foot = 44.0 * scale;
    let size = egui::vec2(
        ui.available_width(),
        (ui.available_height() - foot).max(80.0),
    );
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::drag());
    ui.painter().rect_filled(rect, 12.0, surface);
    let id = egui::Id::unique(("hatch_drawing_large_view", entry.name.as_str()));
    let mut view: View = ui.data(|d| d.get_temp(id)).unwrap_or_default();
    if response.dragged() {
        view.pan += response.drag_delta();
    } else if response.hovered() {
        let scroll = ui.input(|input| input.smooth_scroll_delta.y);
        view.zoom = (view.zoom * (1.0 + scroll * 0.001)).clamp(0.25, 8.0);
    }
    ui.data_mut(|d| d.insert_temp(id, view));
    if is_waiting(entry) {
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "Reading its lines from the drawing…",
            egui::FontId::proportional(13.0 * scale),
            weak,
        );
        if let Some(border) = pane_border {
            super::editor::finish_pane(ui.painter(), rect, surface, Some(border));
        }
        return (false, rect);
    }
    let ink = ui.visuals().text_color();
    paint(ui.painter(), rect.shrink(1.0), entry, ink, view, LARGE_SEGMENTS);
    if let Some(border) = pane_border {
        super::editor::finish_pane(ui.painter(), rect, surface, Some(border));
    }
    ui.add_space(8.0 * scale);
    if entry.is_solid() {
        ui.label(egui::RichText::new("A solid fill has no lines to copy.").color(weak));
        return (false, rect);
    }
    let mut save = false;
    ui.horizontal(|ui| {
        let label = "Save to My Patterns";
        let (at, _) = ui.allocate_exact_size(row_button_size(ui, label), egui::Sense::hover());
        // The kit letters this button at 20 sketch units; brought to the size
        // of the text around it.
        let mut frame = SketchFrame {
            origin: egui::Pos2::ZERO,
            scale: 1.0,
        };
        frame.scale = spatial_ui_kit::spacing::row_text_font(ui).size / frame.font(20.0).size;
        save = sketch_button(ui, &frame, at, label, ButtonKind::Primary, true).clicked();
        ui.label(
            egui::RichText::new(
                "Makes your own copy, which you can change. The drawing stays as it is.",
            )
            .color(weak),
        );
    });
    (save, rect)
}

/// The drawing's pattern called `name`.
pub(super) fn find<'a>(
    catalog: &'a dyn PatternCatalog,
    name: &str,
) -> Option<&'a FillPatternDefData> {
    catalog
        .drawing_patterns()?
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::PatternUnit;
    use crate::model::editor::{PatternTile, TileElement, TileUnitPreference};
    use crate::model::fill::FillPatternLine;
    use crate::model::line_pattern::LinePattern;
    use crate::ui::editor::{render_viewport, set_list_notice};
    use crate::ui::{HatchEditorRequest, HatchEvent, HatchHost, HatchTheme};

    struct Host {
        pane_borders: bool,
    }
    impl HatchHost for Host {
        fn theme(&self) -> HatchTheme {
            HatchTheme::from_visuals(&egui::Visuals::dark())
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
        fn pane_borders(&self) -> bool {
            self.pane_borders
        }
    }

    fn entry(name: &str, spacing: f64) -> FillPatternDefData {
        FillPatternDefData {
            name: name.into(),
            def: FillPatternDef {
                lines: vec![FillPatternLine {
                    angle: 0.0,
                    origin: Coordinate::new(0.0, 0.0),
                    offset: Coordinate::new(0.0, spacing),
                    dash_lengths: vec![],
                }],
            },
            source_tile: None,
            solid: false,
            meta: Default::default(),
        }
    }

    struct Catalog {
        mine: Vec<FillPatternDefData>,
        drawing: Option<Vec<FillPatternDefData>>,
    }
    impl PatternCatalog for Catalog {
        fn patterns(&self) -> &[FillPatternDefData] {
            &self.mine
        }
        fn drawing_patterns(&self) -> Option<&[FillPatternDefData]> {
            self.drawing.as_deref()
        }
    }

    fn catalog() -> Catalog {
        let mine = |name: &str| {
            let mut tile = PatternTile::new_square(100.0);
            tile.try_add(TileElement::Line {
                p0: Coordinate::new(0.0, 50.0),
                p1: Coordinate::new(100.0, 50.0),
            })
            .unwrap();
            FillPatternDefData {
                source_tile: Some(tile),
                ..entry(name, 100.0)
            }
        };
        Catalog {
            mine: vec![mine("Mine"), mine("Shared")],
            drawing: Some(vec![entry("ANSI31", 3.0), entry("Shared", 100.0)]),
        }
    }

    /// A window with the editor open on "Mine".
    struct Rig {
        ctx: egui::Context,
        catalog: Catalog,
        time: f64,
        pane_borders: bool,
        last_shapes: Vec<egui::Shape>,
    }

    impl Rig {
        fn new(catalog: Catalog) -> Self {
            let mut rig = Self {
                ctx: egui::Context::default(),
                catalog,
                time: 0.0,
                pane_borders: false,
                last_shapes: Vec::new(),
            };
            for _ in 0..4 {
                rig.frame(vec![]);
            }
            rig
        }

        /// One frame: what was asked for, and each text with its place.
        fn frame(&mut self, input: Vec<egui::Event>) -> (Vec<HatchEvent>, Vec<(String, egui::Rect)>) {
            self.time += 0.4;
            let mut events = Vec::new();
            let host = Host {
                pane_borders: self.pane_borders,
            };
            let mut out = self.ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1100.0, 720.0),
                    )),
                    time: Some(self.time),
                    events: input,
                    ..Default::default()
                },
                |ui| {
                    let request = HatchEditorRequest {
                        editing: Some("Mine".into()),
                        copy: false,
                        retargets: false,
                    };
                    events = render_viewport(
                        ui,
                        &request,
                        &host,
                        &self.catalog,
                        TileUnitPreference::Centimeters,
                    );
                },
            );
            out.textures_delta.clear();
            self.last_shapes = out.shapes.iter().map(|s| s.shape.clone()).collect();
            fn texts(shape: &egui::Shape, all: &mut Vec<(String, egui::Rect)>) {
                match shape {
                    egui::Shape::Text(t) => {
                        all.push((t.galley.text().to_owned(), t.visual_bounding_rect()))
                    }
                    egui::Shape::Vec(v) => v.iter().for_each(|s| texts(s, all)),
                    _ => {}
                }
            }
            let mut all = Vec::new();
            out.shapes.iter().for_each(|s| texts(&s.shape, &mut all));
            (events, all)
        }

        fn shows(&mut self, text: &str) -> bool {
            self.frame(vec![]).1.iter().any(|(t, _)| t == text)
        }

        /// Clicks the `nth` place that shows `text`; what was asked for.
        fn click(&mut self, text: &str, nth: usize) -> Vec<HatchEvent> {
            let (_, all) = self.frame(vec![]);
            let at = all.iter().filter(|(t, _)| t == text).nth(nth);
            let at = at.unwrap_or_else(|| panic!("no {text} in {all:?}")).1.center();
            let mut events = self.frame(vec![egui::Event::PointerMoved(at)]).0;
            for pressed in [true, false] {
                events.extend(
                    self.frame(vec![egui::Event::PointerButton {
                        pos: at,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    }])
                    .0,
                );
            }
            events
        }

        fn key(&mut self, key: egui::Key) -> Vec<HatchEvent> {
            self.frame(vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            }])
            .0
        }
    }

    const NOTE: &str = "From this drawing. Look only.";
    const SAVE: &str = "Save to My Patterns";

    #[test]
    fn without_the_drawings_patterns_there_is_one_list_as_before() {
        let mut rig = Rig::new(Catalog {
            drawing: None,
            ..catalog()
        });
        assert!(rig.shows("Hatch Patterns"));
        assert!(!rig.shows("My Patterns") && !rig.shows(HEADING));
    }

    #[test]
    fn a_drawings_pattern_opens_large_and_never_in_the_editor() {
        let mut rig = Rig::new(catalog());
        assert!(rig.shows("My Patterns") && rig.shows(HEADING));
        assert!(!rig.shows(NOTE));
        let events = rig.click("ANSI31", 0);
        assert_eq!(
            events,
            vec![HatchEvent::Look {
                name: "ANSI31".into()
            }]
        );
        assert!(rig.shows(NOTE) && rig.shows(SAVE));
        assert!(!rig.shows("Tiled Pattern Preview"), "the editor is not there");
        // No key and none of the buttons reaches it, or the pattern below it.
        for key in [
            egui::Key::Delete,
            egui::Key::Backspace,
            egui::Key::F2,
            egui::Key::Enter,
        ] {
            assert_eq!(rig.key(key), vec![], "{key:?}");
        }
        for button in ["Edit", "Copy", "Delete", "Export to…", "Apply"] {
            assert_eq!(rig.click(button, 0), vec![], "{button}");
        }
        assert!(rig.shows(NOTE));
        assert!(!rig.shows(".pat  AutoCAD hatch pattern"), "no export menu");
        // It is there for a pattern in the editor.
        rig.click("Mine", 0);
        rig.click("Export to…", 0);
        assert!(rig.shows(".pat  AutoCAD hatch pattern"));
    }

    #[test]
    fn save_asks_the_host_once_for_a_copy() {
        let mut rig = Rig::new(catalog());
        rig.click("ANSI31", 0);
        let copy = HatchEvent::SaveCopy {
            name: "ANSI31".into(),
        };
        assert_eq!(rig.click(SAVE, 0), vec![copy]);
        // Why it could not be made shows where the person is looking.
        set_list_notice(&rig.ctx, Err("No room for it.".into()));
        assert!(rig.shows("No room for it."));
    }

    /// Draws a line on "Mine", then looks at the drawing's ANSI31.
    fn looking_with_a_draft() -> Rig {
        let mut rig = Rig::new(catalog());
        rig.click("line", 0);
        for x in [700.0, 800.0] {
            let at = egui::pos2(x, 400.0);
            rig.frame(vec![egui::Event::PointerMoved(at)]);
            for pressed in [true, false] {
                rig.frame(vec![egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                }]);
            }
        }
        assert!(rig.shows(UNSAVED));
        rig.click("ANSI31", 0);
        assert!(rig.shows(NOTE), "looking loses nothing, so nothing is asked");
        rig
    }

    const UNSAVED: &str = "Unsaved changes: press Apply to save";

    #[test]
    fn a_copy_asks_about_an_unsaved_draft_first() {
        let copy = || HatchEvent::SaveCopy {
            name: "ANSI31".into(),
        };
        // Keep editing: no copy, and the draft is back.
        let mut rig = looking_with_a_draft();
        assert_eq!(rig.click(SAVE, 0), vec![]);
        rig.frame(vec![]);
        assert!(rig.shows("Discard"));
        assert_eq!(rig.click("Keep editing", 0), vec![]);
        assert!(!rig.shows(NOTE) && rig.shows(UNSAVED));

        // Discard: the copy goes ahead.
        let mut rig = looking_with_a_draft();
        rig.click(SAVE, 0);
        rig.frame(vec![]);
        assert_eq!(rig.click("Discard", 0), vec![copy()]);

        // Save: the draft is sent first, and the copy waits for the answer.
        for saved in [true, false] {
            let mut rig = looking_with_a_draft();
            rig.click(SAVE, 0);
            rig.frame(vec![]);
            let sent = rig.click("Save", 0);
            let [
                HatchEvent::Apply {
                    session_id,
                    tile,
                    chord_tolerance_mm,
                    ..
                },
            ] = &sent[..]
            else {
                panic!("{sent:?}");
            };
            let answer = if saved {
                Ok("Saved".to_owned())
            } else {
                Err("The disk is full.".to_owned())
            };
            crate::ui::editor::apply_result(
                &rig.ctx,
                *session_id,
                tile,
                *chord_tolerance_mm,
                answer,
            );
            let (events, _) = rig.frame(vec![]);
            if saved {
                assert_eq!(events, vec![copy()]);
            } else {
                assert_eq!(events, vec![], "the draft is not saved, so it stays");
                assert!(!rig.shows(NOTE) && rig.shows("The disk is full."));
                assert!(rig.shows(UNSAVED));
            }
        }
    }

    #[test]
    fn a_draft_waits_while_the_drawing_is_looked_at() {
        let mut rig = looking_with_a_draft();
        // The row of the pattern being edited brings its draft back.
        assert_eq!(rig.click("Mine", 0), vec![]);
        assert!(!rig.shows(NOTE) && rig.shows(UNSAVED));
        assert!(!rig.shows("Discard"), "nothing to ask");
    }

    #[test]
    fn a_pattern_in_both_sections_is_two_rows_with_one_selected() {
        let mut rig = Rig::new(catalog());
        // The first is in My Patterns, and opens in the editor.
        let events = rig.click("Shared", 0);
        assert!(
            matches!(&events[..], [HatchEvent::Open(r)] if r.editing.as_deref() == Some("Shared")),
            "{events:?}"
        );
        // The second is the drawing's.
        assert_eq!(
            rig.click("Shared", 1),
            vec![HatchEvent::Look {
                name: "Shared".into()
            }]
        );
        assert!(rig.shows(NOTE));
        // From there, My Patterns' own opens the editor, and leaves the view.
        let events = rig.click("Shared", 0);
        assert!(matches!(&events[..], [HatchEvent::Open(_)]), "{events:?}");
        assert!(!rig.shows(NOTE));
    }

    #[test]
    fn a_pattern_without_lines_yet_and_a_solid_one_offer_no_copy() {
        let mut waiting = entry("ANSI31", 3.0);
        waiting.def.lines.clear();
        let mut solid = waiting.clone();
        solid.name = "SOLID".into();
        solid.solid = true;
        let mut rig = Rig::new(Catalog {
            drawing: Some(vec![waiting, solid]),
            ..catalog()
        });
        rig.click("ANSI31", 0);
        assert!(rig.shows("Reading its lines from the drawing…") && !rig.shows(SAVE));
        rig.click("SOLID", 0);
        assert!(rig.shows("A solid fill has no lines to copy.") && !rig.shows(SAVE));
        // One that is gone from the drawing closes its view.
        rig.catalog.drawing = Some(vec![]);
        rig.frame(vec![]);
        assert!(!rig.shows(NOTE));
        assert!(rig.shows("This drawing has no hatches."));
    }

    #[test]
    fn pane_border_draws_on_the_large_view_when_the_host_asks() {
        let mut rig = Rig::new(catalog());
        rig.pane_borders = true;
        rig.click("ANSI31", 0);
        rig.frame(vec![]);
        let visuals = egui::Visuals::dark();
        let stroke = egui::Stroke::new(1.0, visuals.widgets.noninteractive.bg_stroke.color);
        let behind = visuals.panel_fill;
        let mut border = None;
        let mut mesh_colors = Vec::new();
        fn walk(
            shape: &egui::Shape,
            stroke: egui::Stroke,
            border: &mut Option<egui::Rect>,
            mesh_colors: &mut Vec<egui::Color32>,
        ) {
            match shape {
                egui::Shape::Rect(r) => {
                    if r.stroke == stroke
                        && r.corner_radius
                            == egui::CornerRadius::same(crate::ui::editor::PANE_RADIUS)
                        && r.rect.width() > 300.0
                        && r.rect.height() > 200.0
                    {
                        *border = Some(r.rect);
                    }
                }
                egui::Shape::Mesh(mesh) => {
                    mesh_colors.extend(
                        mesh.vertices
                            .iter()
                            .filter(|v| v.pos.x > 280.0)
                            .map(|v| v.color),
                    );
                }
                egui::Shape::Vec(v) => {
                    v.iter()
                        .for_each(|s| walk(s, stroke, border, mesh_colors))
                }
                _ => {}
            }
        }
        for shape in &rig.last_shapes {
            walk(shape, stroke, &mut border, &mut mesh_colors);
        }
        assert!(border.is_some(), "the large view has the border");
        assert!(!mesh_colors.is_empty());
        assert!(
            mesh_colors.iter().all(|color| *color == behind),
            "the large view corners show the color behind it: {mesh_colors:?}"
        );
    }

    #[test]
    fn a_new_name_avoids_the_drawings_patterns_too() {
        let catalog = catalog();
        assert_eq!(catalog.unique_name("ansi31"), "ansi31 2");
        assert_eq!(catalog.unique_name("Free"), "Free");
        assert_eq!(catalog.unique_copy_name("ANSI31"), "ANSI31 copy");
    }

    #[test]
    fn a_picture_shows_a_few_repeats_of_a_fine_and_a_coarse_pattern() {
        for spacing in [0.5, 3.0, 406.4] {
            let ctx = egui::Context::default();
            let entry = entry("P", spacing);
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(80.0, 50.0));
                paint_picture(ui.painter(), rect, &entry, egui::Color32::WHITE);
            });
            out.textures_delta.clear();
            let ys: std::collections::BTreeSet<i32> = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::LineSegment { points: [a, _], .. } => Some(a.y.round() as i32),
                    _ => None,
                })
                .filter(|y| (0..=50).contains(y))
                .collect();
            assert!((4..=6).contains(&ys.len()), "{spacing}: {ys:?}");
        }
    }
}
