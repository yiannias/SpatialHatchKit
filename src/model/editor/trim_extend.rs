//! CAD edge trimming/extension without replacing editable curves with sampled lines.
use super::{PatternTile, TileElement};
use crate::model::Coordinate;

/// Hints that nothing was trimmed or extended; footer messages show these in
/// the warning color, like the selection hints. Refusals that block a change
/// stay in the error color.
pub(crate) const NO_EXTENSION_REACHES: &str = "No extension reaches that edge";
pub(crate) const POINT_CANNOT_BE_TRIMMED_OR_EXTENDED: &str =
    "A point cannot be trimmed or extended";
pub(crate) const CLOSED_CIRCLE_HAS_NO_ENDPOINT: &str = "A closed circle has no endpoint to extend";
pub(crate) const EDGE_DOES_NOT_CUT: &str = "That edge does not cut the selected geometry";
pub(crate) const CHOOSE_CUTTING_EDGE: &str = "Choose a cutting edge";
pub(crate) const CHOOSE_CUTTING_EDGE_OR_BOUNDARY: &str = "Choose a cutting edge or repeat boundary";

fn at(e: &TileElement, t: f64) -> Coordinate {
    match e {
        TileElement::Point { at } => *at,
        TileElement::Line { p0, p1 } => p0.lerp(p1, t),
        TileElement::Arc {
            center,
            radius,
            start_angle,
            end_angle,
        } => {
            let a = start_angle + (end_angle - start_angle) * t;
            Coordinate::new(center.x() + radius * a.cos(), center.y() + radius * a.sin())
        }
        TileElement::Spline { control: c } => {
            let a = c[0].lerp(&c[1], t);
            let b = c[1].lerp(&c[2], t);
            let d = c[2].lerp(&c[3], t);
            a.lerp(&b, t).lerp(&b.lerp(&d, t), t)
        }
        TileElement::Sketch { points } => {
            let n = points.len().saturating_sub(1);
            if n == 0 {
                return points.first().copied().unwrap_or_default();
            }
            let u = t * n as f64;
            let i = (u.floor() as isize).clamp(0, n as isize - 1) as usize;
            points[i].lerp(&points[i + 1], u - i as f64)
        }
    }
}
fn derivative(e: &TileElement, t: f64) -> Coordinate {
    match e {
        TileElement::Spline { control: c } => {
            let u = 1.0 - t;
            Coordinate::new(
                3.0 * (u * u * (c[1].x() - c[0].x())
                    + 2.0 * u * t * (c[2].x() - c[1].x())
                    + t * t * (c[3].x() - c[2].x())),
                3.0 * (u * u * (c[1].y() - c[0].y())
                    + 2.0 * u * t * (c[2].y() - c[1].y())
                    + t * t * (c[3].y() - c[2].y())),
            )
        }
        _ => {
            let a = at(e, t - 1e-6);
            let b = at(e, t + 1e-6);
            Coordinate::new((b.x() - a.x()) / 2e-6, (b.y() - a.y()) / 2e-6)
        }
    }
}
fn span(e: &TileElement, a: f64, b: f64) -> TileElement {
    match e {
        TileElement::Line { .. } => TileElement::Line {
            p0: at(e, a),
            p1: at(e, b),
        },
        TileElement::Arc {
            center,
            radius,
            start_angle,
            end_angle,
        } => TileElement::Arc {
            center: *center,
            radius: *radius,
            start_angle: start_angle + (end_angle - start_angle) * a,
            end_angle: start_angle + (end_angle - start_angle) * b,
        },
        TileElement::Spline { .. } => {
            let p = at(e, a);
            let q = at(e, b);
            let d = derivative(e, a);
            let f = derivative(e, b);
            let h = (b - a) / 3.0;
            TileElement::Spline {
                control: [
                    p,
                    Coordinate::new(p.x() + d.x() * h, p.y() + d.y() * h),
                    Coordinate::new(q.x() - f.x() * h, q.y() - f.y() * h),
                    q,
                ],
            }
        }
        // Points are never trimmed or extended (`apply` refuses them first).
        TileElement::Point { .. } => e.clone(),
        TileElement::Sketch { points } => {
            let n = points.len().saturating_sub(1) as f64;
            let mut out = vec![at(e, a)];
            for (i, p) in points.iter().enumerate() {
                let t = i as f64 / n;
                if t > a && t < b {
                    out.push(*p);
                }
            }
            out.push(at(e, b));
            TileElement::Sketch { points: out }
        }
    }
}
fn nearest(e: &TileElement, p: Coordinate) -> (f64, f64) {
    let mut best = (0.0, f64::INFINITY);
    for i in 0..128 {
        let a = i as f64 / 128.0;
        let b = (i + 1) as f64 / 128.0;
        let x = at(e, a);
        let y = at(e, b);
        let dx = y.x() - x.x();
        let dy = y.y() - x.y();
        let len = dx * dx + dy * dy;
        let u = if len > 1e-18 {
            ((p.x() - x.x()) * dx + (p.y() - x.y()) * dy) / len
        } else {
            0.0
        }
        .clamp(0.0, 1.0);
        let t = a + (b - a) * u;
        let d = at(e, t).distance_to(&p);
        if d < best.1 {
            best = (t, d);
        }
    }
    best
}
fn polynomial_at(coeff: &[f64], t: f64) -> f64 {
    coeff.iter().rev().fold(0.0, |v, c| v * t + c)
}
fn polynomial_roots(coeff: &[f64], lo: f64, hi: f64) -> Vec<f64> {
    let mut coeff = coeff.to_vec();
    while coeff.len() > 1 && coeff.last().unwrap().abs() < 1e-14 {
        coeff.pop();
    }
    if coeff.len() < 2 {
        return Vec::new();
    }
    if coeff.len() == 2 {
        let t = -coeff[0] / coeff[1];
        return if t >= lo - 1e-9 && t <= hi + 1e-9 {
            vec![t]
        } else {
            vec![]
        };
    }
    let derivative: Vec<_> = coeff
        .iter()
        .enumerate()
        .skip(1)
        .map(|(i, c)| i as f64 * c)
        .collect();
    let mut cuts = vec![lo];
    cuts.extend(polynomial_roots(&derivative, lo, hi));
    cuts.push(hi);
    cuts.sort_by(f64::total_cmp);
    let mut roots = Vec::new();
    for &t in &cuts {
        if polynomial_at(&coeff, t).abs() < 1e-9 {
            roots.push(t);
        }
    }
    for pair in cuts.windows(2) {
        let mut a = pair[0];
        let mut b = pair[1];
        let mut fa = polynomial_at(&coeff, a);
        let fb = polynomial_at(&coeff, b);
        if fa * fb >= 0.0 {
            continue;
        }
        for _ in 0..80 {
            let m = (a + b) * 0.5;
            let fm = polynomial_at(&coeff, m);
            if fa * fm <= 0.0 {
                b = m;
            } else {
                a = m;
                fa = fm;
            }
        }
        roots.push((a + b) * 0.5);
    }
    roots.sort_by(f64::total_cmp);
    roots.dedup_by(|a, b| (*a - *b).abs() < 1e-8);
    roots
}
fn spline_power(c: [Coordinate; 4], axis: usize) -> [f64; 4] {
    let v = c.map(|p| if axis == 0 { p.x() } else { p.y() });
    [
        v[0],
        3.0 * (v[1] - v[0]),
        3.0 * (v[2] - 2.0 * v[1] + v[0]),
        v[3] - 3.0 * v[2] + 3.0 * v[1] - v[0],
    ]
}
fn intersections(e: &TileElement, target: &TileElement, lo: f64, hi: f64) -> Vec<f64> {
    if let TileElement::Spline { control } = e {
        let mut x = spline_power(*control, 0);
        let mut y = spline_power(*control, 1);
        let coeff = match target {
            TileElement::Line { p0, p1 } => {
                let dx = p1.x() - p0.x();
                let dy = p1.y() - p0.y();
                x[0] -= p0.x();
                y[0] -= p0.y();
                Some((0..4).map(|i| x[i] * dy - y[i] * dx).collect::<Vec<_>>())
            }
            TileElement::Arc { center, radius, .. } => {
                x[0] -= center.x();
                y[0] -= center.y();
                let mut out = vec![0.0; 7];
                for i in 0..4 {
                    for j in 0..4 {
                        out[i + j] += x[i] * x[j] + y[i] * y[j];
                    }
                }
                out[0] -= radius * radius;
                Some(out)
            }
            _ => None,
        };
        if let Some(coeff) = coeff {
            return polynomial_roots(&coeff, lo, hi)
                .into_iter()
                .filter(|t| {
                    let p = at(e, *t);
                    match target {
                        TileElement::Line { p0, p1 } => {
                            let dx = p1.x() - p0.x();
                            let dy = p1.y() - p0.y();
                            let u = ((p.x() - p0.x()) * dx + (p.y() - p0.y()) * dy)
                                / (dx * dx + dy * dy);
                            (-1e-8..=1.0 + 1e-8).contains(&u)
                        }
                        TileElement::Arc {
                            center,
                            start_angle,
                            end_angle,
                            ..
                        } => {
                            (end_angle - start_angle).abs() >= std::f64::consts::TAU - 1e-9
                                || spatial_geometry::trim::angle_in_arc_range(
                                    center.angle_to(&p),
                                    *start_angle,
                                    *end_angle,
                                    end_angle > start_angle,
                                )
                        }
                        _ => false,
                    }
                })
                .collect();
        }
    }
    if matches!(target, TileElement::Spline { .. })
        && matches!(e, TileElement::Line { .. } | TileElement::Arc { .. })
    {
        let candidates = intersections(target, e, 0.0, 1.0);
        let mut roots = Vec::new();
        for t in candidates {
            let p = at(target, t);
            match e {
                TileElement::Line { p0, p1 } => {
                    let dx = p1.x() - p0.x();
                    let dy = p1.y() - p0.y();
                    let t = ((p.x() - p0.x()) * dx + (p.y() - p0.y()) * dy) / (dx * dx + dy * dy);
                    if t >= lo - 1e-9 && t <= hi + 1e-9 {
                        roots.push(t);
                    }
                }
                TileElement::Arc {
                    center,
                    start_angle,
                    end_angle,
                    ..
                } => {
                    let sweep = end_angle - start_angle;
                    let t = ((p.y() - center.y()).atan2(p.x() - center.x()) - start_angle) / sweep;
                    for k in -4..=4 {
                        let t = t + k as f64 * std::f64::consts::TAU / sweep;
                        if t >= lo - 1e-9 && t <= hi + 1e-9 {
                            roots.push(t);
                        }
                    }
                }
                _ => {}
            }
        }
        roots.sort_by(f64::total_cmp);
        roots.dedup_by(|a, b| (*a - *b).abs() < 1e-8);
        return roots;
    }
    use spatial_geometry::trim::{
        Boundary, arc_boundary_intersections, line_boundary_intersections,
    };
    let boundary = match target {
        TileElement::Line { p0, p1 } => Some(Boundary::Line(*p0, *p1)),
        TileElement::Arc {
            center,
            radius,
            start_angle,
            end_angle,
        } => Some(
            if (end_angle - start_angle).abs() >= std::f64::consts::TAU - 1e-9 {
                Boundary::Circle(*center, *radius)
            } else {
                Boundary::Arc(
                    *center,
                    *radius,
                    *start_angle,
                    *end_angle,
                    end_angle > start_angle,
                )
            },
        ),
        _ => None,
    };
    if let Some(boundary) = boundary {
        match e {
            TileElement::Line { p0, p1 } => {
                let dx = p1.x() - p0.x();
                let dy = p1.y() - p0.y();
                let len = dx * dx + dy * dy;
                return line_boundary_intersections(*p0, *p1, &boundary)
                    .iter()
                    .map(|p| ((p.x() - p0.x()) * dx + (p.y() - p0.y()) * dy) / len)
                    .filter(|t| *t >= lo - 1e-9 && *t <= hi + 1e-9)
                    .collect();
            }
            TileElement::Arc {
                center,
                radius,
                start_angle,
                end_angle,
            } => {
                let points = arc_boundary_intersections(
                    *center,
                    *radius,
                    0.0,
                    std::f64::consts::TAU - 1e-10,
                    true,
                    &boundary,
                );
                let sweep = end_angle - start_angle;
                let mut roots = Vec::new();
                for p in points {
                    let angle = (p.y() - center.y()).atan2(p.x() - center.x());
                    let base = (angle - start_angle) / sweep;
                    let period = std::f64::consts::TAU / sweep;
                    for k in -4..=4 {
                        let t = base + k as f64 * period;
                        if t >= lo - 1e-9 && t <= hi + 1e-9 {
                            roots.push(t);
                        }
                    }
                }
                roots.sort_by(f64::total_cmp);
                roots.dedup_by(|a, b| (*a - *b).abs() < 1e-8);
                return roots;
            }
            _ => {}
        }
    }
    // Seed with bounded segment crossings, then solve against native curves.
    // Samples locate intersections only; committed source is an exact native span.
    let mut roots = Vec::new();
    for i in 0..256 {
        let a = lo + (hi - lo) * i as f64 / 256.0;
        let b = lo + (hi - lo) * (i + 1) as f64 / 256.0;
        let p = at(e, a);
        let q = at(e, b);
        for j in 0..128 {
            let c = j as f64 / 128.0;
            let d = (j + 1) as f64 / 128.0;
            let r = at(target, c);
            let s = at(target, d);
            let dx = q.x() - p.x();
            let dy = q.y() - p.y();
            let ex = s.x() - r.x();
            let ey = s.y() - r.y();
            let cross = dx * ey - dy * ex;
            if cross.abs() < 1e-15 {
                continue;
            }
            let px = r.x() - p.x();
            let py = r.y() - p.y();
            let u = (px * ey - py * ex) / cross;
            let v = (px * dy - py * dx) / cross;
            if !(-1e-8..=1.0 + 1e-8).contains(&u) || !(-1e-8..=1.0 + 1e-8).contains(&v) {
                continue;
            }
            let mut t = a + (b - a) * u;
            let mut z = c + (d - c) * v;
            for _ in 0..16 {
                let p = at(e, t);
                let q = at(target, z);
                let x = derivative(e, t);
                let y = derivative(target, z);
                let det = x.y() * y.x() - x.x() * y.y();
                if det.abs() < 1e-15 {
                    break;
                }
                let rx = q.x() - p.x();
                let ry = q.y() - p.y();
                let dt = (-rx * y.y() + ry * y.x()) / det;
                let dz = (x.x() * ry - x.y() * rx) / det;
                t += dt;
                z += dz;
                if dt.abs() + dz.abs() < 1e-12 {
                    break;
                }
            }
            if t >= lo - 1e-8
                && t <= hi + 1e-8
                && (-1e-8..=1.0 + 1e-8).contains(&z)
                && at(e, t).distance_to(&at(target, z)) < 1e-7
            {
                roots.push(t);
            }
        }
    }
    roots.sort_by(f64::total_cmp);
    roots.dedup_by(|a, b| (*a - *b).abs() < 1e-7);
    roots
}

