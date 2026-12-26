//! The optional library tree, gallery, and read-only pattern view.

use super::drawing_patterns::readable_size_mm;
use super::thumbnail::segments_in_square;
use crate::model::Coordinate;
use crate::model::catalog::{FillPatternDefData, LibraryFolder, LibraryPattern, PatternCatalog};
use egui::{Rect, Sense, Ui, Vec2};
use spatial_ui_kit::folding_group;
use spatial_ui_kit::manager_window::{self, ManagerBody};
use spatial_ui_kit::sketch::StyleListMode;
use spatial_ui_kit::tooltips::ResponseTooltipExt;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock, mpsc};

/// A folder address from the library root, including every parent name.
pub type FolderPath = Vec<String>;

/// Number of patterns in a folder and all of its descendants.
pub fn pattern_count(folder: &LibraryFolder) -> usize {
    folder.patterns.len() + folder.folders.iter().map(pattern_count).sum::<usize>()
}

/// Whether a pattern matches a case-insensitive query.
pub fn pattern_matches(pattern: &LibraryPattern, query: &str) -> bool {
    Query::new(query).pattern(pattern)
}

/// Whether a folder or any descendant contains a matching pattern.
pub fn folder_matches(folder: &LibraryFolder, query: &str) -> bool {
    Query::new(query).folder(folder)
}

/// Patterns directly in a folder and all descendant folders, in source order.
pub fn patterns_below<'a>(folder: &'a LibraryFolder, out: &mut Vec<&'a LibraryPattern>) {
    out.extend(&folder.patterns);
    for child in &folder.folders {
        patterns_below(child, out);
    }
}

/// Resolves the source of a `HatchEvent::SaveLibraryCopy`.
/// Folder names match exactly, and the pattern name matches ignoring ASCII case.
pub fn find<'a>(
    catalog: &'a dyn PatternCatalog,
    path: &[String],
    name: &str,
) -> Option<&'a LibraryPattern> {
    folder_at(catalog.library()?, path)?
        .patterns
        .iter()
        .find(|pattern| pattern.data.name.eq_ignore_ascii_case(name))
}

/// The library pattern currently being viewed, as a folder path and pattern name.
/// A host can check this before opening a copy that finished asynchronously.
pub fn looking_at(ctx: &egui::Context) -> Option<(FolderPath, String)> {
    match super::list::library_selection(ctx)? {
        Selection::Pattern(path, name) => Some((path, name)),
        Selection::Folder(_) => None,
    }
}

fn folder_at<'a>(folders: &'a [LibraryFolder], path: &[String]) -> Option<&'a LibraryFolder> {
    let (name, remaining) = path.split_first()?;
    let folder = folders.iter().find(|folder| &folder.name == name)?;
    if remaining.is_empty() {
        Some(folder)
    } else {
        folder_at(&folder.folders, remaining)
    }
}

pub(super) struct Query(String);

impl Query {
    pub(super) fn new(query: &str) -> Self {
        Self(query.trim().to_lowercase())
    }

    pub(super) fn active(&self) -> bool {
        !self.0.is_empty()
    }

    pub(super) fn name(&self, name: &str) -> bool {
        !self.active() || name.to_lowercase().contains(&self.0)
    }

    fn pattern(&self, pattern: &LibraryPattern) -> bool {
        [&pattern.data.name, &pattern.title, &pattern.size, &pattern.note]
            .into_iter()
            .any(|field| self.name(field))
    }

    pub(super) fn folder(&self, folder: &LibraryFolder) -> bool {
        !self.active()
            || folder.patterns.iter().any(|pattern| self.pattern(pattern))
            || folder.folders.iter().any(|child| self.folder(child))
    }

