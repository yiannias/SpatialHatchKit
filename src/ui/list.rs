//! The hatch editor's left column: the pattern list (List / Thumbnails icons),
//! New / Edit / Copy / Delete, and Import from... / Export to...
//!
//! **Prior art, reused rather than rebuilt.** The list, its selection bar, the
//! List / Thumbnails pulldown and the pill buttons come from the sketch widgets
//! in [`spatial_ui_kit::sketch`], laid out on a `SketchFrame` scaled down to this
//! column. Thumbnails are the host's to paint, and are prepared on the existing
//! preview worker pool, so they render off the UI thread.
//!
//! **Decoupled from the app.** The column speaks only the hatch kit: it reads
//! the pattern catalog through [`PatternCatalog`], asks the [`HatchHost`] for
//! thumbnails and delete checks, and reports what the user asked for as
//! [`HatchEvent`]s. The caller turns those into its own actions.
//!
//! **Parallelization.** Thumbnails are prepared lazily, only for the
//! cells the list actually shows (`style_list` skips the rest), by the existing
//! preview worker pool; no new thread infrastructure. `.pat` import and export
//! are single-file operations on a few kilobytes of text, so they run inline.
//!
//! Everything with a decision in it -- the unapplied-changes prompt, the delete
//! check and the import name-clash prompt -- is a plain struct or function
//! (`SwitchGuard`, `ImportSession` in the hatch kit's `session` module, and
//! [`delete_step`] below) tested without a window; the drawing code only feeds
//! them clicks and renders what they say.

use super::editor::{APPLY_FILL, PatternEditorState, SECONDARY_FILL, pill_button};
use crate::model::PatternUnit;
use crate::model::catalog::{ImportChoice, PatternCatalog};
use crate::model::editor::parse_pat_text;
use crate::session::{GuardStep, ImportSession, SwitchChoice, SwitchGuard, SwitchTarget};
/// Draft-name helpers the list shares with the session module.
pub(super) use crate::session::{copy_draft_name, new_draft_name};
use crate::ui::thumbnail::paint_builtin_thumbnail;
use crate::ui::{HatchEditorRequest, HatchEvent, HatchHost};
use egui::{Pos2, Rect, Vec2};
use spatial_ui_kit::sketch::{self as sm, ButtonKind, SketchFrame, StyleListMode, StyleListRow};

/// Sketch units to screen points for this column. The design sketch is drawn
/// at 1618 points wide; this column is a quarter of that.
///
/// The list's `SketchFrame` scales every measure by this, so the list's own
/// widths and corners come out right. A host that paints a thumbnail with a
/// matching corner radius reads this constant too.
pub const LIST_SCALE: f32 = 0.72;

const SCALE: f32 = LIST_SCALE;
const STATE_KEY: &str = "hatch_kit_pattern_list_state";

// ---------------------------------------------------------------------------
// Persisted list state
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
struct ListState {
    mode: StyleListMode,
    guard: SwitchGuard,
    import: Option<ImportSession>,
    import_to_all: bool,
    confirm_delete: Option<String>,
    /// The built-in default was asked to be deleted.
    built_in_delete: Option<String>,
    notice: Option<Result<String, String>>,
    /// The draft's name while the rename box is open.
    rename: Option<String>,
    /// The right-click menu: the row it was opened on and where.
    menu: Option<(usize, Pos2)>,
}

fn load(ctx: &egui::Context) -> ListState {
    ctx.data(|d| d.get_temp::<ListState>(egui::Id::new(STATE_KEY)))
        .unwrap_or_default()
}

fn store(ctx: &egui::Context, state: ListState) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::new(STATE_KEY), state));
}

/// Forgets prompts and notices (the List / Thumbnails choice stays). Called
/// whenever the editor is opened, retargeted or closed.
pub fn reset(ctx: &egui::Context) {
    let mode = load(ctx).mode;
    store(
        ctx,
        ListState {
            mode,
            ..Default::default()
        },
    );
}

/// The editor window's X was pressed with unsaved changes: open the
/// Save / Discard / Keep editing prompt. Does nothing while a prompt is open.
pub(super) fn ask_to_close(ctx: &egui::Context) {
    let mut state = load(ctx);
    state.guard.request(SwitchTarget::Close, true);
    store(ctx, state);
    ctx.request_repaint();
}

/// Sets the List / Thumbnails choice.
pub fn set_thumbnails(ctx: &egui::Context, thumbnails: bool) {
    let mut state = load(ctx);
    state.mode = if thumbnails {
        StyleListMode::Thumbnails
    } else {
        StyleListMode::List
    };
    store(ctx, state);
}

/// Shows the outcome of a list action the app carried out (delete, import).
pub fn set_notice(ctx: &egui::Context, result: Result<String, String>) {
    let mut state = load(ctx);
    state.notice = Some(result);
    store(ctx, state);
}

// ---------------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------------

/// What the list needs to know about the session. The catalog and the host
/// come in as their own arguments to [`show`].
pub(super) struct ListInput<'a> {
    /// Library pattern the editor is on (highlighted), if it is one.
    pub selected: Option<&'a str>,
    /// An unsaved New/Copy draft, shown as a last row and highlighted.
    pub draft: Option<&'a str>,
    /// Gap kept under the column, matching the editor's status-line room, so
    /// the buttons end level with the bottom of the frame around the panes.
    pub bottom_inset: f32,
}

/// The event for opening the editor on a switch target. The list always opens
/// with no origin, so the caller passes `None` when it converts the event.
fn open_event(target: SwitchTarget) -> HatchEvent {
    let (editing, copy) = match target {
        SwitchTarget::Existing(name) => (Some(name), false),
        SwitchTarget::New => (None, false),
        SwitchTarget::Copy(name) => (Some(name), true),
        SwitchTarget::Close => return HatchEvent::Close,
    };
    HatchEvent::Open(HatchEditorRequest {
        editing,
        copy,
        retargets: false,
    })
}

