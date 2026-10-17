//! The egui-facing hatch UI seam (feature `ui`): the host trait an app
//! implements, the events its list and editor emit, the two widgets that
//! draw them, and the defaults the shared widgets fall back on.

pub mod editor;
pub mod host;
pub mod list;
pub mod thumbnail;

pub use host::{
    ARC_MODE_ITEMS, HatchEditorRequest, HatchEvent, HatchHost, HatchTheme, SelectionStyle,
};
