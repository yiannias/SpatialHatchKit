//! The optional library tree, gallery, and read-only pattern view.

use crate::model::Coordinate;
use crate::model::catalog::{
    FillPatternDefData, LibraryFolder, LibraryPattern, LibrarySection, PatternCatalog,
};
use crate::ui::headings::Headings;
use crate::ui::ListHeading;
use egui::{Rect, Sense, Ui, Vec2};
use spatial_ui_kit::manager_window::{self, ManagerBody};
use spatial_ui_kit::navigation::{
    TREE_ARROW_SLOT, TreeRow, TreeRowResponse, paint_tree_guides_to_arrows, tree_row,
    tree_row_indented,
};
use spatial_ui_kit::sketch::StyleListMode;
use spatial_ui_kit::style_list::wide_tiles::WideTiles;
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
    let (_, contents) = Libraries::new(catalog).view(&Source::Library)?;
    contents.at(path)?.find(name)
}

/// Resolves a [`HatchEvent::SaveFromLibrary`] source. An empty path means the
/// section root. Folder names match exactly, and pattern names ignore ASCII case.
pub fn find_in<'a>(
    catalog: &'a dyn PatternCatalog,
    library: &str,
    folder: &[String],
    name: &str,
) -> Option<&'a LibraryPattern> {
    let (_, contents) = Libraries::new(catalog).view(&Source::Named(library.to_owned()))?;
    contents.at(folder)?.find(name)
}

/// The original Library pattern being viewed, as a folder path and pattern
/// name. Check this before opening a copy that finished asynchronously.
pub fn looking_at(ctx: &egui::Context) -> Option<(FolderPath, String)> {
    match super::list::read_only_selection(ctx)? {
        (Source::Library, Selection::Pattern(path, name)) => Some((path, name)),
        _ => None,
    }
}

/// The named library pattern being viewed, as a section ID, folder path, and
/// pattern name. Check this before opening a copy that finished asynchronously.
pub fn looking_at_in(ctx: &egui::Context) -> Option<(String, FolderPath, String)> {
    match super::list::read_only_selection(ctx)? {
        (Source::Named(library), Selection::Pattern(path, name)) => Some((library, path, name)),
        _ => None,
    }
}

/// Leaves the library view and returns to the waiting editor. Search, folder
/// folds, and List / Thumbnails mode are kept.
pub fn leave(ctx: &egui::Context) {
    super::list::leave_library(ctx);
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub(super) enum Source {
    #[default]
    Library,
    Named(String),
}

pub(super) enum Libraries<'a> {
    Legacy(Option<&'a [LibraryFolder]>),
    Named(Vec<LibrarySection<'a>>),
}

impl<'a> Libraries<'a> {
    pub(super) fn new(catalog: &'a dyn PatternCatalog) -> Self {
        match catalog.library_sections() {
            Some(sections) => Self::Named(sections),
            None => Self::Legacy(catalog.library()),
        }
    }

    pub(super) fn shown(&self) -> bool {
        !matches!(self, Self::Legacy(None))
    }

    pub(super) fn named(&self) -> &[LibrarySection<'a>] {
        match self {
            Self::Named(sections) => sections,
            Self::Legacy(_) => &[],
        }
    }

    fn view(&self, source: &Source) -> Option<(&'a str, Contents<'a>)> {
        match (self, source) {
            (Self::Legacy(Some(folders)), Source::Library) => {
                Some(("Library", Contents::library(folders)))
            }
            (Self::Named(sections), Source::Named(id)) => {
                let section = sections.iter().find(|section| &section.id == id)?;
                Some((section.heading, Contents::folder(section.root?)))
            }
            _ => None,
        }
    }

    pub(super) fn has_pattern(&self, source: &Source, folder: &[String], name: &str) -> bool {
        self.view(source)
            .and_then(|(_, contents)| contents.at(folder)?.find(name))
            .is_some()
    }
}

#[derive(Clone, Copy)]
struct Contents<'a> {
    folders: &'a [LibraryFolder],
    patterns: &'a [LibraryPattern],
}

impl<'a> Contents<'a> {
    fn library(folders: &'a [LibraryFolder]) -> Self {
        Self {
            folders,
            patterns: &[],
        }
    }

    fn folder(folder: &'a LibraryFolder) -> Self {
        Self {
            folders: &folder.folders,
            patterns: &folder.patterns,
        }
    }

    fn at(mut self, path: &[String]) -> Option<Self> {
        for name in path {
            self = Self::folder(self.folders.iter().find(|folder| &folder.name == name)?);
        }
        Some(self)
    }

    fn find(self, name: &str) -> Option<&'a LibraryPattern> {
        self.patterns
            .iter()
            .find(|pattern| pattern.data.name.eq_ignore_ascii_case(name))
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

    fn count(&self, folder: &LibraryFolder) -> usize {
        if !self.active() {
            return pattern_count(folder);
        }
        folder
            .patterns
            .iter()
            .filter(|pattern| self.pattern(pattern))
            .count()
            + folder
                .folders
                .iter()
                .map(|child| self.count(child))
                .sum::<usize>()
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
    pub(super) source: Source,
    pub(super) selection: Option<Selection>,
    pub(super) mine_folded: bool,
    pub(super) drawing_folded: bool,
    // The empty path represents the heading, which starts open.
    flipped: HashMap<Source, HashSet<FolderPath>>,
    gallery_visit: u64,
    // The root's name identifies the folder: a section counts as changed only
    // when its root appears, disappears, or is renamed. Items that went away
    // inside the same root are dropped by `validate`.
    roots: HashMap<String, String>,
}

impl State {
    pub(super) fn sync(&mut self, libraries: &Libraries<'_>) -> HashSet<String> {
        let sections = libraries.named();
        let mut changed = HashSet::new();
        self.roots.retain(|id, _| {
            let present = sections
                .iter()
                .any(|section| &section.id == id && section.root.is_some());
            if !present {
                changed.insert(id.clone());
            }
            present
        });
        for section in sections {
            if let Some(root) = section.root {
                if self.roots.get(&section.id) != Some(&root.name) {
                    changed.insert(section.id.clone());
                    self.roots.insert(section.id.clone(), root.name.clone());
                }
            }
        }
        self.flipped.retain(|source, _| match source {
            Source::Library => true,
            Source::Named(id) => sections.iter().any(|section| &section.id == id),
        });
        if matches!(&self.source, Source::Named(id) if changed.contains(id)) {
            self.selection = None;
        }
        self.validate(libraries);
        changed
    }

    pub(super) fn select(&mut self, source: Source, selection: Selection) {
        if matches!(selection, Selection::Folder(_)) {
            self.gallery_visit = self.gallery_visit.wrapping_add(1);
        }
        self.source = source;
        self.selection = Some(selection);
    }

    pub(super) fn gallery_visit(&self) -> u64 {
        self.gallery_visit
    }

    pub(super) fn clear_view(&mut self) {
        self.search.clear();
        self.selection = None;
    }

    fn validate(&mut self, libraries: &Libraries<'_>) {
        let Some(selection) = &self.selection else {
            return;
        };
        let valid = libraries
            .view(&self.source)
            .is_some_and(|(_, contents)| match selection {
                Selection::Folder(path) => contents.at(path).is_some(),
                Selection::Pattern(path, name) => contents
                    .at(path)
                    .and_then(|folder| folder.find(name))
                    .is_some(),
            });
        if !valid {
            self.selection = None;
        }
    }

    fn selection_in(&self, source: &Source) -> Option<&Selection> {
        self.selection.as_ref().filter(|_| &self.source == source)
    }

    fn open(&self, source: &Source, path: &[String], query: &Query) -> bool {
        let flipped = self
            .flipped
            .get(source)
            .is_some_and(|paths| paths.contains(path));
        query.active() || (path.is_empty() != flipped)
    }

    fn toggle(&mut self, source: &Source, path: &[String], query: &Query) {
        if !query.active() {
            let flipped = self.flipped.entry(source.clone()).or_default();
            if !flipped.remove(path) {
                flipped.insert(path.to_vec());
            }
        }
    }
}

const TREE_INDENT: f32 = 16.0;
const PICTURE_INDENT: f32 = 44.0;
const GUIDE_GAP: f32 = 3.0;
pub(super) const PICTURE_HEIGHT: f32 = 52.0;

/// Each source takes the same heading and a short divider.
pub(super) fn source_heading(
    ui: &mut Ui,
    label: &str,
    count: usize,
    open: bool,
    scale: f32,
) -> TreeRowResponse {
    tree_row(
        ui,
        TreeRow {
            label,
            count: Some(count),
            open: Some(open),
            strong: true,
            selectable: false,
            selected: false,
        },
        scale,
    )
}

pub(super) fn source_divider(ui: &mut Ui, scale: f32) {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), 9.0 * scale),
        Sense::hover(),
    );
    let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
    ui.painter().hline(rect.x_range(), rect.center().y, stroke);
}

pub(super) fn section(
    ui: &mut Ui,
    state: &mut State,
    folders: &[LibraryFolder],
    query: &Query,
    mode: StyleListMode,
    scale: f32,
    headings: &mut Headings<'_>,
) -> Option<Selection> {
    let mut tree = LibraryTree {
        state,
        source: Source::Library,
        query,
        mode,
        scale,
        clicked: None,
    };
    let mut path = Vec::new();
    let heading = tree_row(
        ui,
        tree.row(
            &path,
            "Library",
            folders.iter().map(|folder| query.count(folder)).sum(),
            true,
        ),
        scale,
    );
    headings.interact(ui, &ListHeading::Library(String::new()), &heading.response);
    tree.handle_row(ui, &path, &heading);
    if tree.state.open(&tree.source, &path, query) {
        let children: Vec<_> = folders
            .iter()
            .filter_map(|folder| tree.folder(ui, folder, &mut path))
            .collect();
        paint_tree_guides_to_arrows(ui, heading.rect, &children);
    }
    tree.clicked
}

pub(super) fn named_section(
    ui: &mut Ui,
    state: &mut State,
    section: &LibrarySection<'_>,
    index: usize,
    query: &Query,
    mode: StyleListMode,
    scale: f32,
    headings: &mut Headings<'_>,
) -> Option<Selection> {
    let source = Source::Named(section.id.clone());
    ui.push_id(&source, |ui| {
        let mut tree = LibraryTree {
            state,
            source: source.clone(),
            query,
            mode,
            scale,
            clicked: None,
        };
        let mut row = tree.row(
            &[],
            section.heading,
            section.root.map_or(0, |root| query.count(root)),
            section.root.is_some(),
        );
        if section.root.is_none() {
            row.count = None;
            row.open = None;
        }
        let heading = headings.named(ui, index, row, scale);
        tree.handle_row(ui, &[], &heading);

        let mut path = Vec::new();
        if section.root.is_none() || tree.state.open(&tree.source, &path, query) {
            if let Some(message) = section.message {
                ui.add(
                    egui::Label::new(egui::RichText::new(message).weak())
                        .truncate()
                        .selectable(false),
                )
                .hover_hint(message);
            }
            if let Some(root) = section.root {
                let mut children = Vec::new();
                tree.patterns(ui, &root.patterns, &path, &mut children);
                for folder in &root.folders {
                    children.extend(tree.folder(ui, folder, &mut path));
                }
                paint_tree_guides_to_arrows(ui, heading.rect, &children);
            }
        }
        tree.clicked
    })
    .inner
}

pub(super) fn paint_folder_glyph(
    painter: &egui::Painter,
    rect: Rect,
    ink: egui::Color32,
    scale: f32,
) {
    let tab = rect.top() + rect.height() * 0.24;
    let left = rect.left();
    painter.add(egui::Shape::closed_line(
        vec![
            rect.left_top(),
            egui::pos2(left + rect.width() * 0.36, rect.top()),
            egui::pos2(left + rect.width() * 0.51, tab),
            egui::pos2(rect.right(), tab),
            rect.right_bottom(),
            rect.left_bottom(),
        ],
        egui::Stroke::new(1.2 * scale, ink),
    ));
}

/// Gives pattern names room after the parent's arrow slot and puts the tiles
/// at the same left edge until a deep branch needs more room for its guide.
pub(super) fn pattern_rows<R>(
    ui: &mut Ui,
    scale: f32,
    mode: StyleListMode,
    depth: usize,
    draw: impl FnOnce(&mut Ui) -> R,
) -> R {
    let parent_indent = depth as f32 * TREE_INDENT;
    let indent = match mode {
        StyleListMode::Thumbnails => {
            PICTURE_INDENT.max(parent_indent + TREE_ARROW_SLOT / 2.0 + GUIDE_GAP)
        }
        StyleListMode::List => parent_indent + TREE_INDENT + TREE_ARROW_SLOT,
    };
    let mut area = ui.available_rect_before_wrap();
    area.min.x = (area.left() + indent * scale).min(area.right());
    ui.scope_builder(egui::UiBuilder::new().max_rect(area), draw)
        .inner
}

struct LibraryTree<'a> {
    state: &'a mut State,
    source: Source,
    query: &'a Query,
    mode: StyleListMode,
    scale: f32,
    clicked: Option<Selection>,
}

impl LibraryTree<'_> {
    fn row<'a>(
        &self,
        path: &[String],
        label: &'a str,
        count: usize,
        selectable: bool,
    ) -> TreeRow<'a> {
        let selected = matches!(self.state.selection_in(&self.source), Some(Selection::Folder(p)) if p.as_slice() == path);
        TreeRow {
            label,
            count: Some(count),
            open: Some(self.state.open(&self.source, path, self.query)),
            strong: true,
            selectable,
            selected,
        }
    }

    fn folder_row(
        &mut self,
        ui: &mut Ui,
        path: &[String],
        label: &str,
        count: usize,
    ) -> (Rect, Option<bool>) {
        let indent = path.len() as f32 * TREE_INDENT;
        let spec = self.row(path, label, count, true);
        let open = spec.open;
        let row = tree_row_indented(ui, spec, self.scale, indent);
        self.handle_row(ui, path, &row);
        let mut guide_rect = row.rect;
        guide_rect.min.x = (guide_rect.left() + indent * self.scale).min(guide_rect.right());
        (guide_rect, open)
    }

    fn handle_row(&mut self, ui: &Ui, path: &[String], row: &TreeRowResponse) {
        if row.toggled && !self.query.active() {
            self.state.toggle(&self.source, path, self.query);
            ui.ctx().request_repaint();
        }
        if row.clicked {
            self.clicked = Some(Selection::Folder(path.to_vec()));
        }
    }

    fn folder(
        &mut self,
        ui: &mut Ui,
        folder: &LibraryFolder,
        path: &mut FolderPath,
    ) -> Option<(Rect, Option<bool>)> {
        let count = self.query.count(folder);
        if self.query.active() && count == 0 {
            return None;
        }
        path.push(folder.name.clone());
        let id = egui::Id::unique(path.as_slice());
        let rect = ui
            .push_id(id, |ui| {
                let (rect, arrow) = self.folder_row(ui, path, &folder.name, count);
                if self.state.open(&self.source, path, self.query) {
                    let mut children = Vec::new();
                    for child in &folder.folders {
                        children.extend(self.folder(ui, child, path));
                    }
                    self.patterns(ui, &folder.patterns, path, &mut children);
                    paint_tree_guides_to_arrows(ui, rect, &children);
                }
                (rect, arrow)
            })
            .inner;
        path.pop();
        Some(rect)
    }

    fn patterns(
        &mut self,
        ui: &mut Ui,
        folder_patterns: &[LibraryPattern],
        path: &[String],
        children: &mut Vec<(Rect, Option<bool>)>,
    ) {
        let selected = self.state.selection_in(&self.source);
        let clicked = pattern_rows(ui, self.scale, self.mode, path.len(), |ui| {
            let patterns = folder_patterns
                .iter()
                .enumerate()
                .filter(|(_, pattern)| self.query.pattern(pattern))
                .map(|(index, pattern)| {
                    (index, Card { data: &pattern.data, title: &pattern.title })
                });
            sidebar_patterns(
                ui,
                patterns,
                self.mode,
                self.scale,
                Some(folder_patterns),
                paint_picture_at_height,
                |name| matches!(selected, Some(Selection::Pattern(p, n)) if p.as_slice() == path && n == name),
                |rect| children.push((rect, None)),
            )
        });
        if let Some(name) = clicked {
            self.clicked = Some(Selection::Pattern(path.to_vec(), name));
        }
    }
}