    pub(super) fn empty_message(&self, raw: &str, any_match: bool) -> Option<String> {
        (self.active() && !any_match).then(|| format!("Nothing matches “{}”.", raw.trim()))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Selection {
    Folder(FolderPath),
    Pattern(FolderPath, String),
}

#[derive(Clone, Debug, Default)]
pub(super) struct State {
    pub(super) search: String,
    pub(super) selection: Option<Selection>,
    // The empty path is the Library header, which starts open.
    flipped: HashSet<FolderPath>,
}

impl State {
    pub(super) fn validate(&mut self, catalog: &dyn PatternCatalog) {
        let valid = match &self.selection {
            None => true,
            Some(Selection::Folder(path)) => catalog.library().is_some_and(|folders| {
                path.is_empty() || folder_at(folders, path).is_some()
            }),
            Some(Selection::Pattern(path, name)) => find(catalog, path, name).is_some(),
        };
        if !valid {
            self.selection = None;
        }
    }

    fn open(&self, path: &[String], query: &Query) -> bool {
        query.active() || (path.is_empty() != self.flipped.contains(path))
    }

    fn toggle(&mut self, path: &[String], query: &Query) {
        if !query.active() && !self.flipped.remove(path) {
            self.flipped.insert(path.to_vec());
        }
    }
}

/// Leaves room for all headings, two rows of controls, and a scroll area
/// for each source. My Patterns receives the remaining height.
pub(super) fn section_heights(height: f32, scale: f32) -> (f32, f32) {
    ((height * 0.20).min(104.0 * scale), (height * 0.28).min(160.0 * scale))
}

fn scroll<R>(ui: &mut Ui, id: &str, height: f32, draw: impl FnOnce(&mut Ui) -> R) -> R {
    let size = egui::vec2(ui.available_width(), height);
    let (room, _) = ui.allocate_exact_size(size, Sense::hover());
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(room));
    child.set_clip_rect(room.intersect(ui.clip_rect()));
    egui::ScrollArea::vertical()
        .id_salt(id)
        .max_height(height)
        .auto_shrink([false, false])
        .show(&mut child, draw)
        .inner
}

pub(super) fn section(
    ui: &mut Ui,
    height: f32,
    state: &mut State,
    folders: &[LibraryFolder],
    query: &Query,
    mode: StyleListMode,
) -> Option<Selection> {
    scroll(ui, "hatch_library_tree", height, |ui| {
        let mut clicked = None;
        let total = folders.iter().map(pattern_count).sum();
        if group(ui, state, &[], "Library", total, query, &mut clicked) {
            let mut path = Vec::new();
            for folder in folders {
                tree(ui, state, folder, &mut path, query, mode, &mut clicked);
            }
        }
        clicked
    })
}

fn group(
    ui: &mut Ui,
    state: &mut State,
    path: &[String],
    title: &str,
    count: usize,
    query: &Query,
    clicked: &mut Option<Selection>,
) -> bool {
    let open = state.open(path, query);
    let selected = matches!(&state.selection, Some(Selection::Folder(p)) if p.as_slice() == path);
    ui.push_id(path, |ui| {
        ui.horizontal(|ui| {
            // The kit header toggles on both its arrow and its own label.
            // Give it only the disclosure, and use a separate selectable name.
            let (toggle, _) = folding_group::header(ui, "", None, !path.is_empty(), open);
            if toggle {
                state.toggle(path, query);
            }
            if ui.selectable_label(selected, title).clicked() {
                *clicked = Some(Selection::Folder(path.to_vec()));
            }
            ui.weak(count.to_string());
        });
    });
    state.open(path, query)
}

fn tree(
    ui: &mut Ui,
    state: &mut State,
    folder: &LibraryFolder,
    path: &mut FolderPath,
    query: &Query,
    mode: StyleListMode,
    clicked: &mut Option<Selection>,
) {
    if !query.folder(folder) {
        return;
    }
    path.push(folder.name.clone());
    let folder_id = egui::Id::unique(path.as_slice());
    ui.indent(folder_id, |ui| {
        if group(ui, state, path, &folder.name, pattern_count(folder), query, clicked) {
            for child in &folder.folders {
                tree(ui, state, child, path, query, mode, clicked);
            }
            let patterns = folder.patterns.iter().filter(|pattern| query.pattern(pattern));
            if mode == StyleListMode::Thumbnails {
                let pictures = patterns.map(|pattern| Card {
                    data: &pattern.data,
                    title: &pattern.title,
                    size: None,
                });
                if let Some(name) = cards(ui, pictures, 2, 48.0, |name| {
                    pattern_selected(state, path, name)
                }) {
                    *clicked = Some(Selection::Pattern(path.clone(), name));
                }
            } else {
                let height = manager_window::LIST_ROW * spatial_ui_kit::theme::current_text_scale(ui);
                for pattern in patterns {
                    let size = egui::vec2(ui.available_width(), height);
                    let rect = Rect::from_min_size(ui.next_widget_position(), size);
                    if !ui.is_rect_visible(rect) {
                        ui.allocate_space(size);
                        continue;
                    }
                    let name = &pattern.data.name;
                    if manager_window::list_row(ui, &pattern.title, "", pattern_selected(state, path, name))
                        .hover_hint(name)
                        .clicked()
                    {
                        *clicked = Some(Selection::Pattern(path.clone(), name.clone()));
                    }
                }
            }
        }
    });
    path.pop();
}

fn pattern_selected(state: &State, path: &[String], name: &str) -> bool {
    matches!(&state.selection, Some(Selection::Pattern(p, n)) if p.as_slice() == path && n == name)
}

pub(super) fn drawing_section(
    ui: &mut Ui,
    height: f32,
    patterns: &[&FillPatternDefData],
    selected: Option<&str>,
) -> Option<String> {
    scroll(ui, "hatch_library_drawing", height, |ui| {
        manager_window::list_heading(ui, "This Drawing");
        if patterns.is_empty() {
            return None;
        }
        cards(
            ui,
            patterns.iter().map(|&data| Card { data, title: &data.name, size: None }),
            3,
            48.0,
            |name| selected.is_some_and(|selected| selected.eq_ignore_ascii_case(name)),
        )
    })
}

struct Card<'a> {
    data: &'a FillPatternDefData,
    title: &'a str,
    size: Option<&'a str>,
}