#[cfg_attr(not(feature = "ui"), allow(dead_code))] // Only the editor UI calls this.
fn cutting_edges(
    tile: &PatternTile,
    target_index: usize,
    edge_indices: &[usize],
) -> Vec<TileElement> {
    let mut edges = Vec::new();
    let mut seen = Vec::new();
    for &index in edge_indices {
        if index == target_index || seen.contains(&index) {
            continue;
        }
        if let Some(edge) = tile.elements().get(index)
            && !matches!(edge, TileElement::Point { .. })
        {
            seen.push(index);
            edges.push(edge.clone());
        }
    }
    let w = tile.width;
    let h = tile.height;
    let corners = [
        Coordinate::new(0.0, 0.0),
        Coordinate::new(w, 0.0),
        Coordinate::new(w, h),
        Coordinate::new(0.0, h),
    ];
    for i in 0..4 {
        edges.push(TileElement::Line {
            p0: corners[i],
            p1: corners[(i + 1) % 4],
        });
    }
    edges
}

#[cfg_attr(not(feature = "ui"), allow(dead_code))] // Only the editor UI calls this.
fn roots_along(source: &TileElement, edges: &[TileElement], lo: f64, hi: f64) -> Vec<f64> {
    let mut roots: Vec<f64> = edges
        .iter()
        .flat_map(|edge| intersections(source, edge, lo, hi))
        .collect();
    roots.sort_by(f64::total_cmp);
    roots.dedup_by(|a, b| (*a - *b).abs() < 1e-7);
    roots
}

