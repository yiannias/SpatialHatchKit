//! Native tile transforms. Validation is transactional: rejected gestures
//! never mutate the caller's draft or flatten a curve into PAT families.
use super::clip::clip_to_tile;
use super::{PatternTile, TileElement};
use crate::model::Coordinate;

/// One rigid transformation of the selected native element.
#[derive(Clone, Copy, Debug)]
pub enum Modification {
    /// Translation in tile-local millimetres.
    Move { delta: Coordinate },
    /// Counterclockwise rotation around a chosen point.
    Rotate { center: Coordinate, angle: f64 },
    /// Reflection across the two-point axis.
    Mirror {
        first: Coordinate,
        second: Coordinate,
    },
}

/// One element under `operation`, before any clipping to the tile.
pub(crate) fn transform_element(element: &TileElement, operation: Modification) -> TileElement {
    let map = |point: Coordinate| -> Coordinate {
        match operation {
            Modification::Move { delta } => {
                Coordinate::new(point.x() + delta.x(), point.y() + delta.y())
            }
            Modification::Rotate { center, angle } => point.rotate_around(&center, angle),
            Modification::Mirror { first, second } => {
                let dx = second.x() - first.x();
                let dy = second.y() - first.y();
                let t = ((point.x() - first.x()) * dx + (point.y() - first.y()) * dy)
                    / (dx * dx + dy * dy);
                Coordinate::new(
                    2.0 * (first.x() + t * dx) - point.x(),
                    2.0 * (first.y() + t * dy) - point.y(),
                )
            }
        }
    };
    match element {
        TileElement::Line { p0, p1 } => TileElement::Line {
            p0: map(*p0),
            p1: map(*p1),
        },
        TileElement::Spline { control } => TileElement::Spline {
            control: control.map(map),
        },
        TileElement::Sketch { points } => TileElement::Sketch {
            points: points.iter().copied().map(map).collect(),
        },
        TileElement::Point { at } => TileElement::Point { at: map(*at) },
        TileElement::Arc {
            center,
            radius,
            start_angle,
            end_angle,
        } => {
            let (start, end) = match operation {
                Modification::Move { .. } => (*start_angle, *end_angle),
                Modification::Rotate { angle, .. } => (start_angle + angle, end_angle + angle),
                Modification::Mirror { first, second } => {
                    let axis = (second.y() - first.y()).atan2(second.x() - first.x());
                    (2.0 * axis - end_angle, 2.0 * axis - start_angle)
                }
            };
            TileElement::Arc {
                center: map(*center),
                radius: *radius,
                start_angle: start,
                end_angle: end,
            }
        }
    }
}

/// Produces a replacement tile, optionally retaining the source for Copy.
pub fn apply(
    tile: &PatternTile,
    selected: usize,
    operation: Modification,
    copy: bool,
) -> Result<PatternTile, String> {
    let source = tile
        .elements()
        .get(selected)
        .ok_or("Select geometry first")?;
    if let Modification::Mirror { first, second } = operation {
        if first.distance_to(&second) < 1e-9 {
            return Err("Choose two different mirror-axis points".into());
        }
    }
    let changed = transform_element(source, operation);
    let mut result = PatternTile::new_rectangular(tile.width, tile.height);
    for (index, element) in tile.elements().iter().enumerate() {
        result
            .try_add(if index == selected && !copy {
                changed.clone()
            } else {
                element.clone()
            })
            .map_err(|_| {
                "The transformed geometry must stay inside the tile boundary".to_string()
            })?;
    }
    for index in 0..tile.elements().len() {
        result.set_style(index, tile.style(index));
    }
    if copy {
        result
            .try_add(changed)
            .map_err(|_| "The copied geometry must stay inside the tile boundary".to_string())?;
        result.set_style(result.elements().len() - 1, tile.style(selected));
    }
    Ok(result)
}

