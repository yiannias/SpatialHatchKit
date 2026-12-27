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

use super::editor::{
    APPLY_FILL, IMPORT_SVG_LABEL, PatternEditorState, PatternExport, SECONDARY_FILL,
    SVG_DRAWING_FILTER, pill_button,
};
use crate::model::PatternUnit;
use crate::model::catalog::{ImportChoice, PatternCatalog};
use crate::model::editor::{parse_pat_comments, parse_pat_text};
use crate::session::{GuardStep, ImportSession, SwitchChoice, SwitchGuard, SwitchTarget};
/// Draft-name helpers the list shares with the session module.
pub(super) use crate::session::{copy_draft_name, new_draft_name};
use crate::ui::host::{MenuAction, MenuItem, MenuRequestId};
use crate::ui::library::{self, Libraries, Query, Selection, Source};
use crate::ui::thumbnail::paint_builtin_thumbnail;
use crate::ui::{DwgImportOutcome, HatchEditorRequest, HatchEvent, HatchHost, ListHeading};
use super::{drawing_patterns, headings};
use spatial_ui_kit::manager_window::{ListButton, ListColumn, ManagerBody, equal_buttons};
use spatial_ui_kit::sketch::StyleListMode;
use spatial_ui_kit::style_list::{self as kit, ListEvent, ListRow, StyleList};
use spatial_ui_kit::tooltips::ResponseTooltipExt;

/// The scale the old sketch-drawn list used, kept for hosts that paint their
/// own thumbnails with the list's corner radius (SDB's `thumbnail_corner`).
/// The manager window's list draws at the live text scale instead.
pub const LIST_SCALE: f32 = 0.72;

const STATE_KEY: &str = "hatch_kit_pattern_list_state";
pub(super) const IMPORT_SVG_ACTION: u32 = 4;
const FIRST_COPY_ACTION: u32 = 5;
const COPY_TO_LIBRARY_LABEL: &str = "Copy to Library";
/// Key of the list's in-place rename in the kit list widget.
pub(super) const RENAME_KEY: &str = "hatch_pattern_list";
/// How long a New / Copy waits for its draft before the pending rename is
/// forgotten (a prompt may be open in between).
const RENAME_AFTER_OPEN_SECS: f64 = 120.0;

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
    /// A New or Copy was asked for while the editor was on this session: when
    /// a different session opens on a draft, its row starts renaming (the
    /// session id, and the `egui` time of the request).
    rename_after_open: Option<(u64, f64)>,
    /// The drawing's pattern shown large in place of the editor. The editor's
    /// session, and any draft in it, waits underneath.
    looking_at: Option<String>,
    library: library::State,
    headings: headings::State,
    copy_actions: std::collections::HashMap<String, u32>,
    next_copy_action: u32,
    /// The source and folder of the copy waiting on the switch guard.
    library_copy_folder: Option<(Source, library::FolderPath)>,
    library_copy_sent_from: Option<u64>,
    editor_viewport: Option<egui::ViewportId>,
}

fn load(ctx: &egui::Context) -> ListState {
    ctx.data(|d| d.get_temp::<ListState>(egui::Id::unique(STATE_KEY)))
        .unwrap_or_default()
}

fn store(ctx: &egui::Context, state: ListState) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique(STATE_KEY), state));
}

/// Forgets prompts and notices (the List / Thumbnails choice stays). Called
/// whenever the editor is opened, retargeted or closed.
pub fn reset(ctx: &egui::Context) {
    let mut old = load(ctx);
    old.library.clear_view();
    // A pending rename-after-open survives: the host resets the list as it
    // opens the very session that rename is waiting for.
    store(
        ctx,
        ListState {
            mode: old.mode,
            rename_after_open: old.rename_after_open,
            library: old.library,
            editor_viewport: old.editor_viewport,
            ..Default::default()
        },
    );
    kit::cancel_rename(ctx, RENAME_KEY);
    kit::cancel_host_menu(ctx, RENAME_KEY);
    headings::reset(ctx);
}

/// Returns a native pattern-menu choice to the editor. Pass `None` for
/// dismissal. The next list frame handles the reply if its row still exists.
pub fn reply_to_pattern_menu(
    ctx: &egui::Context,
    request: MenuRequestId,
    choice: Option<MenuAction>,
) -> bool {
    kit::reply_to_host_menu(ctx, request, choice)
}

/// The editor window's X was pressed with unsaved changes: open the
/// Save / Discard / Keep editing prompt. Does nothing while a prompt is open.
pub(super) fn ask_to_close(ctx: &egui::Context) {
    let mut state = load(ctx);
    state.guard.request(SwitchTarget::Close, true);
    store(ctx, state);
    ctx.request_repaint();
}

/// "Save to My Patterns" was pressed for `name`. The copy opens in the editor,
/// in place of whatever is there, so a draft that is not saved is asked about
/// first. Returns the event when there is nothing to ask.
pub(super) fn ask_to_save_copy(
    ctx: &egui::Context,
    name: String,
    dirty: bool,
) -> Option<HatchEvent> {
    ask_to_save(ctx, None, name, dirty)
}

pub(super) fn ask_to_save_read_only_copy(
    ctx: &egui::Context,
    source: Source,
    folder: library::FolderPath,
    name: String,
    dirty: bool,
) -> Option<HatchEvent> {
    ask_to_save(ctx, Some((source, folder)), name, dirty)
}

fn ask_to_save(
    ctx: &egui::Context,
    folder: Option<(Source, library::FolderPath)>,
    name: String,
    dirty: bool,
) -> Option<HatchEvent> {
    let mut state = load(ctx);
    state.notice = None;
    let event = if state.guard.asking().is_some() || state.guard.awaiting_apply() {
        None
    } else {
        state.library_copy_folder = folder;
        state
            .guard
            .request(SwitchTarget::SaveCopy(name), dirty)
            .map(|target| guarded_event(&mut state, target))
    };
    store(ctx, state);
    ctx.request_repaint();
    event
}

#[cfg(test)]
pub(super) fn mark_pending_copy_as_applying(ctx: &egui::Context) {
    let mut state = load(ctx);
    assert_eq!(state.guard.choose(SwitchChoice::Apply), GuardStep::StartApply);
    store(ctx, state);
}