/// What the Delete button does for one pattern, decided before anything is
/// shown.
#[derive(Debug, PartialEq)]
enum DeleteStep {
    /// The built-in default: refused, with an offer to edit a copy instead.
    BuiltIn,
    /// A fill still uses it: the host's reason, shown in the notice line.
    Blocked(String),
    /// Free to delete, once the user confirms.
    Confirm,
}

fn delete_step(catalog: &dyn PatternCatalog, host: &dyn HatchHost, name: &str) -> DeleteStep {
    if catalog.is_reserved(name) {
        return DeleteStep::BuiltIn;
    }
    match host.delete_blocker(name) {
        Some(message) => DeleteStep::Blocked(message),
        None => DeleteStep::Confirm,
    }
}

/// The event a finished import emits: every decided item, in file order.
fn import_event(session: ImportSession) -> HatchEvent {
    HatchEvent::Import {
        items: session.into_items(),
    }
}

/// Draws the column into `ui` (its whole available rectangle) and pushes any
/// resulting events.
pub(super) fn show(
    ui: &mut egui::Ui,
    host: &dyn HatchHost,
    catalog: &dyn PatternCatalog,
    input: &ListInput<'_>,
    editor: &mut PatternEditorState,
    events: &mut Vec<HatchEvent>,
) {
    let ctx = ui.ctx().clone();
    let mut st = load(&ctx);

    // The app answered an Apply that a switch was waiting on.
    if st.guard.awaiting_apply() && !editor.apply_in_flight() {
        if let Some(target) = st.guard.apply_finished(!editor.has_error()) {
            events.push(open_event(target));
        }
    }

    let full = ui.available_rect_before_wrap();
    ui.allocate_rect(full, egui::Sense::hover());
    let area = Rect::from_min_max(
        full.min,
        Pos2::new(
            full.right(),
            (full.bottom() - input.bottom_inset).max(full.top() + 200.0),
        ),
    );
    let sk = SketchFrame {
        origin: area.min,
        scale: SCALE,
    };
    let button_h = 39.0 * SCALE;
    let gap = 8.0;

    // Bottom-up: Import/Export row, New/Edit/Copy/Delete row, notice, list.
    let row2 = Rect::from_min_size(
        Pos2::new(area.left(), area.bottom() - button_h),
        Vec2::new(area.width(), button_h),
    );
    let row1 = row2.translate(Vec2::new(0.0, -(button_h + gap)));
    let notice_galley = st.notice.as_ref().map(|result| {
        let color = match result {
            Ok(_) => sm::palette::MUTED,
            Err(_) => ui.visuals().error_fg_color,
        };
        let text = match result {
            Ok(text) | Err(text) => text.as_str(),
        };
        ui.painter().layout(
            text.to_owned(),
            egui::FontId::proportional(12.0),
            color,
            area.width() - 8.0,
        )
    });
    let notice_h = notice_galley
        .as_ref()
        .map_or(0.0, |galley| galley.size().y + gap);
    let notice_top = row1.top() - gap - notice_h;
    let frame = Rect::from_min_max(
        Pos2::new(area.left(), area.top() + 22.0),
        Pos2::new(area.right(), notice_top.max(area.top() + 120.0)),
    );
    if let Some(galley) = notice_galley {
        let color = galley.job.sections.first().map(|s| s.format.color);
        ui.painter().galley(
            Pos2::new(area.left() + 4.0, notice_top + 2.0),
            galley,
            color.unwrap_or(sm::palette::MUTED),
        );
    }

    sm::framed_region(ui, &sk, frame, Some("Hatch Patterns"));
    view_mode_switch(
        ui,
        Rect::from_min_size(
            Pos2::new(frame.left() + 10.0, frame.top() + 3.0),
            Vec2::new(frame.width() - 20.0, 20.0),
        ),
        &mut st.mode,
    );

    // Rows: the catalog in its own order, then the unsaved draft, if any.
    let entries = catalog.patterns();
    let names: Vec<&str> = entries.iter().map(|p| p.name.as_str()).collect();
    let thumbnails = st.mode == StyleListMode::Thumbnails;
    let mut rows: Vec<StyleListRow<'_>> = entries
        .iter()
        .map(|entry| {
            let name = entry.name.as_str();
            let italic = catalog.is_reserved(name);
            if thumbnails {
                StyleListRow::with_thumbnail(name, move |ui, rect| {
                    // A host that paints nothing gets the kit's own preview, in
                    // the list's text colour.
                    if !host.paint_thumbnail(ui.painter(), rect, entry) {
                        paint_builtin_thumbnail(
                            ui.painter(),
                            rect,
                            entry,
                            ui.visuals().text_color(),
                        );
                    }
                })
                .italic(italic)
            } else {
                StyleListRow::plain(name).italic(italic)
            }
        })
        .collect();
    if let Some(draft) = input.draft {
        rows.push(StyleListRow::plain(draft));
    }
    let selected_index = if input.draft.is_some() {
        Some(rows.len() - 1)
    } else {
        input
            .selected
            .and_then(|sel| names.iter().position(|n| n.eq_ignore_ascii_case(sel)))
    };
    let list = sm::style_list(ui, &sk, frame, &rows, selected_index, st.mode);
    // Lets the host drop what it cached for patterns that are gone.
    host.end_frame(&names);

    let selected_name: Option<String> = input.selected.map(str::to_owned);
    let dirty = editor.is_dirty();
    let request = |st: &mut ListState, target: SwitchTarget, events: &mut Vec<HatchEvent>| {
        st.notice = None;
        if let Some(go) = st.guard.request(target, dirty) {
            events.push(open_event(go));
        }
    };

    // Right-click a row for its menu; F2 renames straight away.
    if let Some(index) = list.secondary_clicked {
        let at = ctx
            .input(|i| i.pointer.interact_pos())
            .unwrap_or(area.center());
        st.menu = Some((index, at));
    }
    let begin_rename = |st: &mut ListState, editor: &PatternEditorState, on_draft: bool| {
        // Only the unsaved draft can be renamed here: a saved pattern's name
        // is what fill styles refer to.
        if on_draft {
            st.rename = Some(editor.draft_name().to_owned());
        } else {
            st.notice = Some(Err(
                "A saved pattern keeps its name. Duplicate it to make one under a new name.".into(),
            ));
        }
    };
    if !ctx.egui_wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::F2)) {
        begin_rename(&mut st, editor, input.draft.is_some());
    }
    let begin_delete = |st: &mut ListState, name: &str| {
        st.notice = None;
        match delete_step(catalog, host, name) {
            DeleteStep::BuiltIn => st.built_in_delete = Some(name.to_owned()),
            DeleteStep::Blocked(message) => st.notice = Some(Err(message)),
            DeleteStep::Confirm => st.confirm_delete = Some(name.to_owned()),
        }
    };
    if let Some((row, at)) = st.menu {
        let on_draft = input.draft.is_some() && row + 1 == rows.len();
        let row_name: Option<String> = names.get(row).map(|n| (*n).to_owned());
        let is_open_row = row_name
            .as_deref()
            .is_some_and(|n| selected_name.as_deref() == Some(n));
        let mut chosen: Option<&'static str> = None;
        let menu = egui::Area::new(egui::Id::new("hatch_list_context_menu"))
            .order(egui::Order::Foreground)
            .fixed_pos(at)
            .show(&ctx, |ui| {
                egui::Frame::menu(ui.style()).show(ui, |ui| {
                    ui.set_min_width(150.0);
                    for (label, key, enabled) in [
                        ("Rename", "rename", true),
                        ("Duplicate", "duplicate", row_name.is_some()),
                        ("New", "new", true),
                        ("Delete", "delete", row_name.is_some()),
                    ] {
                        if ui
                            .add_enabled(enabled, egui::Button::new(label).frame(false))
                            .clicked()
                        {
                            chosen = Some(key);
                        }
                    }
                    ui.separator();
                    ui.add_enabled_ui(is_open_row, |ui| {
                        ui.menu_button("Export to…", |ui| editor.export_menu(ui, host))
                            .response
                            .on_disabled_hover_text("Open this pattern first to export it");
                    });
                });
            });
        let clicked_away = ctx.input(|i| i.pointer.any_click())
            && !menu.response.contains_pointer()
            && chosen.is_none()
            && ctx
                .input(|i| i.pointer.interact_pos())
                .is_some_and(|p| p.distance(at) > 4.0);
        let escape = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        if chosen.is_some() || clicked_away || escape {
            st.menu = None;
        }
        match chosen {
            Some("rename") => begin_rename(&mut st, editor, on_draft),
            Some("duplicate") => {
                if let Some(name) = &row_name {
                    request(&mut st, SwitchTarget::Copy(name.clone()), events);
                }
            }
            Some("new") => request(&mut st, SwitchTarget::New, events),
            Some("delete") => {
                if let Some(name) = &row_name {
                    begin_delete(&mut st, name);
                }
            }
            _ => {}
        }
    }

    if let Some(index) = list.clicked.filter(|&i| i < names.len()) {
        let name = names[index];
        let already = selected_index == Some(index);
        if !already {
            request(&mut st, SwitchTarget::Existing(name.to_owned()), events);
        }
    }

    // New / Edit / Copy / Delete.
    let has_selection = selected_name
        .as_deref()
        .is_some_and(|n| catalog.find(n).is_some())
        && input.draft.is_none();
    let button_gap = 10.0;
    match sm::button_row(
        ui,
        &sk,
        row1,
        button_gap,
        &["New", "Edit", "Duplicate", "Delete"],
        &[],
        &[true, has_selection, has_selection, has_selection],
    ) {
        Some(0) => request(&mut st, SwitchTarget::New, events),
        Some(1) => {
            if let Some(name) = &selected_name {
                request(&mut st, SwitchTarget::Existing(name.clone()), events);
            }
        }
        Some(2) => {
            if let Some(name) = &selected_name {
                request(&mut st, SwitchTarget::Copy(name.clone()), events);
            }
        }
        Some(3) => {
            if let Some(name) = &selected_name {
                begin_delete(&mut st, name);
            }
        }
        _ => {}
    }

    // Import from... / Export to...
    let half = (row2.width() - sk.len(button_gap)) / 2.0;
    let import_rect = Rect::from_min_size(row2.min, Vec2::new(half, row2.height()));
    let export_rect = Rect::from_min_size(
        Pos2::new(row2.left() + half + sk.len(button_gap), row2.top()),
        Vec2::new(half, row2.height()),
    );
    if sm::sketch_button(
        ui,
        &sk,
        import_rect,
        "Import from…",
        ButtonKind::Normal,
        true,
    )
    .clicked()
    {
        st.notice = None;
        import_from_file(&mut st, catalog);
    }
    let export = sm::sketch_button(ui, &sk, export_rect, "Export to…", ButtonKind::Normal, true);
    egui::Popup::menu(&export).show(|ui| editor.export_menu(ui, host));

    prompts(&ctx, &mut st, editor, events);
    store(&ctx, st);
}