/// Trims the part of `target_index` under `pick`, between the nearest
/// crossings on each side. An object with no crossing is removed whole.
/// Returns the new tile and the piece that was removed, for the preview.
#[cfg_attr(not(feature = "ui"), allow(dead_code))] // Only the editor UI calls this.
pub(crate) fn trim_result(
    tile: &PatternTile,
    target_index: usize,
    edge_indices: &[usize],
    pick: Coordinate,
) -> Result<(PatternTile, Option<TileElement>), String> {
    let source = tile
        .elements()
        .get(target_index)
        .ok_or("Select geometry first")?;
    if matches!(source, TileElement::Point { .. }) {
        return Err(POINT_CANNOT_BE_TRIMMED_OR_EXTENDED.into());
    }
    let edges = cutting_edges(tile, target_index, edge_indices);
    let closed = matches!(
        source,
        TileElement::Arc {
            start_angle,
            end_angle,
            ..
        } if (end_angle - start_angle).abs() >= std::f64::consts::TAU - 1e-9
    );
    let mut cuts: Vec<f64> = if closed {
        roots_along(source, &edges, 0.0, 1.0)
            .into_iter()
            .map(|t| {
                let t = t.rem_euclid(1.0);
                if t < 1e-7 || t > 1.0 - 1e-7 { 0.0 } else { t }
            })
            .collect()
    } else {
        roots_along(source, &edges, 0.0, 1.0)
            .into_iter()
            .filter(|t| *t > 1e-8 && *t < 1.0 - 1e-8)
            .collect()
    };
    cuts.sort_by(f64::total_cmp);
    cuts.dedup_by(|a, b| (*a - *b).abs() < 1e-7);
    if closed && cuts.len() == 1 {
        return Ok((tile.clone(), None));
    }
    let pick_t = nearest(source, pick).0;
    let (removed, pieces) = if closed && cuts.len() >= 2 {
        let pick_t = pick_t.rem_euclid(1.0);
        let next = cuts
            .iter()
            .position(|t| *t > pick_t + 1e-9)
            .unwrap_or(cuts.len());
        let right = if next < cuts.len() {
            cuts[next]
        } else {
            cuts[0] + 1.0
        };
        let left = if next > 0 {
            cuts[next - 1]
        } else {
            cuts[cuts.len() - 1] - 1.0
        };
        (
            Some(span(source, left, right)),
            vec![span(source, right, left + 1.0)],
        )
    } else {
        let left = cuts
            .iter()
            .copied()
            .filter(|t| *t <= pick_t)
            .max_by(f64::total_cmp)
            .unwrap_or(0.0);
        let right = cuts
            .iter()
            .copied()
            .filter(|t| *t > pick_t)
            .min_by(f64::total_cmp)
            .unwrap_or(1.0);
        if right <= left + 1e-9 {
            return Ok((tile.clone(), None));
        }
        let mut pieces: Vec<TileElement> = Vec::new();
        if left > 1e-8 {
            pieces.push(span(source, 0.0, left));
        }
        if right < 1.0 - 1e-8 {
            pieces.push(span(source, right, 1.0));
        }
        (Some(span(source, left, right)), pieces)
    };
    let mut out = PatternTile::new_rectangular(tile.width, tile.height);
    for (index, element) in tile.elements().iter().enumerate() {
        if index == target_index {
            for piece in &pieces {
                out.try_add(piece.clone()).map_err(|_| {
                    "The trimmed geometry would cross the repeat boundary".to_string()
                })?;
                let new_index = out.elements().len() - 1;
                out.set_style(new_index, tile.style(target_index));
            }
        } else {
            out.try_add(element.clone())
                .map_err(|_| "The trimmed geometry would cross the repeat boundary".to_string())?;
            let new_index = out.elements().len() - 1;
            out.set_style(new_index, tile.style(index));
        }
    }
    Ok((out, removed))
}

