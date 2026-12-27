//! The egui-facing hatch UI seam (feature `ui`): the host trait an app
//! implements, the events its list and editor emit, the two widgets that
//! draw them, and the defaults the shared widgets fall back on.

/// The pattern editor window: tile canvas, preview and footer.
pub mod editor;
/// The open drawing's patterns: pictures, and one shown large, look only.
mod drawing_patterns;
mod headings;
/// Optional read-only grouped pattern library helpers.
pub mod library;
/// The host trait and the events and requests it exchanges with the editor and list.
pub mod host;
/// The pattern list widget and its state.
pub mod list;
/// Built-in pattern thumbnails, for hosts without their own renderer.
pub mod thumbnail;

pub use editor::{has_unsaved_changes, paste_into_tile};
/// Host-facing types, re-exported here so hosts import them from `ui`.
pub use host::{
    ARC_MODE_ITEMS, CursorLook, DwgImportOutcome, HatchEditorRequest, HatchEvent, HatchHost,
    HatchTheme, HeadingItem, ListHeading, MenuAction, MenuItem, MenuRequest, MenuRequestId,
    SelectionStyle,
};
pub use list::reply_to_pattern_menu;