/// Picks a `.pat` file and starts an import session for it.
fn import_from_file(st: &mut ListState, catalog: &dyn PatternCatalog) {
    let Some(path) = rfd::FileDialog::new()
        .add_filter("Hatch pattern", &["pat"])
        .pick_file()
    else {
        return;
    };
    // `.pat` files are often Latin-1 (accents in descriptions), not UTF-8.
    let text = match std::fs::read(&path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(error) => {
            st.notice = Some(Err(format!("Could not read the file: {error}")));
            return;
        }
    };
    match import_session_from_text(&text, catalog) {
        Ok(session) => {
            st.import_to_all = false;
            st.import = Some(session);
        }
        Err(message) => st.notice = Some(Err(message)),
    }
}

/// Parses `.pat` text into an import session, scaling it to millimetres.
///
/// Patterns are held in mm. A file declaring `;%UNITS=INCH` is converted here, once, and
/// each pattern is then relabelled mm so nothing downstream can scale it again.
/// A file with no units line is taken as mm (the behaviour before units were recorded).
fn import_session_from_text(
    text: &str,
    catalog: &dyn PatternCatalog,
) -> Result<ImportSession, String> {
    let mut parse = parse_pat_text(text);
    if parse.patterns.is_empty() {
        let why = parse
            .warnings
            .first()
            .map(|w| format!(" ({w})"))
            .unwrap_or_default();
        return Err(format!("No hatch patterns found in that file{why}."));
    }
    for pattern in &mut parse.patterns {
        if pattern.unit == Some(PatternUnit::Inches) {
            pattern.def = pattern
                .def
                .converted(PatternUnit::Inches, PatternUnit::Millimeters);
            pattern.unit = Some(PatternUnit::Millimeters);
        }
    }
    Ok(ImportSession::new(
        parse.patterns,
        parse.warnings.len(),
        catalog,
    ))
}