pub(super) fn read_only_selection(ctx: &egui::Context) -> Option<(Source, Selection)> {
    let state = load(ctx).library;
    Some((state.source, state.selection?))
}

pub(super) fn library_gallery_visit(ctx: &egui::Context) -> u64 {
    load(ctx).library.gallery_visit()
}

pub(super) fn leave_library(ctx: &egui::Context) {
    let mut state = load(ctx);
    state.library.selection = None;
    let viewport = state.editor_viewport.unwrap_or_else(|| ctx.viewport_id());
    store(ctx, state);
    ctx.request_repaint_of(viewport);
}

pub(super) fn library_copy_sent(ctx: &egui::Context, session: u64) {
    let mut state = load(ctx);
    state.library_copy_sent_from = Some(session);
    store(ctx, state);
}

#[cfg(test)]
pub(super) fn set_library_state(ctx: &egui::Context, library: library::State) {
    let mut state = load(ctx);
    state.library = library;
    store(ctx, state);
}

#[cfg(test)]
pub(super) fn select_library(ctx: &egui::Context, selection: Selection) {
    select_read_only(ctx, Source::Library, selection);
}

pub(super) fn select_read_only(ctx: &egui::Context, source: Source, selection: Selection) {
    let mut state = load(ctx);
    state.looking_at = None;
    state.notice = None;
    state.library.select(source, selection);
    store(ctx, state);
    ctx.request_repaint();
}