fn cards<'a>(
    ui: &mut Ui,
    cards: impl Iterator<Item = Card<'a>>,
    columns: usize,
    picture_height: f32,
    selected: impl Fn(&str) -> bool,
) -> Option<String> {
    let scale = spatial_ui_kit::theme::current_text_scale(ui);
    let gap = ui.spacing().item_spacing.x;
    let width = ((ui.available_width() - gap * (columns - 1) as f32) / columns as f32).max(1.0);
    let mut clicked = None;
    let mut cards = cards.peekable();
    while cards.peek().is_some() {
        ui.horizontal(|ui| {
            for card in cards.by_ref().take(columns) {
                if let Some(name) =
                    draw_card(ui, card, width, picture_height * scale, &selected, paint_picture)
                {
                    clicked = Some(name);
                }
            }
        });
    }
    clicked
}

fn draw_card(
    ui: &mut Ui,
    card: Card<'_>,
    width: f32,
    picture_height: f32,
    selected: &impl Fn(&str) -> bool,
    paint: impl FnOnce(&Ui, Rect, &FillPatternDefData),
) -> Option<String> {
    let scale = spatial_ui_kit::theme::current_text_scale(ui);
    let caption_height = if card.size.is_some() { 72.0 } else { 22.0 } * scale;
    let size = egui::vec2(width, picture_height + caption_height);
    let pending_rect = Rect::from_min_size(ui.next_widget_position(), size);
    if !ui.is_rect_visible(pending_rect) {
        ui.allocate_space(size);
        return None;
    }
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    if !ui.is_rect_visible(rect) {
        return None;
    }
    let on = selected(&card.data.name);
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, card.title));
    if on || response.hovered() {
        let fill = if on { ui.visuals().selection.bg_fill } else { ui.visuals().widgets.hovered.weak_bg_fill };
        ui.painter().rect_filled(rect, 6.0, fill);
    }
    let mut picture = rect.shrink(3.0 * scale);
    picture.max.y = rect.top() + picture_height;
    ui.painter().rect_stroke(picture, 4.0, ui.visuals().widgets.noninteractive.bg_stroke, egui::StrokeKind::Inside);
    if picture.is_positive() && ui.is_rect_visible(picture) {
        paint(ui, picture, card.data);
    }
    let caption = Rect::from_min_max(egui::pos2(picture.left(), picture.bottom() + 2.0), rect.max);
    let mut labels = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(caption)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    labels.set_clip_rect(caption.intersect(ui.clip_rect()));
    let title = egui::Label::new(card.title).selectable(false);
    if let Some(size) = card.size {
        labels.add(title.wrap());
        labels.add(egui::Label::new(egui::RichText::new(size).weak()).wrap().selectable(false));
    } else {
        labels.add(title.truncate());
    }
    let hint = card.size.map_or_else(|| card.data.name.clone(), |size| format!("{}\n{size}", card.title));
    response.hover_hint(hint).clicked().then(|| card.data.name.clone())
}