/// The modal prompts: unapplied changes, delete, built-in delete, import clash.
fn prompts(
    ctx: &egui::Context,
    st: &mut ListState,
    editor: &mut PatternEditorState,
    events: &mut Vec<HatchEvent>,
) {
    if let Some(mut text) = st.rename.take() {
        let (mut accept, mut cancel) = (false, false);
        modal(ctx, "hatch_list_rename", |ui| {
            ui.heading("Rename pattern");
            let response = ui.add(egui::TextEdit::singleline(&mut text).desired_width(300.0));
            response.request_focus();
            if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                accept = true;
            }
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                cancel = true;
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if pill_button(ui, !text.trim().is_empty(), "Rename", APPLY_FILL).clicked() {
                    accept = true;
                }
                if pill_button(ui, true, "Cancel", SECONDARY_FILL).clicked() {
                    cancel = true;
                }
            });
        });
        if accept && !text.trim().is_empty() {
            editor.name = text.trim().to_owned();
        } else if !cancel {
            st.rename = Some(text);
        }
    }
    if let Some(target) = st.guard.asking().cloned() {
        let mut choice = None;
        modal(ctx, "hatch_list_switch", |ui| {
            ui.heading("Unsaved changes");
            ui.label(format!(
                "'{}' has changes that have not been saved.",
                editor.draft_name()
            ));
            ui.label(if matches!(target, SwitchTarget::Close) {
                "Save them, discard them, or keep editing?"
            } else {
                "Save them, discard them, or stay here?"
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                // Not while an earlier Apply awaits its answer: that request
                // would be dropped and the switch would then go ahead past
                // edits made since, losing them.
                if pill_button(ui, guard_apply_enabled(editor), "Save", APPLY_FILL).clicked() {
                    choice = Some(SwitchChoice::Apply);
                }
                if pill_button(ui, true, "Discard", SECONDARY_FILL).clicked() {
                    choice = Some(SwitchChoice::Discard);
                }
                if pill_button(ui, true, "Keep editing", SECONDARY_FILL).clicked() {
                    choice = Some(SwitchChoice::Cancel);
                }
            });
        });
        if let Some(choice) = choice {
            match st.guard.choose(choice) {
                GuardStep::StartApply => events.extend(editor.try_begin_apply()),
                GuardStep::Go(go) => events.push(open_event(go)),
                GuardStep::Idle => {}
            }
        }
    }

    if let Some(name) = st.confirm_delete.clone() {
        let mut answer = None;
        modal(ctx, "hatch_list_delete", |ui| {
            ui.heading("Delete pattern");
            ui.label(format!(
                "Delete '{name}' from this drawing's hatch patterns? Undo brings it back."
            ));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if pill_button(ui, true, "Delete", APPLY_FILL).clicked() {
                    answer = Some(true);
                }
                if pill_button(ui, true, "Cancel", SECONDARY_FILL).clicked() {
                    answer = Some(false);
                }
            });
        });
        match answer {
            Some(true) => {
                st.confirm_delete = None;
                events.push(HatchEvent::Delete { name });
            }
            Some(false) => st.confirm_delete = None,
            None => {}
        }
    }

    if let Some(name) = st.built_in_delete.clone() {
        let mut answer = None;
        modal(ctx, "hatch_list_builtin", |ui| {
            ui.heading("Built-in pattern");
            ui.label(format!(
                "'{name}' is built in and cannot be deleted or replaced. You can edit a copy of it instead."
            ));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if pill_button(ui, true, "Edit a copy", APPLY_FILL).clicked() {
                    answer = Some(true);
                }
                if pill_button(ui, true, "Cancel", SECONDARY_FILL).clicked() {
                    answer = Some(false);
                }
            });
        });
        if let Some(copy) = answer {
            st.built_in_delete = None;
            if copy {
                if let Some(go) = st
                    .guard
                    .request(SwitchTarget::Copy(name), editor.is_dirty())
                {
                    events.push(open_event(go));
                }
            }
        }
    }

    if let Some(session) = st.import.as_mut() {
        if let Some((pattern, left)) = session.pending() {
            let name = pattern.name.clone();
            let mut choice = None;
            let mut to_all = st.import_to_all;
            modal(ctx, "hatch_list_import_clash", |ui| {
                ui.heading("Pattern already exists");
                ui.label(format!(
                    "This drawing already has a pattern named '{name}'. Replace it, keep both, or skip the one in the file?"
                ));
                if left > 1 {
                    ui.checkbox(
                        &mut to_all,
                        format!("Do this for the other {} too", left - 1),
                    );
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if pill_button(ui, true, "Replace", APPLY_FILL).clicked() {
                        choice = Some(ImportChoice::Replace);
                    }
                    if pill_button(ui, true, "Keep both", SECONDARY_FILL).clicked() {
                        choice = Some(ImportChoice::KeepBoth);
                    }
                    if pill_button(ui, true, "Skip", SECONDARY_FILL).clicked() {
                        choice = Some(ImportChoice::Skip);
                    }
                });
            });
            st.import_to_all = to_all;
            if let Some(choice) = choice {
                session.decide(choice, to_all);
            }
        }
        if st.import.as_ref().is_some_and(ImportSession::is_complete) {
            let session = st.import.take().expect("checked above");
            st.import_to_all = false;
            let warnings = session.warning_count;
            events.push(import_event(session));
            st.notice = Some(Ok(if warnings > 0 {
                format!("Importing… ({warnings} unreadable lines in the file were skipped)")
            } else {
                "Importing…".into()
            }));
        }
    }
}