/// The drawing's pattern being looked at, if any. A host that takes a while to
/// make a copy ([`HatchEvent::SaveCopy`]) opens it only while this still names
/// the pattern: the person may be drawing again by then.
pub fn looking_at(ctx: &egui::Context) -> Option<String> {
    load(ctx).looking_at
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

/// Clears the list's notice, when the footer message showing it is dismissed.
pub(super) fn clear_notice(ctx: &egui::Context) {
    let mut state = load(ctx);
    state.notice = None;
    store(ctx, state);
}

/// The list's current notice, for a host that shows messages in the footer.
pub(super) fn current_notice(ctx: &egui::Context) -> Option<Result<String, String>> {
    load(ctx).notice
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
}

/// The event for opening the editor on a switch target. The list always opens
/// with no origin, so the caller passes `None` when it converts the event.
fn open_event(target: SwitchTarget) -> HatchEvent {
    let (editing, copy) = match target {
        SwitchTarget::Existing(name) => (Some(name), false),
        SwitchTarget::New => (None, false),
        SwitchTarget::Copy(name) => (Some(name), true),
        SwitchTarget::SaveCopy(name) => return HatchEvent::SaveCopy { name },
        SwitchTarget::Close => return HatchEvent::Close,
    };
    HatchEvent::Open(HatchEditorRequest {
        editing,
        copy,
        retargets: false,
    })
}

pub(super) fn heading_input_active(ctx: &egui::Context) -> bool {
    load(ctx).headings.busy()
}

fn copy_menu(
    destinations: &[(u32, &crate::model::catalog::LibrarySection<'_>)],
) -> Option<MenuItem> {
    match destinations {
        [] => None,
        [(id, _)] => Some(MenuItem::action(
            MenuAction::Extra(*id),
            COPY_TO_LIBRARY_LABEL,
            true,
        )),
        _ => Some(MenuItem::Submenu {
            label: COPY_TO_LIBRARY_LABEL.into(),
            enabled: true,
            items: destinations
                .iter()
                .map(|(id, section)| {
                    MenuItem::action(MenuAction::Extra(*id), section.heading, true)
                })
                .collect(),
        }),
    }
}

fn guarded_event(st: &mut ListState, target: SwitchTarget) -> HatchEvent {
    match (st.library_copy_folder.take(), target) {
        (Some((Source::Library, folder)), SwitchTarget::SaveCopy(name)) => {
            HatchEvent::SaveLibraryCopy { folder, name }
        }
        (Some((Source::Named(library), folder)), SwitchTarget::SaveCopy(name)) => {
            HatchEvent::SaveFromLibrary {
                library,
                folder,
                name,
            }
        }
        (_, target) => open_event(target),
    }
}

/// Starts a switch to `target` for a list action: a New/Copy draft is
/// remembered so its row starts renaming once it opens, and the switch guard
/// decides whether it opens now (clean) or after a prompt (dirty).
fn request(
    st: &mut ListState,
    target: SwitchTarget,
    dirty: bool,
    session: u64,
    now: f64,
    events: &mut Vec<HatchEvent>,
) {
    st.notice = None;
    st.looking_at = None;
    st.library.selection = None;
    if matches!(target, SwitchTarget::New | SwitchTarget::Copy(_)) {
        st.rename_after_open = Some((session, now));
    }
    if let Some(go) = st.guard.request(target, dirty) {
        events.push(open_event(go));
    }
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

/// Draws the pattern column into the manager window's list and pushes any
/// resulting events. Returns the list's notice (a refused rename, a blocked
/// delete, an import) for the footer, while it is showing.
pub(super) fn show(
    ui: &mut egui::Ui,
    body: &mut ManagerBody,
    host: &dyn HatchHost,
    catalog: &dyn PatternCatalog,
    libraries: &Libraries<'_>,
    input: &ListInput<'_>,
    editor: &mut PatternEditorState,
    events: &mut Vec<HatchEvent>,
) -> Option<Result<String, String>> {
    let ctx = ui.ctx().clone();
    let mut st = load(&ctx);
    st.editor_viewport = Some(ctx.viewport_id());
    let session = editor.session_id();
    if st.library_copy_sent_from.is_some_and(|from| from != session) {
        st.library.selection = None;
        st.library_copy_sent_from = None;
    }

    let changed_roots = st.library.sync(libraries);
    if st
        .library_copy_folder
        .as_ref()
        .is_some_and(|(source, folder)| match (source, st.guard.target()) {
            (Source::Named(id), Some(SwitchTarget::SaveCopy(name))) => {
                changed_roots.contains(id) || !libraries.has_pattern(source, folder, name)
            }
            _ => false,
        })
    {
        st.guard = SwitchGuard::default();
        st.library_copy_folder = None;
    }

    // The app answered an Apply that a switch was waiting on.
    if st.guard.awaiting_apply() && !editor.apply_in_flight() {
        match st.guard.apply_finished(!editor.has_error() && !editor.is_dirty()) {
            Some(target) => events.push(guarded_event(&mut st, target)),
            // The draft was not saved: show it, with the reason.
            None => {
                st.looking_at = None;
                st.library.selection = None;
                st.library_copy_folder = None;
            }
        }
    }

    // The drawing's own patterns, where the host keeps them apart.
    let drawing = catalog.drawing_patterns();
    st.looking_at = st
        .looking_at
        .take()
        .filter(|name| drawing_patterns::find(catalog, name).is_some());
    let sections = libraries.shown();
    let show_drawing = drawing.is_some() || matches!(libraries, Libraries::Named(_));
    let named = libraries.named();
    // A native reply must keep its destination if the host reorders sections
    // while the menu is open. Never recycle a removed section's menu ID.
    st.copy_actions
        .retain(|id, _| named.iter().any(|section| section.id == *id));
    let destinations: Vec<_> = named
        .iter()
        .filter(|section| section.can_copy_into)
        .map(|section| {
            let id = st
                .copy_actions
                .entry(section.id.clone())
                .or_insert_with(|| {
                    let id = st.next_copy_action.max(FIRST_COPY_ACTION);
                    assert!(id < headings::FIRST_HEADING_ACTION);
                    st.next_copy_action = id + 1;
                    id
                });
            (*id, section)
        })
        .collect();
    let copy_item = copy_menu(&destinations);
    let library_selected = st.library.selection.is_some();
    let looking = st.looking_at.is_some() || library_selected;
    let mut search = st.library.search.clone();
    let query = Query::new(if sections { &search } else { "" });
    let drawing_hits: Vec<_> = if sections {
        drawing
            .into_iter()
            .flatten()
            .filter(|entry| query.name(&entry.name))
            .collect()
    } else {
        Vec::new()
    };

    let mut mode = st.mode;
    let dirty = editor.is_dirty();
    let now = ctx.input(|i| i.time);
    let draft = input.draft;
    if let Some((from, at)) = st.rename_after_open {
        if now - at > RENAME_AFTER_OPEN_SECS {
            st.rename_after_open = None;
        } else if from != session
            && !library_selected
            && (!sections || !ctx.text_edit_focused())
        {
            st.rename_after_open = None;
            if let Some(draft) = draft {
                kit::start_rename(&ctx, RENAME_KEY, draft);
            }
        }
    }
    let rename_open = kit::rename_is_open(&ctx, RENAME_KEY);
    if sections && rename_open {
        st.library.mine_folded = false;
    }

    // The host decides whether it can rename a saved pattern and its references.
    // Reserved patterns stay locked even when the host supports renaming.
    let can_rename = |name: &str| !catalog.is_reserved(name) && host.can_rename_pattern(name);
    let entries = catalog.patterns();
    let names: Vec<&str> = entries.iter().map(|p| p.name.as_str()).collect();
    // Select events index the displayed rows, including the draft at the end.
    // Keep the full set of names for rename validation and the host cache.
    let visible_names: Vec<&str> = names.iter().copied().filter(|name| query.name(name)).collect();
    let thumbnails = mode == StyleListMode::Thumbnails;
    let mut rows: Vec<ListRow<'_>> = entries
        .iter()
        .filter(|entry| query.name(&entry.name))
        .map(|entry| {
            let name = entry.name.as_str();
            let reserved = catalog.is_reserved(name);
            let row = ListRow::style(name).italic(reserved);
            let row = if !reserved && host.can_rename_pattern(name) {
                row
            } else {
                row.locked()
            };
            if thumbnails {
                row.with_thumbnail(move |ui, rect| {
                    // A host that paints nothing gets the kit's own preview, in
                    // the list's text colour.
                    if !host.paint_thumbnail(ui.painter(), rect, entry) {
                        if sections {
                            library::paint_picture(ui, rect, entry);
                        } else {
                            let paint = if drawing.is_some() {
                                drawing_patterns::paint_picture
                            } else {
                                paint_builtin_thumbnail
                            };
                            paint(ui.painter(), rect, entry, ui.visuals().text_color());
                        }
                    }
                })
            } else {
                row
            }
        })
        .collect();
    let draft_matches = draft.is_some_and(|name| query.name(name));
    let show_draft = draft.filter(|_| draft_matches || rename_open);
    if let Some(draft) = show_draft {
        rows.push(ListRow::style(draft));
    }
    let selected_index = if looking {
        // The selected row belongs to a read-only section.
        None
    } else if input.draft.is_some() {
        show_draft.map(|_| rows.len() - 1)
    } else {
        input
            .selected
            .and_then(|sel| visible_names.iter().position(|n| n.eq_ignore_ascii_case(sel)))
    };

    let selected_name: Option<String> = input.selected.map(str::to_owned);
    let allowed = |name: &str| Some(name) != draft;
    let apply_in_flight = editor.apply_in_flight();
    let validate = |original: &str, new: &str| {
        if apply_in_flight {
            return Err("Still saving. Try again in a moment.".to_owned());
        }
        if Some(original) != draft {
            if !can_rename(original) || catalog.find(original).is_none() {
                return Err("This pattern cannot be renamed".into());
            }
            // The list calls this only at commit. A host error leaves the
            // original row and typed name in the editor.
            return host.rename_pattern(original, new);
        }
        if new.trim().is_empty() {
            return Err("A name cannot be empty".to_owned());
        }
        if names
            .iter()
            .any(|n| n.eq_ignore_ascii_case(new) && !n.eq_ignore_ascii_case(original))
        {
            return Err("A pattern with that name already exists".to_owned());
        }
        Ok(())
    };
    // What a button or the row menu asked for. The list's closures all run
    // inside one call, where the editor is already borrowed by the row menu,
    // so they record the choice and it is acted on after the list is drawn.
    enum Ask {
        New,
        Edit,
        Copy,
        CopyToLibrary { library: String, name: String },
        Delete,
        Import,
        ImportSvg,
        Export(PatternExport),
    }
    let ask = std::cell::Cell::new(None::<Ask>);
    let export_at = std::cell::RefCell::new(None::<egui::Response>);
    let formats = [PatternExport::Pat, PatternExport::Svg, PatternExport::Dwg]
        .map(|format| (format, editor.can_export(format)));
    let can_export_row = |row: &str| selected_name.as_deref() == Some(row) && !looking;
    let saved_row = |row: &str| Some(row) != draft && names.contains(&row);
    let copy_choice = |id, name: &str| {
        if let Some((_, section)) = destinations.iter().find(|(action, _)| *action == id)
            && saved_row(name)
        {
            ask.set(Some(Ask::CopyToLibrary {
                library: section.id.clone(),
                name: name.to_owned(),
            }));
            true
        } else {
            false
        }
    };
    let native_items = |row: &str| {
        let mut items = vec![
            MenuItem::Separator,
            MenuItem::action(MenuAction::Extra(0), "New", true),
            MenuItem::Submenu {
                label: "Export to…".into(),
                enabled: can_export_row(row),
                items: formats
                    .iter()
                    .filter(|&&(format, _)| format != PatternExport::Dwg || host.can_export_dwg())
                    .map(|&(format, enabled)| {
                        MenuItem::action(MenuAction::Extra(format as u32), format.label(), enabled)
                    })
                    .chain(std::iter::once(MenuItem::action(
                        MenuAction::Extra(IMPORT_SVG_ACTION),
                        IMPORT_SVG_LABEL,
                        can_export_row(row),
                    )))
                    .collect(),
            },
        ];
        if saved_row(row) {
            items.extend(copy_item.clone());
        }
        items
    };
    let mut offer = |request: &kit::MenuRequest| host.show_pattern_menu(request);
    let mut choose = |action, row: &str| {
        if action == 0 {
            ask.set(Some(Ask::New));
        } else if action == IMPORT_SVG_ACTION && can_export_row(row) {
            ask.set(Some(Ask::ImportSvg));
        } else if let Some(&(format, _)) =
            formats.iter().find(|&&(format, _)| format as u32 == action)
        {
            ask.set(Some(Ask::Export(format)));
        } else {
            copy_choice(action, row);
        }
    };
    let mut extra = |ui: &mut egui::Ui, row_name: &str| -> bool {
        ui.separator();
        if ui.add(egui::Button::new("New").frame(false)).clicked() {
            ask.set(Some(Ask::New));
            return true;
        }
        ui.add_enabled_ui(can_export_row(row_name), |ui| {
            ui.menu_button("Export to…", |ui| editor.export_menu(ui, host))
                .response
                .on_disabled_hover_text("Open this pattern first to export it");
        });
        if saved_row(row_name)
            && let Some(item) = &copy_item
            && let Some(MenuAction::Extra(id)) =
                headings::draw_items(ui, std::slice::from_ref(item), RENAME_KEY)
        {
            return copy_choice(id, row_name);
        }
        false
    };
    let has_selection = selected_name
        .as_deref()
        .is_some_and(|n| catalog.find(n).is_some())
        && input.draft.is_none()
        && !looking;
    let look_at = std::cell::RefCell::new(None::<String>);
    let mut library_click = None;
    let empty_message = query.empty_message(
        &search,
        !visible_names.is_empty()
            || draft_matches
            || !drawing_hits.is_empty()
            || named
                .iter()
                .filter_map(|section| section.root)
                .any(|root| query.folder(root))
            || matches!(libraries, Libraries::Legacy(Some(folders))
                if folders.iter().any(|folder| query.folder(folder))),
    );
    let draw_buttons = |ui: &mut egui::Ui| {
        let buttons = [
            ListButton::new("New"),
            ListButton::new("Edit").enabled(has_selection),
            ListButton::new(kit::COPY_BUTTON_LABEL).enabled(has_selection),
            ListButton::new("Delete").enabled(has_selection),
        ];
        if let Some(index) = equal_buttons(ui, &buttons) {
            ask.set([Ask::New, Ask::Edit, Ask::Copy, Ask::Delete].into_iter().nth(index));
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let width = (ui.available_width() - 8.0) / 2.0;
            if spatial_ui_kit::row_button::row_button_wide(ui, "Import from…", width).clicked() {
                ask.set(Some(Ask::Import));
            }
            // Kept every frame, not just the click's: a popup is drawn
            // each frame to stay open (see the end of `show`).
            // It exports what is in the editor, so not while looking at
            // something else.
            let export = ui
                .add_enabled_ui(!looking, |ui| {
                    spatial_ui_kit::row_button::row_button_wide(ui, "Export to…", width)
                })
                .inner;
            export_at.replace((!looking).then_some(export));
        });
    };
    let style_list = StyleList::new(RENAME_KEY, &validate)
        .duplicate_if(&allowed)
        .delete_if(&allowed)
        .extra_menu(&mut extra)
        .host_menu(&mut offer)
        .host_menu_items(&native_items, &mut choose);
    let mut headings =
        headings::Headings::new(&ctx, &mut st.headings, host, libraries, show_drawing);
    let list = if sections {
        let scale = body.scale();
        let mut list = kit::ListOutput::default();
        // The switch writes its new mode while the scroll area is being drawn.
        // Use one mode for every section, then repaint on a change.
        let mut row_mode = mode;
        let mine_open = query.active() || !st.library.mine_folded;
        body.list(
            ui,
            ListColumn {
                heading: "Hatch Patterns",
                search: Some((&mut search, "Search all patterns")),
                view: Some(&mut mode),
                button_rows: 2,
            },
            |ui| {
                let mine = if let Some(id) = headings.folder_item() {
                    let mut area = ui.available_rect_before_wrap();
                    let width = (26.0 * scale).min(area.width());
                    area.max.x -= width;
                    let mine = ui
                        .scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
                            library::source_heading(
                                ui,
                                "My Patterns",
                                visible_names.len() + usize::from(draft_matches),
                                mine_open,
                                scale,
                            )
                        })
                        .inner;
                    let button = egui::Rect::from_min_size(
                        mine.rect.right_top(),
                        egui::vec2(width, mine.rect.height()),
                    );
                    headings.folder_button(ui, button, scale, id);
                    mine
                } else {
                    library::source_heading(
                        ui,
                        "My Patterns",
                        visible_names.len() + usize::from(draft_matches),
                        mine_open,
                        scale,
                    )
                };
                headings.interact(ui, &ListHeading::MyPatterns, &mine.response);
                if mine_open {
                    list = library::pattern_rows(ui, scale, row_mode, 0, |ui| {
                        if rows.is_empty() && !query.active() {
                            ui.weak("No patterns yet.");
                        }
                        style_list.show_inline(
                            ui,
                            scale,
                            rows,
                            selected_index,
                            &mut row_mode,
                            Some(library::PICTURE_HEIGHT),
                        )
                    });
                }
                // Draw the active rename on the click frame so it can commit.
                if mine.toggled && !query.active() && !kit::rename_is_open(&ctx, RENAME_KEY) {
                    st.library.mine_folded = mine_open;
                    ctx.request_repaint();
                }

                if show_drawing {
                    library::source_divider(ui, scale);
                    let open = query.active() || !st.library.drawing_folded;
                    let heading = library::source_heading(
                        ui,
                        "This Drawing",
                        drawing_hits.len(),
                        open,
                        scale,
                    );
                    headings.interact(ui, &ListHeading::ThisDrawing, &heading.response);
                    if heading.toggled && !query.active() {
                        st.library.drawing_folded = open;
                        ctx.request_repaint();
                    }
                    if open && (!query.active() || !drawing_hits.is_empty()) {
                        let clicked = library::pattern_rows(ui, scale, row_mode, 0, |ui| {
                            if drawing_hits.is_empty() {
                                ui.weak("This drawing has no hatches.");
                            }
                            library::drawing_section(
                                ui,
                                &drawing_hits,
                                st.looking_at.as_deref(),
                                row_mode,
                                scale,
                            )
                        });
                        look_at.replace(clicked);
                    }
                }

                for (index, section) in named.iter().enumerate() {
                    library::source_divider(ui, scale);
                    if let Some(selection) = library::named_section(
                        ui,
                        &mut st.library,
                        section,
                        index,
                        &query,
                        row_mode,
                        scale,
                        &mut headings,
                    ) {
                        library_click = Some((Source::Named(section.id.clone()), selection));
                    }
                }
                if let Libraries::Legacy(Some(folders)) = libraries {
                    library::source_divider(ui, scale);
                    if let Some(selection) = library::section(
                        ui,
                        &mut st.library,
                        folders,
                        &query,
                        row_mode,
                        scale,
                        &mut headings,
                    ) {
                        library_click = Some((Source::Library, selection));
                    }
                }
                headings.finish_drag(ui);
                if let Some(message) = &empty_message {
                    ui.add(egui::Label::new(message).truncate().selectable(false))
                        .hover_hint(message);
                }
            },
            |ui| {
                ui.vertical(draw_buttons);
            },
        );
        if mode != st.mode {
            list.events.push(ListEvent::ViewModeChanged(mode));
        }
        list
    } else {
        let label = if drawing.is_some() {
            "My Patterns"
        } else {
            "Hatch Patterns"
        };
        let scale = body.scale();
        let mut title = body.list_heading_rect();
        if let Some(id) = headings.folder_item() {
            let width = 26.0 * scale;
            title.max.x -= width;
            headings.folder_button(
                ui,
                egui::Rect::from_min_size(title.right_top(), egui::vec2(width, title.height())),
                scale,
                id,
            );
        }
        headings.plain(ui, &ListHeading::MyPatterns, label, title);
        body.style_list(
            ui,
            ListColumn {
                heading: label,
                search: None,
                view: Some(&mut mode),
                button_rows: 2,
            },
            style_list,
            rows,
            selected_index,
            |ui| {
                ui.vertical(|ui| {
                    draw_buttons(ui);
                    if let Some(patterns) = drawing {
                        let clicked = drawing_patterns::section(
                            ui,
                            patterns,
                            st.looking_at.as_deref(),
                            &mut headings,
                        );
                        look_at.replace(clicked);
                    }
                });
            },
        )
    };
    headings.popup(ui);
    events.extend(headings.events());
    let search_changed = search != st.library.search;
    if search_changed {
        st.library.search = search;
        ctx.request_repaint();
    }
    if mode != st.mode {
        ctx.request_repaint();
    }
    // Lets the host drop what it cached for patterns that are gone.
    host.end_frame(&names);

    let begin_delete = |st: &mut ListState, name: &str| {
        st.notice = None;
        match delete_step(catalog, host, name) {
            DeleteStep::BuiltIn => st.built_in_delete = Some(name.to_owned()),
            DeleteStep::Blocked(message) => st.notice = Some(Err(message)),
            DeleteStep::Confirm => st.confirm_delete = Some(name.to_owned()),
        }
    };
    for event in list.events {
        match event {
            // The editor is still on this row after browsing another source.
            ListEvent::Select(index)
                if looking
                    && (index == visible_names.len() && draft.is_some()
                        || input.draft.is_none()
                            && visible_names.get(index).is_some_and(|name| {
                                selected_name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(name))
                            })) =>
            {
                st.looking_at = None;
                st.library.selection = None;
            }
            ListEvent::Select(index) => {
                if let Some(name) = visible_names
                    .get(index)
                    .filter(|_| selected_index != Some(index))
                {
                    request(
                        &mut st,
                        SwitchTarget::Existing((*name).to_owned()),
                        dirty,
                        session,
                        now,
                        events,
                    );
                }
            }
            ListEvent::RenameRequested(old, new) => {
                if Some(old.as_str()) == draft {
                    editor.name = new;
                } else {
                    kit::confirm_rename(&ctx, RENAME_KEY, &old, &new);
                    editor.follow_saved_rename(&old, &new);
                    events.push(HatchEvent::Renamed { old, new });
                }
            }
            ListEvent::RenameDenied(_) => {
                st.notice = Some(Err(
                    "A saved pattern keeps its name. Copy it to make one under a new name.".into(),
                ));
            }
            ListEvent::Duplicate(name) => request(
                &mut st,
                SwitchTarget::Copy(name),
                dirty,
                session,
                now,
                events,
            ),
            ListEvent::Delete(name) => begin_delete(&mut st, &name),
            ListEvent::RenameRefused(..)
            | ListEvent::ViewModeChanged(_)
            | ListEvent::SetCurrent(_) => {}
        }
    }
    st.mode = mode;
    if let Some(name) = look_at.take() {
        st.notice = None;
        events.push(HatchEvent::Look { name: name.clone() });
        st.looking_at = Some(name);
        st.library.selection = None;
    }
    if let Some((source, selection)) = library_click {
        st.notice = None;
        st.looking_at = None;
        st.library.select(source, selection);
        ctx.request_repaint();
    }

    match ask.take() {
        Some(Ask::New) => request(&mut st, SwitchTarget::New, dirty, session, now, events),
        Some(Ask::Edit) => {
            if let Some(name) = &selected_name {
                request(
                    &mut st,
                    SwitchTarget::Existing(name.clone()),
                    dirty,
                    session,
                    now,
                    events,
                );
            }
        }
        Some(Ask::Copy) => {
            if let Some(name) = &selected_name {
                request(
                    &mut st,
                    SwitchTarget::Copy(name.clone()),
                    dirty,
                    session,
                    now,
                    events,
                );
            }
        }
        Some(Ask::CopyToLibrary { library, name }) => {
            events.push(HatchEvent::CopyToLibrary { library, name })
        }
        Some(Ask::Delete) => {
            if let Some(name) = &selected_name {
                begin_delete(&mut st, name);
            }
        }
        Some(Ask::Import) => {
            st.notice = None;
            import_from_file(&mut st, host, catalog, editor, &ctx);
        }
        Some(Ask::ImportSvg) => {
            if st.looking_at.is_none() && st.library.selection.is_none() {
                editor.import_svg_file(&ctx);
            }
        }
        Some(Ask::Export(format)) => editor.export_format(&ctx, host, format),
        None => {}
    }
    if let Some(export) = export_at.borrow_mut().take()
        && st.looking_at.is_none()
        && st.library.selection.is_none()
    {
        egui::Popup::menu(&export).show(|ui| editor.export_menu(ui, host));
    }

    prompts(&ctx, &mut st, editor, events, host);
    let notice = st.notice.clone();
    store(&ctx, st);
    notice
}

