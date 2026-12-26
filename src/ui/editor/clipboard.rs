use super::{HatchHost, PatternEditorState, paste, svg_import};

pub(super) enum HostAccess<'a> {
    Shared(&'a dyn HatchHost),
    Mutable(&'a mut dyn HatchHost),
}

impl HostAccess<'_> {
    pub fn shared(&self) -> &dyn HatchHost {
        match self {
            Self::Shared(host) => *host,
            Self::Mutable(host) => &**host,
        }
    }
}

pub(super) enum ClipboardPaste {
    Svg(String),
    Host,
}

#[derive(Clone, Default)]
struct ClipboardKeys {
    frame: Option<u64>,
    awaiting_release: bool,
}

/// Reads clipboard gestures before any text widgets can take their events. The
/// caller checks editor focus after the widgets have had their chance to draw.
pub(super) fn read_gesture(ctx: &egui::Context) -> Option<ClipboardPaste> {
    let id = egui::Id::unique(("hatch_editor_clipboard_keys", ctx.viewport_id()));
    let frame = ctx.cumulative_frame_nr();
    let mut keys = ctx
        .data(|data| data.get_temp::<ClipboardKeys>(id))
        .unwrap_or_default();
    if keys.frame == Some(frame) {
        return None;
    }
    keys.frame = Some(frame);
    let paste = ctx.input(|input| {
        let mut paste = None;
        // Read in order: a Paste event and its V release can be in the same
        // input batch or arrive on different frames.
        let mut command = input.modifiers.command;
        for event in &input.raw.events {
            match event {
                egui::Event::Paste(_) | egui::Event::PasteImage { .. } => {
                    if !keys.awaiting_release || !command {
                        paste = Some(match event {
                            egui::Event::Paste(text) if text.contains("<svg") => {
                                ClipboardPaste::Svg(text.clone())
                            }
                            _ => ClipboardPaste::Host,
                        });
                    }
                    keys.awaiting_release = true;
                }
                egui::Event::Key {
                    key: egui::Key::V,
                    pressed: false,
                    modifiers,
                    ..
                } => {
                    if !std::mem::take(&mut keys.awaiting_release) && modifiers.command {
                        paste.get_or_insert(ClipboardPaste::Host);
                    }
                }
                egui::Event::ModifiersChanged(modifiers) => {
                    command = modifiers.command;
                    if !command {
                        keys.awaiting_release = false;
                    }
                }
                egui::Event::WindowFocused(false) => keys.awaiting_release = false,
                _ => {}
            }
        }
        paste
    });
    ctx.data_mut(|data| data.insert_temp(id, keys));
    paste
}

impl ClipboardPaste {
    pub fn queue(self, ctx: &egui::Context, editor: &mut PatternEditorState, host: HostAccess<'_>) {
        if paste::has_request(ctx) {
            return;
        }
        match self {
            Self::Svg(text) => match svg_import::read_text(&text) {
                Ok(shapes) => paste::queue_svg(ctx, shapes),
                Err(error) => {
                    editor.error = Some(error);
                    ctx.request_repaint();
                }
            },
            Self::Host => {
                if let HostAccess::Mutable(host) = host
                    && let Some(shapes) = host.clipboard_shapes()
                {
                    // A host can also queue via the original callback during
                    // the read. Its queued request takes precedence.
                    paste::queue_clipboard_shapes(ctx, shapes);
                }
            }
        }
    }
}