fn gallery<'a>(folder: &'a LibraryFolder, path: &mut FolderPath, out: &mut Vec<(FolderPath, &'a LibraryPattern)>) {
    out.extend(folder.patterns.iter().map(|pattern| (path.clone(), pattern)));
    for child in &folder.folders {
        path.push(child.name.clone());
        gallery(child, path, out);
        path.pop();
    }
}

pub(super) enum ViewAction {
    Select(Selection),
    Save(FolderPath, String),
}

pub(super) fn show_view(
    ui: &mut Ui,
    body: &mut ManagerBody,
    catalog: &dyn PatternCatalog,
    selection: Selection,
    surface: egui::Color32,
    border: Option<(egui::Color32, egui::Stroke)>,
    notice: Option<&Result<String, String>>,
) -> Option<ViewAction> {
    match selection {
        Selection::Folder(path) => {
            let folders = catalog.library()?;
            let title = if path.is_empty() { "Library".into() } else { path.join(" / ") };
            body.name(ui, &title);
            let mut items = Vec::new();
            if path.is_empty() {
                for folder in folders {
                    gallery(folder, &mut vec![folder.name.clone()], &mut items);
                }
            } else {
                gallery(folder_at(folders, &path)?, &mut path.clone(), &mut items);
            }
            body.side(ui, |ui| {
                ui.push_id(("hatch_library_gallery", &path), |ui| {
                    let scale = spatial_ui_kit::theme::current_text_scale(ui);
                    let columns = ((ui.available_width() / (176.0 * scale)) as usize).clamp(1, 3);
                    let gap = ui.spacing().item_spacing.x;
                    let width = ((ui.available_width() - gap * (columns - 1) as f32) / columns as f32).max(1.0);
                    let mut action = None;
                    for row in items.chunks(columns) {
                        ui.horizontal(|ui| {
                            for (folder, pattern) in row {
                                let card = Card { data: &pattern.data, title: &pattern.title, size: Some(&pattern.size) };
                                if let Some(name) = draw_card(ui, card, width, 114.0 * scale, &|_| false, paint_picture) {
                                    action = Some(ViewAction::Select(Selection::Pattern(folder.clone(), name)));
                                }
                            }
                        });
                    }
                    action
                })
                .inner
            })
        }
        Selection::Pattern(path, name) => {
            let pattern = find(catalog, &path, &name)?;
            body.name_with_subtitle(ui, &pattern.title, &path.join(" / "));
            let id = egui::Id::unique(("hatch_library_detail", &path, &name));
            let height = body.parts().side.height();
            let save = body.side(ui, |ui| {
                detail(ui, id, pattern, surface, border, notice, height)
            });
            save.then_some(ViewAction::Save(path, name))
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Camera {
    zoom: f32,
    pan: Vec2,
}

impl Default for Camera {
    fn default() -> Self {
        Self { zoom: 1.0, pan: Vec2::ZERO }
    }
}

fn detail(
    ui: &mut Ui,
    id: egui::Id,
    pattern: &LibraryPattern,
    surface: egui::Color32,
    border: Option<(egui::Color32, egui::Stroke)>,
    notice: Option<&Result<String, String>>,
    height: f32,
) -> bool {
    let scale = spatial_ui_kit::theme::current_text_scale(ui);
    if let Some(notice) = notice {
        let (message, ink) = match notice {
            Ok(message) => (message, ui.visuals().text_color()),
            Err(message) => (message, ui.visuals().warn_fg_color),
        };
        ui.colored_label(ink, message);
    }
    let size = egui::vec2(ui.available_width(), (height * 0.60).max(80.0 * scale));
    let (rect, response) = ui.allocate_exact_size(size, Sense::drag());
    let mut camera: Camera = ui.data(|data| data.get_temp(id)).unwrap_or_default();
    if response.dragged() {
        camera.pan += response.drag_delta();
    } else if response.hovered() {
        let wheel = ui.input_mut(|input| {
            let scroll = input.smooth_scroll_delta.y;
            input.smooth_scroll_delta.y = 0.0;
            scroll
        });
        camera.zoom = (camera.zoom * (1.0 + wheel * 0.001)).clamp(0.25, 8.0);
    }
    ui.data_mut(|data| data.insert_temp(id, camera));
    ui.painter().rect_filled(rect, 12.0, surface);
    paint_cached(ui, rect.shrink(1.0), &pattern.data, camera, 32_000);
    if let Some(border) = border {
        super::editor::finish_pane(ui.painter(), rect, surface, Some(border));
    }
    ui.add_space(6.0 * scale);
    for (label, value) in [
        ("Name", &pattern.data.name),
        ("Size", &pattern.size),
        ("Note", &pattern.note),
        ("Scale", &pattern.scale),
    ] {
        if !value.is_empty() {
            ui.label(format!("{label}: {value}"));
        }
    }
    let width = ui.available_width();
    spatial_ui_kit::row_button::row_button_wide(ui, "Save to My Patterns", width).clicked()
}

pub(super) fn paint_picture(ui: &Ui, rect: Rect, entry: &FillPatternDefData) {
    paint_cached(ui, rect, entry, Camera::default(), 6_000);
}

type Segments = Vec<[egui::Pos2; 2]>;
type Picture = Arc<OnceLock<Segments>>;
type Job = Box<dyn FnOnce() + Send>;

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
struct PictureKey {
    checksum: u64,
    view: [u32; 5],
    budget: usize,
}

#[derive(Default)]
struct Pictures {
    clock: u64,
    entries: HashMap<PictureKey, (Picture, u64)>,
}

fn worker() -> &'static mpsc::SyncSender<Job> {
    static QUEUE: OnceLock<mpsc::SyncSender<Job>> = OnceLock::new();
    QUEUE.get_or_init(|| {
        let (send, receive) = mpsc::sync_channel::<Job>(24);
        std::thread::spawn(move || {
            for job in receive {
                job();
            }
        });
        send
    })
}

fn paint_cached(ui: &Ui, rect: Rect, entry: &FillPatternDefData, camera: Camera, budget: usize) {
    if !rect.is_positive() || !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    let ink = ui.visuals().text_color();
    if entry.is_solid() {
        painter.rect_filled(rect, 4.0, ink);
        return;
    }
    let size = rect.size();
    let key = PictureKey {
        checksum: entry.content_checksum(),
        view: [size.x, size.y, camera.zoom, camera.pan.x, camera.pan.y].map(f32::to_bits),
        budget,
    };
    let cache: Arc<Mutex<Pictures>> = ui.data_mut(|data| {
        let id = egui::Id::unique("hatch_library_pictures");
        let cache = data.get_temp(id).unwrap_or_default();
        data.insert_temp(id, Arc::clone(&cache));
        cache
    });
    let mut cache = cache.lock().expect("picture cache");
    cache.clock += 1;
    let used = cache.clock;
    let picture = if let Some((picture, last_used)) = cache.entries.get_mut(&key) {
        *last_used = used;
        picture.clone()
    } else {
        let picture = Arc::new(OnceLock::new());
        let result = picture.clone();
        let context = ui.ctx().clone();
        let def = entry.def.clone();
        let job = Box::new(move || {
            let points_per_mm = f64::from(size.y * camera.zoom) / readable_size_mm(&def);
            let origin = egui::pos2(camera.pan.x, size.y + camera.pan.y);
            let corner = Coordinate::new(-f64::from(camera.pan.x) / points_per_mm, f64::from(camera.pan.y) / points_per_mm);
            let window = f64::from(size.x.max(size.y)) / points_per_mm;
            let per_family = (budget / def.lines.len().max(1)).clamp(1, 4000);
            let project = |p: Coordinate| {
                origin + egui::vec2((p.x() * points_per_mm) as f32, -(p.y() * points_per_mm) as f32)
            };
            let segments = segments_in_square(&def, corner, window, 1.5 / points_per_mm, per_family)
                .into_iter()
                .map(|(a, b)| [project(a), project(b)])
                .collect();
            let _ = result.set(segments);
            context.request_repaint();
        });
        if worker().try_send(job).is_err() {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(30));
            return;
        }
        if cache.entries.len() >= 128 {
            if let Some(old) = cache.entries.iter().min_by_key(|(_, (_, used))| *used).map(|(key, _)| *key) {
                cache.entries.remove(&old);
            }
        }
        cache.entries.insert(key, (picture.clone(), used));
        picture
    };
    drop(cache);
    if let Some(segments) = picture.get() {
        let offset = rect.min.to_vec2();
        let stroke = egui::Stroke::new(1.0, ink);
        for &[a, b] in segments {
            painter.line_segment([a + offset, b + offset], stroke);
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::PatternUnit;
    use crate::model::catalog::entry;
    use crate::model::editor::{PatternTile, TileUnitPreference};
    use crate::model::line_pattern::LinePattern;
    use crate::ui::{HatchEditorRequest, HatchEvent, HatchHost, HatchTheme, editor};
    use std::cell::Cell;

    fn pattern(name: &str) -> LibraryPattern {
        LibraryPattern {
            data: entry(name),
            title: name.into(),
            size: "8 inch".into(),
            note: "Running bond".into(),
            scale: "True size".into(),
        }
    }

    fn folder(name: &str, patterns: &[&str], folders: Vec<LibraryFolder>) -> LibraryFolder {
        LibraryFolder {
            name: name.into(),
            folders,
            patterns: patterns.iter().map(|name| pattern(name)).collect(),
        }
    }

    struct Catalog {
        mine: Vec<FillPatternDefData>,
        folders: Option<Vec<LibraryFolder>>,
    }

    impl PatternCatalog for Catalog {
        fn patterns(&self) -> &[FillPatternDefData] {
            &self.mine
        }

        fn library(&self) -> Option<&[LibraryFolder]> {
            self.folders.as_deref()
        }
    }

    fn catalog() -> Catalog {
        let editable = |name| {
            let mut data = entry(name);
            data.source_tile = Some(PatternTile::new_square(100.0));
            data
        };
        Catalog {
            mine: vec![editable("Shared"), editable("Tail Pattern")],
            folders: Some(vec![
                folder("Masonry", &[], vec![folder("Brick", &["Shared"], vec![])]),
                folder("Other", &[], vec![folder("Brick", &["Different"], vec![])]),
            ]),
        }
    }

    struct Host;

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
            "Test host"
        }
    }

    #[derive(Default)]
    struct Rig {
        ctx: egui::Context,
        time: f64,
    }

    impl Rig {
        fn frame(
            &mut self,
            catalog: &Catalog,
            input: Vec<egui::Event>,
        ) -> (Vec<HatchEvent>, Vec<(String, Rect)>) {
            self.time += 0.1;
            let mut events = Vec::new();
            let out = self.ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1100.0, 720.0))),
                    time: Some(self.time),
                    events: input,
                    ..Default::default()
                },
                |ui| {
                    let request = HatchEditorRequest {
                        editing: Some("Shared".into()),
                        copy: false,
                        retargets: false,
                    };
                    events = editor::render_viewport(
                        ui, &request, &Host, catalog, TileUnitPreference::Centimeters,
                    );
                },
            );
            fn texts(shape: &egui::Shape, clip: Rect, found: &mut Vec<(String, Rect)>) {
                match shape {
                    egui::Shape::Text(text) if clip.intersects(text.visual_bounding_rect()) => {
                        found.push((text.galley.text().to_owned(), text.visual_bounding_rect()));
                    }
                    egui::Shape::Vec(shapes) => {
                        for shape in shapes {
                            texts(shape, clip, found);
                        }
                    }
                    _ => {}
                }
            }
            let mut found = Vec::new();
            for shape in &out.shapes {
                texts(&shape.shape, shape.clip_rect, &mut found);
            }
            out.drop_without_applying_deltas();
            (events, found)
        }

        fn click(
            &mut self,
            catalog: &Catalog,
            at: egui::Pos2,
            button: egui::PointerButton,
        ) -> Vec<HatchEvent> {
            let mut events = self.frame(catalog, vec![egui::Event::PointerMoved(at)]).0;
            for pressed in [true, false] {
                events.extend(self.frame(catalog, vec![egui::Event::PointerButton {
                    pos: at, button, pressed, modifiers: Default::default(),
                }]).0);
            }
            events
        }
    }

    #[test]
    fn no_library_keeps_original_list_and_hides_search() {
        let mut catalog = catalog();
        catalog.folders = None;
        let mut rig = Rig::default();
        let (_, labels) = rig.frame(&catalog, vec![]);
        let has = |name: &str| labels.iter().any(|(text, _)| text == name);
        assert!(has("Hatch Patterns"));
        assert!(!has("Library"));
        assert!(!has("Search all patterns"));
        assert!(looking_at(&rig.ctx).is_none());
    }

    #[test]
    fn library_view_ignores_mutation_gestures_and_sends_only_its_copy_event() {
        let catalog = catalog();
        let mut rig = Rig::default();
        rig.frame(&catalog, vec![]);
        let path = vec!["Masonry".into(), "Brick".into()];
        let mut state = State::default();
        let clear = Query::new("");
        state.toggle(&path[..1], &clear);
        state.toggle(&path, &clear);
        super::super::list::set_library_state(&rig.ctx, state);
        let (_, labels) = rig.frame(&catalog, vec![]);
        let row = labels.iter()
            .filter(|(text, _)| text == "Shared")
            .max_by(|a, b| a.1.top().total_cmp(&b.1.top()))
            .unwrap().1.center();
        assert!(rig.click(&catalog, row, egui::PointerButton::Primary).is_empty());
        assert_eq!(looking_at(&rig.ctx), Some((path.clone(), "Shared".into())));

        for key in [egui::Key::Delete, egui::Key::F2] {
            for pressed in [true, false] {
                let (events, _) = rig.frame(&catalog, vec![egui::Event::Key {
                    key, physical_key: None, pressed, repeat: false, modifiers: Default::default(),
                }]);
                assert!(events.is_empty(), "{events:?}");
            }
        }
        for button in [egui::PointerButton::Secondary, egui::PointerButton::Primary, egui::PointerButton::Primary] {
            assert!(rig.click(&catalog, row, button).is_empty());
        }
        assert_eq!(looking_at(&rig.ctx), Some((path.clone(), "Shared".into())));
        let (_, labels) = rig.frame(&catalog, vec![]);
        let save = labels.iter().find(|(text, _)| text == "Save to My Patterns").unwrap().1.center();
        assert_eq!(
            rig.click(&catalog, save, egui::PointerButton::Primary),
            vec![HatchEvent::SaveLibraryCopy { folder: path, name: "Shared".into() }],
        );
    }

    #[test]
    fn shared_name_has_two_sources_and_one_library_selection() {
        let catalog = catalog();
        let path = vec!["Masonry".into(), "Brick".into()];
        let mut state = State::default();
        let shared = find(&catalog, &path, "shared").unwrap();
        assert!(catalog.find("shared").is_some());
        assert!(catalog.find("Different").is_none());
        assert_eq!(catalog.unique_name("Different"), "Different");
        assert!(!pattern_selected(&state, &path, &shared.data.name));
        state.selection = Some(Selection::Pattern(path.clone(), shared.data.name.clone()));
        assert!(pattern_selected(&state, &path, "Shared"));
        assert!(!pattern_selected(&state, &["Other".into(), "Brick".into()], "Shared"));
        let mut rig = Rig::default();
        rig.frame(&catalog, vec![]);
        super::super::list::select_library(&rig.ctx, state.selection.unwrap());
        let (_, labels) = rig.frame(&catalog, vec![]);
        // My Patterns still shows the saved row while the detail pane shows the
        // library pattern. Clicking the saved row returns to the waiting editor.
        let mut shared_labels: Vec<_> = labels.into_iter().filter(|(text, _)| text == "Shared").collect();
        shared_labels.sort_by(|a, b| a.1.left().total_cmp(&b.1.left()));
        assert!(shared_labels.len() >= 2);
        assert!(rig.click(&catalog, shared_labels[0].1.center(), egui::PointerButton::Primary).is_empty());
        assert!(looking_at(&rig.ctx).is_none());
    }

    #[test]
    fn search_opens_matches_without_changing_nested_folds() {
        let catalog = catalog();
        let folders = catalog.library().unwrap();
        let parent = vec!["Masonry".into()];
        let child = vec!["Masonry".into(), "Brick".into()];
        let other = vec!["Other".into(), "Brick".into()];
        let mut state = State::default();
        let clear = Query::new("");
        let search = Query::new("RUNNING");
        assert!(state.open(&[], &clear));
        state.toggle(&parent, &clear);
        assert!(!state.open(&child, &clear));
        state.toggle(&child, &clear);
        assert!(state.open(&child, &clear));
        assert!(!state.open(&other, &clear));
        assert!(search.folder(&folders[0]));
        assert!(state.open(&other, &search));
        state.toggle(&child, &search);
        assert!(state.open(&parent, &clear));
        assert!(state.open(&child, &clear));
        assert!(!state.open(&other, &clear));
        assert_eq!(Query::new("absent").empty_message("absent", false).as_deref(), Some("Nothing matches “absent”."));
        let mut patterns = Vec::new();
        patterns_below(&folders[0], &mut patterns);
        assert_eq!(pattern_count(&folders[0]), 1);
        assert!(pattern_matches(patterns[0], "8 INCH"));
        assert!(!folder_matches(&folders[0], "absent"));
    }

    #[test]
    fn shared_search_shows_empty_message_and_selects_the_filtered_row() {
        let catalog = catalog();
        let mut rig = Rig::default();
        for _ in 0..3 {
            rig.frame(&catalog, vec![]);
        }
        let (_, labels) = rig.frame(&catalog, vec![]);
        let search = labels.iter().find(|(text, _)| text == "Search all patterns").unwrap().1.center();
        rig.click(&catalog, search, egui::PointerButton::Primary);
        rig.frame(&catalog, vec![egui::Event::Text("absent".into())]);
        let (_, labels) = rig.frame(&catalog, vec![]);
        assert!(labels.iter().any(|(text, _)| text.starts_with("Nothing matches")));

        let modifiers = egui::Modifiers { ctrl: true, command: true, ..Default::default() };
        rig.frame(&catalog, vec![
            egui::Event::Key {
                key: egui::Key::A, physical_key: None, pressed: true, repeat: false, modifiers,
            },
            egui::Event::Text("tAiL".into()),
        ]);
        let (_, labels) = rig.frame(&catalog, vec![]);
        let tail = labels.iter().find(|(text, _)| text == "Tail Pattern").unwrap().1.center();
        assert!(
            matches!(
                rig.click(&catalog, tail, egui::PointerButton::Primary).as_slice(),
                [HatchEvent::Open(request)] if request.editing.as_deref() == Some("Tail Pattern")
            ),
        );
    }

    #[test]
    fn only_visible_cards_request_pictures() {
        let ctx = egui::Context::default();
        let requests = Cell::new(0);
        let entry = entry("Sample");
        let out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let at = ui.next_widget_position();
            ui.set_clip_rect(Rect::from_min_size(at, egui::vec2(200.0, 65.0)));
            for _ in 0..20 {
                draw_card(
                    ui,
                    Card { data: &entry, title: "Sample", size: None },
                    160.0,
                    48.0,
                    &|_| false,
                    |_, _, _| requests.set(requests.get() + 1),
                );
            }
        });
        out.drop_without_applying_deltas();
        assert_eq!(requests.get(), 1);
    }

    #[test]
    fn dirty_library_copy_waits_for_the_same_switch_guard() {
        let catalog = catalog();
        let mut rig = Rig::default();
        rig.frame(&catalog, vec![]);
        let folder = vec!["Masonry".into(), "Brick".into()];
        super::super::list::select_library(&rig.ctx, Selection::Pattern(folder.clone(), "Shared".into()));
        assert_eq!(
            super::super::list::ask_to_save_library_copy(
                &rig.ctx, folder.clone(), "Shared".into(), true,
            ),
            None,
        );
        for _ in 0..3 {
            assert!(rig.frame(&catalog, vec![]).0.is_empty());
        }
        let (_, labels) = rig.frame(&catalog, vec![]);
        let discard = labels.iter().find(|(text, _)| text == "Discard").unwrap().1.center();
        assert_eq!(
            rig.click(&catalog, discard, egui::PointerButton::Primary),
            vec![HatchEvent::SaveLibraryCopy { folder, name: "Shared".into() }],
        );
    }

    #[test]
    fn reset_forgets_the_library_view_and_query() {
        let catalog = catalog();
        let mut rig = Rig::default();
        rig.frame(&catalog, vec![]);
        let state = State {
            search: "absent".into(),
            selection: Some(Selection::Pattern(vec!["Masonry".into(), "Brick".into()], "Shared".into())),
            ..Default::default()
        };
        super::super::list::set_library_state(&rig.ctx, state);
        assert!(looking_at(&rig.ctx).is_some());
        super::super::list::reset(&rig.ctx);
        assert!(looking_at(&rig.ctx).is_none());
        let (_, labels) = rig.frame(&catalog, vec![]);
        assert!(!labels.iter().any(|(text, _)| text.starts_with("Nothing matches")));
    }
}