pub(super) fn drawing_section(
    ui: &mut Ui,
    patterns: &[&FillPatternDefData],
    selected: Option<&str>,
    mode: StyleListMode,
    scale: f32,
) -> Option<String> {
    sidebar_patterns(
        ui,
        patterns
            .iter()
            .map(|&data| Card {
                data,
                title: &data.name,
            })
            .enumerate(),
        mode,
        scale,
        None,
        |ui, rect, data, _| {
            super::drawing_patterns::paint_picture(
                ui.painter(),
                rect,
                data,
                ui.visuals().text_color(),
            );
        },
        |name| selected.is_some_and(|selected| selected.eq_ignore_ascii_case(name)),
        |_| {},
    )
}

struct Card<'a> {
    data: &'a FillPatternDefData,
    title: &'a str,
}

fn sidebar_patterns<'a>(
    ui: &mut Ui,
    patterns: impl Iterator<Item = (usize, Card<'a>)>,
    mode: StyleListMode,
    scale: f32,
    folder_patterns: Option<&[LibraryPattern]>,
    paint: impl Fn(&Ui, Rect, &FillPatternDefData, Option<f64>),
    selected: impl Fn(&str) -> bool,
    mut child_rect: impl FnMut(Rect),
) -> Option<String> {
    let mut clicked = None;
    if mode == StyleListMode::Thumbnails {
        ui.spacing_mut().item_spacing.y = 0.0;
        let grid = WideTiles::new(ui, scale, PICTURE_HEIGHT);
        let fit = folder_patterns.map(|folder| {
            // The search changes which cards are drawn, not their scale.
            let size = grid.picture_rect(grid.cell_rect(Rect::ZERO, 0)).size();
            grid_heights(ui, size, folder.iter().map(|pattern| &pattern.data))
        });
        let mut patterns = patterns.peekable();
        while patterns.peek().is_some() {
            let band = grid.allocate_row(ui);
            child_rect(band);
            for (column, (index, card)) in patterns.by_ref().take(grid.columns()).enumerate() {
                let cell = grid.cell_rect(band, column);
                if !ui.is_rect_visible(cell) {
                    continue;
                }
                let response = ui.interact(
                    cell,
                    ui.scope_id().with(("pattern_card", index)),
                    Sense::click(),
                );
                let name = &card.data.name;
                let on = selected(name);
                response.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::Role::RadioButton,
                        ui.is_enabled(),
                        on,
                        card.title,
                    )
                });
                let height = fit.as_ref().and_then(|heights| heights[index]);
                grid.paint_picture(ui, cell, on || response.hovered(), |ui, rect| {
                    paint(ui, rect, card.data, height)
                });
                let _ = grid.paint_caption(ui, cell, card.title, 0.0);
                if response.hover_hint(name).clicked() {
                    clicked = Some(name.clone());
                }
            }
        }
    } else {
        let size = egui::vec2(ui.available_width(), manager_window::LIST_ROW * scale);
        for (_, card) in patterns {
            let rect = Rect::from_min_size(ui.next_widget_position(), size);
            child_rect(rect);
            if !ui.is_rect_visible(rect) {
                ui.allocate_space(size);
                continue;
            }
            let name = &card.data.name;
            if manager_window::list_row(ui, card.title, "", selected(name))
                .hover_hint(name)
                .clicked()
            {
                clicked = Some(name.clone());
            }
        }
    }
    clicked
}

fn draw_card(
    ui: &mut Ui,
    pattern: &LibraryPattern,
    width: f32,
    picture_height: f32,
    paint: impl FnOnce(&Ui, Rect, &FillPatternDefData),
) -> Option<String> {
    let scale = spatial_ui_kit::theme::current_text_scale(ui);
    let inset = 3.0 * scale;
    let size = egui::vec2(width, picture_height + 72.0 * scale);
    let pending_rect = Rect::from_min_size(ui.next_widget_position(), size);
    if !ui.is_rect_visible(pending_rect) {
        ui.allocate_space(size);
        return None;
    }
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    if !ui.is_rect_visible(rect) {
        return None;
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::RadioButton, true, false, &pattern.title)
    });
    if response.hovered() {
        ui.painter()
            .rect_filled(rect, 6.0, ui.visuals().widgets.hovered.weak_bg_fill);
    }
    let mut picture = rect.shrink(inset);
    picture.max.y = rect.top() + picture_height;
    ui.painter().rect_stroke(
        picture,
        4.0,
        ui.visuals().widgets.noninteractive.bg_stroke,
        egui::StrokeKind::Inside,
    );
    if picture.is_positive() && ui.is_rect_visible(picture) {
        paint(ui, picture, &pattern.data);
    }
    let caption = Rect::from_min_max(egui::pos2(picture.left(), picture.bottom() + 2.0), rect.max);
    let mut labels = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(caption)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    labels.set_clip_rect(caption.intersect(ui.clip_rect()));
    labels.add(
        egui::Label::new(pattern.title.as_str())
            .wrap()
            .selectable(false),
    );
    labels.add(
        egui::Label::new(egui::RichText::new(pattern.size.as_str()).weak())
            .wrap()
            .selectable(false),
    );
    let hint = format!("{}\n{}", pattern.title, pattern.size);
    response
        .hover_hint(hint)
        .clicked()
        .then(|| pattern.data.name.clone())
}

fn draw_gallery_row(
    ui: &mut Ui,
    row: &[(FolderPath, &LibraryPattern)],
    fits: &[Option<f64>],
    width: f32,
    height: f32,
    paint: impl Fn(&Ui, Rect, &FillPatternDefData, Option<f64>),
) -> Option<Selection> {
    ui.horizontal_top(|ui| {
        let mut picked = None;
        for ((folder, pattern), &fit) in row.iter().zip(fits) {
            if let Some(name) = draw_card(ui, pattern, width, height, |ui, rect, entry| {
                paint(ui, rect, entry, fit)
            }) {
                picked = Some(Selection::Pattern(folder.clone(), name));
            }
        }
        picked
    })
    .inner
}

fn gallery<'a>(contents: Contents<'a>, path: &mut FolderPath, out: &mut Vec<(FolderPath, &'a LibraryPattern)>) {
    out.extend(contents.patterns.iter().map(|pattern| (path.clone(), pattern)));
    for child in contents.folders {
        path.push(child.name.clone());
        gallery(Contents::folder(child), path, out);
        path.pop();
    }
}

fn gallery_columns(available: f32, gap: f32, scale: f32) -> (usize, f32, f32) {
    let height = 114.0 * scale;
    let original = ((available / (176.0 * scale)) as usize).clamp(1, 3);
    let for_aspect = ((available + gap) / (2.0 * height + gap)).ceil() as usize;
    let columns = original.max(for_aspect);
    let width = ((available - gap * (columns - 1) as f32) / columns as f32).max(1.0);
    (columns, width, height)
}

pub(super) enum ViewAction {
    Select(Selection),
    Save(FolderPath, String),
}

