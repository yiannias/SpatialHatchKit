use std::{fs::File, io::Read, path::Path, sync::Arc};

use crate::model::{
    Coordinate,
    editor::{
        BOUNDARY_EPSILON_MM, PatternTile, SvgReadError, SvgShapes, TileElement, read_svg,
        svg_read::MAX_BYTES,
    },
};

use super::{
    PatternEditorState, PatternEditorTool,
    paste::{Bounds, TILE_SIZE_MESSAGE, valid_tile_size},
};

pub(in crate::ui) const LABEL: &str = "Import SVG";
/// The file-dialog filter name for an SVG drawing (shared with the list's picker).
pub(in crate::ui) const SVG_DRAWING_FILTER: &str = "SVG drawing";
// Rebuilding a circle's center from rounded endpoints can amplify the
// writer's 0.0001 mm rounding, particularly for arcs close to a half turn.
const SAVED_TILE_SNAP_MM: f64 = 0.001;
const SAVED_TILE_FALLBACK: &str =
    "The shapes do not fit inside their saved tile. Place them in the current tile.";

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
            .add_filter(SVG_DRAWING_FILTER, &["svg"])
            .pick_file()
        else {
            return;
        };
        self.import_svg_path(ctx, &path);
    }

    /// Reads an SVG drawing already chosen by the user and places it in the
    /// open tile, or shows why it could not be read.
    pub(in crate::ui) fn import_svg_path(&mut self, ctx: &egui::Context, path: &Path) {
        match read_file(path) {
            Ok(shapes) => self.receive_svg(shapes),
            Err(error) => self.error = Some(error),
        }
        ctx.request_repaint();
    }

    pub(super) fn receive_svg(&mut self, shapes: SvgShapes) {
        let mut message = shapes.message();
        if let Some((width, height)) = shapes.tile {
            if !valid_tile_size(width, height) {
                self.error = Some(TILE_SIZE_MESSAGE.into());
                return;
            }
            if self.tile.elements().is_empty() {
                if let Some(tile) = self.restore_svg_tile(&shapes.elements, width, height) {
                    if self.abandon_gesture() {
                        self.after_history_jump();
                    }
                    self.set_tool(PatternEditorTool::Select);
                    self.record_step();
                    self.finish_paste(tile, 0, true, message);
                    return;
                }
                message = Some(match message {
                    Some(previous) => format!("{SAVED_TILE_FALLBACK} {previous}"),
                    None => SAVED_TILE_FALLBACK.into(),
                });
            }
        }
        if shapes.elements.is_empty() {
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

    fn restore_svg_tile(
        &self,
        elements: &[TileElement],
        width: f64,
        height: f64,
    ) -> Option<PatternTile> {
        let mut tile = PatternTile::new_rectangular(width, height);
        for (index, element) in elements.iter().enumerate() {
            tile.try_add(snap_export_rounding(element.clone(), width, height)?)
                .ok()?;
            tile.set_style(index, self.creation_style.clone());
        }
        Some(tile)
    }
}

fn snap_export_rounding(mut element: TileElement, width: f64, height: f64) -> Option<TileElement> {
    let bounds = Bounds::of(&element)?;
    if bounds.min.x() < -SAVED_TILE_SNAP_MM
        || bounds.min.y() < -SAVED_TILE_SNAP_MM
        || bounds.max.x() > width + SAVED_TILE_SNAP_MM
        || bounds.max.y() > height + SAVED_TILE_SNAP_MM
    {
        return None;
    }
    let snap = |point: Coordinate| {
        Coordinate::new(snap_edge(point.x(), width), snap_edge(point.y(), height))
    };
    match &mut element {
        TileElement::Line { p0, p1 } => {
            *p0 = snap(*p0);
            *p1 = snap(*p1);
        }
        TileElement::Sketch { points } => points.iter_mut().for_each(|point| *point = snap(*point)),
        TileElement::Point { at } => {
            // A dot must stay just inside the edge to appear only once per repeat.
            let inside = BOUNDARY_EPSILON_MM * 2.0;
            *at = Coordinate::new(
                at.x().clamp(inside, width - inside),
                at.y().clamp(inside, height - inside),
            );
        }
        TileElement::Spline { control } => {
            let (min, max) = (bounds.min, bounds.max);
            // Fit the actual Bezier extrema. Its controls can legitimately
            // lie past the edge even when the whole curve fits.
            *control = control.map(|point| {
                Coordinate::new(
                    fit_axis(point.x(), min.x(), max.x(), width),
                    fit_axis(point.y(), min.y(), max.y(), height),
                )
            });
        }
        TileElement::Arc { radius, .. } => {
            // Shrink only when translating cannot fit the span. Keeping a
            // single radius and the same angles preserves true arcs and circles.
            let span = (
                bounds.max.x() - bounds.min.x(),
                bounds.max.y() - bounds.min.y(),
            );
            *radius *= (width / span.0).min(height / span.1).min(1.0);
            let fitted = Bounds::of(&element)?;
            element = element.translated(
                arc_shift(fitted.min.x(), fitted.max.x(), width),
                arc_shift(fitted.min.y(), fitted.max.y(), height),
            );
        }
    }
    Some(element)
}

fn snap_edge(value: f64, limit: f64) -> f64 {
    if value <= SAVED_TILE_SNAP_MM {
        0.0
    } else if limit - value <= SAVED_TILE_SNAP_MM {
        limit
    } else {
        value
    }
}

fn arc_shift(low: f64, high: f64, limit: f64) -> f64 {
    let (minimum, maximum) = (-low, limit - high);
    if minimum > maximum {
        // Fitting the radius can still leave roundoff at both ends.
        return (minimum + maximum) * 0.5;
    }
    let toward_low_edge = snap_edge(low, limit) - low;
    let toward_high_edge = snap_edge(high, limit) - high;
    let nearest = if toward_low_edge != 0.0 {
        toward_low_edge
    } else {
        toward_high_edge
    };
    nearest.clamp(minimum, maximum)
}

fn fit_axis(value: f64, low: f64, high: f64, limit: f64) -> f64 {
    let (start, end) = (snap_edge(low, limit), snap_edge(high, limit));
    if start == low && end == high {
        value
    } else if low == high {
        value + (start - low)
    } else {
        start + (value - low) * ((end - start) / (high - low))
    }
}

#[cfg(test)]
mod tests;