/// Picks a `.pat`, `.dwg` or `.svg` file and starts an import session for
/// it.
///
/// The extension decides the reader: `.pat` is this crate's own dialect, so
/// the kit reads it here; a DWG or SDB-exported SVG is the host's to parse
/// and only hosts that provide those list imports offer their filters.
///
/// Without a host SVG pattern reader, a `.svg` is an SVG drawing for the open
/// tile instead, placed the way the editor's Import SVG command places it.
fn import_from_file(
    st: &mut ListState,
    host: &dyn HatchHost,
    catalog: &dyn PatternCatalog,
    editor: &mut PatternEditorState,
    ctx: &egui::Context,
) {
    let mut dialog = rfd::FileDialog::new().add_filter("Hatch pattern", &["pat"]);
    if host.can_import_dwg() {
        dialog = dialog.add_filter("DWG drawing", &["dwg"]);
    }
    if host.can_import_svg() {
        dialog = dialog.add_filter("SVG pattern", &["svg"]);
    } else {
        dialog = dialog.add_filter(SVG_DRAWING_FILTER, &["svg"]);
    }
    let Some(path) = dialog.pick_file() else {
        return;
    };
    if let Some(extension) = path.extension().and_then(|e| e.to_str()) {
        let extension = extension.to_ascii_lowercase();
        if extension == "dwg" {
            begin_pattern_import(st, catalog, host.import_dwg(&path), "DWG drawing");
            return;
        }
        if extension == "svg" {
            match svg_route(
                host.can_import_svg(),
                st.looking_at.is_some(),
                st.library.selection.is_some(),
            ) {
                SvgRoute::HostPattern => {
                    begin_pattern_import(st, catalog, host.import_svg(&path), "SVG pattern");
                }
                SvgRoute::Editor => editor.import_svg_path(ctx, &path),
                SvgRoute::NeedsPattern => {
                    st.notice = Some(Ok(
                        "Open one of your patterns to import an SVG drawing into it.".into(),
                    ));
                }
            }
            return;
        }
    }
    // `.pat` files are often Latin-1 (accents in descriptions), not UTF-8.
    let text = match std::fs::read(&path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(error) => {
            st.notice = Some(Err(format!("Could not read the file: {error}")));
            return;
        }
    };
    match import_session_from_text(&text, catalog, host) {
        Ok(session) => {
            st.import_to_all = false;
            st.import = Some(session);
        }
        Err(message) => st.notice = Some(Err(message)),
    }
}