/// Side of one view-mode button, in screen points.
const VIEW_SWITCH_BUTTON: f32 = 18.0;

/// The two button rects of [`view_mode_switch`] (list, thumbnails), packed
/// against the right edge of `area` and centred on its height.
fn view_mode_switch_rects(area: Rect) -> [Rect; 2] {
    let side = VIEW_SWITCH_BUTTON.min(area.height());
    let gap = 2.0;
    let top = area.center().y - side / 2.0;
    let thumbs = Rect::from_min_size(Pos2::new(area.right() - side, top), Vec2::splat(side));
    let list = thumbs.translate(Vec2::new(-(side + gap), 0.0));
    [list, thumbs]
}

/// Paints the list glyph (three rules) or the thumbnails glyph (2x2 squares)
/// in `rect`. Stroke is about 7% of the icon side and never under a pixel, the
/// same rule the sketch manager's switch follows.
fn paint_view_mode_glyph(
    painter: &egui::Painter,
    rect: Rect,
    mode: StyleListMode,
    color: egui::Color32,
) {
    let size = rect.width().min(rect.height());
    let stroke = egui::Stroke::new((size * 0.072).max(1.0), color);
    let at = |x: f32, y: f32| rect.center() + Vec2::new(x - 50.0, y - 50.0) * (size / 100.0);
    match mode {
        StyleListMode::List => {
            for y in [30.0, 50.0, 70.0] {
                painter.line_segment([at(22.0, y), at(78.0, y)], stroke);
            }
        }
        StyleListMode::Thumbnails => {
            for (x, y) in [(22.0, 22.0), (54.0, 22.0), (22.0, 54.0), (54.0, 54.0)] {
                painter.rect_stroke(
                    Rect::from_min_max(at(x, y), at(x + 24.0, y + 24.0)),
                    egui::CornerRadius::ZERO,
                    stroke,
                    egui::StrokeKind::Middle,
                );
            }
        }
    }
}

/// The List / Thumbnails switch: two small monochrome icon buttons in the
/// right corner of the list header, Explorer-style. Only the active mode's
/// button carries colour (the selection blue, as a glyph colour and a faint
/// tint); the other stays muted until hovered. Both are focusable and report
/// their label ("List", "Thumbnails") to accessibility.
fn view_mode_switch(ui: &mut egui::Ui, area: Rect, mode: &mut StyleListMode) {
    let rects = view_mode_switch_rects(area);
    for (rect, this) in rects
        .into_iter()
        .zip([StyleListMode::List, StyleListMode::Thumbnails])
    {
        let (id, tip) = match this {
            StyleListMode::List => ("hatch_list_mode_list", "List"),
            StyleListMode::Thumbnails => ("hatch_list_mode_thumbnails", "Thumbnails"),
        };
        let response = ui
            .interact(rect, ui.id().with(id), egui::Sense::click())
            .on_hover_text(tip);
        let active = *mode == this;
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::Button, ui.is_enabled(), active, tip)
        });
        if response.clicked() {
            *mode = this;
        }
        let active = *mode == this;
        let color = if active {
            sm::palette::PRIMARY
        } else if response.hovered() {
            sm::palette::BRIGHT
        } else {
            sm::palette::MUTED
        };
        let painter = ui.painter();
        if active {
            painter.rect_filled(rect, 4.0, sm::palette::PRIMARY.gamma_multiply(0.22));
        }
        if response.has_focus() {
            painter.rect_stroke(
                rect,
                4.0,
                ui.visuals().selection.stroke,
                egui::StrokeKind::Inside,
            );
        }
        paint_view_mode_glyph(painter, rect.shrink(rect.width() * 0.1), this, color);
    }
}

fn modal(ctx: &egui::Context, id: &str, content: impl FnOnce(&mut egui::Ui)) {
    egui::Modal::new(egui::Id::new(id)).show(ctx, |ui| {
        ui.set_max_width(360.0);
        content(ui);
    });
}

