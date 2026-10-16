//! The egui-facing hatch UI seam (feature `ui`): the host trait an app
//! implements, the events its list and editor emit, and the defaults the
//! shared widgets fall back on.

pub mod host;

pub use host::{
    ARC_MODE_ITEMS, HatchEditorRequest, HatchEvent, HatchHost, HatchTheme, SelectionStyle,
};
