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

#[derive(Clone, Copy, Default)]
struct PasteKey {
    press_seen: bool,
    modifier_seen: bool,
    claimed: bool,
}

impl PasteKey {
    fn claim_if_armed(&mut self) {
        self.claimed |= self.modifier_seen && !self.press_seen;
    }

    fn release(&mut self) -> bool {
        let gesture = std::mem::take(self);
        gesture.modifier_seen && !gesture.press_seen && !gesture.claimed
    }
}

#[derive(Clone, Default)]
struct ClipboardKeys {
    frame: Option<u64>,
    session: Option<u64>,
    window_blurred: bool,
    held: egui::Modifiers,
    v: PasteKey,
    insert: PasteKey,
}

impl ClipboardKeys {
    fn arm_held_keys(&mut self) {
        self.v.modifier_seen |= command_paste(self.held);
        self.insert.modifier_seen |= insert_paste(self.held);
    }

    fn claim_armed_keys(&mut self) {
        self.v.claim_if_armed();
        self.insert.claim_if_armed();
    }

    fn lose_editor_focus(&mut self) {
        self.held = egui::Modifiers::NONE;
        self.v.modifier_seen = false;
        self.insert.modifier_seen = false;
    }
}

fn command_paste(modifiers: egui::Modifiers) -> bool {
    (modifiers.command || modifiers.ctrl) && !modifiers.shift && !modifiers.alt
}

fn insert_paste(modifiers: egui::Modifiers) -> bool {
    cfg!(target_os = "windows")
        && modifiers.shift
        && !modifiers.alt
        && !modifiers.ctrl
        && !modifiers.command
}

fn keys_id(viewport: egui::ViewportId) -> egui::Id {
    egui::Id::unique(("hatch_editor_clipboard_keys", viewport))
}

/// An explicit host paste can be placed and removed from the queue long before
/// the shortcut's key is released. Keep its claim with the held gesture.
pub(super) fn claim_host_paste(ctx: &egui::Context, viewport: egui::ViewportId) {
    ctx.data_mut(|data| {
        let id = keys_id(viewport);
        if let Some(mut keys) = data.get_temp::<ClipboardKeys>(id) {
            keys.claim_armed_keys();
            data.insert_temp(id, keys);
        }
    });
}

/// Reads the original input after the editor knows which widget has focus.
/// A key release alone cannot arm a gesture on the frame focus arrives.
pub(super) fn read_gesture(
    ctx: &egui::Context,
    session: Option<u64>,
    request_queued: bool,
) -> Option<ClipboardPaste> {
    let id = keys_id(ctx.viewport_id());
    let frame = ctx.cumulative_frame_nr();
    let mut keys = ctx
        .data(|data| data.get_temp::<ClipboardKeys>(id))
        .unwrap_or_default();
    if keys.frame == Some(frame) {
        return None;
    }
    keys.frame = Some(frame);
    if keys.session != session {
        keys.lose_editor_focus();
        keys.session = session;
    }
    let paste = ctx.input(|input| {
        let mut focused = session.is_some() && !keys.window_blurred;
        let mut paste = None;
        keys.arm_held_keys();
        for event in &input.raw.events {
            match event {
                egui::Event::ModifiersChanged(modifiers) if focused => {
                    keys.held = *modifiers;
                    keys.arm_held_keys();
                }
                egui::Event::Key {
                    key,
                    pressed,
                    modifiers,
                    ..
                } => {
                    if *pressed && focused {
                        keys.held = *modifiers;
                        keys.arm_held_keys();
                    }
                    let gesture = match key {
                        egui::Key::V => &mut keys.v,
                        egui::Key::Insert if cfg!(target_os = "windows") => &mut keys.insert,
                        _ => continue,
                    };
                    if *pressed {
                        gesture.press_seen = true;
                    } else {
                        if request_queued {
                            gesture.claim_if_armed();
                        }
                        if gesture.release() && focused {
                            paste.get_or_insert(ClipboardPaste::Host);
                        }
                        if focused {
                            // Remember the released key's modifiers for the
                            // next gesture, after deciding this release.
                            keys.held = *modifiers;
                        }
                    }
                }
                egui::Event::Paste(_) | egui::Event::PasteImage { .. } => {
                    let gesture = if insert_paste(keys.held)
                        || (!command_paste(keys.held)
                            && (keys.insert.claimed || insert_paste(input.modifiers)))
                    {
                        Some(&mut keys.insert)
                    } else if keys.v.modifier_seen
                        || keys.v.claimed
                        || command_paste(input.modifiers)
                    {
                        Some(&mut keys.v)
                    } else if keys.insert.modifier_seen {
                        Some(&mut keys.insert)
                    } else {
                        None
                    };
                    let already_claimed = gesture
                        .is_some_and(|gesture| std::mem::replace(&mut gesture.claimed, true));
                    if focused && !already_claimed && !request_queued {
                        paste = Some(match event {
                            egui::Event::Paste(text) if text.contains("<svg") => {
                                ClipboardPaste::Svg(text.clone())
                            }
                            _ => ClipboardPaste::Host,
                        });
                    }
                }
                egui::Event::WindowFocused(false) => {
                    keys.window_blurred = true;
                    keys.lose_editor_focus();
                    keys.v = PasteKey::default();
                    keys.insert = PasteKey::default();
                    paste = None;
                    focused = false;
                }
                egui::Event::WindowFocused(true) => {
                    keys.window_blurred = false;
                    focused = session.is_some();
                }
                _ => {}
            }
        }
        if request_queued {
            keys.claim_armed_keys();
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