/// Extends the endpoint of `target_index` nearer `pick` out to the nearest
/// edge crossing beyond it. Returns the new tile and the added piece, for the
/// preview.
#[cfg_attr(not(feature = "ui"), allow(dead_code))] // Only the editor UI calls this.
pub(crate) fn extend_result(
    tile: &PatternTile,
    target_index: usize,
    edge_indices: &[usize],
    pick: Coordinate,
) -> Result<(PatternTile, Option<TileElement>), String> {
    let source = tile
        .elements()
        .get(target_index)
        .ok_or("Select geometry first")?;
    if matches!(source, TileElement::Point { .. }) {
        return Err(POINT_CANNOT_BE_TRIMMED_OR_EXTENDED.into());
    }
    let endpoints = source.endpoints().ok_or(CLOSED_CIRCLE_HAS_NO_ENDPOINT)?;
    let extend_start = pick.distance_to(&endpoints.0) < pick.distance_to(&endpoints.1);
    let (lo, hi) = if let TileElement::Arc {
        start_angle,
        end_angle,
        ..
    } = source
    {
        // One arc turn is a whole circle; never search past it, or a crossing
        // already on this arc turns up again one full circle away.
        let sweep = (end_angle - start_angle).abs();
        let period = std::f64::consts::TAU / sweep;
        if extend_start {
            let reach = period - 1.0 - 1e-6;
            if reach <= 0.0 {
                return Err(NO_EXTENSION_REACHES.into());
            }
            (-reach, 0.0)
        } else {
            let reach = period - 1e-6;
            if reach <= 1.0 {
                return Err(NO_EXTENSION_REACHES.into());
            }
            (1.0, reach)
        }
    } else {
        let d = derivative(source, if extend_start { 0.0 } else { 1.0 });
        let reach =
            (2.0 * tile.width.hypot(tile.height) / d.x().hypot(d.y()).max(1e-9)).clamp(2.0, 1024.0);
        if extend_start {
            (-reach, 0.0)
        } else {
            (1.0, 1.0 + reach)
        }
    };
    let edges = cutting_edges(tile, target_index, edge_indices);
    let roots = roots_along(source, &edges, lo, hi);
    let t_ext = if extend_start {
        roots
            .into_iter()
            .filter(|t| *t < -1e-8)
            .max_by(f64::total_cmp)
    } else {
        roots
            .into_iter()
            .filter(|t| *t > 1.0 + 1e-8)
            .min_by(f64::total_cmp)
    }
    .ok_or(NO_EXTENSION_REACHES)?;
    let changed = if extend_start {
        span(source, t_ext, 1.0)
    } else {
        span(source, 0.0, t_ext)
    };
    let added = if extend_start {
        span(source, t_ext, 0.0)
    } else {
        span(source, 1.0, t_ext)
    };
    let pieces = super::clip::clip_to_tile(&changed, tile.width, tile.height);
    if pieces.is_empty() {
        return Err("None of that is inside the tile".into());
    }
    let mut out = PatternTile::new_rectangular(tile.width, tile.height);
    for (index, element) in tile.elements().iter().enumerate() {
        if index == target_index {
            for piece in &pieces {
                out.try_add(piece.clone()).map_err(|_| {
                    "The extended geometry would cross the repeat boundary".to_string()
                })?;
                let new_index = out.elements().len() - 1;
                out.set_style(new_index, tile.style(target_index));
            }
        } else {
            out.try_add(element.clone())
                .map_err(|_| "The extended geometry would cross the repeat boundary".to_string())?;
            let new_index = out.elements().len() - 1;
            out.set_style(new_index, tile.style(index));
        }
    }
    Ok((out, Some(added)))
}