/// Where a picked `.svg` goes.
#[derive(Debug, PartialEq, Eq)]
enum SvgRoute {
    /// The host reads it as a hatch pattern.
    HostPattern,
    /// It is an SVG drawing placed in the open tile.
    Editor,
    /// Nothing is open to place it in.
    NeedsPattern,
}

/// The host's SVG pattern reader wins when it has one. Otherwise the file is
/// a drawing, placed only when no library pattern is open or selected, the
/// same conditions as the editor's Import SVG command.
fn svg_route(host_imports_svg: bool, looking: bool, selected: bool) -> SvgRoute {
    if host_imports_svg {
        SvgRoute::HostPattern
    } else if !looking && !selected {
        SvgRoute::Editor
    } else {
        SvgRoute::NeedsPattern
    }
}

/// The shared tail of the host-parsed imports: an empty result and host
/// parse failures are one notice; a real reading goes to the clash prompt.
fn begin_pattern_import(
    st: &mut ListState,
    catalog: &dyn PatternCatalog,
    result: Result<DwgImportOutcome, String>,
    kind: &str,
) {
    match result {
        Ok(outcome) => {
            if outcome.patterns.is_empty() {
                st.notice = Some(Err(format!(
                    "No hatch definitions found in that {kind} ({} skipped).",
                    outcome.skipped
                )));
                return;
            }
            st.import_to_all = false;
            st.import = Some(ImportSession::new(
                outcome.patterns,
                outcome.skipped,
                catalog,
            ));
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
    host: &dyn HatchHost,
) -> Result<ImportSession, String> {
    let mut parse = parse_pat_text(text);
    for (name, comments) in parse_pat_comments(text) {
        if !comments.is_empty() {
            host.pat_comments_read(&name, &comments);
        }
    }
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
    host: &dyn HatchHost,
) {
    if let Some(target) = st.guard.asking().cloned() {
        let mut choice = None;
        let question = modal(ctx, "hatch_list_switch", |ui| {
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
        // Escape (or a click on the question's backdrop) answers it the safe
        // way, as the shared question card does: keep editing.
        if choice.is_none() && question.should_close() {
            choice = Some(SwitchChoice::Cancel);
        }
        if let Some(choice) = choice {
            if matches!(choice, SwitchChoice::Cancel) {
                st.rename_after_open = None;
                if matches!(target, SwitchTarget::SaveCopy(_)) {
                    // "Keep Editing" returns to the draft.
                    st.looking_at = None;
                    st.library.selection = None;
                    st.library_copy_folder = None;
                }
            }
            match st.guard.choose(choice) {
                GuardStep::StartApply => events.extend(editor.try_begin_apply()),
                GuardStep::Go(go) => events.push(guarded_event(st, go)),
                GuardStep::Idle => {}
            }
        }
    }

    if let Some(name) = st.confirm_delete.clone() {
        let mut answer = None;
        modal(ctx, "hatch_list_delete", |ui| {
            ui.heading("Delete pattern");
            ui.label(host.delete_question(&name));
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
                st.rename_after_open = Some((editor.session_id(), ctx.input(|i| i.time)));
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
            let other_names: Vec<String> = session
                .pending_names()
                .into_iter()
                .skip(1)
                .map(str::to_owned)
                .collect();
            let others: Vec<(String, Option<String>)> = other_names
                .into_iter()
                .map(|other| {
                    let note = host.replace_note(&other);
                    (other, note)
                })
                .collect();
            let current_note = host.replace_note(&name);
            let note_lines = clash_note_lines(current_note.as_deref(), &others);
            let mut choice = None;
            let mut to_all = st.import_to_all;
            modal(ctx, "hatch_list_import_clash", |ui| {
                ui.heading("Pattern already exists");
                ui.label(format!(
                    "A saved pattern is already named '{name}'. Replace it, keep both, or skip the one in the file?"
                ));
                for note in &note_lines {
                    ui.label(note);
                }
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

/// Note lines shown under the import clash question. The current clash's note
/// stands alone; notes for the other still-undecided clashes each read
/// "NAME: note", unless they all share one text, which is shown once.
fn clash_note_lines(
    current_note: Option<&str>,
    others: &[(String, Option<String>)],
) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(note) = current_note {
        lines.push(note.to_owned());
    }
    let other_notes: Vec<(&str, &str)> = others
        .iter()
        .filter_map(|(name, note)| note.as_deref().map(|note| (name.as_str(), note)))
        .collect();
    if other_notes.is_empty() {
        return lines;
    }
    let all_same = other_notes
        .iter()
        .all(|(_, note)| *note == other_notes[0].1);
    if all_same && other_notes.len() > 1 {
        let shared = other_notes[0].1;
        if current_note != Some(shared) {
            lines.push(shared.to_owned());
        }
    } else {
        for (name, note) in other_notes {
            lines.push(format!("{name}: {note}"));
        }
    }
    lines
}

fn modal(
    ctx: &egui::Context,
    id: &str,
    content: impl FnOnce(&mut egui::Ui),
) -> egui::ModalResponse<()> {
    egui::Modal::new(egui::Id::unique(id)).show(ctx, |ui| {
        ui.set_max_width(360.0);
        content(ui);
    })
}

/// Whether the unapplied-changes prompt may offer Apply: not while an earlier
/// Apply awaits its answer, or the new request would be dropped.
fn guard_apply_enabled(editor: &PatternEditorState) -> bool {
    !editor.apply_in_flight()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn svg_routes_to_the_host_when_it_can_read_svg_patterns() {
        assert_eq!(svg_route(true, false, false), SvgRoute::HostPattern);
        assert_eq!(svg_route(true, true, true), SvgRoute::HostPattern);
    }

    #[test]
    fn svg_drawing_goes_to_the_open_tile_only_when_nothing_is_looked_at() {
        assert_eq!(svg_route(false, false, false), SvgRoute::Editor);
        assert_eq!(svg_route(false, true, false), SvgRoute::NeedsPattern);
        assert_eq!(svg_route(false, false, true), SvgRoute::NeedsPattern);
        assert_eq!(svg_route(false, true, true), SvgRoute::NeedsPattern);
    }
    use crate::model::catalog::FillPatternDefData;
    use crate::model::editor::ParsedPattern;
    use crate::model::fill::FillPatternDef;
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

    /// A host that words its own delete question.
    struct NamedQuestionHost;

    impl HatchHost for NamedQuestionHost {
        fn theme(&self) -> HatchTheme {
            TestHost.theme()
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

        fn delete_question(&self, name: &str) -> String {
            format!("Host asks about {name}.")
        }
    }

    /// A host that remembers the comment lines read from imported `.pat` text.
    #[derive(Default)]
    struct CommentsHost {
        seen: std::cell::RefCell<Vec<(String, Vec<String>)>>,
    }

    impl HatchHost for CommentsHost {
        fn theme(&self) -> HatchTheme {
            TestHost.theme()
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

        fn pat_comments_read(&self, name: &str, comments: &[String]) {
            self.seen
                .borrow_mut()
                .push((name.to_owned(), comments.to_vec()));
        }
    }

    /// A host that words its own note under the import clash question.
    struct ReplaceNoteHost;

    impl HatchHost for ReplaceNoteHost {
        fn theme(&self) -> HatchTheme {
            TestHost.theme()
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

        fn replace_note(&self, name: &str) -> Option<String> {
            (name == "Built-in").then(|| "Replacing keeps the old definition in undo.".to_owned())
        }
    }

    /// A catalog where every name clashes.
    struct ReservingAll;

    impl PatternCatalog for ReservingAll {
        fn patterns(&self) -> &[FillPatternDefData] {
            &[]
        }

        fn is_reserved(&self, _name: &str) -> bool {
            true
        }
    }

    /// A host with one replace note per pattern name.
    struct NamedNotesHost {
        notes: &'static [(&'static str, &'static str)],
    }

    impl HatchHost for NamedNotesHost {
        fn theme(&self) -> HatchTheme {
            TestHost.theme()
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

        fn replace_note(&self, name: &str) -> Option<String> {
            self.notes
                .iter()
                .find(|(pattern, _)| *pattern == name)
                .map(|(_, note)| (*note).to_owned())
        }
    }

    /// Every text string painted in `shapes`, one per line.
    fn painted_text(shapes: &[egui::epaint::ClippedShape]) -> String {
        fn walk(shape: &egui::Shape, out: &mut String) {
            match shape {
                egui::Shape::Text(text) => {
                    out.push_str(text.galley.text());
                    out.push('\n');
                }
                egui::Shape::Vec(inner) => inner.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = String::new();
        for clipped in shapes {
            walk(&clipped.shape, &mut out);
        }
        out
    }

    #[test]
    fn delete_box_paints_what_the_host_says() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let mut st = ListState {
            confirm_delete: Some("Brick".into()),
            ..Default::default()
        };
        let mut editor = PatternEditorState::default();
        let mut events = Vec::new();
        // Two frames: a window is placed on the first and painted on the second.
        let mut text = String::new();
        for _ in 0..2 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(600.0, 500.0),
                )),
                ..Default::default()
            };
            let mut frame = ctx.run_ui(input, |ui| {
                prompts(
                    ui.ctx(),
                    &mut st,
                    &mut editor,
                    &mut events,
                    &NamedQuestionHost,
                );
            });
            text = painted_text(&frame.shapes);
            frame.textures_delta.clear();
        }
        assert!(text.contains("Host asks about Brick."), "{text}");
    }

    fn prompt_text(st: &mut ListState, host: &dyn HatchHost) -> String {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(1.0);
        let mut editor = PatternEditorState::default();
        let mut events = Vec::new();
        let mut text = String::new();
        for _ in 0..2 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(600.0, 500.0),
                )),
                ..Default::default()
            };
            let mut frame = ctx.run_ui(input, |ui| {
                prompts(ui.ctx(), st, &mut editor, &mut events, host);
            });
            text = painted_text(&frame.shapes);
            frame.textures_delta.clear();
        }
        text
    }

    #[test]
    fn import_gives_each_pattern_with_comments_to_the_host() {
        let host = CommentsHost::default();
        let text = ";%UNITS=MM
*ONE, first
;% one note
0, 0,0, 0,5
*TWO, second
0, 0,0, 0,4
*THREE, third
;% three note
0, 0,0, 0,3
";
        let _session = import_session_from_text(text, &NoPatterns, &host).unwrap();
        assert_eq!(
            *host.seen.borrow(),
            vec![
                ("ONE".to_owned(), vec![";% one note".to_owned()]),
                ("THREE".to_owned(), vec![";% three note".to_owned()]),
            ]
        );
    }

    #[test]
    fn replace_note_shows_only_when_the_host_gives_one() {
        let session = ImportSession::new(
            vec![ParsedPattern {
                name: "Built-in".into(),
                description: String::new(),
                def: FillPatternDef { lines: Vec::new() },
                unit: None,
            }],
            0,
            &Reserving,
        );
        let mut with_note = ListState {
            import: Some(session.clone()),
            ..Default::default()
        };
        let text = prompt_text(&mut with_note, &ReplaceNoteHost);
        assert!(text.contains("Replace it, keep both, or skip"), "{text}");
        assert!(
            text.contains("Replacing keeps the old definition in undo."),
            "{text}"
        );
        let mut without_note = ListState {
            import: Some(session),
            ..Default::default()
        };
        let text = prompt_text(&mut without_note, &TestHost);
        assert!(text.contains("Replace it, keep both, or skip"), "{text}");
        assert!(
            !text.contains("Replacing keeps the old definition in undo."),
            "{text}"
        );
    }

    fn clash_state(names: &[&str]) -> ListState {
        let patterns = names
            .iter()
            .map(|name| ParsedPattern {
                name: (*name).to_owned(),
                description: String::new(),
                def: FillPatternDef { lines: Vec::new() },
                unit: None,
            })
            .collect();
        ListState {
            import: Some(ImportSession::new(patterns, 0, &ReservingAll)),
            ..Default::default()
        }
    }

    #[test]
    fn import_clash_shows_notes_for_every_undecided_clash() {
        let notes = NamedNotesHost {
            notes: &[
                ("ONE", "One note."),
                ("TWO", "Two is used by one fill."),
                ("THREE", "Three is used by two fills."),
            ],
        };
        let mut st = clash_state(&["ONE", "TWO", "THREE"]);
        let text = prompt_text(&mut st, &notes);
        assert!(text.contains("One note."), "{text}");
        assert!(text.contains("TWO: Two is used by one fill."), "{text}");
        assert!(
            text.contains("THREE: Three is used by two fills."),
            "{text}"
        );
        assert!(!text.contains("ONE: One note."), "{text}");

        let shared = NamedNotesHost {
            notes: &[
                ("ONE", "One note."),
                ("TWO", "Same note."),
                ("THREE", "Same note."),
            ],
        };
        let mut st = clash_state(&["ONE", "TWO", "THREE"]);
        let text = prompt_text(&mut st, &shared);
        assert!(text.contains("One note."), "{text}");
        assert_eq!(text.matches("Same note.").count(), 1, "{text}");
        assert!(!text.contains("TWO:"), "{text}");
        assert!(!text.contains("THREE:"), "{text}");

        let all_same = NamedNotesHost {
            notes: &[
                ("ONE", "Same note."),
                ("TWO", "Same note."),
                ("THREE", "Same note."),
            ],
        };
        let mut st = clash_state(&["ONE", "TWO", "THREE"]);
        let text = prompt_text(&mut st, &all_same);
        assert_eq!(text.matches("Same note.").count(), 1, "{text}");
        assert!(!text.contains("ONE: Same note."), "{text}");
        assert!(!text.contains("TWO: Same note."), "{text}");
        assert!(!text.contains("THREE: Same note."), "{text}");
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
            let session = import_session_from_text(text, &NoPatterns, &TestHost).unwrap();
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
        let session = import_session_from_text(text, &NoPatterns, &TestHost).unwrap();
        assert!(session.is_complete());
        match import_event(session) {
            HatchEvent::Import { items } => {
                assert_eq!(items.len(), 1);
                assert_eq!(items[0].0.name, "Brick");
            }
            other => panic!("expected an import event, got {other:?}"),
        }
    }
}