/// Whether the unapplied-changes prompt may offer Apply: not while an earlier
/// Apply awaits its answer, or the new request would be dropped.
fn guard_apply_enabled(editor: &PatternEditorState) -> bool {
    !editor.apply_in_flight()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::catalog::FillPatternDefData;
    use crate::model::line_pattern::LinePattern;
    use crate::ui::HatchTheme;
    use egui::Color32;

    /// A catalog with nothing in it, so every name is free.
    struct NoPatterns;

    impl PatternCatalog for NoPatterns {
        fn patterns(&self) -> &[FillPatternDefData] {
            &[]
        }
    }

    /// A catalog whose only reserved name is `Built-in`.
    struct Reserving;

    impl PatternCatalog for Reserving {
        fn patterns(&self) -> &[FillPatternDefData] {
            &[]
        }

        fn is_reserved(&self, name: &str) -> bool {
            name == "Built-in"
        }
    }

    /// A host that blocks deleting `Brick` and has no art of its own.
    struct TestHost;

    impl HatchHost for TestHost {
        fn theme(&self) -> HatchTheme {
            HatchTheme {
                surface: Color32::BLACK,
                border: Color32::GRAY,
                border_width: 1.0,
                label_foreground: Color32::WHITE,
                label_background: Color32::BLACK,
                tool_accent: Color32::WHITE,
            }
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

        fn delete_blocker(&self, name: &str) -> Option<String> {
            (name == "Brick").then(|| "Brick is used by 1 fill".to_owned())
        }
    }

    #[test]
    fn the_switch_prompt_cannot_choose_apply_while_one_is_in_flight() {
        let mut editor = PatternEditorState::default();
        assert!(guard_apply_enabled(&editor));
        editor.begin_apply();
        assert!(!guard_apply_enabled(&editor));
    }

    #[test]
    fn import_inch_pat_scales_once() {
        let body = "*T, test
0, 0,0, 0,0.125, 0.5,-0.25
";
        let first = |text: &str| {
            let session = import_session_from_text(text, &NoPatterns).unwrap();
            session.into_items().remove(0).0
        };
        let inch = first(&format!(
            ";%UNITS=INCH
{body}"
        ));
        let line = &inch.def.lines[0];
        assert!((line.offset.y() - 3.175).abs() < 1e-9, "{:?}", line.offset);
        assert!((line.dash_lengths[0] - 12.7).abs() < 1e-9);
        assert_eq!(inch.unit, Some(PatternUnit::Millimeters));
        let plain = first(body);
        assert!((plain.def.lines[0].offset.y() - 0.125).abs() < 1e-9);
    }

    #[test]
    fn list_buttons_emit_events() {
        let host = TestHost;
        // New, Edit and Copy each open the editor through the switch guard,
        // which passes straight through when nothing is unapplied.
        let open = |target: SwitchTarget| {
            SwitchGuard::default()
                .request(target, false)
                .map(open_event)
        };
        assert_eq!(
            open(SwitchTarget::New),
            Some(HatchEvent::Open(HatchEditorRequest {
                editing: None,
                copy: false,
                retargets: false,
            })),
        );
        assert_eq!(
            open(SwitchTarget::Existing("Steel".into())),
            Some(HatchEvent::Open(HatchEditorRequest {
                editing: Some("Steel".into()),
                copy: false,
                retargets: false,
            })),
        );
        assert_eq!(
            open(SwitchTarget::Copy("Steel".into())),
            Some(HatchEvent::Open(HatchEditorRequest {
                editing: Some("Steel".into()),
                copy: true,
                retargets: false,
            })),
        );
        // Delete decides first: a built-in is refused, a used pattern is
        // blocked with the host's reason, and a free one is confirmed.
        assert_eq!(
            delete_step(&Reserving, &host, "Built-in"),
            DeleteStep::BuiltIn
        );
        assert_eq!(
            delete_step(&NoPatterns, &host, "Brick"),
            DeleteStep::Blocked("Brick is used by 1 fill".into()),
        );
        assert_eq!(
            delete_step(&NoPatterns, &host, "Steel"),
            DeleteStep::Confirm
        );
        // Import emits one event once every clash is decided.
        let text = "*Brick, test
0, 0,0, 0,0.125, 0.5,-0.25
";
        let session = import_session_from_text(text, &NoPatterns).unwrap();
        assert!(session.is_complete());
        match import_event(session) {
            HatchEvent::Import { items } => {
                assert_eq!(items.len(), 1);
                assert_eq!(items[0].0.name, "Brick");
            }
            other => panic!("expected an import event, got {other:?}"),
        }
    }

    // ---- List / Thumbnails icon switch ----------------------------------

    const SWITCH_AREA: Rect = Rect {
        min: Pos2::new(40.0, 40.0),
        max: Pos2::new(240.0, 60.0),
    };

    /// A headless frame loop around [`view_mode_switch`].
    struct SwitchHarness {
        ctx: egui::Context,
        mode: StyleListMode,
        time: f64,
        pointer: Option<Pos2>,
    }

    impl SwitchHarness {
        fn new(mode: StyleListMode) -> Self {
            let mut h = Self {
                ctx: egui::Context::default(),
                mode,
                time: 0.0,
                pointer: None,
            };
            h.frame(Vec::new());
            h.frame(Vec::new());
            h
        }

        fn frame(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
            self.time += 0.1;
            let mode = &mut self.mode;
            self.ctx.run_ui(
                egui::RawInput {
                    time: Some(self.time),
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 200.0))),
                    events,
                    ..Default::default()
                },
                |ui| view_mode_switch(ui, SWITCH_AREA, mode),
            )
        }

        fn move_to(&mut self, pos: Pos2) -> egui::FullOutput {
            self.pointer = Some(pos);
            self.frame(vec![egui::Event::PointerMoved(pos)])
        }

        fn click(&mut self, pos: Pos2) {
            self.move_to(pos);
            for pressed in [true, false] {
                self.frame(vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }]);
            }
            self.frame(Vec::new());
        }
    }

    /// Stroke colours of the shapes whose bounds sit inside `rect`.
    fn glyph_colors(output: &egui::FullOutput, rect: Rect) -> Vec<Color32> {
        fn walk(shape: &egui::Shape, rect: Rect, out: &mut Vec<Color32>) {
            match shape {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, rect, out)),
                egui::Shape::LineSegment { points, stroke } if rect.contains(points[0]) => {
                    out.push(stroke.color);
                }
                egui::Shape::Rect(r)
                    if rect.contains_rect(r.rect) && r.fill == Color32::TRANSPARENT =>
                {
                    out.push(r.stroke.color);
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &output.shapes {
            walk(&clipped.shape, rect, &mut out);
        }
        out
    }

    fn painted_text(output: &egui::FullOutput) -> Vec<String> {
        fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                egui::Shape::Text(t) => out.push(t.galley.text().to_owned()),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &output.shapes {
            walk(&clipped.shape, &mut out);
        }
        out
    }

    #[test]
    fn clicking_each_icon_switches_mode_and_reclick_keeps_it() {
        let mut h = SwitchHarness::new(StyleListMode::List);
        let [list, thumbs] = view_mode_switch_rects(SWITCH_AREA);
        h.click(thumbs.center());
        assert_eq!(h.mode, StyleListMode::Thumbnails);
        h.click(thumbs.center());
        assert_eq!(h.mode, StyleListMode::Thumbnails);
        h.click(list.center());
        assert_eq!(h.mode, StyleListMode::List);
    }

    #[test]
    fn only_the_active_icon_carries_the_state_colour() {
        let [list, thumbs] = view_mode_switch_rects(SWITCH_AREA);
        for (mode, active, idle) in [
            (StyleListMode::List, list, thumbs),
            (StyleListMode::Thumbnails, thumbs, list),
        ] {
            let mut h = SwitchHarness::new(mode);
            // Pointer parked away from both buttons so hover colour is out of play.
            h.move_to(Pos2::new(5.0, 150.0));
            let out = h.frame(Vec::new());
            let lit = glyph_colors(&out, active);
            let dim = glyph_colors(&out, idle);
            assert!(!lit.is_empty() && !dim.is_empty());
            assert!(lit.iter().all(|c| *c == sm::palette::PRIMARY), "{lit:?}");
            assert!(dim.iter().all(|c| *c == sm::palette::MUTED), "{dim:?}");
        }
    }

    #[test]
    fn icons_show_list_and_thumbnails_tooltips() {
        let [list, thumbs] = view_mode_switch_rects(SWITCH_AREA);
        for (rect, tip) in [(list, "List"), (thumbs, "Thumbnails")] {
            let mut h = SwitchHarness::new(StyleListMode::List);
            h.move_to(rect.center());
            let mut seen = false;
            for _ in 0..12 {
                h.time += 0.2;
                let out = h.frame(Vec::new());
                seen |= painted_text(&out).iter().any(|t| t == tip);
            }
            assert!(seen, "tooltip {tip:?} not shown");
        }
    }

    #[test]
    fn icons_are_focusable_and_labelled() {
        let mut h = SwitchHarness::new(StyleListMode::List);
        h.ctx.enable_accesskit();
        let key = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        // Tab walks onto both buttons, in order.
        h.frame(vec![key(egui::Key::Tab)]);
        let first = h.ctx.memory(|m| m.focused());
        h.frame(vec![key(egui::Key::Tab)]);
        let second = h.ctx.memory(|m| m.focused());
        assert!(first.is_some() && second.is_some() && first != second);
        // Enter on the focused (second, Thumbnails) button switches the mode.
        h.frame(vec![key(egui::Key::Enter)]);
        h.frame(Vec::new());
        assert_eq!(h.mode, StyleListMode::Thumbnails);
        // Both buttons are exposed to accessibility under their labels.
        let out = h.frame(Vec::new());
        let update = out.platform_output.accesskit_update.expect("accesskit on");
        let labels: Vec<String> = update
            .nodes
            .iter()
            .filter_map(|(_, node)| node.label().map(str::to_owned))
            .collect();
        for want in ["List", "Thumbnails"] {
            assert!(labels.iter().any(|l| l == want), "{want} not in {labels:?}");
        }
    }

    #[test]
    fn buttons_are_icon_sized_and_right_aligned() {
        let [list, thumbs] = view_mode_switch_rects(SWITCH_AREA);
        assert_eq!(thumbs.right(), SWITCH_AREA.right());
        assert!(list.right() < thumbs.left());
        assert!(thumbs.width() <= SWITCH_AREA.height());
    }

    // ---- Offscreen preview ------------------------------------------------

    /// Minimal PNG writer (stored deflate blocks), so the preview needs no
    /// image crate.
    fn write_png(path: &std::path::Path, w: u32, h: u32, rgb: &[u8]) {
        fn crc(data: &[u8]) -> u32 {
            let mut c = !0u32;
            for &b in data {
                c ^= u32::from(b);
                for _ in 0..8 {
                    c = if c & 1 != 0 {
                        0xEDB8_8320 ^ (c >> 1)
                    } else {
                        c >> 1
                    };
                }
            }
            !c
        }
        fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
            out.extend((data.len() as u32).to_be_bytes());
            let mut body = kind.to_vec();
            body.extend(data);
            out.extend(&body);
            out.extend(crc(&body).to_be_bytes());
        }
        let mut raw = Vec::new();
        for row in rgb.chunks(w as usize * 3) {
            raw.push(0);
            raw.extend(row);
        }
        let mut z = vec![0x78, 0x01];
        let mut blocks = raw.chunks(65535).peekable();
        while let Some(block) = blocks.next() {
            z.push(u8::from(blocks.peek().is_none()));
            z.extend((block.len() as u16).to_le_bytes());
            z.extend((!(block.len() as u16)).to_le_bytes());
            z.extend(block);
        }
        let (mut a, mut b) = (1u32, 0u32);
        for &x in &raw {
            a = (a + u32::from(x)) % 65521;
            b = (b + a) % 65521;
        }
        z.extend(((b << 16) | a).to_be_bytes());
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        let mut ihdr = Vec::new();
        ihdr.extend(w.to_be_bytes());
        ihdr.extend(h.to_be_bytes());
        ihdr.extend([8, 2, 0, 0, 0]);
        chunk(&mut png, b"IHDR", &ihdr);
        chunk(&mut png, b"IDAT", &z);
        chunk(&mut png, b"IEND", &[]);
        std::fs::write(path, png).unwrap();
    }

    /// Paints line segments and rect fills/strokes from `output` into a
    /// supersampled CPU canvas. Enough for the icon glyphs; text is skipped.
    fn rasterize(
        output: &egui::FullOutput,
        crop: Rect,
        scale: f32,
        bg: [f32; 3],
    ) -> (u32, u32, Vec<u8>) {
        fn shapes<'a>(s: &'a egui::Shape, out: &mut Vec<&'a egui::Shape>) {
            match s {
                egui::Shape::Vec(v) => v.iter().for_each(|s| shapes(s, out)),
                other => out.push(other),
            }
        }
        let (w, h) = (
            (crop.width() * scale) as u32,
            (crop.height() * scale) as u32,
        );
        let mut px = vec![bg; (w * h) as usize];
        let mut blend = |x: u32, y: u32, c: Color32, cov: f32| {
            let a = f32::from(c.a()) / 255.0 * cov.clamp(0.0, 1.0);
            let dst = &mut px[(y * w + x) as usize];
            // Color32 is premultiplied; undo it for a straight-alpha blend.
            let straight = |v: u8| {
                if c.a() == 0 {
                    0.0
                } else {
                    f32::from(v) * 255.0 / f32::from(c.a())
                }
            };
            for (d, v) in dst.iter_mut().zip([c.r(), c.g(), c.b()]) {
                *d = *d * (1.0 - a) + straight(v) * a;
            }
        };
        // Coverage of a thick segment from p to q at pixel centre, 1px soft edge.
        let seg = |blend: &mut dyn FnMut(u32, u32, Color32, f32),
                   p: Pos2,
                   q: Pos2,
                   width: f32,
                   c: Color32| {
            let (p, q) = (
                ((p - crop.min) * scale).to_pos2(),
                ((q - crop.min) * scale).to_pos2(),
            );
            let half = width * scale / 2.0;
            let d = q - p;
            let len2 = d.length_sq().max(1e-6);
            for y in 0..h {
                for x in 0..w {
                    let c0 = Pos2::new(x as f32 + 0.5, y as f32 + 0.5);
                    let t = (((c0 - p).dot(d)) / len2).clamp(0.0, 1.0);
                    let dist = (c0 - (p + d * t)).length();
                    let cov = (half + 0.5 - dist).clamp(0.0, 1.0);
                    if cov > 0.0 {
                        blend(x, y, c, cov);
                    }
                }
            }
        };
        let mut flat = Vec::new();
        for clipped in &output.shapes {
            shapes(&clipped.shape, &mut flat);
        }
        for shape in flat {
            match shape {
                egui::Shape::LineSegment { points, stroke } => {
                    seg(&mut blend, points[0], points[1], stroke.width, stroke.color);
                }
                egui::Shape::Rect(r) => {
                    if r.fill != Color32::TRANSPARENT {
                        for y in 0..h {
                            for x in 0..w {
                                let c0 =
                                    crop.min + Vec2::new(x as f32 + 0.5, y as f32 + 0.5) / scale;
                                if r.rect.contains(c0) {
                                    blend(x, y, r.fill, 1.0);
                                }
                            }
                        }
                    }
                    if r.stroke.width > 0.0 {
                        let (a, b, c, d) = (
                            r.rect.left_top(),
                            r.rect.right_top(),
                            r.rect.right_bottom(),
                            r.rect.left_bottom(),
                        );
                        for (p, q) in [(a, b), (b, c), (c, d), (d, a)] {
                            seg(&mut blend, p, q, r.stroke.width, r.stroke.color);
                        }
                    }
                }
                _ => {}
            }
        }
        let rgb = px
            .iter()
            .flat_map(|p| p.map(|v| v.clamp(0.0, 255.0) as u8))
            .collect();
        (w, h, rgb)
    }

    /// Renders the switch in both modes into `docs/design/` with no window.
    /// Run: `cargo test --features ui list_view_switch_preview -- --ignored`.
    #[test]
    #[ignore = "manual: writes docs/design/2026-10-18_list-view-switch.png"]
    fn list_view_switch_preview() {
        let bg = [32.0, 32.0, 32.0];
        let crop = Rect::from_min_max(Pos2::new(190.0, 36.0), Pos2::new(244.0, 64.0));
        let scale = 12.0;
        let mut rows: Vec<u8> = Vec::new();
        let (mut width, mut height) = (0, 0);
        for mode in [StyleListMode::List, StyleListMode::Thumbnails] {
            let mut h = SwitchHarness::new(mode);
            h.move_to(Pos2::new(5.0, 150.0));
            let out = h.frame(Vec::new());
            let (w, hh, rgb) = rasterize(&out, crop, scale, bg);
            (width, height) = (w, height + hh);
            rows.extend(rgb);
        }
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("docs/design/2026-10-18_list-view-switch.png");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        write_png(&path, width, height, &rows);
    }
}