/// Applies `operation` to every element in `selected`, clipping each result to
/// the tile like a freshly drawn element. `copy` keeps the originals and adds
/// the transformed pieces; otherwise the pieces replace their sources. Returns
/// the new tile and the indices of the selected results. Refuses only when
/// nothing at all is left inside the tile.
pub fn apply_clipped(
    tile: &PatternTile,
    selected: &[usize],
    operation: Modification,
    copy: bool,
) -> Result<(PatternTile, Vec<usize>), String> {
    if selected.is_empty() {
        return Err("Select geometry first".into());
    }
    if let Modification::Mirror { first, second } = operation {
        if first.distance_to(&second) < 1e-9 {
            return Err("Choose two different mirror-axis points".into());
        }
    }
    for &index in selected {
        if index >= tile.elements().len() {
            return Err("Select geometry first".into());
        }
    }
    let mut indices = selected.to_vec();
    indices.sort_unstable();
    indices.dedup();
    let mut pieces: Vec<(usize, Vec<TileElement>)> = Vec::new();
    let mut total = 0usize;
    for &index in &indices {
        let changed = transform_element(&tile.elements()[index], operation);
        let clipped = clip_to_tile(&changed, tile.width, tile.height);
        total += clipped.len();
        pieces.push((index, clipped));
    }
    if total == 0 {
        return Err("None of that is inside the tile".into());
    }
    let mut result = PatternTile::new_rectangular(tile.width, tile.height);
    let mut new_selection = Vec::new();
    if copy {
        for (index, element) in tile.elements().iter().enumerate() {
            result.try_add(element.clone()).map_err(|_| {
                "The transformed geometry must stay inside the tile boundary".to_string()
            })?;
            result.set_style(index, tile.style(index));
        }
        for (index, clipped) in pieces {
            let style = tile.style(index);
            for piece in clipped {
                let new_index = result.elements().len();
                result.try_add(piece).map_err(|_| {
                    "The transformed geometry must stay inside the tile boundary".to_string()
                })?;
                result.set_style(new_index, style.clone());
            }
        }
        new_selection = indices;
    } else {
        for (index, element) in tile.elements().iter().enumerate() {
            if let Some((_, clipped)) = pieces.iter().find(|(source, _)| *source == index) {
                let style = tile.style(index);
                for piece in clipped {
                    let new_index = result.elements().len();
                    result.try_add(piece.clone()).map_err(|_| {
                        "The transformed geometry must stay inside the tile boundary".to_string()
                    })?;
                    result.set_style(new_index, style.clone());
                    new_selection.push(new_index);
                }
            } else {
                let new_index = result.elements().len();
                result.try_add(element.clone()).map_err(|_| {
                    "The transformed geometry must stay inside the tile boundary".to_string()
                })?;
                result.set_style(new_index, tile.style(index));
            }
        }
    }
    Ok((result, new_selection))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn copy_keeps_native_spline_and_rejected_move_keeps_source() {
        let mut tile = PatternTile::new_square(100.0);
        let control = [
            Coordinate::new(10.0, 10.0),
            Coordinate::new(20.0, 40.0),
            Coordinate::new(30.0, 30.0),
            Coordinate::new(40.0, 10.0),
        ];
        tile.try_add(TileElement::Spline { control }).unwrap();
        let copied = apply(
            &tile,
            0,
            Modification::Move {
                delta: Coordinate::new(20.0, 20.0),
            },
            true,
        )
        .unwrap();
        assert_eq!(copied.elements().len(), 2);
        assert_eq!(copied.elements()[0], tile.elements()[0]);
        assert!(matches!(copied.elements()[1], TileElement::Spline { .. }));
        assert!(
            apply(
                &tile,
                0,
                Modification::Move {
                    delta: Coordinate::new(100.0, 0.0)
                },
                false
            )
            .is_err()
        );
        assert_eq!(tile.elements(), &[TileElement::Spline { control }]);
    }
    #[test]
    fn point_moves_rotates_mirrors_and_copies() {
        let mut tile = PatternTile::new_square(100.0);
        tile.try_add(TileElement::Point {
            at: Coordinate::new(25.0, 50.0),
        })
        .unwrap();
        let moved = apply(
            &tile,
            0,
            Modification::Move {
                delta: Coordinate::new(5.0, 5.0),
            },
            false,
        )
        .unwrap();
        assert_eq!(
            moved.elements()[0],
            TileElement::Point {
                at: Coordinate::new(30.0, 55.0)
            }
        );
        let mirrored = apply(
            &tile,
            0,
            Modification::Mirror {
                first: Coordinate::new(50.0, 0.0),
                second: Coordinate::new(50.0, 100.0),
            },
            true,
        )
        .unwrap();
        assert_eq!(mirrored.elements().len(), 2);
        let TileElement::Point { at } = mirrored.elements()[1] else {
            panic!()
        };
        assert!(at.distance_to(&Coordinate::new(75.0, 50.0)) < 1e-9);
        let rotated = apply(
            &tile,
            0,
            Modification::Rotate {
                center: Coordinate::new(50.0, 50.0),
                angle: std::f64::consts::PI,
            },
            false,
        )
        .unwrap();
        let TileElement::Point { at } = rotated.elements()[0] else {
            panic!()
        };
        assert!(at.distance_to(&Coordinate::new(75.0, 50.0)) < 1e-9);
        // Moving onto the edge is refused.
        assert!(
            apply(
                &tile,
                0,
                Modification::Move {
                    delta: Coordinate::new(75.0, 0.0)
                },
                false
            )
            .is_err()
        );
    }
    #[test]
    fn arc_reflection_preserves_sweep_and_mirrors_endpoints() {
        let mut tile = PatternTile::new_square(100.0);
        let arc = TileElement::Arc {
            center: Coordinate::new(25.0, 50.0),
            radius: 10.0,
            start_angle: 0.0,
            end_angle: std::f64::consts::FRAC_PI_2,
        };
        tile.try_add(arc.clone()).unwrap();
        let result = apply(
            &tile,
            0,
            Modification::Mirror {
                first: Coordinate::new(50.0, 0.0),
                second: Coordinate::new(50.0, 100.0),
            },
            false,
        )
        .unwrap();
        let (start, end) = result.elements()[0].endpoints().unwrap();
        assert!(start.distance_to(&Coordinate::new(75.0, 60.0)) < 1e-9);
        assert!(end.distance_to(&Coordinate::new(65.0, 50.0)) < 1e-9);
    }
}
