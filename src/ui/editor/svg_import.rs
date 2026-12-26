use std::{fs::File, io::Read, path::Path, sync::Arc};

use crate::model::editor::{PatternTile, SvgReadError, SvgShapes, read_svg, svg_read::MAX_BYTES};

use super::{PatternEditorState, PatternEditorTool};

pub(in crate::ui) const LABEL: &str = "Import SVG";

pub(super) fn read_text(text: &str) -> Result<SvgShapes, String> {
    read_svg(text).map_err(|error| error.to_string())
}

fn read_file(path: &Path) -> Result<SvgShapes, String> {
    let file = File::open(path).map_err(|error| format!("Could not open the SVG file. {error}"))?;
    let size = file
        .metadata()
        .map_err(|error| format!("Could not read the SVG file size. {error}"))?
        .len();
    read_svg_bytes(file, size)
}

fn read_svg_bytes(file: impl Read, size: u64) -> Result<SvgShapes, String> {
    if size > MAX_BYTES as u64 {
        return Err(SvgReadError::FileTooLarge.to_string());
    }
    // The size can change after the check, so cap the read on the open file.
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Could not read the SVG file. {error}"))?;
    if bytes.len() > MAX_BYTES {
        return Err(SvgReadError::FileTooLarge.to_string());
    }
    let text =
        std::str::from_utf8(&bytes).map_err(|_| "The SVG file must use UTF-8 text.".to_owned())?;
    read_text(text)
}

impl PatternEditorState {
    pub(in crate::ui) fn import_svg_file(&mut self, ctx: &egui::Context) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("SVG drawing", &["svg"])
            .pick_file()
        else {
            return;
        };
        match read_file(&path) {
            Ok(shapes) => self.receive_svg(shapes),
            Err(error) => self.error = Some(error),
        }
        ctx.request_repaint();
    }

    pub(super) fn receive_svg(&mut self, shapes: SvgShapes) {
        let message = shapes.message();
        if let Some((width, height)) = shapes.tile
            && self.tile.elements().is_empty()
        {
            if width <= 0.0 || height <= 0.0 || !width.is_finite() || !height.is_finite() {
                self.error = Some("The SVG has an invalid tile size.".into());
                return;
            }
            let mut tile = PatternTile::new_rectangular(width, height);
            for element in shapes.elements {
                let index = tile.elements().len();
                if tile.try_add(element).is_err() {
                    self.error = Some("An SVG shape does not fit inside its saved tile.".into());
                    return;
                }
                tile.set_style(index, self.creation_style.clone());
            }
            if self.abandon_gesture() {
                self.after_history_jump();
            }
            self.set_tool(PatternEditorTool::Select);
            self.record_step();
            self.finish_paste(tile, 0, true, message);
        } else if shapes.elements.is_empty() {
            self.cancel_paste();
            self.error = None;
            self.note = Some(message.unwrap_or_else(|| "The SVG has no shapes to place.".into()));
        } else {
            self.begin_paste(Arc::new(shapes.elements));
            if let Some(paste) = &mut self.paste {
                paste.import_message = message;
            }
        }
    }
}

#[cfg(test)]
mod tests;