/// Selects a cutting edge (other primitive or repeat boundary), then a portion
/// to retain or an endpoint to extend. All mutations validate transactionally.
/// Retaining the picked side follows the existing drawing TRIM command.
pub fn apply(
    tile: &PatternTile,
    selected: usize,
    edge_pick: Coordinate,
    source_pick: Coordinate,
    extend: bool,
) -> Result<PatternTile, String> {
    let source = tile
        .elements()
        .get(selected)
        .ok_or("Select geometry first")?;
    if matches!(source, TileElement::Point { .. }) {
        return Err(POINT_CANNOT_BE_TRIMMED_OR_EXTENDED.into());
    }
    let corners = [
        Coordinate::new(0.0, 0.0),
        Coordinate::new(tile.width, 0.0),
        Coordinate::new(tile.width, tile.height),
        Coordinate::new(0.0, tile.height),
    ];
    let edges = (0..4).map(|i| TileElement::Line {
        p0: corners[i],
        p1: corners[(i + 1) % 4],
    });
    let target = tile
        .elements()
        .iter()
        .enumerate()
        .filter(|(i, e)| *i != selected && !matches!(e, TileElement::Point { .. }))
        .map(|(_, e)| e.clone())
        .chain(edges)
        .min_by(|a, b| nearest(a, edge_pick).1.total_cmp(&nearest(b, edge_pick).1))
        .ok_or(CHOOSE_CUTTING_EDGE)?;
    if nearest(&target, edge_pick).1 > tile.width.max(tile.height) * 0.03 {
        return Err(CHOOSE_CUTTING_EDGE_OR_BOUNDARY.into());
    }
    let picked = nearest(source, source_pick).0;
    let (a, b) = if extend {
        if source.endpoints().is_none() {
            return Err(CLOSED_CIRCLE_HAS_NO_ENDPOINT.into());
        }
        let start = picked < 0.5;
        let reach = match source {
            TileElement::Arc {
                start_angle,
                end_angle,
                ..
            } => std::f64::consts::TAU / (end_angle - start_angle).abs(),
            _ => {
                let d = derivative(source, if start { 0.0 } else { 1.0 });
                (2.0 * tile.width.hypot(tile.height) / d.x().hypot(d.y()).max(1e-9))
                    .clamp(2.0, 1024.0)
            }
        };
        let roots = intersections(
            source,
            &target,
            if start { -reach } else { 1.0 },
            if start { 0.0 } else { 1.0 + reach },
        );
        if start {
            (
                roots
                    .into_iter()
                    .filter(|t| *t < -1e-8)
                    .max_by(f64::total_cmp)
                    .ok_or(NO_EXTENSION_REACHES)?,
                1.0,
            )
        } else {
            (
                0.0,
                roots
                    .into_iter()
                    .filter(|t| *t > 1.0 + 1e-8)
                    .min_by(f64::total_cmp)
                    .ok_or(NO_EXTENSION_REACHES)?,
            )
        }
    } else {
        let roots = intersections(source, &target, 0.0, 1.0);
        let cuts: Vec<_> = roots
            .into_iter()
            .filter(|t| *t > 1e-8 && *t < 1.0 - 1e-8)
            .collect();
        if cuts.is_empty() {
            return Err(EDGE_DOES_NOT_CUT.into());
        }
        let a = cuts
            .iter()
            .copied()
            .filter(|t| *t <= picked)
            .max_by(f64::total_cmp)
            .unwrap_or(0.0);
        let b = cuts
            .iter()
            .copied()
            .filter(|t| *t > picked)
            .min_by(f64::total_cmp)
            .unwrap_or(1.0);
        (a, b)
    };
    let changed = span(source, a, b);
    let mut out = PatternTile::new_rectangular(tile.width, tile.height);
    for (i, e) in tile.elements().iter().enumerate() {
        out.try_add(if i == selected {
            changed.clone()
        } else {
            e.clone()
        })
        .map_err(|_| "The edited geometry would cross the repeat boundary".to_string())?;
        out.set_style(i, tile.style(i));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn points_are_ignored_by_trim_and_extend() {
        let mut t = PatternTile::new_square(100.0);
        t.try_add(TileElement::Point {
            at: Coordinate::new(50.0, 50.0),
        })
        .unwrap();
        assert!(
            apply(
                &t,
                0,
                Coordinate::new(100.0, 50.0),
                Coordinate::new(50.0, 50.0),
                true
            )
            .is_err()
        );
        t.try_add(TileElement::Line {
            p0: Coordinate::new(20.0, 50.0),
            p1: Coordinate::new(60.0, 50.0),
        })
        .unwrap();
        // The nearby point must not act as a cutting edge.
        let r = apply(
            &t,
            1,
            Coordinate::new(50.0, 50.0),
            Coordinate::new(60.0, 50.0),
            false,
        );
        assert!(r.is_err());
    }
    #[test]
    fn extend_line_to_repeat_boundary_and_trim_to_geometry() {
        let mut t = PatternTile::new_square(100.0);
        t.try_add(TileElement::Line {
            p0: Coordinate::new(20.0, 50.0),
            p1: Coordinate::new(60.0, 50.0),
        })
        .unwrap();
        t.try_add(TileElement::Line {
            p0: Coordinate::new(40.0, 10.0),
            p1: Coordinate::new(40.0, 90.0),
        })
        .unwrap();
        let extended = apply(
            &t,
            0,
            Coordinate::new(100.0, 50.0),
            Coordinate::new(60.0, 50.0),
            true,
        )
        .unwrap();
        assert!(
            extended.elements()[0]
                .endpoints()
                .unwrap()
                .1
                .distance_to(&Coordinate::new(100.0, 50.0))
                < 1e-9
        );
        let trimmed = apply(
            &t,
            0,
            Coordinate::new(40.0, 50.0),
            Coordinate::new(55.0, 50.0),
            false,
        )
        .unwrap();
        assert!(
            trimmed.elements()[0]
                .endpoints()
                .unwrap()
                .0
                .distance_to(&Coordinate::new(40.0, 50.0))
                < 1e-9
        );
    }
    #[test]
    fn tangent_line_circle_cut_and_native_arc_extension_are_exact() {
        let mut tile = PatternTile::new_square(100.0);
        tile.try_add(TileElement::Line {
            p0: Coordinate::new(10.0, 70.0),
            p1: Coordinate::new(90.0, 70.0),
        })
        .unwrap();
        tile.try_add(TileElement::Arc {
            center: Coordinate::new(50.0, 50.0),
            radius: 20.0,
            start_angle: 0.0,
            end_angle: std::f64::consts::TAU,
        })
        .unwrap();
        let trimmed = apply(
            &tile,
            0,
            Coordinate::new(50.0, 70.0),
            Coordinate::new(80.0, 70.0),
            false,
        )
        .unwrap();
        assert!(
            trimmed.elements()[0]
                .endpoints()
                .unwrap()
                .0
                .distance_to(&Coordinate::new(50.0, 70.0))
                < 1e-8
        );
        let mut tile = PatternTile::new_square(100.0);
        tile.try_add(TileElement::Arc {
            center: Coordinate::new(50.0, 50.0),
            radius: 20.0,
            start_angle: std::f64::consts::FRAC_PI_4,
            end_angle: std::f64::consts::FRAC_PI_2,
        })
        .unwrap();
        tile.try_add(TileElement::Line {
            p0: Coordinate::new(30.0, 10.0),
            p1: Coordinate::new(30.0, 90.0),
        })
        .unwrap();
        let extended = apply(
            &tile,
            0,
            Coordinate::new(30.0, 50.0),
            Coordinate::new(50.0, 70.0),
            true,
        )
        .unwrap();
        assert!(
            matches!(extended.elements()[0],TileElement::Arc{end_angle,..} if (end_angle-std::f64::consts::PI).abs()<1e-8)
        );
    }

    #[test]
    fn cubic_tangent_cut_is_not_lost_between_sampling_points() {
        let mut tile = PatternTile::new_square(100.0);
        tile.try_add(TileElement::Spline {
            control: [
                Coordinate::new(10.0, 25.0),
                Coordinate::new(30.0, 5.0),
                Coordinate::new(70.0, 5.0),
                Coordinate::new(90.0, 25.0),
            ],
        })
        .unwrap();
        tile.try_add(TileElement::Line {
            p0: Coordinate::new(0.0, 10.0),
            p1: Coordinate::new(100.0, 10.0),
        })
        .unwrap();
        let trimmed = apply(
            &tile,
            0,
            Coordinate::new(50.0, 10.0),
            Coordinate::new(85.0, 24.0),
            false,
        )
        .unwrap();
        assert!(
            trimmed.elements()[0]
                .endpoints()
                .unwrap()
                .0
                .distance_to(&Coordinate::new(50.0, 10.0))
                < 1e-8
        );
    }

    #[test]
    fn trimming_cubic_retains_native_polynomial_and_style() {
        let mut t = PatternTile::new_square(100.0);
        let original = TileElement::Spline {
            control: [
                Coordinate::new(10.0, 30.0),
                Coordinate::new(30.0, 60.0),
                Coordinate::new(70.0, 60.0),
                Coordinate::new(90.0, 30.0),
            ],
        };
        t.try_add(original.clone()).unwrap();
        t.try_add(TileElement::Line {
            p0: Coordinate::new(50.0, 0.0),
            p1: Coordinate::new(50.0, 100.0),
        })
        .unwrap();
        let result = apply(
            &t,
            0,
            Coordinate::new(50.0, 50.0),
            Coordinate::new(80.0, 40.0),
            false,
        )
        .unwrap();
        assert!(matches!(result.elements()[0], TileElement::Spline { .. }));
        for i in 0..=10 {
            let u = i as f64 / 10.0;
            assert!(at(&original, 0.5 + 0.5 * u).distance_to(&at(&result.elements()[0], u)) < 1e-7);
        }
    }

    #[test]
    fn full_circle_trim_wraps_the_seam_and_needs_two_cuts() {
        let circle = TileElement::Arc {
            center: Coordinate::new(50.0, 50.0),
            radius: 20.0,
            start_angle: 0.0,
            end_angle: std::f64::consts::TAU,
        };
        let mut tile = PatternTile::new_square(100.0);
        tile.try_add(circle.clone()).unwrap();
        tile.try_add(TileElement::Line {
            p0: Coordinate::new(10.0, 50.0),
            p1: Coordinate::new(90.0, 50.0),
        })
        .unwrap();
        // Pick the bottom half: the kept top half crosses the 0 degree seam.
        let (trimmed, removed) = trim_result(&tile, 0, &[1], Coordinate::new(50.0, 30.0)).unwrap();
        assert!(removed.is_some());
        let arcs: Vec<_> = trimmed
            .elements()
            .iter()
            .filter_map(|element| match element {
                TileElement::Arc { .. } => Some(element),
                _ => None,
            })
            .collect();
        assert_eq!(arcs.len(), 1, "one remaining piece");
        let (a, b) = arcs[0].endpoints().unwrap();
        assert!(
            a.distance_to(&Coordinate::new(70.0, 50.0)) < 1e-6
                && b.distance_to(&Coordinate::new(30.0, 50.0)) < 1e-6,
            "{a:?} {b:?}"
        );
        assert!(arcs[0].endpoints().is_some());

        // A tangent line touches the circle once and trims nothing.
        let mut tile = PatternTile::new_square(100.0);
        tile.try_add(circle).unwrap();
        tile.try_add(TileElement::Line {
            p0: Coordinate::new(70.0, 10.0),
            p1: Coordinate::new(70.0, 90.0),
        })
        .unwrap();
        let before = tile.clone();
        let (unchanged, removed) =
            trim_result(&tile, 0, &[1], Coordinate::new(50.0, 70.0)).unwrap();
        assert!(removed.is_none());
        assert_eq!(unchanged, before);
    }

    #[test]
    fn arc_extend_stops_short_of_one_turn_and_ignores_arc_crossings_one_turn_away() {
        let quarter = TileElement::Arc {
            center: Coordinate::new(50.0, 50.0),
            radius: 20.0,
            start_angle: 0.0,
            end_angle: std::f64::consts::FRAC_PI_2,
        };
        // This segment crosses the quarter arc at 45 degrees, so extending
        // backward one full turn would reach it again.
        let mut tile = PatternTile::new_square(100.0);
        tile.try_add(quarter).unwrap();
        tile.try_add(TileElement::Line {
            p0: Coordinate::new(50.0, 50.0),
            p1: Coordinate::new(71.0, 71.0),
        })
        .unwrap();
        assert!(
            extend_result(&tile, 0, &[1], Coordinate::new(70.0, 50.0)).is_err(),
            "an arc crossing one turn away is not an extension"
        );
        // A real crossing just beyond the start extends to it instead.
        tile.try_add(TileElement::Line {
            p0: Coordinate::new(50.0, 50.0),
            p1: Coordinate::new(70.0, 30.0),
        })
        .unwrap();
        let (extended, added) =
            extend_result(&tile, 0, &[1, 2], Coordinate::new(70.0, 50.0)).unwrap();
        assert!(added.is_some());
        let TileElement::Arc {
            start_angle,
            end_angle,
            ..
        } = extended.elements()[0].clone()
        else {
            panic!("expected the extended arc");
        };
        assert!((start_angle - (-std::f64::consts::FRAC_PI_4)).abs() < 1e-5);
        assert!((end_angle - std::f64::consts::FRAC_PI_2).abs() < 1e-5);
        assert!(end_angle - start_angle <= std::f64::consts::TAU + 1e-6);
    }
}
