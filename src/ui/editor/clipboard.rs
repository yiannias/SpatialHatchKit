use std::sync::Arc;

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

const PASTE_WINDOW_SECONDS: f64 = 0.5;

#[derive(Clone, Default)]
struct PasteHistory {
    frame: Option<u64>,
    previous: Option<(f64, Arc<egui::Event>)>,
}

fn in_paste_window(now: f64, then: f64) -> bool {
    (0.0..PASTE_WINDOW_SECONDS).contains(&(now - then))
}

fn same_paste(previous: &egui::Event, event: &egui::Event) -> bool {
    match (previous, event) {
        (egui::Event::Paste(a), egui::Event::Paste(b)) => a == b,
        (egui::Event::PasteImage(a), egui::Event::PasteImage(b)) => {
            a.size == b.size && a.pixels == b.pixels
        }
        _ => false,
    }
}

/// Reads only actual clipboard events after the editor knows it has focus.
pub(super) fn read_paste(ctx: &egui::Context, host_request_taken: bool) -> Option<ClipboardPaste> {
    let id = egui::Id::unique(("hatch_editor_paste_history", ctx.viewport_id()));
    let frame = ctx.cumulative_frame_nr();
    let mut history = ctx
        .data(|data| data.get_temp::<PasteHistory>(id))
        .unwrap_or_default();
    if history.frame == Some(frame) {
        return None;
    }
    history.frame = Some(frame);
    let now = ctx.input(|input| input.time);
    let host_has_priority = host_request_taken
        || paste::has_request(ctx)
        || paste::host_request_time(ctx).is_some_and(|time| in_paste_window(now, time));
    if history
        .previous
        .as_ref()
        .is_some_and(|(time, _)| !in_paste_window(now, *time))
    {
        history.previous = None;
    }
    let last = ctx.input(|input| {
        let mut last = None;
        for event in &input.raw.events {
            if !matches!(event, egui::Event::Paste(_) | egui::Event::PasteImage(_)) {
                continue;
            }
            if let Some((time, previous)) = &mut history.previous
                && same_paste(previous.as_ref(), event)
            {
                *time = now;
                continue;
            }
            let event = Arc::new(event.clone());
            history.previous = Some((now, event.clone()));
            if !host_has_priority {
                last = Some(event);
            }
        }
        last
    });
    ctx.data_mut(|data| data.insert_temp(id, history));
    last.map(|event| match event.as_ref() {
        egui::Event::Paste(text) if text.contains("<svg") => ClipboardPaste::Svg(text.clone()),
        _ => ClipboardPaste::Host,
    })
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