pub(super) fn show_view(
    ui: &mut Ui,
    body: &mut ManagerBody,
    libraries: &Libraries<'_>,
    (source, selection): (&Source, Selection),
    surface: egui::Color32,
    border: Option<(egui::Color32, egui::Stroke)>,
    notice: Option<&Result<String, String>>,
) -> Option<ViewAction> {
    let (heading, contents) = libraries.view(source)?;
    match selection {
        Selection::Folder(path) => {
            let title = if path.is_empty() { heading.into() } else { path.join(" / ") };
            body.name(ui, &title);
            let mut items = Vec::new();
            gallery(contents.at(&path)?, &mut path.clone(), &mut items);
            let visit = super::list::library_gallery_visit(ui.ctx());
            // Namespace the shared manager's scroll area as well as its rows.
            ui.push_id(("hatch_library_gallery", source, visit), |ui| {
                body.side(ui, |ui| {
                    let scale = spatial_ui_kit::theme::current_text_scale(ui);
                    let gap = ui.spacing().item_spacing.x;
                    let (columns, width, height) = gallery_columns(ui.available_width(), gap, scale);
                    let mut action = None;
                    let sample_size = egui::vec2(width - 6.0 * scale, height - 3.0 * scale);
                    let fits = grid_heights(
                        ui,
                        sample_size,
                        items.iter().map(|(_, pattern)| &pattern.data),
                    );
                    for (row, fits) in items.chunks(columns).zip(fits.chunks(columns)) {
                        if let Some(pick) =
                            draw_gallery_row(ui, row, fits, width, height, paint_picture_at_height)
                        {
                            action = Some(ViewAction::Select(pick));
                        }
                    }
                    action
                })
            })
            .inner
        }
        Selection::Pattern(path, name) => {
            let pattern = contents.at(&path)?.find(&name)?;
            body.name_with_subtitle(ui, &pattern.title, &path.join(" / "));
            let id = egui::Id::unique(("hatch_library_detail", source, &path, &name));
            let height = body.parts().side.height();
            let save = body.side(ui, |ui| {
                detail(ui, id, pattern, surface, border, notice, height)
            });
            save.then_some(ViewAction::Save(path, name))
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Camera {
    zoom: f32,
    pan: Vec2,
}

impl Default for Camera {
    fn default() -> Self {
        Self { zoom: 1.0, pan: Vec2::ZERO }
    }
}

impl Camera {
    fn zoom_by_wheel(&mut self, wheel: f32) {
        self.zoom = (self.zoom * (1.0 + wheel * 0.001)).clamp(0.5, 8.0);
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
        camera.zoom_by_wheel(wheel);
    }
    ui.data_mut(|data| data.insert_temp(id, camera));
    ui.painter().rect_filled(rect, 12.0, surface);
    paint_detail_picture(ui, rect.shrink(1.0), &pattern.data, camera);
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
    paint_picture_at_height(ui, rect, entry, None);
}

fn paint_picture_at_height(ui: &Ui, rect: Rect, entry: &FillPatternDefData, height: Option<f64>) {
    if !rect.is_positive() || !ui.is_rect_visible(rect) {
        return;
    }
    if paint_solid(ui, rect, entry) {
        return;
    }
    let view = PictureView { size: rect.size(), camera: Camera::default() };
    let key = TileKey {
        checksum: entry.content_checksum(),
        size: [view.size.x.to_bits(), view.size.y.to_bits()],
        grid_height: height.map(f64::to_bits),
    };
    let cache = tile_cache(ui);
    let mut cache = cache.lock().expect("picture cache");
    let frame = ui.ctx().cumulative_frame_nr();
    let picture = cache.draw_tile(key, frame, view, || entry.def.clone());
    drop(cache);
    if let Some(picture) = picture {
        if let Some(Some(segments)) = picture.get() {
            paint_segments(ui, rect, segments, view, view);
        }
    }
}

fn tile_cache(ui: &Ui) -> Arc<Mutex<Pictures>> {
    let id = tile_cache_id(ui.ctx());
    ui.data_mut(|data| {
        let cache = data.get_temp(id).unwrap_or_default();
        data.insert_temp(id, Arc::clone(&cache));
        cache
    })
}

fn tile_cache_id(ctx: &egui::Context) -> egui::Id {
    egui::Id::unique(("hatch_library_pictures", ctx.viewport_id()))
}

pub(super) fn finish_tile_pictures(ui: &Ui) {
    let id = tile_cache_id(ui.ctx());
    let cache: Option<Arc<Mutex<Pictures>>> = ui.data(|data| data.get_temp(id));
    let Some(cache) = cache else { return };
    let mut cache = cache.lock().expect("picture cache");
    let frame = ui.ctx().cumulative_frame_nr();
    cache.submit_waiting(
        frame,
        128,
        CACHE_SEGMENTS - 2 * DETAIL_CEILING,
        TILE_CEILING,
        |key, def, view| {
            queue_picture(
                ui,
                def,
                view,
                TILE_BUDGET,
                TILE_CEILING,
                0.0,
                Arc::default(),
                key.grid_height.map(f64::from_bits),
            )
        },
    );
}

const TILE_BUDGET: usize = 6_000;
const DETAIL_BUDGET: usize = 32_000;
const TILE_CEILING: usize = 20_000;
const DETAIL_CEILING: usize = 60_000;
const CACHE_SEGMENTS: usize = 600_000;
type Segments = Vec<[egui::Pos2; 2]>;
// No value means pending. A completed failure is cached just like a picture.
type Picture = Arc<OnceLock<Option<Segments>>>;
type Job = Box<dyn FnOnce() + Send>;

#[derive(Clone, Copy, Debug, PartialEq)]
struct PictureView {
    size: Vec2,
    camera: Camera,
}

impl PictureView {
    fn origin(self) -> Vec2 {
        egui::vec2(0.0, self.size.y) + self.camera.pan
    }

    fn transform_to(self, point: egui::Pos2, next: Self) -> egui::Pos2 {
        let scale = (next.size.y * next.camera.zoom) / (self.size.y * self.camera.zoom);
        egui::Pos2::ZERO + next.origin() + (point.to_vec2() - self.origin()) * scale
    }
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
struct TileKey {
    checksum: u64,
    size: [u32; 2],
    grid_height: Option<u64>,
}

#[derive(Clone, Copy)]
struct GridFit {
    height: f64,
    min_height: f64,
    max_height: f64,
}

impl GridFit {
    fn estimate(entry: &FillPatternDefData, size: Vec2) -> Self {
        let geometry = super::thumbnail::LibraryGeometry::new(&entry.def);
        let spacing = geometry.widest_spacing();
        let max_height = continuous_height_cap(&entry.def, size);
        let normal = (5.0 * spacing).min(max_height);
        let motif = geometry.motif_height(f64::from(size.x) / f64::from(size.y));
        let height = match motif {
            Some(motif) if normal < motif * (2.0 / 3.0) => motif.min(max_height),
            _ => normal,
        };
        let min_height = motif
            .map_or(2.0 * spacing, |motif| motif * (2.0 / 3.0))
            .min(height);
        Self {
            height,
            min_height,
            max_height,
        }
    }

    fn share(self, height: f64) -> bool {
        height >= self.min_height.max(self.height / 2.0)
            && height <= self.max_height.min(self.height * 2.0)
    }
}

fn grid_heights<'a>(
    ui: &Ui,
    size: Vec2,
    entries: impl Iterator<Item = &'a FillPatternDefData>,
) -> Vec<Option<f64>> {
    let cache = tile_cache(ui);
    let mut cache = cache.lock().expect("picture cache");
    // Zooming the window can produce many different cell sizes. Bound the
    // estimate cache separately from the worker's rendered segment cache.
    if cache.fits.len() >= 2048 {
        cache.fits.clear();
    }
    let own: Vec<_> = entries
        .map(|entry| {
            if entry.is_solid() || entry.def.lines.is_empty() || size.x <= 0.0 || size.y <= 0.0 {
                return None;
            }
            let key = TileKey {
                checksum: entry.content_checksum(),
                size: [size.x.to_bits(), size.y.to_bits()],
                grid_height: None,
            };
            Some(
                *cache
                    .fits
                    .entry(key)
                    .or_insert_with(|| GridFit::estimate(entry, size)),
            )
        })
        .collect();
    drop(cache);
    shared_heights(own)
}

fn shared_heights(own: Vec<Option<GridFit>>) -> Vec<Option<f64>> {
    let mut heights: Vec<_> = own.iter().flatten().map(|fit| fit.height).collect();
    if heights.is_empty() {
        return vec![None; own.len()];
    }
    heights.sort_unstable_by(f64::total_cmp);
    let middle = heights.len() / 2;
    let median = (heights[(heights.len() - 1) / 2] + heights[middle]) / 2.0;
    own.into_iter()
        .map(|fit| fit.filter(|fit| fit.share(median)).map(|_| median))
        .collect()
}

#[derive(Default)]
struct Pictures {
    entries: HashMap<TileKey, (Picture, u64)>,
    fits: HashMap<TileKey, GridFit>,
    active: Option<TileKey>,
    waiting: Option<(TileKey, PictureView, crate::model::fill::FillPatternDef)>,
}

impl Pictures {
    fn draw_tile(
        &mut self,
        key: TileKey,
        frame: u64,
        view: PictureView,
        definition: impl FnOnce() -> crate::model::fill::FillPatternDef,
    ) -> Option<Picture> {
        if let Some((picture, last_frame)) = self.entries.get_mut(&key) {
            *last_frame = frame;
            return Some(picture.clone());
        }
        if self.waiting.is_none() && !self.busy() {
            // Wait for the whole viewport to draw before evicting anything.
            // Waiting tiles reserve no segment storage.
            self.waiting = Some((key, view, definition()));
        }
        None
    }

    fn submit_waiting(
        &mut self,
        frame: u64,
        max_count: usize,
        max_segments: usize,
        reserve: usize,
        submit: impl FnOnce(TileKey, crate::model::fill::FillPatternDef, PictureView) -> Option<Picture>,
    ) {
        let Some((key, view, definition)) = self.waiting.take() else { return };
        if self.make_room(frame, max_count, max_segments, reserve) {
            if let Some(picture) = submit(key, definition, view) {
                self.entries.insert(key, (picture, frame));
                self.active = Some(key);
            }
        }
        // No job or repaint is needed when the visible tiles fill the cache.
        // A later scroll or resize can make room.
    }

    fn busy(&self) -> bool {
        self.active.and_then(|key| self.entries.get(&key))
            .is_some_and(|(picture, _)| picture.get().is_none())
    }

    fn make_room(&mut self, frame: u64, max_count: usize, max_segments: usize, reserve: usize) -> bool {
        if self.busy() {
            return false;
        }
        let cost = |picture: &Picture| match picture.get() {
            None => TILE_CEILING,
            Some(None) => 0,
            Some(Some(segments)) => segments.len(),
        };
        let (mut count, mut segments) = (0, reserve);
        for (picture, used) in self.entries.values() {
            if *used == frame {
                count += 1;
                segments += cost(picture);
            }
        }
        if count >= max_count || segments > max_segments {
            return false;
        }
        segments = reserve + self.entries.values().map(|(picture, _)| cost(picture)).sum::<usize>();
        while self.entries.len() >= max_count || segments > max_segments
        {
            let Some(old) = self.entries.iter()
                .filter(|(_, (_, used))| *used != frame)
                .min_by_key(|(_, (_, used))| *used)
                .map(|(key, _)| *key)
            else {
                return false;
            };
            if let Some((picture, _)) = self.entries.remove(&old) {
                segments -= cost(&picture);
            }
        }
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct DetailKey {
    checksum: u64,
    view: PictureView,
}

#[derive(Clone, Default)]
struct DetailPictures {
    finished: Option<(DetailKey, Picture)>,
    pending: Option<(DetailKey, Picture)>,
    failed: Option<DetailKey>,
    bases: HashMap<TileKey, Arc<OnceLock<f64>>>,
}

impl DetailPictures {
    fn base_for(&mut self, key: TileKey) -> Arc<OnceLock<f64>> {
        if let Some(base) = self.bases.get(&key) {
            return base.clone();
        }
        if self.bases.len() >= 128 {
            if let Some(old) = self.bases.keys().next().copied() {
                self.bases.remove(&old);
            }
        }
        let base = Arc::default();
        self.bases.insert(key, Arc::clone(&base));
        base
    }

    fn update(
        &mut self,
        wanted: DetailKey,
        submit: impl FnOnce() -> Option<Picture>,
    ) -> Option<(PictureView, Picture)> {
        if let Some((_, picture)) = &self.pending {
            if picture.get().is_some() {
                let (key, picture) = self.pending.take().expect("completed picture");
                if key.checksum == wanted.checksum {
                    if matches!(picture.get(), Some(Some(_))) {
                        self.finished = Some((key, picture));
                        self.failed = None;
                    } else {
                        self.failed = Some(key);
                    }
                }
            }
        }
        if self.finished.as_ref().is_some_and(|(key, _)| key.checksum != wanted.checksum) {
            self.finished = None;
        }
        if self.pending.is_none()
            && self.failed != Some(wanted)
            && !self.finished.as_ref().is_some_and(|(key, _)| *key == wanted)
        {
            self.pending = submit().map(|picture| (wanted, picture));
        }
        self.finished.as_ref().map(|(key, picture)| (key.view, picture.clone()))
    }
}

fn paint_detail_picture(ui: &Ui, rect: Rect, entry: &FillPatternDefData, camera: Camera) {
    if !rect.is_positive() || !ui.is_rect_visible(rect) || paint_solid(ui, rect, entry) {
        return;
    }
    let id = egui::Id::unique(("hatch_library_detail_picture", ui.ctx().viewport_id()));
    let mut pictures: DetailPictures = ui.data(|data| data.get_temp(id)).unwrap_or_default();
    let view = PictureView { size: rect.size(), camera };
    let key = DetailKey { checksum: entry.content_checksum(), view };
    let base = pictures.base_for(TileKey {
        checksum: key.checksum,
        size: [view.size.x.to_bits(), view.size.y.to_bits()],
        grid_height: None,
    });
    let finished = pictures.update(key, || {
        queue_picture(
            ui,
            entry.def.clone(),
            view,
            DETAIL_BUDGET,
            DETAIL_CEILING,
            0.35,
            base,
            None,
        )
    });
    ui.data_mut(|data| data.insert_temp(id, pictures));
    if let Some((previous, picture)) = finished {
        if let Some(Some(segments)) = picture.get() {
            paint_segments(ui, rect, segments, previous, view);
        }
    }
}

fn paint_solid(ui: &Ui, rect: Rect, entry: &FillPatternDefData) -> bool {
    if !entry.is_solid() {
        return false;
    }
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    painter.rect_filled(rect, 4.0, ui.visuals().text_color());
    true
}

fn paint_segments(ui: &Ui, rect: Rect, segments: &Segments, previous: PictureView, view: PictureView) {
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    let offset = rect.min.to_vec2();
    let stroke = egui::Stroke::new(1.0, ui.visuals().text_color());
    for &[a, b] in segments {
        let transform = |p| if previous == view { p } else { previous.transform_to(p, view) };
        painter.line_segment([transform(a) + offset, transform(b) + offset], stroke);
    }
}

fn worker() -> &'static mpsc::SyncSender<Job> {
    static QUEUE: OnceLock<mpsc::SyncSender<Job>> = OnceLock::new();
    QUEUE.get_or_init(|| {
        let (send, receive) = mpsc::sync_channel::<Job>(24);
        std::thread::spawn(move || {
            for job in receive {
                // The picture job records geometry panics before waking the
                // window. A panic in the wake callback must not kill the queue.
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
            }
        });
        send
    })
}

fn picture_job(
    result: Picture,
    viewport: egui::ViewportId,
    wake: impl FnOnce(egui::ViewportId) + Send + 'static,
    build: impl FnOnce() -> Segments + Send + 'static,
) -> Job {
    Box::new(move || {
        let segments = std::panic::catch_unwind(std::panic::AssertUnwindSafe(build)).ok();
        let _ = result.set(segments);
        wake(viewport);
    })
}

fn viewport_picture_job(
    ui: &Ui,
    picture: Picture,
    build: impl FnOnce() -> Segments + Send + 'static,
) -> Job {
    let context = ui.ctx().clone();
    let viewport = context.viewport_id();
    picture_job(picture, viewport, move |id| context.request_repaint_of(id), build)
}

fn queue_picture(
    ui: &Ui,
    def: crate::model::fill::FillPatternDef,
    view: PictureView,
    budget: usize,
    ceiling: usize,
    margin: f32,
    base: Arc<OnceLock<f64>>,
    grid_height: Option<f64>,
) -> Option<Picture> {
    let picture = Arc::new(OnceLock::new());
    let job = viewport_picture_job(ui, picture.clone(), move || {
        build_picture_with_grid(&def, view, budget, ceiling, margin, &base, grid_height)
    });
    match worker().try_send(job) {
        Ok(()) => Some(picture),
        Err(mpsc::TrySendError::Full(_)) => {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(30));
            None
        }
        Err(mpsc::TrySendError::Disconnected(_)) => {
            let _ = picture.set(None);
            Some(picture)
        }
    }
}

#[cfg(test)]
fn build_picture(
    def: &crate::model::fill::FillPatternDef,
    view: PictureView,
    budget: usize,
    ceiling: usize,
    margin_fraction: f32,
) -> Segments {
    build_picture_at_scale(def, view, budget, ceiling, margin_fraction, &OnceLock::new())
}

#[cfg(test)]
fn build_picture_at_scale(
    def: &crate::model::fill::FillPatternDef,
    view: PictureView,
    budget: usize,
    ceiling: usize,
    margin_fraction: f32,
    base: &OnceLock<f64>,
) -> Segments {
    build_picture_with_grid(def, view, budget, ceiling, margin_fraction, base, None)
}

fn continuous_height_cap(def: &crate::model::fill::FillPatternDef, size: Vec2) -> f64 {
    // Leave at least five points between continuous lines, even if the
    // sparse joints repeat much farther apart than the boards they cross.
    def.lines
        .iter()
        .filter(|line| line.dash_lengths.is_empty())
        .filter_map(|line| {
            let (sin, cos) = line.angle.sin_cos();
            let spacing = (line.offset.y() * cos - line.offset.x() * sin).abs();
            (spacing.is_finite() && spacing > 1e-9).then_some(spacing)
        })
        .fold(f64::INFINITY, f64::min)
        * (f64::from(size.y) / 5.0)
}

fn build_picture_with_grid(
    def: &crate::model::fill::FillPatternDef,
    view: PictureView,
    budget: usize,
    ceiling: usize,
    margin_fraction: f32,
    base: &OnceLock<f64>,
    grid_height: Option<f64>,
) -> Segments {
    let geometry = super::thumbnail::LibraryGeometry::new(def);
    let size = view.size;
    let origin = view.origin();
    // Draw a border outside the visible rectangle so small pans and zooms can
    // reuse a finished picture while the next one is being prepared.
    let target = budget.min(ceiling);
    let window_at = |camera: Camera, height: f64, margin_fraction: f32| {
        let margin = size * margin_fraction;
        let extent = size + 2.0 * margin;
        let origin = PictureView { size, camera }.origin();
        let scale = f64::from(size.y) * f64::from(camera.zoom) / height;
        let corner = Coordinate::new(
            -f64::from(origin.x + margin.x) / scale,
            f64::from(origin.y - size.y - margin.y) / scale,
        );
        let window = [f64::from(extent.x) / scale, f64::from(extent.y) / scale];
        (scale, corner, window)
    };
    let project_segments = |segments: Vec<(Coordinate, Coordinate)>, points_per_mm: f64| {
        let project = |p: Coordinate| {
            egui::Pos2::ZERO
                + origin
                + egui::vec2(
                    (p.x() * points_per_mm) as f32,
                    -(p.y() * points_per_mm) as f32,
                )
        };
        segments
            .into_iter()
            .map(|(a, b)| [project(a), project(b)])
            .collect()
    };
    if let Some(height) = grid_height {
        let (scale, corner, window) = window_at(view.camera, height, margin_fraction);
        // A fit estimate avoids generating pictures for all of the off-screen
        // cards. The worker still checks the real segment budget for this one.
        if let Some(segments) = geometry.segments(corner, window, 1.5 / scale, target) {
            if !segments.is_empty() {
                return project_segments(segments, scale);
            }
        }
    }
    let mut neutral_segments = None;
    let neutral = Camera::default();
    let height = *base.get_or_init(|| {
        let max_height = continuous_height_cap(def, size);
        let mut previous_height = geometry.widest_spacing().min(max_height);
        let mut tested = None;
        for repeats in [5.0, 4.0, 3.0, 2.0, 1.0] {
            let height = (repeats * geometry.widest_spacing()).min(max_height);
            if tested == Some(height) {
                continue;
            }
            tested = Some(height);
            let (scale, corner, window) = window_at(neutral, height, margin_fraction);
            if let Some(segments) = geometry.segments(corner, window, 1.5 / scale, target) {
                neutral_segments = Some(segments);
                previous_height = height;
                break;
            }
        }
        if let Some(height) = geometry.motif_height(f64::from(size.x) / f64::from(size.y)) {
            // The motif height shows three repeats. Keep the previous frame
            // whenever it already shows at least two.
            if previous_height < height * (2.0 / 3.0) {
                let height = height.min(max_height);
                if height > previous_height {
                    let (scale, corner, window) = window_at(neutral, height, margin_fraction);
                    if let Some(segments) = geometry.segments(corner, window, 1.5 / scale, target) {
                        neutral_segments = Some(segments);
                        return height;
                    }
                }
            }
        }
        previous_height
    });
    let (points_per_mm, corner, window) = window_at(view.camera, height, margin_fraction);
    let dot = 1.5 / points_per_mm;
    let segments = neutral_segments.filter(|_| view.camera == neutral).unwrap_or_else(|| {
        if let Some(segments) = geometry.segments(corner, window, dot, ceiling) {
            return segments;
        }
        // Give the visible rectangle the full budget before dropping any
        // families. The border only helps the fallback while moving the view.
        let (_, visible_corner, visible_window) = window_at(view.camera, height, 0.0);
        if margin_fraction > 0.0 {
            if let Some(segments) = geometry.segments(visible_corner, visible_window, dot, ceiling) {
                return segments;
            }
        }
        geometry.whole_families(visible_corner, visible_window, dot, ceiling)
    });
    project_segments(segments, points_per_mm)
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

    #[test]
    fn strip_floor_opens_with_visible_board_spacing_at_each_picture_size() {
        use crate::model::PatternUnit;
        let parsed = crate::model::editor::parse_pat_text(concat!(
            "*WOOD-STRIP-2-1-4\n",
            "90,0,15.75,0,72,2.25,-15.75\n",
            "90,-2,11.25,0,72,2.25,-15.75\n",
            "0,0,0,0,2.25\n",
        ));
        let def = parsed.patterns[0].def.converted(PatternUnit::Inches, PatternUnit::Millimeters);
        let board_spacing = 2.25 * 25.4;
        for (size, margin, budget, ceiling) in [
            (egui::vec2(64.0, 48.0), 0.0, TILE_BUDGET, TILE_CEILING),
            (egui::vec2(220.0, 114.0), 0.0, TILE_BUDGET, TILE_CEILING),
            (egui::vec2(950.0, 430.0), 0.35, DETAIL_BUDGET, DETAIL_CEILING),
        ] {
            let view = PictureView { size, camera: Camera::default() };
            let base = OnceLock::new();
            let picture = build_picture_at_scale(&def, view, budget, ceiling, margin, &base);
            let spacing_points = board_spacing * f64::from(size.y) / base.get().unwrap();
            assert!(spacing_points >= 5.0 - 0.001, "{size:?}: {spacing_points}");
            assert!(picture.iter().filter(|[a, b]| (a.y - b.y).abs() < 0.001).count() >= 2);
            assert!(picture.len() <= budget);
        }
    }

    #[test]
    fn a_wide_gallery_adds_columns_without_stretching_pictures() {
        for scale in [0.75, 1.0, 1.5] {
            let gap = 8.0 * scale;
            for width in [320.0, 440.0, 600.0, 1050.0, 3072.0] {
                let (columns, card_width, height) = gallery_columns(width, gap, scale);
                let old_columns = ((width / (176.0 * scale)) as usize).clamp(1, 3);
                assert!(columns >= old_columns);
                assert!(card_width <= 2.0 * height + 0.001, "{width}, {scale}");
                assert!(columns as f32 * card_width + (columns - 1) as f32 * gap <= width + 0.001);
            }
            assert!(gallery_columns(3072.0, gap, scale).0 > 3);
        }
    }

    fn draw_legacy_section(
        ui: &mut Ui,
        state: &mut State,
        folders: &[LibraryFolder],
        query: &Query,
        mode: StyleListMode,
    ) {
        let mut heading_state = super::super::headings::State::default();
        let host = Host::default();
        let libraries = Libraries::Legacy(Some(folders));
        let mut headings = Headings::new(ui.ctx(), &mut heading_state, &host, &libraries, false);
        section(ui, state, folders, query, mode, 1.0, &mut headings);
    }

    #[test]
    fn folder_labels_use_the_same_bright_ink_as_the_library_heading() {
        let ctx = egui::Context::default();
        let folders = [folder("Brick", &["Sample"], vec![])];
        let out = spatial_ui_kit::layout_output(ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.visuals_mut().widgets.inactive.fg_stroke.color = egui::Color32::GRAY;
            ui.visuals_mut().widgets.noninteractive.fg_stroke.color = egui::Color32::GRAY;
            ui.visuals_mut().widgets.active.fg_stroke.color = egui::Color32::WHITE;
            assert_ne!(ui.visuals().text_color(), ui.visuals().strong_text_color());
            draw_legacy_section(
                ui,
                &mut State::default(),
                &folders,
                &Query::new(""),
                StyleListMode::List,
            );
        }));
        let color = |label| {
            out.shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => {
                        Some(text.galley.job.sections[0].format.color)
                    }
                    _ => None,
                })
                .unwrap()
        };
        assert_eq!(color("Brick"), color("Library"));
    }

    #[test]
    fn the_grid_shares_physical_scale_and_keeps_dense_and_sparse_outliers() {
        let ctx = egui::Context::default();
        let spacings = [2.0, 2.5, 3.0, 0.01, 20.0];
        let patterns: Vec<_> = spacings
            .iter()
            .map(|&spacing| {
                let mut pattern = entry("Sample");
                pattern.def.lines.push(crate::model::fill::FillPatternLine {
                    angle: 0.0,
                    origin: Coordinate::new(0.0, 0.0),
                    offset: Coordinate::new(0.0, spacing),
                    dash_lengths: Vec::new(),
                });
                pattern
            })
            .collect();
        ctx.run_ui(egui::RawInput::default(), |ui| {
            for size in [egui::vec2(85.0, 52.0), egui::vec2(222.0, 111.0)] {
                let heights = grid_heights(ui, size, patterns.iter());
                assert_eq!(heights, [Some(12.5), Some(12.5), Some(12.5), None, None]);
                let view = PictureView {
                    size,
                    camera: Camera::default(),
                };
                for ((pattern, fit), spacing) in patterns.iter().zip(heights).zip(spacings) {
                    let own = OnceLock::new();
                    let picture = build_picture_with_grid(
                        &pattern.def,
                        view,
                        TILE_BUDGET,
                        TILE_CEILING,
                        0.0,
                        &own,
                        fit,
                    );
                    assert!(picture.len() >= 3);
                    let gap = (picture[1][0].y - picture[0][0].y).abs();
                    let real_height = fit.unwrap_or_else(|| *own.get().unwrap());
                    assert!(
                        (f64::from(gap) / spacing - f64::from(size.y) / real_height).abs() < 0.01
                    );
                }
            }
        })
        .drop_without_applying_deltas();
    }

    #[test]
    fn filtering_a_folder_reuses_the_picture_key_from_the_full_grid() {
        let ctx = egui::Context::default();
        let mut folder = folder("Bricks", &[], vec![]);
        for (name, spacing) in [("Keep this", 2.0), ("Another", 2.5), ("Also hidden", 3.0)] {
            let mut entry = pattern(name);
            entry
                .data
                .def
                .lines
                .push(crate::model::fill::FillPatternLine {
                    angle: 0.0,
                    origin: Coordinate::new(0.0, 0.0),
                    offset: Coordinate::new(0.0, spacing),
                    dash_lengths: Vec::new(),
                });
            folder.patterns.push(entry);
        }
        let mut state = State::default();
        state.toggle(&Source::Library, &["Bricks".into()], &Query::new(""));
        let mut draw = |search| {
            let mut key = None;
            ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.set_width(320.0);
                draw_legacy_section(
                    ui,
                    &mut state,
                    std::slice::from_ref(&folder),
                    &Query::new(search),
                    StyleListMode::Thumbnails,
                );
                // Inspect the same key the worker would receive, without
                // starting it or waiting for the asynchronous picture.
                key = tile_cache(ui)
                    .lock()
                    .unwrap()
                    .waiting
                    .take()
                    .map(|(key, _, _)| key);
            })
            .drop_without_applying_deltas();
            key.expect("first visible card queued a picture")
        };
        let all = draw("");
        let filtered = draw("Keep");
        assert_eq!(all.checksum, folder.patterns[0].data.content_checksum());
        assert_eq!(all.grid_height, Some(12.5_f64.to_bits()));
        assert!(
            all == filtered,
            "the matching card must reuse the same cached picture"
        );
    }

    #[test]
    fn a_grid_fit_that_exceeds_the_segment_budget_uses_the_own_fit() {
        let def = crate::model::fill::FillPatternDef {
            lines: vec![crate::model::fill::FillPatternLine {
                angle: 0.0,
                origin: Coordinate::new(0.0, 0.0),
                offset: Coordinate::new(0.0, 1.0),
                dash_lengths: Vec::new(),
            }],
        };
        let view = PictureView {
            size: Vec2::splat(100.0),
            camera: Camera::default(),
        };
        let reference = build_picture_at_scale(&def, view, 5, 5, 0.0, &OnceLock::new());
        let grid = build_picture_with_grid(&def, view, 5, 5, 0.0, &OnceLock::new(), Some(20.0));
        assert!(!reference.is_empty());
        assert_eq!(grid, reference);
    }

    #[test]
    fn a_partly_visible_gallery_draws_and_picks_each_card_in_the_row() {
        let ctx = egui::Context::default();
        let patterns = [pattern("First"), pattern("Second"), pattern("Third")];
        let row: Vec<_> = patterns
            .iter()
            .map(|pattern| (vec!["Folder".into()], pattern))
            .collect();
        let mut time = 0.0;
        let mut frame = |events| {
            time += 0.1;
            let painted = std::cell::RefCell::new(Vec::new());
            let mut picked = None;
            ctx.run_ui(
                egui::RawInput {
                    events,
                    time: Some(time),
                    ..Default::default()
                },
                |ui| {
                    let at = ui.next_widget_position();
                    ui.set_clip_rect(Rect::from_min_size(at, egui::vec2(380.0, 20.0)));
                    ui.set_width(380.0);
                    picked =
                        draw_gallery_row(ui, &row, &[None; 3], 115.0, 114.0, |_, rect, data, _| {
                            painted.borrow_mut().push((data.name.clone(), rect));
                        });
                },
            )
            .drop_without_applying_deltas();
            (painted.into_inner(), picked)
        };
        let (painted, _) = frame(vec![]);
        assert_eq!(painted.len(), 3);
        for (name, rect) in painted {
            let at = egui::pos2(rect.center().x, rect.top() + 5.0);
            frame(vec![egui::Event::PointerMoved(at)]);
            for pressed in [true, false] {
                let (_, picked) = frame(vec![egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                }]);
                if !pressed {
                    assert_eq!(
                        picked,
                        Some(Selection::Pattern(vec!["Folder".into()], name.clone()))
                    );
                }
            }
        }
    }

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
        drawing: Option<Vec<FillPatternDefData>>,
        folders: Option<Vec<LibraryFolder>>,
        named: Option<Vec<TestSection>>,
    }

    #[derive(Default)]
    struct TestSection {
        id: &'static str,
        heading: &'static str,
        root: Option<LibraryFolder>,
        message: Option<&'static str>,
        can_copy_into: bool,
        can_rename: bool,
        can_remove: bool,
    }

    impl PatternCatalog for Catalog {
        fn patterns(&self) -> &[FillPatternDefData] {
            &self.mine
        }

        fn library(&self) -> Option<&[LibraryFolder]> {
            self.folders.as_deref()
        }

        fn drawing_patterns(&self) -> Option<&[FillPatternDefData]> {
            self.drawing.as_deref()
        }

        fn library_sections(&self) -> Option<Vec<LibrarySection<'_>>> {
            Some(
                self.named
                    .as_ref()?
                    .iter()
                    .map(|section| LibrarySection {
                        id: section.id.into(),
                        heading: section.heading,
                        root: section.root.as_ref(),
                        message: section.message,
                        can_copy_into: section.can_copy_into,
                        can_rename: section.can_rename,
                        can_remove: section.can_remove,
                    })
                    .collect(),
            )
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
            drawing: None,
            folders: Some(vec![
                folder("Masonry", &[], vec![folder("Brick", &["Shared"], vec![])]),
                folder("Other", &[], vec![folder("Brick", &["Different"], vec![])]),
            ]),
            named: None,
        }
    }

    #[derive(Default)]
    struct Host {
        use_native_menu: bool,
        heading_items: bool,
        folder_item_disabled: bool,
        menu: std::cell::RefCell<Option<crate::ui::MenuRequest>>,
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
            "Test host"
        }

        fn heading_hint(&self, heading: &ListHeading) -> Option<String> {
            self.heading_items.then(|| {
                match heading {
                    ListHeading::MyPatterns => "Saved hatch patterns",
                    ListHeading::ThisDrawing => "Hatches in this drawing",
                    ListHeading::Library(_) => "Host library overview",
                }
                .to_owned()
            })
        }

        fn heading_menu(&self, _heading: &ListHeading) -> Vec<crate::ui::HeadingItem> {
            if self.heading_items {
                vec![
                    crate::ui::HeadingItem {
                        id: 0,
                        label: "Open Folder".into(),
                        enabled: !self.folder_item_disabled,
                    },
                    crate::ui::HeadingItem {
                        id: super::super::headings::FIRST_HEADING_ACTION,
                        label: "Refresh".into(),
                        enabled: false,
                    },
                ]
            } else {
                vec![]
            }
        }

        fn my_patterns_folder_item(&self) -> Option<u32> {
            self.heading_items.then_some(0)
        }

        fn show_pattern_menu(&self, request: &crate::ui::MenuRequest) -> bool {
            if self.use_native_menu {
                self.menu.replace(Some(request.clone()));
            }
            self.use_native_menu
        }
    }

    struct Rig {
        ctx: egui::Context,
        time: f64,
        editing: Option<&'static str>,
        host: Host,
    }

    impl Default for Rig {
        fn default() -> Self {
            Self {
                ctx: egui::Context::default(),
                time: 0.0,
                editing: Some("Shared"),
                host: Host::default(),
            }
        }
    }

    impl Rig {
        fn frame(
            &mut self,
            catalog: &Catalog,
            input: Vec<egui::Event>,
        ) -> (Vec<HatchEvent>, Vec<(String, Rect)>) {
            self.frame_with_scroll(catalog, input, 0.0)
        }

        fn frame_with_scroll(
            &mut self,
            catalog: &Catalog,
            input: Vec<egui::Event>,
            scroll_y: f32,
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
                    ui.input_mut(|input| input.smooth_scroll_delta.y += scroll_y);
                    let request = HatchEditorRequest {
                        editing: self.editing.map(str::to_owned),
                        copy: false,
                        retargets: false,
                    };
                    events = editor::render_viewport(
                        ui, &request, &self.host, catalog, TileUnitPreference::Centimeters,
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

    fn named_catalog() -> Catalog {
        let mut catalog = catalog();
        let mut other = folder(
            "Another Root",
            &[],
            vec![folder(
                "Masonry",
                &[],
                vec![folder("Brick", &["Shared"], vec![])],
            )],
        );
        other.folders[0].folders[0].patterns[0].title = "Other Brick".into();
        catalog.named = Some(vec![
            TestSection {
                id: "team",
                heading: "Team Patterns",
                root: Some(folder(
                    "Hidden Root",
                    &["Root Match", "Root Other"],
                    vec![folder(
                        "Masonry",
                        &[],
                        vec![folder("Brick", &["Shared"], vec![])],
                    )],
                )),
                can_rename: true,
                can_remove: true,
                ..Default::default()
            },
            TestSection {
                id: "other",
                heading: "Other Patterns",
                root: Some(other),
                ..Default::default()
            },
        ]);
        catalog
    }

    fn label_rect(labels: &[(String, Rect)], name: &str) -> Rect {
        labels.iter().find(|(text, _)| text == name).unwrap().1
    }

    fn press_key(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }
    }

    fn menu_action(
        menu: &[crate::ui::MenuItem],
        name: &str,
        enabled: bool,
    ) -> crate::ui::MenuAction {
        menu.iter()
            .find_map(|item| match item {
                crate::ui::MenuItem::Action {
                    action,
                    label,
                    enabled: active,
                } if label == name && *active == enabled => Some(*action),
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing menu item {name}"))
    }

    #[test]
    fn named_sections_replace_the_original_and_follow_the_hosts_order() {
        let mut catalog = catalog();
        let mut rig = Rig::default();
        let (_, labels) = rig.frame(&catalog, vec![]);
        assert!(catalog.library_sections().is_none());
        assert!(labels.iter().any(|(text, _)| text == "Library"));

        catalog.named = Some(vec![
            TestSection {
                id: "empty",
                heading: "Unavailable",
                message: Some("Offline"),
                ..Default::default()
            },
            TestSection {
                id: "second",
                heading: "Another Library",
                ..Default::default()
            },
        ]);
        let (_, labels) = rig.frame(&catalog, vec![]);
        let ordered = [
            "My Patterns",
            "This Drawing",
            "Unavailable",
            "Offline",
            "Another Library",
        ];
        assert!(ordered.windows(2).all(|pair| {
            label_rect(&labels, pair[0]).top() < label_rect(&labels, pair[1]).top()
        }));
        assert!(
            !labels
                .iter()
                .any(|(text, _)| text == "Library" || text.contains("Choose a folder"))
        );
        assert!(find(&catalog, &["Masonry".into(), "Brick".into()], "shared").is_none());
    }

    #[test]
    fn native_heading_menu_reports_host_and_builtin_commands() {
        use crate::ui::{MenuAction, MenuItem};
        let catalog = named_catalog();
        let mut rig = Rig::default();
        rig.host.use_native_menu = true;
        rig.host.heading_items = true;
        for _ in 0..3 {
            rig.frame(&catalog, vec![]);
        }
        for (title, choice, enabled, expected) in [
            (
                "Team Patterns",
                "Open Folder",
                true,
                Some(HatchEvent::HeadingMenu {
                    heading: ListHeading::Library("team".into()),
                    id: 0,
                }),
            ),
            ("Team Patterns", "Refresh", false, None),
            ("Team Patterns", "Move Up", false, None),
            (
                "Team Patterns",
                "Move Down",
                true,
                Some(HatchEvent::MoveLibrary {
                    library: "team".into(),
                    index: 1,
                }),
            ),
            (
                "Team Patterns",
                "Remove from List",
                true,
                Some(HatchEvent::RemoveLibrary {
                    library: "team".into(),
                }),
            ),
            (
                "Other Patterns",
                "Move Up",
                true,
                Some(HatchEvent::MoveLibrary {
                    library: "other".into(),
                    index: 0,
                }),
            ),
            ("Other Patterns", "Move Down", false, None),
            (
                "My Patterns",
                "Open Folder",
                true,
                Some(HatchEvent::HeadingMenu {
                    heading: ListHeading::MyPatterns,
                    id: 0,
                }),
            ),
            (
                "This Drawing",
                "Open Folder",
                true,
                Some(HatchEvent::HeadingMenu {
                    heading: ListHeading::ThisDrawing,
                    id: 0,
                }),
            ),
        ] {
            let (_, labels) = rig.frame(&catalog, vec![]);
            rig.click(
                &catalog,
                label_rect(&labels, title).center(),
                egui::PointerButton::Secondary,
            );
            let menu = rig.host.menu.borrow_mut().take().expect(title);
            assert_eq!(menu.row, title);
            let labels: Vec<_> = menu.items.iter().map(|item| match item {
                MenuItem::Action { action, label, .. } => {
                    assert!(matches!(action, MenuAction::Extra(id) if *id > super::super::headings::FIRST_HEADING_ACTION));
                    label.as_str()
                }
                _ => panic!("unexpected heading menu item"),
            }).collect();
            assert_eq!(&labels[..2], ["Open Folder", "Refresh"]);
            if title == "Team Patterns" {
                assert_eq!(
                    &labels[2..],
                    ["Rename", "Move Up", "Move Down", "Remove from List"]
                );
            } else if title == "Other Patterns" {
                assert_eq!(&labels[2..], ["Move Up", "Move Down"]);
            } else {
                assert_eq!(labels.len(), 2);
            }
            let action = menu_action(&menu.items, choice, enabled);
            assert_eq!(
                crate::ui::reply_to_pattern_menu(&rig.ctx, menu.id(), Some(action)),
                enabled
            );
            assert_eq!(
                rig.frame(&catalog, vec![]).0,
                expected.into_iter().collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn a_native_reply_cannot_act_on_a_removed_heading() {
        let mut catalog = named_catalog();
        let mut rig = Rig::default();
        rig.host.use_native_menu = true;
        rig.host.heading_items = true;
        for _ in 0..3 {
            rig.frame(&catalog, vec![]);
        }
        let (_, labels) = rig.frame(&catalog, vec![]);
        let at = label_rect(&labels, "Team Patterns").center();
        rig.click(&catalog, at, egui::PointerButton::Secondary);
        let menu = rig.host.menu.borrow_mut().take().unwrap();
        let action = menu_action(&menu.items, "Open Folder", true);
        assert!(crate::ui::reply_to_pattern_menu(&rig.ctx, menu.id(), Some(action)));
        catalog.named.as_mut().unwrap().remove(0);
        assert!(rig.frame(&catalog, vec![]).0.is_empty());
    }

    #[test]
    fn a_disabled_my_patterns_folder_item_sends_no_click() {
        let catalog = named_catalog();
        let mut rig = Rig::default();
        rig.host.heading_items = true;
        rig.host.folder_item_disabled = true;
        let label = rig.frame(&catalog, vec![]).1;
        let mine = label_rect(&label, "My Patterns");
        let count = label
            .iter()
            .find(|(text, rect)| text == "2" && (rect.center().y - mine.center().y).abs() < 3.0)
            .unwrap()
            .1;
        let button = egui::pos2(count.right() + 19.0, mine.center().y);
        assert!(
            rig.click(&catalog, button, egui::PointerButton::Primary)
                .is_empty()
        );
        assert!(
            rig.click(&catalog, button, egui::PointerButton::Primary)
                .is_empty()
        );
    }

    #[test]
    fn headings_and_the_my_patterns_folder_button_use_host_hints() {
        let catalog = named_catalog();
        let mut rig = Rig::default();
        rig.host.heading_items = true;
        let label = rig.frame(&catalog, vec![]).1;
        let mine = label_rect(&label, "My Patterns");
        let count = label
            .iter()
            .find(|(text, rect)| text == "2" && (rect.center().y - mine.center().y).abs() < 3.0)
            .unwrap()
            .1;
        let button = egui::pos2(count.right() + 19.0, mine.center().y);
        for (at, hint) in [
            (
                label_rect(&label, "Team Patterns").center(),
                "Host library overview",
            ),
            (button, "Open Folder"),
        ] {
            rig.frame(&catalog, vec![egui::Event::PointerMoved(at)]);
            let shown = (0..16).any(|_| {
                rig.frame(&catalog, vec![])
                    .1
                    .iter()
                    .any(|(text, _)| text == hint)
            });
            assert!(shown, "missing hint {hint}");
        }
        spatial_ui_kit::tooltips::set_enabled(&rig.ctx, false);
        assert!((0..16).all(|_| {
            !rig.frame(&catalog, vec![])
                .1
                .iter()
                .any(|(text, _)| text == "Open Folder")
        }));
        assert_eq!(
            rig.click(&catalog, button, egui::PointerButton::Primary),
            vec![HatchEvent::HeadingMenu {
                heading: ListHeading::MyPatterns,
                id: 0
            }]
        );
    }

    #[test]
    fn library_rename_uses_f2_and_the_fallback_menu_and_waits_for_the_host() {
        let catalog = named_catalog();
        let mut rig = Rig::default();
        for _ in 0..3 {
            rig.frame(&catalog, vec![]);
        }
        let heading = label_rect(&rig.frame(&catalog, vec![]).1, "Team Patterns").center();
        for (from_menu, typed, key, expected) in [
            (
                false,
                "Renamed Team",
                egui::Key::Enter,
                Some("Renamed Team"),
            ),
            (true, "Menu Rename", egui::Key::Enter, Some("Menu Rename")),
            (false, "Cancel This", egui::Key::Escape, None),
            (false, "   ", egui::Key::Enter, None),
            (false, "Team Patterns", egui::Key::Enter, None),
        ] {
            if from_menu {
                rig.click(&catalog, heading, egui::PointerButton::Secondary);
                let rename = label_rect(&rig.frame(&catalog, vec![]).1, "Rename").center();
                rig.click(&catalog, rename, egui::PointerButton::Primary);
                rig.frame(&catalog, vec![]);
            } else {
                rig.click(&catalog, heading, egui::PointerButton::Primary);
                rig.frame(&catalog, vec![press_key(egui::Key::F2)]);
            }
            rig.frame(&catalog, vec![egui::Event::Text(typed.into())]);
            assert_eq!(
                rig.frame(&catalog, vec![press_key(key)]).0,
                expected
                    .map(|name| HatchEvent::RenameLibrary {
                        library: "team".into(),
                        name: name.into()
                    })
                    .into_iter()
                    .collect::<Vec<_>>()
            );
            assert!(
                rig.frame(&catalog, vec![])
                    .1
                    .iter()
                    .any(|(text, _)| text == "Team Patterns")
            );
        }
    }

    #[test]
    fn a_click_elsewhere_commits_the_heading_rename() {
        let catalog = named_catalog();
        let mut rig = Rig::default();
        for _ in 0..3 {
            rig.frame(&catalog, vec![]);
        }
        let team = label_rect(&rig.frame(&catalog, vec![]).1, "Team Patterns").center();
        rig.click(&catalog, team, egui::PointerButton::Primary);
        rig.frame(&catalog, vec![press_key(egui::Key::F2)]);
        rig.frame(&catalog, vec![egui::Event::Text("Clicked Away".into())]);
        let other = label_rect(&rig.frame(&catalog, vec![]).1, "Other Patterns").center();
        let mut events = rig.click(&catalog, other, egui::PointerButton::Primary);
        events.extend(rig.frame(&catalog, vec![]).0);
        assert_eq!(
            events,
            vec![HatchEvent::RenameLibrary {
                library: "team".into(),
                name: "Clicked Away".into(),
            }]
        );
    }

    #[test]
    fn dragging_a_heading_moves_only_onto_another_library_heading() {
        let catalog = named_catalog();
        let mut rig = Rig::default();
        for _ in 0..3 {
            rig.frame(&catalog, vec![]);
        }
        for (source, target, library, expected) in [
            ("Other Patterns", "This Drawing", "other", None),
            ("Other Patterns", "My Patterns", "other", None),
            ("Other Patterns", "Team Patterns", "other", Some(0)),
            ("Team Patterns", "Other Patterns", "team", Some(1)),
        ] {
            let (_, labels) = rig.frame(&catalog, vec![]);
            let from = label_rect(&labels, source).center();
            let to = label_rect(&labels, target).center();
            rig.frame(&catalog, vec![egui::Event::PointerMoved(from)]);
            let button = |at, pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            rig.frame(&catalog, vec![button(from, true)]);
            rig.frame(&catalog, vec![egui::Event::PointerMoved(to)]);
            assert_eq!(
                rig.frame(&catalog, vec![button(to, false)]).0,
                expected
                    .map(|index| HatchEvent::MoveLibrary {
                        library: library.into(),
                        index
                    })
                    .into_iter()
                    .collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn named_library_message_leaves_root_patterns_and_subfolders_visible() {
        let mut catalog = named_catalog();
        catalog.folders = None;
        catalog.named.as_mut().unwrap()[0].message = Some("Cannot reach this folder.");
        let mut rig = Rig::default();
        for _ in 0..3 {
            rig.frame(&catalog, vec![]);
        }
        let (_, labels) = rig.frame(&catalog, vec![]);
        let heading = label_rect(&labels, "Team Patterns");
        let message = label_rect(&labels, "Cannot reach this folder.");
        let root = label_rect(&labels, "Root Match");
        let subfolder = label_rect(&labels, "Masonry");
        assert!(heading.top() < message.top() && message.top() < root.top());
        assert!(root.top() < subfolder.top());
        assert!(!labels.iter().any(|(text, _)| text == "Hidden Root"));

        assert!(
            rig.click(&catalog, heading.center(), egui::PointerButton::Primary)
                .is_empty()
        );
        let (_, labels) = rig.frame(&catalog, vec![]);
        assert_eq!(
            labels
                .iter()
                .filter(|(text, _)| text == "Root Match")
                .count(),
            2
        );
        assert_eq!(
            labels.iter().filter(|(text, _)| text == "Shared").count(),
            2
        );
        assert!(!labels.iter().any(|(text, _)| text == "Hidden Root"));
    }

    #[test]
    fn find_in_resolves_root_and_nested_patterns() {
        let catalog = named_catalog();
        assert_eq!(
            find_in(&catalog, "team", &[], "root MATCH")
                .unwrap()
                .data
                .name,
            "Root Match"
        );
        assert!(find_in(&catalog, "team", &[], "Shared").is_none());
        assert!(find_in(&catalog, "team", &["Hidden Root".into()], "Root Match").is_none());
        assert!(
            find_in(
                &catalog,
                "team",
                &["masonry".into(), "Brick".into()],
                "Shared"
            )
            .is_none()
        );
        assert!(
            find_in(
                &catalog,
                "team",
                &["Masonry".into(), "Brick".into()],
                "shared"
            )
            .is_some()
        );
    }

    #[test]
    fn equal_paths_stay_separate_and_a_rename_and_move_keep_the_view() {
        let mut catalog = named_catalog();
        let path = vec!["Masonry".into(), "Brick".into()];
        let selection = Selection::Pattern(path.clone(), "Shared".into());
        let clear = Query::new("");
        let team = Source::Named("team".into());
        let other = Source::Named("other".into());
        let mut state = State::default();
        state.sync(&Libraries::new(&catalog));
        state.toggle(&team, &path[..1], &clear);
        state.toggle(&team, &path, &clear);
        state.select(team.clone(), selection.clone());
        catalog.named.as_mut().unwrap()[0].heading = "Renamed Team";
        catalog.named.as_mut().unwrap().swap(0, 1);
        assert!(state.sync(&Libraries::new(&catalog)).is_empty());
        assert!(state.open(&team, &path, &clear));
        assert!(!state.open(&other, &path, &clear));
        assert_eq!(state.selection_in(&team), Some(&selection));
        assert_eq!(state.selection_in(&other), None);

        let mut rig = Rig::default();
        super::super::list::set_library_state(&rig.ctx, state);
        rig.frame(&catalog, vec![]);
        assert_eq!(
            looking_at_in(&rig.ctx),
            Some(("team".into(), path.clone(), "Shared".into()))
        );
        assert_eq!(looking_at(&rig.ctx), None);
        super::super::list::select_read_only(&rig.ctx, other, selection);
        let (_, labels) = rig.frame(&catalog, vec![]);
        assert_eq!(
            looking_at_in(&rig.ctx),
            Some(("other".into(), path.clone(), "Shared".into()))
        );
        assert!(labels.iter().any(|(text, _)| text == "Other Brick"));
        assert_eq!(
            find_in(&catalog, "other", &path, "shared").unwrap().title,
            "Other Brick"
        );
    }

    #[test]
    fn named_search_counts_matches_in_the_root_and_nested_folders() {
        let mut catalog = named_catalog();
        catalog.folders = None;
        let root = catalog.named.as_mut().unwrap()[0].root.as_mut().unwrap();
        root.folders[0].folders[0].patterns[0].note = "match the root query".into();
        let mut rig = Rig::default();
        super::super::list::set_library_state(
            &rig.ctx,
            State {
                search: "MaTcH".into(),
                ..Default::default()
            },
        );
        let (_, labels) = rig.frame(&catalog, vec![]);
        for (heading, count) in [("Team Patterns", "2"), ("Masonry", "1"), ("Brick", "1")] {
            let heading = label_rect(&labels, heading);
            assert!(labels.iter().any(|(text, rect)| {
                text == count
                    && (rect.center().y - heading.center().y).abs() < 3.0
                    && rect.left() > heading.right()
            }));
        }
        assert!(labels.iter().any(|(text, _)| text == "Root Match"));
        assert!(
            !labels
                .iter()
                .any(|(text, _)| { text == "Root Other" || text.starts_with("Nothing matches") })
        );
    }

    #[test]
    fn saving_a_named_root_pattern_uses_its_source_and_draft_guard() {
        let catalog = named_catalog();
        let mut rig = Rig::default();
        for _ in 0..3 {
            rig.frame(&catalog, vec![]);
        }
        let (_, labels) = rig.frame(&catalog, vec![]);
        rig.click(
            &catalog,
            label_rect(&labels, "Root Match").center(),
            egui::PointerButton::Primary,
        );
        assert_eq!(
            looking_at_in(&rig.ctx),
            Some(("team".into(), vec![], "Root Match".into()))
        );
        let (_, labels) = rig.frame(&catalog, vec![]);
        let expected = HatchEvent::SaveFromLibrary {
            library: "team".into(),
            folder: vec![],
            name: "Root Match".into(),
        };
        assert_eq!(
            rig.click(
                &catalog,
                label_rect(&labels, "Save to My Patterns").center(),
                egui::PointerButton::Primary
            ),
            vec![expected.clone()]
        );

        assert_eq!(
            super::super::list::ask_to_save_read_only_copy(
                &rig.ctx,
                Source::Named("team".into()),
                vec![],
                "Root Match".into(),
                true,
            ),
            None
        );
        for _ in 0..3 {
            assert!(rig.frame(&catalog, vec![]).0.is_empty());
        }
        let (events, labels) = rig.frame(&catalog, vec![]);
        assert!(events.is_empty());
        assert_eq!(
            rig.click(
                &catalog,
                label_rect(&labels, "Discard").center(),
                egui::PointerButton::Primary
            ),
            vec![expected]
        );
        rig.editing = Some("Tail Pattern");
        rig.frame(&catalog, vec![]);
        assert!(looking_at_in(&rig.ctx).is_none());
    }

    #[test]
    fn copy_to_library_is_only_offered_for_saved_my_patterns_when_allowed() {
        let mut catalog = named_catalog();
        catalog.drawing = Some(vec![entry("Drawn Example")]);
        for (allow, row, expected) in [
            (false, "Tail Pattern", false),
            (true, "Tail Pattern", true),
            (true, "New Pattern", false),
            (true, "Drawn Example", false),
            (true, "Root Match", false),
        ] {
            catalog.named.as_mut().unwrap()[0].can_copy_into = allow;
            let mut rig = Rig {
                editing: None,
                ..Default::default()
            };
            rig.host.use_native_menu = true;
            for _ in 0..3 {
                rig.frame(&catalog, vec![]);
            }
            let (_, labels) = rig.frame(&catalog, vec![]);
            let at = labels
                .iter()
                .filter(|(text, _)| text == row)
                .min_by(|(_, a), (_, b)| a.left().total_cmp(&b.left()))
                .unwrap()
                .1
                .center();
            assert!(
                rig.click(&catalog, at, egui::PointerButton::Secondary)
                    .is_empty()
            );
            let menu = rig.host.menu.borrow_mut().take();
            let copy = menu.as_ref().and_then(|menu| {
                menu.items.iter().find_map(|item| match item {
                    crate::ui::MenuItem::Action {
                        label,
                        action,
                        enabled: true,
                    } if label == "Copy to Library" => Some(*action),
                    _ => None,
                })
            });
            assert_eq!(copy.is_some(), expected, "{row}, allowed: {allow}");
            if let Some(action) = copy {
                assert!(matches!(action, crate::ui::MenuAction::Extra(_)));
                assert!(crate::ui::reply_to_pattern_menu(
                    &rig.ctx,
                    menu.unwrap().id(),
                    Some(action)
                ));
                assert_eq!(
                    rig.frame(&catalog, vec![]).0,
                    vec![HatchEvent::CopyToLibrary {
                        library: "team".into(),
                        name: row.into()
                    }]
                );
            }
        }
    }

    #[test]
    fn multiple_copy_destinations_keep_their_native_actions_after_reordering() {
        use crate::ui::MenuItem;
        let mut catalog = named_catalog();
        for section in catalog.named.as_mut().unwrap() {
            section.can_copy_into = true;
        }
        let mut rig = Rig::default();
        rig.host.use_native_menu = true;
        for _ in 0..3 {
            rig.frame(&catalog, vec![]);
        }
        let (_, labels) = rig.frame(&catalog, vec![]);
        rig.click(
            &catalog,
            label_rect(&labels, "Tail Pattern").center(),
            egui::PointerButton::Secondary,
        );
        let request = rig.host.menu.borrow_mut().take().unwrap();
        let items = request
            .items
            .iter()
            .find_map(|item| match item {
                MenuItem::Submenu {
                    label,
                    enabled: true,
                    items,
                } if label == "Copy to Library" => Some(items),
                _ => None,
            })
            .unwrap();
        let team = menu_action(items, "Team Patterns", true);
        let other = menu_action(items, "Other Patterns", true);
        assert_ne!(team, other);
        catalog.named.as_mut().unwrap().swap(0, 1);
        assert!(crate::ui::reply_to_pattern_menu(
            &rig.ctx,
            request.id(),
            Some(team)
        ));
        assert_eq!(
            rig.frame(&catalog, vec![]).0,
            vec![HatchEvent::CopyToLibrary {
                library: "team".into(),
                name: "Tail Pattern".into(),
            }]
        );
    }

    #[test]
    fn the_egui_copy_submenu_keeps_the_pattern_menu_open_for_its_choice() {
        let mut catalog = named_catalog();
        for section in catalog.named.as_mut().unwrap() {
            section.can_copy_into = true;
        }
        let mut rig = Rig::default();
        for _ in 0..3 {
            rig.frame(&catalog, vec![]);
        }
        let (_, labels) = rig.frame(&catalog, vec![]);
        rig.click(&catalog, label_rect(&labels, "Tail Pattern").center(), egui::PointerButton::Secondary);
        let (_, labels) = rig.frame(&catalog, vec![]);
        let submenu = labels.iter().find(|(text, _)| text.starts_with("Copy to Library")).unwrap().1;
        rig.click(&catalog, submenu.center(), egui::PointerButton::Primary);
        let (_, labels) = rig.frame(&catalog, vec![]);
        let destination = labels.iter().filter(|(text, _)| text == "Other Patterns")
            .max_by(|(_, a), (_, b)| a.left().total_cmp(&b.left())).unwrap().1;
        assert!(
            destination.top() > submenu.bottom(),
            "the copy submenu opens below its row, so its first choice sits under it"
        );
        assert_eq!(rig.click(&catalog, destination.center(), egui::PointerButton::Primary), vec![
            HatchEvent::CopyToLibrary { library: "other".into(), name: "Tail Pattern".into() }
        ]);
    }

    #[test]
    fn legacy_headings_can_offer_host_commands_and_an_empty_menu_is_ignored() {
        let catalog = catalog();
        let mut rig = Rig::default();
        rig.host.use_native_menu = true;
        for _ in 0..3 {
            rig.frame(&catalog, vec![]);
        }
        let (_, labels) = rig.frame(&catalog, vec![]);
        let at = label_rect(&labels, "Library").center();
        assert!(
            rig.click(&catalog, at, egui::PointerButton::Secondary)
                .is_empty()
        );
        assert!(rig.host.menu.borrow().is_none());

        rig.host.heading_items = true;
        rig.click(&catalog, at, egui::PointerButton::Secondary);
        let request = rig.host.menu.borrow_mut().take().unwrap();
        assert_eq!(request.items.len(), 2);
        let action = menu_action(&request.items, "Open Folder", true);
        assert!(crate::ui::reply_to_pattern_menu(
            &rig.ctx,
            request.id(),
            Some(action)
        ));
        assert_eq!(
            rig.frame(&catalog, vec![]).0,
            vec![HatchEvent::HeadingMenu {
                heading: ListHeading::Library(String::new()),
                id: 0,
            }]
        );
    }

    #[test]
    fn copy_to_library_also_works_from_the_egui_menu() {
        let mut catalog = named_catalog();
        catalog.named.as_mut().unwrap()[0].can_copy_into = true;
        let mut rig = Rig::default();
        for _ in 0..3 {
            rig.frame(&catalog, vec![]);
        }
        let (_, labels) = rig.frame(&catalog, vec![]);
        rig.click(
            &catalog,
            label_rect(&labels, "Tail Pattern").center(),
            egui::PointerButton::Secondary,
        );
        let (_, labels) = rig.frame(&catalog, vec![]);
        assert_eq!(
            rig.click(
                &catalog,
                label_rect(&labels, "Copy to Library").center(),
                egui::PointerButton::Primary
            ),
            vec![HatchEvent::CopyToLibrary {
                library: "team".into(),
                name: "Tail Pattern".into()
            }]
        );
    }

    #[test]
    fn empty_sources_are_compact_and_fold_from_their_headings() {
        let mut catalog = catalog();
        catalog.mine.clear();
        catalog.drawing = Some(Vec::new());
        // Keep an edit request for a removed pattern so there is no New draft.
        let mut rig = Rig {
            editing: Some("Missing"),
            ..Default::default()
        };
        for _ in 0..3 {
            rig.frame(&catalog, vec![]);
        }
        let mut labels = rig.frame(&catalog, vec![]).1;
        let locate = |labels: &[(String, Rect)], label| {
            labels.iter().find(|(text, _)| text == label).unwrap().1
        };
        let mine = locate(&labels, "My Patterns");
        let drawing = locate(&labels, "This Drawing");
        let library = locate(&labels, "Library");
        assert!(locate(&labels, "No patterns yet.").center().y > mine.center().y);
        let hint = locate(&labels, "This drawing has no hatches.");
        assert!(hint.center().y > drawing.center().y && hint.center().y < library.center().y);
        assert!(library.top() - drawing.top() < 75.0);
        assert!(locate(&labels, "New").top() > library.bottom());

        for (heading, hint) in [
            ("My Patterns", "No patterns yet."),
            ("This Drawing", "This drawing has no hatches."),
        ] {
            let before = locate(&labels, "Library").top();
            let at = locate(&labels, heading).center();
            assert!(
                rig.click(&catalog, at, egui::PointerButton::Primary)
                    .is_empty()
            );
            labels = rig.frame(&catalog, vec![]).1;
            assert!(!labels.iter().any(|(text, _)| text == hint));
            assert!(locate(&labels, "Library").top() < before);
        }
        let at = locate(&labels, "Search all patterns").center();
        rig.click(&catalog, at, egui::PointerButton::Primary);
        rig.frame(&catalog, vec![egui::Event::Text("no match".into())]);
        labels = rig.frame(&catalog, vec![]).1;
        for heading in ["My Patterns", "This Drawing", "Library"] {
            locate(&labels, heading);
        }
        for hidden in [
            "No patterns yet.",
            "This drawing has no hatches.",
            "Masonry",
            "Other",
        ] {
            assert!(!labels.iter().any(|(text, _)| text == hidden));
        }
    }

    #[test]
    fn scrolling_the_source_list_reaches_later_headings_and_leaves_buttons_in_place() {
        let mut catalog = catalog();
        catalog.mine = (0..40)
            .map(|i| entry(&format!("Editable {i:02}")))
            .collect();
        catalog.drawing = Some(vec![entry("From Drawing")]);
        let mut rig = Rig::default();
        for _ in 0..3 {
            rig.frame(&catalog, vec![]);
        }
        let (_, labels) = rig.frame(&catalog, vec![]);
        let locate = |labels: &[(String, Rect)], label| {
            labels
                .iter()
                .find(|(text, _)| text == label)
                .map(|(_, rect)| *rect)
        };
        assert!(locate(&labels, "Library").is_none());
        let buttons = locate(&labels, "New").unwrap();
        let at = locate(&labels, "Editable 00").unwrap().center();
        for _ in 0..4 {
            rig.frame_with_scroll(&catalog, vec![egui::Event::PointerMoved(at)], -520.0);
        }
        let (_, labels) = rig.frame(&catalog, vec![]);
        assert!(locate(&labels, "Editable 00").is_none());
        assert!(locate(&labels, "This Drawing").is_some());
        assert!(locate(&labels, "Library").is_some());
        assert_eq!(locate(&labels, "New"), Some(buttons));
        let from_drawing = locate(&labels, "From Drawing").unwrap().center();
        rig.click(&catalog, from_drawing, egui::PointerButton::Primary);
        assert_eq!(
            super::super::list::looking_at(&rig.ctx).as_deref(),
            Some("From Drawing")
        );
    }

    #[test]
    fn sidebar_patterns_use_three_pictures_or_names_and_skip_hidden_previews() {
        let ctx = egui::Context::default();
        let samples = (0..12)
            .map(|i| entry(&format!("Sample {i:02}")))
            .collect::<Vec<_>>();
        for mode in [StyleListMode::List, StyleListMode::Thumbnails] {
            let pictures = std::cell::RefCell::new(Vec::new());
            let mut children = Vec::new();
            let out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let at = ui.next_widget_position();
                ui.set_clip_rect(Rect::from_min_size(at, egui::vec2(300.0, 65.0)));
                ui.set_width(300.0);
                sidebar_patterns(
                    ui,
                    samples
                        .iter()
                        .map(|data| Card {
                            data,
                            title: &data.name,
                        })
                        .enumerate(),
                    mode,
                    1.0,
                    None,
                    |_, rect, _, _| pictures.borrow_mut().push(rect),
                    |_| false,
                    |rect| children.push(rect),
                );
            });
            out.drop_without_applying_deltas();
            let pictures = pictures.into_inner();
            if mode == StyleListMode::List {
                assert_eq!(children.len(), 12);
                assert!(pictures.is_empty());
            } else {
                assert_eq!(children.len(), 4);
                assert_eq!(pictures.len(), 3);
                assert!(
                    pictures
                        .iter()
                        .all(|rect| rect.top() == pictures[0].top() && rect.height() == 52.0)
                );
                assert!(
                    pictures
                        .windows(2)
                        .all(|pair| pair[0].right() < pair[1].left())
                );
            }
        }
    }

    #[test]
    fn all_three_cards_in_a_twenty_point_slice_can_be_painted_and_picked() {
        let ctx = egui::Context::default();
        let samples = [
            entry("First"),
            entry("Second"),
            entry("Third"),
            entry("Hidden"),
        ];
        let mut time = 0.0;
        let mut frame = |events| {
            time += 0.1;
            let pictures = std::cell::RefCell::new(Vec::new());
            let mut clicked = None;
            ctx.run_ui(
                egui::RawInput {
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let at = ui.next_widget_position();
                    ui.set_clip_rect(Rect::from_min_size(at, egui::vec2(300.0, 20.0)));
                    ui.set_width(300.0);
                    clicked = sidebar_patterns(
                        ui,
                        samples
                            .iter()
                            .map(|data| Card {
                                data,
                                title: &data.name,
                            })
                            .enumerate(),
                        StyleListMode::Thumbnails,
                        1.0,
                        None,
                        |_, rect, data, _| pictures.borrow_mut().push((data.name.clone(), rect)),
                        |_| false,
                        |_| {},
                    );
                },
            )
            .drop_without_applying_deltas();
            (pictures.into_inner(), clicked)
        };
        let (pictures, _) = frame(vec![]);
        assert_eq!(pictures.len(), 3);
        for (name, rect) in pictures {
            let at = egui::pos2(rect.center().x, rect.top() + 5.0);
            frame(vec![egui::Event::PointerMoved(at)]);
            for pressed in [true, false] {
                let (_, clicked) = frame(vec![egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                }]);
                if !pressed {
                    assert_eq!(clicked.as_deref(), Some(name.as_str()));
                }
            }
        }
    }

    #[test]
    fn picture_grids_line_up_and_deeper_folders_clear_the_guides() {
        let mut catalog = catalog();
        catalog.mine = vec![entry("Card mine")];
        catalog.drawing = Some(vec![entry("Card drawing")]);
        catalog.folders = Some(vec![folder(
            "Parent",
            &[],
            vec![folder("Child", &["Card library"], vec![])],
        )]);
        let mut rig = Rig {
            editing: Some("Missing"),
            ..Default::default()
        };
        let mut state = State::default();
        let clear = Query::new("");
        state.toggle(&Source::Library, &["Parent".into()], &clear);
        state.toggle(&Source::Library, &["Parent".into(), "Child".into()], &clear);
        super::super::list::set_library_state(&rig.ctx, state);
        super::super::list::set_thumbnails(&rig.ctx, true);
        rig.frame(&catalog, vec![]);
        let (_, labels) = rig.frame(&catalog, vec![]);
        let left = |label| {
            labels
                .iter()
                .find(|(text, _)| text == label)
                .unwrap()
                .1
                .left()
        };
        let mine = left("Card mine");
        assert!((left("Card drawing") - mine).abs() < 0.1);
        assert!((left("Card library") - mine).abs() < 0.1);

        let ctx = egui::Context::default();
        ctx.run_ui(egui::RawInput::default(), |ui| {
            let left = ui.next_widget_position().x;
            for (depth, offset) in [(0, 44.0), (1, 44.0), (2, 44.0), (3, 60.0)] {
                pattern_rows(ui, 1.25, StyleListMode::Thumbnails, depth, |ui| {
                    assert!((ui.next_widget_position().x - left - offset * 1.25).abs() < 0.01);
                    ui.label("Card");
                });
            }
        })
        .drop_without_applying_deltas();
    }

    #[test]
    fn names_have_an_arrow_slots_worth_of_indent_under_each_parent() {
        let mut catalog = catalog();
        catalog.mine = vec![entry("Owned pattern")];
        catalog.drawing = Some(vec![entry("Drawn pattern")]);
        catalog.folders = Some(vec![folder("Folder", &["Folder pattern"], vec![])]);
        let mut rig = Rig {
            editing: Some("Missing"),
            ..Default::default()
        };
        let mut state = State::default();
        state.toggle(&Source::Library, &["Folder".into()], &Query::new(""));
        super::super::list::set_library_state(&rig.ctx, state);
        let (_, labels) = rig.frame(&catalog, vec![]);
        let left = |label| {
            labels
                .iter()
                .find(|(text, _)| text == label)
                .unwrap()
                .1
                .left()
        };
        for (heading, item) in [
            ("My Patterns", "Owned pattern"),
            ("This Drawing", "Drawn pattern"),
            ("Folder", "Folder pattern"),
        ] {
            let indent = left(item) - left(heading);
            assert!((16.0..24.0).contains(&indent), "{heading}: {indent}");
        }
    }

    #[test]
    fn search_counts_only_matches_in_all_sources_and_nested_folders() {
        let mut catalog = catalog();
        catalog.mine = [
            "Match owned 1",
            "Match owned 2",
            "Unrelated 1",
            "Unrelated 2",
            "Unrelated 3",
        ]
        .into_iter()
        .map(entry)
        .collect();
        catalog.drawing = Some(
            ["Match drawn", "Other drawing", "Another drawing"]
                .into_iter()
                .map(entry)
                .collect(),
        );
        catalog.folders = Some(vec![folder(
            "Parent",
            &["Match top", "Other top"],
            vec![folder(
                "Child",
                &["Match deep 1", "Match deep 2", "Other deep", "More deep"],
                vec![],
            )],
        )]);
        let mut rig = Rig {
            editing: None,
            ..Default::default()
        };
        super::super::list::set_library_state(
            &rig.ctx,
            State {
                search: "match".into(),
                ..Default::default()
            },
        );
        let (_, labels) = rig.frame(&catalog, vec![]);
        for (heading, count) in [
            ("My Patterns", "2"),
            ("This Drawing", "1"),
            ("Library", "3"),
            ("Parent", "3"),
            ("Child", "2"),
        ] {
            let heading = labels.iter().find(|(text, _)| text == heading).unwrap().1;
            assert!(
                labels.iter().any(|(text, rect)| {
                    text == count
                        && (rect.center().y - heading.center().y).abs() < 3.0
                        && rect.left() > heading.right()
                }),
                "{heading:?} has no count {count}"
            );
        }
    }

    #[test]
    fn a_newly_named_draft_stays_visible_when_my_patterns_was_folded() {
        let catalog = catalog();
        let mut rig = Rig::default();
        super::super::list::set_library_state(
            &rig.ctx,
            State {
                mine_folded: true,
                ..Default::default()
            },
        );
        for _ in 0..3 {
            rig.frame(&catalog, vec![]);
        }
        let (_, labels) = rig.frame(&catalog, vec![]);
        assert!(!labels.iter().any(|(text, _)| text == "Tail Pattern"));
        let new = labels
            .iter()
            .find(|(text, _)| text == "New")
            .unwrap()
            .1
            .center();
        let events = rig.click(&catalog, new, egui::PointerButton::Primary);
        assert!(
            matches!(events.as_slice(), [HatchEvent::Open(request)] if request.editing.is_none())
        );
        super::super::list::reset(&rig.ctx);
        rig.editing = None;
        rig.frame(&catalog, vec![]);
        assert!(spatial_ui_kit::style_list::rename_is_open(
            &rig.ctx,
            super::super::list::RENAME_KEY
        ));
        rig.frame(&catalog, vec![egui::Event::Text("Named draft".into())]);
        rig.frame(
            &catalog,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            }],
        );
        let (_, labels) = rig.frame(&catalog, vec![]);
        assert!(!spatial_ui_kit::style_list::rename_is_open(
            &rig.ctx,
            super::super::list::RENAME_KEY
        ));
        assert!(labels.iter().any(|(text, _)| text == "Named draft"));
        assert!(labels.iter().any(|(text, _)| text == "Tail Pattern"));
    }

    #[test]
    fn owned_picture_fallback_uses_the_library_picture_cache() {
        let mut catalog = catalog();
        catalog.mine = vec![entry("Dense own pattern")];
        catalog.mine[0]
            .def
            .lines
            .push(crate::model::fill::FillPatternLine {
                angle: 0.0,
                origin: Coordinate::new(0.0, 0.0),
                offset: Coordinate::new(0.0, 0.01),
                dash_lengths: Vec::new(),
            });
        let checksum = catalog.mine[0].content_checksum();
        let ctx = egui::Context::default();
        super::super::list::set_thumbnails(&ctx, true);
        let mut editor = editor::PatternEditorState::new_square("Dense own pattern", 100.0);
        // Draw the normal list without the viewport's end-of-frame worker submission.
        ctx.run_ui(egui::RawInput::default(), |ui| {
            let _ =
                manager_window::ManagerWindow::new(egui::Id::unique("library_fallback_test"), 1.0)
                    .show(ui, |ui, body| {
                        let _ = super::super::list::show(
                            ui,
                            body,
                            &Host::default(),
                            &catalog,
                            &Libraries::new(&catalog),
                            &super::super::list::ListInput {
                                selected: Some("Dense own pattern"),
                                draft: None,
                            },
                            &mut editor,
                            &mut Vec::new(),
                        );
                        manager_window::BodyState::default()
                    });
        })
        .drop_without_applying_deltas();
        let id = tile_cache_id(&ctx);
        let pictures = ctx
            .data(|data| data.get_temp::<Arc<Mutex<Pictures>>>(id))
            .expect("owned picture used the library cache");
        let cache = pictures.lock().unwrap();
        let (key, view, _) = cache
            .waiting
            .as_ref()
            .expect("owned picture is waiting for the worker");
        assert_eq!(key.checksum, checksum);
        // 52 points at the window's text scale.
        assert!(view.size.y >= 52.0 && view.size.y < 60.0, "{:?}", view.size);
    }

    #[test]
    fn library_view_ignores_mutation_gestures_and_sends_only_its_copy_event() {
        let catalog = catalog();
        let mut rig = Rig::default();
        rig.frame(&catalog, vec![]);
        let path = vec!["Masonry".into(), "Brick".into()];
        let mut state = State::default();
        let clear = Query::new("");
        state.toggle(&Source::Library, &path[..1], &clear);
        state.toggle(&Source::Library, &path, &clear);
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

    fn pattern_selected(state: &State, path: &[String], name: &str) -> bool {
        matches!(&state.selection, Some(Selection::Pattern(p, n))
            if p.as_slice() == path && n.eq_ignore_ascii_case(name))
    }

    #[test]
    fn root_replacement_or_removal_cancels_its_pending_save() {
        for (remove, awaiting_apply) in [(false, false), (true, false), (false, true), (true, true)] {
            let mut catalog = named_catalog();
            let mut rig = Rig::default();
            for _ in 0..3 {
                rig.frame(&catalog, vec![]);
            }
            let (_, labels) = rig.frame(&catalog, vec![]);
            rig.click(
                &catalog,
                label_rect(&labels, "Root Match").center(),
                egui::PointerButton::Primary,
            );
            assert_eq!(
                super::super::list::ask_to_save_read_only_copy(
                    &rig.ctx,
                    Source::Named("team".into()),
                    vec![],
                    "Root Match".into(),
                    true,
                ),
                None
            );
            for _ in 0..3 {
                rig.frame(&catalog, vec![]);
            }
            let (_, labels) = rig.frame(&catalog, vec![]);
            assert!(labels.iter().any(|(text, _)| text == "Discard"));

            if awaiting_apply {
                super::super::list::mark_pending_copy_as_applying(&rig.ctx);
            }
            if remove {
                catalog.named.as_mut().unwrap().remove(0);
            } else {
                catalog.named.as_mut().unwrap()[0]
                    .root
                    .as_mut()
                    .unwrap()
                    .name = "New Root".into();
            }
            for _ in 0..3 {
                rig.frame(&catalog, vec![]);
            }
            let (events, labels) = rig.frame(&catalog, vec![]);
            assert!(events.is_empty());
            assert!(!labels.iter().any(|(text, _)| text == "Discard"));
            assert!(looking_at_in(&rig.ctx).is_none());
        }
    }

    #[test]
    fn a_same_named_root_with_new_contents_keeps_its_pending_save() {
        let mut catalog = named_catalog();
        let mut rig = Rig::default();
        for _ in 0..3 {
            rig.frame(&catalog, vec![]);
        }
        let (_, labels) = rig.frame(&catalog, vec![]);
        rig.click(
            &catalog,
            label_rect(&labels, "Root Match").center(),
            egui::PointerButton::Primary,
        );
        assert_eq!(
            super::super::list::ask_to_save_read_only_copy(
                &rig.ctx,
                Source::Named("team".into()),
                vec![],
                "Root Match".into(),
                true,
            ),
            None
        );
        for _ in 0..3 {
            rig.frame(&catalog, vec![]);
        }
        // Same root name, new contents: the host rebuilt the tree.
        catalog.named.as_mut().unwrap()[0]
            .root
            .as_mut()
            .unwrap()
            .folders
            .push(folder("Added Later", &[], vec![]));
        for _ in 0..3 {
            rig.frame(&catalog, vec![]);
        }
        let (events, labels) = rig.frame(&catalog, vec![]);
        assert!(events.is_empty());
        assert!(labels.iter().any(|(text, _)| text == "Discard"));
        assert!(looking_at_in(&rig.ctx).is_some());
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
        assert!(state.open(&Source::Library, &[], &clear));
        state.toggle(&Source::Library, &parent, &clear);
        assert!(!state.open(&Source::Library, &child, &clear));
        state.toggle(&Source::Library, &child, &clear);
        assert!(state.open(&Source::Library, &child, &clear));
        assert!(!state.open(&Source::Library, &other, &clear));
        assert!(search.folder(&folders[0]));
        assert!(state.open(&Source::Library, &other, &search));
        state.toggle(&Source::Library, &child, &search);
        assert!(state.open(&Source::Library, &parent, &clear));
        assert!(state.open(&Source::Library, &child, &clear));
        assert!(!state.open(&Source::Library, &other, &clear));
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
        let sample = pattern("Sample");
        let out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let at = ui.next_widget_position();
            ui.set_clip_rect(Rect::from_min_size(at, egui::vec2(200.0, 65.0)));
            for _ in 0..20 {
                draw_card(ui, &sample, 160.0, 48.0, |_, _, _| {
                    requests.set(requests.get() + 1)
                });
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
            super::super::list::ask_to_save_read_only_copy(
                &rig.ctx, Source::Library, folder.clone(), "Shared".into(), true,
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
        let mut state = State {
            search: "absent".into(),
            selection: Some(Selection::Pattern(vec!["Masonry".into(), "Brick".into()], "Shared".into())),
            ..Default::default()
        };
        state.toggle(&Source::Library, &["Masonry".into()], &Query::new(""));
        super::super::list::set_library_state(&rig.ctx, state);
        assert!(looking_at(&rig.ctx).is_some());
        super::super::list::reset(&rig.ctx);
        assert!(looking_at(&rig.ctx).is_none());
        let (_, labels) = rig.frame(&catalog, vec![]);
        assert!(!labels.iter().any(|(text, _)| text.starts_with("Nothing matches")));
        assert!(labels.iter().any(|(text, _)| text == "Brick"), "Masonry stays open");
    }

    #[test]
    fn dense_library_picture_covers_all_sixteen_cells_within_budget() {
        use crate::model::fill::{FillPatternDef, FillPatternLine};
        let def = FillPatternDef {
            lines: (0..1500).map(|i| FillPatternLine {
                angle: 0.0,
                origin: Coordinate::new(0.0, f64::from(i) * 0.000_007),
                offset: Coordinate::new(0.0, if i == 0 { 1.0 } else { 0.01 }),
                dash_lengths: Vec::new(),
            }).collect(),
        };
        let budget = 6000;
        let view = PictureView { size: Vec2::splat(100.0), camera: Camera::default() };
        let picture = build_picture(&def, view, budget, budget, 0.0);
        assert!(picture.len() <= budget);
        for row in 0..4 {
            for col in 0..4 {
                let cell = Rect::from_min_size(egui::pos2(col as f32 * 25.0, row as f32 * 25.0), Vec2::splat(25.0));
                assert!(picture.iter().any(|[a, b]| {
                    a.y > cell.top() && a.y < cell.bottom()
                        && a.x.min(b.x) < cell.right()
                        && a.x.max(b.x) > cell.left()
                }), "empty cell {col}, {row}");
            }
        }
    }

    #[test]
    fn dense_dashed_families_cover_the_grid_without_partial_families() {
        use crate::model::fill::{FillPatternDef, FillPatternLine};
        let def = FillPatternDef {
            lines: (0..1024).map(|i| {
                let cell = i / 64;
                FillPatternLine {
                    angle: 0.0,
                    origin: Coordinate::new(
                        f64::from(cell % 4) * 3.0 + 0.25,
                        f64::from(cell / 4) * 3.0 + 0.25 + f64::from(i % 64) * 0.01,
                    ),
                    offset: Coordinate::new(0.0, 100.0),
                    dash_lengths: vec![0.03, -0.02, 0.04, -10_000.0],
                }
            }).collect(),
        };
        let picture = super::super::thumbnail::LibraryGeometry::new(&def).whole_families(
            Coordinate::new(0.0, 0.0), [12.0, 12.0], 0.000_01, 512,
        );
        assert!(picture.len() <= 512);
        assert_eq!(picture.len(), 512);
        for pair in picture.chunks_exact(2) {
            assert!((pair[0].0.y() - pair[1].0.y()).abs() < 1e-9);
            assert!((pair[0].1.x() - pair[0].0.x() - 0.03).abs() < 1e-9);
            assert!((pair[1].1.x() - pair[1].0.x() - 0.04).abs() < 1e-9);
        }
        for y in 0..4 {
            for x in 0..4 {
                assert!(picture.iter().any(|(a, _)| {
                    (a.x() / 3.0).floor() == f64::from(x)
                        && (a.y() / 3.0).floor() == f64::from(y)
                }), "empty dash cell {x}, {y}");
            }
        }
    }

    #[test]
    fn long_dash_cycles_keep_every_visible_stroke_at_the_widest_view() {
        use crate::model::fill::{FillPatternDef, FillPatternLine};
        let def = FillPatternDef {
            lines: (0..64).map(|i| FillPatternLine {
                angle: 0.0,
                origin: Coordinate::new(1.0, 4.0 + f64::from(i) * 0.01),
                offset: Coordinate::new(100.0, 1.0),
                dash_lengths: vec![0.2, -9_999.8],
            }).collect(),
        };
        let view = PictureView { size: Vec2::splat(100.0), camera: Camera::default() };
        let picture = build_picture(&def, view, 65, TILE_CEILING, 0.0);
        assert_eq!(picture.len(), 64);
        for [a, b] in picture {
            assert!((a.x - 20.0).abs() < 0.001);
            assert!((b.x - 24.0).abs() < 0.001);
        }
    }

    #[test]
    fn geometry_one_segment_below_the_budget_is_not_thinned() {
        use crate::model::fill::{FillPatternDef, FillPatternLine};
        let def = FillPatternDef {
            lines: (0..20).map(|i| FillPatternLine {
                angle: 0.0,
                origin: Coordinate::new(0.0, 0.25 + f64::from(i) * 0.01),
                offset: Coordinate::new(0.0, 1.0),
                dash_lengths: Vec::new(),
            }).collect(),
        };
        let view = PictureView { size: Vec2::splat(100.0), camera: Camera::default() };
        assert_eq!(build_picture(&def, view, 101, TILE_CEILING, 0.0).len(), 100);
    }

    #[test]
    fn a_contour_of_short_one_dash_families_stays_closed_above_the_soft_budget() {
        use crate::model::fill::{FillPatternDef, FillPatternLine};
        let count = 300;
        let point = |i| {
            let angle = std::f64::consts::TAU * f64::from(i) / f64::from(count);
            Coordinate::new(0.5 + 0.3 * angle.cos(), 0.5 + 0.3 * angle.sin())
        };
        let def = FillPatternDef {
            lines: (0..count).map(|i| {
                let a = point(i);
                let b = point((i + 1) % count);
                let dx = b.x() - a.x();
                let dy = b.y() - a.y();
                let angle = dy.atan2(dx);
                let (sin, cos) = angle.sin_cos();
                let length = dx.hypot(dy);
                FillPatternLine {
                    angle,
                    origin: a,
                    offset: Coordinate::new(1_000.0 * cos - sin, 1_000.0 * sin + cos),
                    dash_lengths: vec![length, -(10_000.0 - length)],
                }
            }).collect(),
        };
        let view = PictureView { size: Vec2::splat(100.0), camera: Camera::default() };
        let picture = build_picture(&def, view, 299, 300, 0.0);
        assert_eq!(picture.len(), count as usize);
        for (i, segment) in picture.iter().enumerate() {
            assert!((segment[1] - picture[(i + 1) % picture.len()][0]).length() < 0.001);
        }
    }

    #[test]
    fn detail_border_is_counted_when_choosing_the_scale() {
        use crate::model::fill::{FillPatternDef, FillPatternLine};
        let def = FillPatternDef {
            lines: vec![FillPatternLine {
                angle: 0.0,
                origin: Coordinate::new(0.0, 0.0),
                offset: Coordinate::new(0.0, 1.0),
                dash_lengths: Vec::new(),
            }],
        };
        let view = PictureView { size: Vec2::splat(100.0), camera: Camera::default() };
        let plain = build_picture(&def, view, 6, DETAIL_CEILING, 0.0);
        assert_eq!(plain.len(), 4);
        let bordered = build_picture(&def, view, 6, DETAIL_CEILING, 0.35);
        assert_eq!(bordered.len(), 6);
        assert!((bordered[0][0].y - bordered[1][0].y - 100.0 / 3.0).abs() < 0.001);
    }

    #[test]
    fn soft_waves_gallery_fits_three_horizontal_motifs_when_the_budget_allows() {
        use crate::model::PatternUnit;
        let pat = concat!(
            "*FREE-WAVES-SOFT\n",
            "172.874984,-2.8125,0.351562,1.131817,0.015504,0.031493,-2.991853\n",
            "172.874984,-2.21875,0.269531,1.131817,0.015504,0.031493,-2.991853\n",
            "159.443955,-1,0.363281,0.395014,0.01463,0.06675,-3.137251\n",
            "165.963757,-1.0625,0.261719,-0.39412,0.030317,0.032212,-1.513953\n",
            "165.963757,-0.96875,0.230469,-0.39412,0.030317,0.032212,-1.513953\n",
            "14.036243,1.34375,0.355469,0.39412,0.030317,0.032212,-1.513953\n",
            "14.036243,1.4375,0.386719,0.39412,0.030317,0.032212,-1.513953\n",
            "7.125016,2.8125,0.351562,-1.131817,0.015504,0.031493,-2.991853\n",
            "7.125016,1.09375,0.144531,-1.131817,0.015504,0.031493,-2.991853\n",
            "20.556045,0.625,0.238281,-0.395014,0.01463,0.06675,-3.137251\n",
        );
        let parsed = crate::model::editor::parse_pat_text(pat);
        let def = parsed.patterns[0].def.converted(PatternUnit::Inches, PatternUnit::Millimeters);
        let view = PictureView { size: egui::vec2(228.0, 114.0), camera: Camera::default() };
        let geometry = super::super::thumbnail::LibraryGeometry::new(&def);
        let old_width_in_inches = 2.0 * 5.0 * geometry.widest_spacing() / 25.4;
        assert!(old_width_in_inches < 2.0 * 0.375);
        let fitted = OnceLock::new();
        let picture = build_picture_at_scale(&def, view, TILE_BUDGET, TILE_CEILING, 0.0, &fitted);
        let width_in_inches = 2.0 * fitted.get().unwrap() / 25.4;
        assert!(width_in_inches >= 3.0 * 0.375 - 0.001, "{width_in_inches}");
        assert!(!picture.is_empty() && picture.len() <= TILE_BUDGET);

        let tighter = OnceLock::new();
        let limited = build_picture_at_scale(&def, view, 10, 10, 0.0, &tighter);
        assert!(tighter.get().unwrap() < fitted.get().unwrap());
        assert!(limited.len() <= 10);
    }

    #[test]
    fn hand_streaks_keeps_the_previous_frame_when_two_motifs_already_fit() {
        use crate::model::PatternUnit;
        // These families from Hand Streaks include its two-inch vertical repeat.
        let parsed = crate::model::editor::parse_pat_text(concat!(
            "*HAND-STREAKS\n",
            "94.763642,-0.1875,2,-1.993092,0.166091,0.094075,-11.94752\n",
            "90,-0.609375,0.335938,0,1,0.21875,-0.3125,0.117188,-1.351562\n",
            "90,-0.109375,0.351562,0,1,0.21875,-1.78125\n",
            "90,-0.117188,0.375,0,1,0.5625,-1.4375\n",
        ));
        let def = parsed.patterns[0].def.converted(PatternUnit::Inches, PatternUnit::Millimeters);
        let view = PictureView { size: egui::vec2(228.0, 114.0), camera: Camera::default() };
        let geometry = super::super::thumbnail::LibraryGeometry::new(&def);
        let previous_height = 5.0 * geometry.widest_spacing();
        let motif_height = geometry.motif_height(2.0).unwrap();
        assert!(previous_height >= motif_height * (2.0 / 3.0));
        assert!(previous_height < motif_height, "the old motif rule would zoom out");

        let previous = build_picture_at_scale(
            &def, view, TILE_BUDGET, TILE_CEILING, 0.0, &OnceLock::from(previous_height),
        );
        let fitted = OnceLock::new();
        let picture = build_picture_at_scale(&def, view, TILE_BUDGET, TILE_CEILING, 0.0, &fitted);
        assert!((fitted.get().unwrap() - previous_height).abs() < 0.001);
        assert_eq!(picture, previous);
    }

    #[test]
    fn a_dense_motif_does_not_expand_the_gallery_past_its_segment_budget() {
        use crate::model::fill::{FillPatternDef, FillPatternLine};
        let def = FillPatternDef { lines: vec![FillPatternLine {
            angle: 0.0,
            origin: Coordinate::new(0.0, 0.05),
            offset: Coordinate::new(0.0, 0.1),
            dash_lengths: vec![0.5, -0.5],
        }] };
        let geometry = super::super::thumbnail::LibraryGeometry::new(&def);
        assert_eq!(geometry.motif_height(1.0), Some(3.0));
        let fitted = OnceLock::new();
        let view = PictureView { size: Vec2::splat(100.0), camera: Camera::default() };
        let picture = build_picture_at_scale(&def, view, 60, 60, 0.0, &fitted);
        assert!((fitted.get().unwrap() - 0.5).abs() < 1e-6);
        assert!(!picture.is_empty() && picture.len() <= 60);
    }

    #[test]
    fn reopening_a_gallery_shows_its_first_picture_again() {
        let mut catalog = catalog();
        let mut tall = folder("Tall Folder", &[], vec![]);
        tall.patterns = (0..36).map(|i| pattern(&format!("Sample {i:02}"))).collect();
        catalog.folders.as_mut().unwrap().push(tall);
        let mut rig = Rig::default();
        rig.frame(&catalog, vec![]);
        let select = |rig: &Rig| {
            super::super::list::select_library(&rig.ctx, Selection::Folder(vec!["Tall Folder".into()]));
        };
        select(&rig);
        let (_, labels) = rig.frame(&catalog, vec![]);
        let at = labels.iter().find(|(label, _)| label == "Sample 00").unwrap().1.center();
        for _ in 0..4 {
            rig.frame_with_scroll(&catalog, vec![egui::Event::PointerMoved(at)], -480.0);
        }
        let (_, labels) = rig.frame(&catalog, vec![]);
        assert!(!labels.iter().any(|(label, _)| label == "Sample 00"));
        select(&rig);
        let (_, labels) = rig.frame(&catalog, vec![]);
        assert!(labels.iter().any(|(label, _)| label == "Sample 00"));
    }

    #[test]
    fn detail_drops_the_border_before_dropping_families_at_the_ceiling() {
        use crate::model::fill::{FillPatternDef, FillPatternLine};
        let def = FillPatternDef {
            lines: [0.2, 0.4, 0.6].into_iter().map(|y| FillPatternLine {
                angle: 0.0,
                origin: Coordinate::new(0.0, y),
                offset: Coordinate::new(0.0, 1.0),
                dash_lengths: Vec::new(),
            }).collect(),
        };
        let mut camera = Camera::default();
        camera.zoom_by_wheel(-500.0);
        let view = PictureView { size: Vec2::splat(100.0), camera };
        let fitted_height = OnceLock::from(1.0);
        let bordered = build_picture_at_scale(&def, view, 12, 12, 0.35, &fitted_height);
        assert!(bordered.len() > 6);
        let limited = build_picture_at_scale(&def, view, 6, 6, 0.35, &fitted_height);
        let visible = build_picture_at_scale(&def, view, 6, 6, 0.0, &fitted_height);
        assert_eq!(visible.len(), 6);
        assert_eq!(limited, visible);
    }

    #[test]
    fn detail_wheel_zoom_stops_at_half_scale() {
        let mut camera = Camera::default();
        for _ in 0..10 {
            camera.zoom_by_wheel(-200.0);
        }
        assert!((camera.zoom - 0.5).abs() < 0.001);
        camera.zoom_by_wheel(500.0);
        assert!((camera.zoom - 0.75).abs() < 0.001);
    }

    #[test]
    fn fitted_detail_scale_is_proportional_to_zoom_and_independent_of_pan() {
        use crate::model::fill::{FillPatternDef, FillPatternLine};
        let def = FillPatternDef {
            lines: vec![FillPatternLine {
                angle: 0.0,
                origin: Coordinate::new(0.0, 0.0),
                offset: Coordinate::new(0.0, 1.0),
                dash_lengths: vec![0.5, -0.5],
            }],
        };
        let size = Vec2::splat(100.0);
        let picture_width = |zoom, pan, base| {
            let view = PictureView { size, camera: Camera { zoom, pan } };
            build_picture_at_scale(&def, view, 6, DETAIL_CEILING, 0.0, base)
                .iter()
                .map(|[a, b]| (b.x - a.x).abs())
                .fold(0.0_f32, f32::max)
        };
        let base = OnceLock::new();
        // The first request can arrive after the user already moved the view.
        let zoomed = picture_width(2.0, egui::vec2(7.0, 12.0), &base);
        let original = picture_width(1.0, Vec2::ZERO, &base);
        assert!((original - 100.0 / 6.0).abs() < 0.001);
        assert!((zoomed - 2.0 * original).abs() < 0.001);
        assert!((picture_width(1.25, Vec2::ZERO, &base) - 1.25 * original).abs() < 0.001);
        assert!((picture_width(2.0, egui::vec2(-34.0, 51.0), &base) - zoomed).abs() < 0.001);
    }

    #[test]
    fn detail_keeps_and_transforms_the_finished_picture_until_the_pending_job_finishes() {
        let mut detail = DetailPictures::default();
        let view = PictureView { size: Vec2::splat(100.0), camera: Camera::default() };
        let start = DetailKey { checksum: 1, view };
        let queued = Arc::new(OnceLock::new());
        assert!(detail.update(start, || Some(queued.clone())).is_none());
        let moved = DetailKey {
            view: PictureView { camera: Camera { zoom: 2.0, pan: egui::vec2(5.0, 7.0) }, ..view },
            ..start
        };
        assert!(detail.update(moved, || panic!("a job is already pending")).is_none());
        let line = [egui::pos2(2.0, 90.0), egui::pos2(4.0, 90.0)];
        assert!(queued.set(Some(vec![line])).is_ok());
        let newest = Arc::new(OnceLock::new());
        let (previous, picture) = detail.update(moved, || Some(newest.clone())).unwrap();
        assert!(Arc::ptr_eq(&picture, &queued));
        let mapped = previous.transform_to(line[0], moved.view);
        assert!((mapped.x - 9.0).abs() < 0.01);
        assert!((mapped.y - 87.0).abs() < 0.01);
        let again = DetailKey { view: PictureView { camera: Camera { zoom: 3.0, ..moved.view.camera }, ..view }, ..moved };
        assert!(Arc::ptr_eq(
            &detail.update(again, || panic!("camera changed while pending")).unwrap().1,
            &queued,
        ));
        assert!(newest.set(Some(vec![line])).is_ok());
        let (previous, picture) = detail.update(again, || Some(Arc::new(OnceLock::new()))).unwrap();
        assert_eq!(previous, moved.view);
        assert!(Arc::ptr_eq(&picture, &newest));
    }

    #[test]
    fn picture_completion_targets_the_originating_deferred_viewport() {
        let ctx = egui::Context::default();
        let viewport = egui::ViewportId::from_hash_of("library_editor");
        let mut job = None;
        let input = |viewport_id| egui::RawInput {
            viewport_id,
            viewports: [
                (egui::ViewportId::ROOT, egui::ViewportInfo::default()),
                (viewport, egui::ViewportInfo::default()),
            ].into_iter().collect(),
            ..Default::default()
        };
        for _ in 0..3 {
            ctx.run_ui(input(viewport), |_| {}).drop_without_applying_deltas();
            ctx.run_ui(input(egui::ViewportId::ROOT), |_| {}).drop_without_applying_deltas();
        }
        let out = ctx.run_ui(input(viewport), |ui| {
            job = Some(viewport_picture_job(ui, Arc::new(OnceLock::new()), Vec::new));
        });
        out.drop_without_applying_deltas();
        ctx.run_ui(input(egui::ViewportId::ROOT), |_| {}).drop_without_applying_deltas();
        let (send, receive) = mpsc::channel();
        ctx.set_request_repaint_callback(move |info| { let _ = send.send(info.viewport_id); });
        job.unwrap()();
        assert_eq!(receive.try_recv().unwrap(), viewport);
    }

    #[test]
    fn a_panicking_picture_is_failed_and_the_worker_handles_the_next_job() {
        let failed = Arc::new(OnceLock::new());
        let ready = Arc::new(OnceLock::new());
        let (send, receive) = mpsc::channel();
        assert!(worker().send(picture_job(
            failed.clone(), egui::ViewportId::ROOT, |_| {},
            || panic!("broken picture"),
        )).is_ok());
        assert!(worker().send(picture_job(
            ready.clone(), egui::ViewportId::ROOT,
            move |_| { let _ = send.send(()); },
            Vec::new,
        )).is_ok());
        receive.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        assert!(matches!(failed.get(), Some(None)));
        assert!(matches!(ready.get(), Some(Some(_))));
    }

    #[test]
    fn tile_cache_caps_segments_and_reserves_room_for_pending_pictures() {
        let mut cache = Pictures::default();
        let old = TileKey {
            checksum: 1,
            size: [1, 1],
            grid_height: None,
        };
        let newer = TileKey { checksum: 2, ..old };
        let pending = TileKey { checksum: 3, ..old };
        let completed = || Arc::new(OnceLock::from(Some(vec![[egui::Pos2::ZERO; 2]; 100])));
        cache.entries.insert(old, (completed(), 1));
        cache.entries.insert(newer, (completed(), 2));
        let active = Arc::new(OnceLock::new());
        cache.entries.insert(pending, (active.clone(), 3));
        cache.active = Some(pending);
        assert!(!cache.make_room(3, 128, TILE_CEILING + 200, TILE_CEILING));
        assert!(active.set(Some(vec![[egui::Pos2::ZERO; 2]; 100])).is_ok());
        cache.entries.get_mut(&newer).unwrap().1 = 3;
        assert!(cache.make_room(3, 128, TILE_CEILING + 200, TILE_CEILING));
        assert!(!cache.entries.contains_key(&old));
        assert!(cache.entries.contains_key(&newer));
        assert!(cache.entries.contains_key(&pending));
    }

    #[test]
    fn a_gallery_with_more_visible_tiles_than_capacity_stops_submitting_jobs() {
        use crate::model::fill::FillPatternDef;
        let mut cache = Pictures::default();
        let view = PictureView {
            size: Vec2::splat(100.0),
            camera: Camera::default(),
        };
        let key = |checksum| TileKey {
            checksum,
            size: [100.0_f32.to_bits(); 2],
            grid_height: None,
        };
        let mut jobs = 0;
        for frame in 0..8 {
            // Missing pictures can occur before the visible cache hits.
            for tile in (0..6).rev() {
                let _ = cache.draw_tile(key(tile), frame, view, || FillPatternDef { lines: Vec::new() });
            }
            cache.submit_waiting(frame, 128, 40, 20, |_, _, _| {
                jobs += 1;
                Some(Arc::new(OnceLock::from(Some(vec![[egui::Pos2::ZERO; 2]; 20]))))
            });
        }
        assert_eq!(jobs, 2);
        assert!(cache.entries.contains_key(&key(5)));
        assert!(cache.entries.contains_key(&key(4)));
        assert!(!cache.busy());
        // Once those two pictures scroll out, the newly visible tiles can load.
        let _ = cache.draw_tile(key(1), 8, view, || FillPatternDef { lines: Vec::new() });
        cache.submit_waiting(8, 128, 40, 20, |_, _, _| {
            jobs += 1;
            Some(Arc::new(OnceLock::from(Some(vec![[egui::Pos2::ZERO; 2]; 20]))))
        });
        assert_eq!(jobs, 3);
        assert!(cache.entries.contains_key(&key(1)));
    }

    #[test]
    fn draft_rename_commits_on_search_folder_click_and_enter_while_browsing() {
        let catalog = catalog();
        for destination in ["Search all patterns", "Masonry", "Enter"] {
            let mut rig = Rig { editing: None, ..Default::default() };
            for _ in 0..3 {
                rig.frame(&catalog, vec![]);
            }
            if destination == "Enter" {
                super::super::list::select_library(&rig.ctx, Selection::Folder(vec!["Masonry".into()]));
            }
            spatial_ui_kit::style_list::start_rename(&rig.ctx, super::super::list::RENAME_KEY, "New Pattern");
            rig.frame(&catalog, vec![]);
            rig.frame(&catalog, vec![egui::Event::Text("Named Draft".into())]);
            if destination == "Enter" {
                rig.frame(&catalog, vec![egui::Event::Key {
                    key: egui::Key::Enter, physical_key: None, pressed: true,
                    repeat: false, modifiers: Default::default(),
                }]);
            } else {
                let (_, labels) = rig.frame(&catalog, vec![]);
                let at = labels.iter().find(|(text, _)| text == destination).unwrap().1.center();
                rig.click(&catalog, at, egui::PointerButton::Primary);
            }
            let (_, labels) = rig.frame(&catalog, vec![]);
            assert!(labels.iter().any(|(text, _)| text == "Named Draft"), "{destination}");
            assert!(!spatial_ui_kit::style_list::rename_is_open(&rig.ctx, super::super::list::RENAME_KEY));
        }
    }

    #[test]
    fn opening_the_saved_copy_leaves_library_without_a_host_reset() {
        let catalog = catalog();
        let mut rig = Rig::default();
        rig.frame(&catalog, vec![]);
        let folder = vec!["Masonry".into(), "Brick".into()];
        super::super::list::select_library(&rig.ctx, Selection::Pattern(folder.clone(), "Shared".into()));
        let (_, labels) = rig.frame(&catalog, vec![]);
        let save = labels.iter().find(|(text, _)| text == "Save to My Patterns").unwrap().1.center();
        assert_eq!(rig.click(&catalog, save, egui::PointerButton::Primary),
            vec![HatchEvent::SaveLibraryCopy { folder, name: "Shared".into() }]);
        assert!(looking_at(&rig.ctx).is_some());
        rig.editing = Some("Tail Pattern");
        rig.frame(&catalog, vec![]);
        assert!(looking_at(&rig.ctx).is_none());
        assert!(super::super::list::read_only_selection(&rig.ctx).is_none());
        super::super::list::select_library(&rig.ctx, Selection::Folder(vec![]));
        leave(&rig.ctx);
        assert!(super::super::list::read_only_selection(&rig.ctx).is_none());
    }

    #[test]
    fn closing_library_uses_the_waiting_saved_pattern_like_this_drawing() {
        let catalog = catalog();
        let mut rig = Rig::default();
        rig.frame(&catalog, vec![]);
        super::super::list::select_library(&rig.ctx, Selection::Folder(vec!["Masonry".into()]));
        let (_, labels) = rig.frame(&catalog, vec![]);
        let close = labels.iter().find(|(text, _)| text == "Close").unwrap().1.center();
        assert_eq!(rig.click(&catalog, close, egui::PointerButton::Primary),
            vec![HatchEvent::Use { name: "Shared".into() }, HatchEvent::Close]);
    }
}

