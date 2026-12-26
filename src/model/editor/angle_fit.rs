//! Moves drawn lines by the smallest amount that makes each one repeat.
//!
//! `angle_snap::validate_exportable` finds the lines a hatch cannot repeat.
//! This module repairs them. Lines that share an end move together, so a
//! joint stays a joint; that is why the lines cannot simply be turned one at
//! a time. It also answers the opposite question, which tile shape would
//! make a wanted angle exact, for a host that offers "keep my angle".
//!
//! **Method.** Once every line has an angle to aim for, "this line runs at
//! that angle", "this end stays on that line", and "this point stays on the
//! tile edge" are all linear in the moves of the points. The smallest total
//! move that meets them has one answer, found by projection. The search is
//! only over which of its nearest repeating angles each line aims for, and
//! keeps the choice whose farthest point moves least. "Smallest" counts an end
//! that touches nothing as nearly free, so a line turns about the end that is
//! joined, or about its start when neither is.
//!
//! **Fallback.** Any two points on a 12 by 12 grid of the tile are at most 12
//! steps apart each way, so the line between them always repeats
//! (`EXPORTABLE_MAX_K` is 12). When the projection finds nothing usable, the
//! joined points go to that grid.

use super::angle_snap::{exportable_directions, is_exportable_direction, validate_exportable};
use super::convert::{EXPORTABLE_MAX_K, commensurate_lattice_vector};
use super::tile::{PatternTile, TileElement};
use crate::model::Coordinate;
use std::f64::consts::PI;

/// Ends closer than this are one joint, in mm. Snapped ends agree to float
/// noise; this is far above that and far below anything drawn on purpose.
const JOIN_MM: f64 = 1e-4;
/// How far a curve's own samples may stray from it, in mm.
const CURVE_SAMPLE_MM: f64 = 1e-3;
/// Angles a line may aim for, nearest first.
const PICKS: usize = 8;
/// Every combination of picks is tried up to this many, then one line at a
/// time is improved. Keeps the work bounded on a crowded tile.
const MAX_COMBINATIONS: usize = 600;
/// Rounds of one-at-a-time improvement on a crowded tile.
const MAX_ROUNDS: usize = 4;
/// Rough number of multiplications one group may cost. One projection grows
/// with the cube of the group's size, so a large group gets fewer tries. The
/// first try, each line's nearest angle, is always made.
const MAX_WORK: usize = 40_000_000;
/// Joined groups with more points than this go straight to the grid.
const MAX_POINTS: usize = 300;
/// A line may not shrink below this share of its length.
const MIN_LENGTH_SHARE: f64 = 0.25;
/// How much more readily an end that touches nothing moves than a joined one.
/// Large enough that the joined end stays where it was put, to within float
/// noise a person could never see.
const LOOSE_END_EASE: f64 = 1000.0;
/// How closely a tile shape must meet a wanted angle, in radians.
const EXACT_RAD: f64 = 1e-9;

/// One line that [`fit_to_repeat`] turned. Angles are radians in `[0, PI)`.
#[derive(Clone, Debug, PartialEq)]
pub struct LineTurn {
    /// Index into `PatternTile::elements()`, the same before and after.
    pub index: usize,
    pub old_angle: f64,
    pub new_angle: f64,
}

/// What [`fit_to_repeat`] found.
#[derive(Clone, Debug, PartialEq)]
pub enum RepeatFit {
    /// Every line repeats already.
    AlreadyFits,
    /// `tile` is the same drawing with the points moved: the same elements in
    /// the same order, with the same styles.
    Fitted {
        tile: PatternTile,
        /// Every line whose angle changed, including one that repeated before
        /// and turned to keep a joint.
        turns: Vec<LineTurn>,
        /// The farthest any point moved, in mm.
        farthest_mm: f64,
    },
    /// These lines cannot be repaired without breaking a joint. Indices into
    /// `PatternTile::elements()`.
    CannotFit { lines: Vec<usize> },
}

/// A tile size that makes a set of angles exact.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TileShape {
    pub width: f64,
    pub height: f64,
}

fn angle_of(a: Coordinate, b: Coordinate) -> f64 {
    let angle = (b.y() - a.y()).atan2(b.x() - a.x()).rem_euclid(PI);
    if PI - angle < 1e-12 { 0.0 } else { angle }
}

fn angle_gap(a: f64, b: f64) -> f64 {
    let d = (a - b).rem_euclid(PI);
    d.min(PI - d)
}

/// Distance from `p` to the segment `a`-`b`, and how far along it (0 to 1).
fn to_segment(p: Coordinate, a: Coordinate, b: Coordinate) -> (f64, f64) {
    let (dx, dy) = (b.x() - a.x(), b.y() - a.y());
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 {
        (((p.x() - a.x()) * dx + (p.y() - a.y()) * dy) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let on = Coordinate::new(a.x() + t * dx, a.y() + t * dy);
    (p.distance_to(&on), t)
}

/// Whether `p` lies on the segment, clear of both of its ends.
fn inside_segment(p: Coordinate, a: Coordinate, b: Coordinate) -> bool {
    to_segment(p, a, b).0 <= JOIN_MM && p.distance_to(&a) > JOIN_MM && p.distance_to(&b) > JOIN_MM
}

/// A drawn line, by the joints it runs between.
struct Edge {
    element: usize,
    a: usize,
    b: usize,
}

/// The drawing as joints and lines.
struct Joints {
    points: Vec<Coordinate>,
    /// Held by a curve or a dot, which do not move.
    held: Vec<bool>,
    edges: Vec<Edge>,
    /// `(point, edge)`: this joint lies partway along that line.
    on_edge: Vec<(usize, usize)>,
    /// `(edge, spot)`: that line passes through this fixed spot, where a
    /// curve ends on it.
    through: Vec<(usize, Coordinate)>,
    /// Pairs on opposite tile edges that are one point of the repeat.
    /// `true`: left and right, which share a height. `false`: bottom and top.
    twins: Vec<(usize, usize, bool)>,
}

/// `p` and the same point of the repeat on the opposite edges.
fn with_mirrors(p: Coordinate, width: f64, height: f64) -> Vec<Coordinate> {
    let both = |v: f64, size: f64| {
        if v.abs() <= JOIN_MM {
            vec![v, size]
        } else if (v - size).abs() <= JOIN_MM {
            vec![v, 0.0]
        } else {
            vec![v]
        }
    };
    let ys = both(p.y(), height);
    both(p.x(), width)
        .into_iter()
        .flat_map(|x| ys.iter().map(move |y| Coordinate::new(x, *y)))
        .collect()
}

impl Joints {
    fn new(tile: &PatternTile) -> Self {
        let (width, height) = (tile.width, tile.height);
        let mut points: Vec<Coordinate> = Vec::new();
        let mut edges = Vec::new();
        for (element, el) in tile.elements().iter().enumerate() {
            let TileElement::Line { p0, p1 } = el else {
                continue;
            };
            if p0.distance_to(p1) <= JOIN_MM {
                continue;
            }
            let mut joint = |p: Coordinate| {
                points
                    .iter()
                    .position(|q| q.distance_to(&p) <= JOIN_MM)
                    .unwrap_or_else(|| {
                        points.push(p);
                        points.len() - 1
                    })
            };
            let (a, b) = (joint(*p0), joint(*p1));
            edges.push(Edge { element, a, b });
        }

        let mut held = vec![false; points.len()];
        let mut through = Vec::new();
        for el in tile.elements() {
            // Spots of this element that a line may be joined to.
            let mut spots = Vec::new();
            match el {
                TileElement::Line { .. } => continue,
                TileElement::Point { at } => spots.push(*at),
                TileElement::Arc { center, .. } => spots.push(*center),
                TileElement::Spline { .. } | TileElement::Sketch { .. } => {}
            }
            if let Some((p0, p1)) = el.endpoints() {
                spots.extend([p0, p1]);
            }
            let spots: Vec<_> = spots
                .into_iter()
                .flat_map(|p| with_mirrors(p, width, height))
                .collect();
            let body = el.stroke_points(CURVE_SAMPLE_MM);
            for (i, p) in points.iter().enumerate() {
                held[i] |= spots.iter().any(|s| s.distance_to(p) <= JOIN_MM)
                    || body
                        .windows(2)
                        .any(|w| to_segment(*p, w[0], w[1]).0 <= 2.0 * CURVE_SAMPLE_MM);
            }
            for (e, edge) in edges.iter().enumerate() {
                for s in &spots {
                    if inside_segment(*s, points[edge.a], points[edge.b]) {
                        through.push((e, *s));
                    }
                }
            }
        }

        let mut on_edge = Vec::new();
        let mut twins = Vec::new();
        for (i, p) in points.iter().enumerate() {
            for (e, edge) in edges.iter().enumerate() {
                if inside_segment(*p, points[edge.a], points[edge.b]) {
                    on_edge.push((i, e));
                }
            }
            for (j, q) in points.iter().enumerate() {
                if p.x().abs() <= JOIN_MM
                    && (q.x() - width).abs() <= JOIN_MM
                    && (p.y() - q.y()).abs() <= JOIN_MM
                {
                    twins.push((i, j, true));
                }
                if p.y().abs() <= JOIN_MM
                    && (q.y() - height).abs() <= JOIN_MM
                    && (p.x() - q.x()).abs() <= JOIN_MM
                {
                    twins.push((i, j, false));
                }
            }
        }
        Self {
            points,
            held,
            edges,
            on_edge,
            through,
            twins,
        }
    }

    /// Whether nothing but its own line touches this point.
    fn is_loose(&self, point: usize) -> bool {
        !self.held[point]
            && self
                .edges
                .iter()
                .filter(|e| e.a == point || e.b == point)
                .count()
                == 1
            && !self.on_edge.iter().any(|(p, _)| *p == point)
            && !self.twins.iter().any(|(a, b, _)| *a == point || *b == point)
    }

    fn ease(&self, point: usize) -> f64 {
        // With both ends loose, the start stays and the end moves.
        let start_of_loose_line = self
            .edges
            .iter()
            .any(|e| e.a == point && self.is_loose(e.b));
        if self.is_loose(point) && !start_of_loose_line {
            LOOSE_END_EASE
        } else {
            1.0
        }
    }

    /// A group number for each point. Points that affect each other share one.
    fn groups(&self) -> Vec<usize> {
        let mut group: Vec<usize> = (0..self.points.len()).collect();
        let mut merge = |a: usize, b: usize| {
            let (from, to) = (group[a], group[b]);
            if from != to {
                for g in &mut group {
                    if *g == from {
                        *g = to;
                    }
                }
            }
        };
        for e in &self.edges {
            merge(e.a, e.b);
        }
        for &(p, e) in &self.on_edge {
            merge(p, self.edges[e].a);
        }
        for &(a, b, _) in &self.twins {
            merge(a, b);
        }
        group
    }
}

/// One linear condition on the moves: the coefficients, then the target.
type Row = (Vec<f64>, f64);

/// Adds `row` to `basis` (kept orthonormal). `false` when it contradicts the
/// rows already there; a row that only repeats them is dropped.
fn add_row(basis: &mut Vec<Row>, row: Row) -> bool {
    let (mut v, mut target) = row;
    let size = v.iter().map(|x| x * x).sum::<f64>().sqrt();
    // Twice: once leaves rounding behind when rows are nearly parallel.
    for _ in 0..2 {
        for (b, t) in basis.iter() {
            let dot: f64 = v.iter().zip(b).map(|(x, y)| x * y).sum();
            v.iter_mut().zip(b).for_each(|(x, y)| *x -= dot * y);
            target -= dot * t;
        }
    }
    let left = v.iter().map(|x| x * x).sum::<f64>().sqrt();
    if left <= 1e-9 * size.max(1.0) {
        return target.abs() <= 1e-7;
    }
    v.iter_mut().for_each(|x| *x /= left);
    basis.push((v, target / left));
    true
}

/// One joined group with at least one line that does not repeat.
struct Group<'a> {
    joints: &'a Joints,
    width: f64,
    height: f64,
    points: Vec<usize>,
    edges: Vec<usize>,
    /// How readily each point moves: 1, or `LOOSE_END_EASE`.
    ease: Vec<f64>,
    /// The conditions that hold whatever angles are picked.
    fixed: Vec<Row>,
}

impl<'a> Group<'a> {
    fn new(joints: &'a Joints, tile: &PatternTile, points: Vec<usize>) -> Self {
        let edges = (0..joints.edges.len())
            .filter(|e| points.contains(&joints.edges[*e].a))
            .collect();
        let ease = points.iter().map(|p| joints.ease(*p)).collect();
        let mut group = Self {
            joints,
            ease,
            width: tile.width,
            height: tile.height,
            points,
            edges,
            fixed: Vec::new(),
        };
        let mut fixed = Vec::new();
        for (slot, &p) in group.points.iter().enumerate() {
            let at = joints.points[p];
            let on = |v: f64, size: f64| v.abs() <= JOIN_MM || (v - size).abs() <= JOIN_MM;
            for (axis, stays) in [on(at.x(), tile.width), on(at.y(), tile.height)]
                .into_iter()
                .enumerate()
            {
                if stays || joints.held[p] {
                    let mut v = group.empty_row();
                    v[2 * slot + axis] = 1.0;
                    // Homogeneous rows never contradict each other.
                    add_row(&mut fixed, (v, 0.0));
                }
            }
        }
        for &(a, b, share_height) in &joints.twins {
            if let (Some(a), Some(b)) = (group.slot(a), group.slot(b)) {
                let axis = usize::from(share_height);
                let mut v = group.empty_row();
                v[2 * a + axis] = 1.0;
                v[2 * b + axis] = -1.0;
                add_row(&mut fixed, (v, 0.0));
            }
        }
        group.fixed = fixed;
        group
    }

    fn slot(&self, point: usize) -> Option<usize> {
        self.points.iter().position(|p| *p == point)
    }

    fn empty_row(&self) -> Vec<f64> {
        vec![0.0; 2 * self.points.len()]
    }

    /// "The step from point `from` to point `to` runs at `angle`." `from` may
    /// be a fixed spot instead.
    fn along(&self, from: Result<usize, Coordinate>, to: usize, angle: f64) -> Row {
        let normal = (-angle.sin(), angle.cos());
        let mut v = self.empty_row();
        let start = match from {
            Ok(p) => {
                if let Some(s) = self.slot(p) {
                    v[2 * s] -= normal.0;
                    v[2 * s + 1] -= normal.1;
                }
                self.joints.points[p]
            }
            Err(spot) => spot,
        };
        if let Some(s) = self.slot(to) {
            v[2 * s] += normal.0;
            v[2 * s + 1] += normal.1;
        }
        let end = self.joints.points[to];
        let off = (end.x() - start.x()) * normal.0 + (end.y() - start.y()) * normal.1;
        (v, -off)
    }

    /// Between moves in mm and the units their size is judged in. The fixed
    /// conditions need none: each is about one point, or about twins, which
    /// are never loose.
    fn apply_ease(&self, v: &mut [f64]) {
        for (pair, ease) in v.chunks_mut(2).zip(&self.ease) {
            pair.iter_mut().for_each(|x| *x *= ease);
        }
    }

    /// The smallest moves that put each edge at its angle, as new positions.
    fn solve(&self, angles: &[f64]) -> Option<Vec<Coordinate>> {
        let mut basis = self.fixed.clone();
        for (&e, &angle) in self.edges.iter().zip(angles) {
            let edge = &self.joints.edges[e];
            let mut rows = vec![self.along(Ok(edge.a), edge.b, angle)];
            rows.extend(
                self.joints
                    .on_edge
                    .iter()
                    .filter(|(_, on)| *on == e)
                    .map(|(p, _)| self.along(Ok(edge.a), *p, angle)),
            );
            rows.extend(
                self.joints
                    .through
                    .iter()
                    .filter(|(on, _)| *on == e)
                    .map(|(_, spot)| self.along(Err(*spot), edge.a, angle)),
            );
            for (mut v, target) in rows {
                self.apply_ease(&mut v);
                if !add_row(&mut basis, (v, target)) {
                    return None;
                }
            }
        }
        let mut moves = self.empty_row();
        for (v, target) in &basis {
            moves.iter_mut().zip(v).for_each(|(m, x)| *m += target * x);
        }
        self.apply_ease(&mut moves);
        let moved: Vec<_> = self
            .points
            .iter()
            .enumerate()
            .map(|(i, &p)| {
                let at = self.joints.points[p];
                Coordinate::new(at.x() + moves[2 * i], at.y() + moves[2 * i + 1])
            })
            .collect();
        self.usable(&moved).then_some(moved)
    }

    /// The joined points on the 12 by 12 grid, when nothing holds them.
    fn on_grid(&self) -> Option<Vec<Coordinate>> {
        let steps = f64::from(EXPORTABLE_MAX_K);
        let to_grid = |v: f64, size: f64| (v / size * steps).round() / steps * size;
        let moved: Vec<_> = self
            .points
            .iter()
            .map(|&p| {
                let at = self.joints.points[p];
                if self.joints.held[p] {
                    at
                } else {
                    Coordinate::new(to_grid(at.x(), self.width), to_grid(at.y(), self.height))
                }
            })
            .collect();
        self.usable(&moved).then_some(moved)
    }

    /// Every line repeats, points the way it did, keeps its joints, and stays
    /// in the tile.
    fn usable(&self, moved: &[Coordinate]) -> bool {
        let inside = moved.iter().all(|p| {
            (-1e-7..=self.width + 1e-7).contains(&p.x())
                && (-1e-7..=self.height + 1e-7).contains(&p.y())
        });
        let now = |p: usize| self.slot(p).map(|s| moved[s]);
        inside
            && self.edges.iter().all(|&e| {
                let edge = &self.joints.edges[e];
                let (Some(a), Some(b)) = (now(edge.a), now(edge.b)) else {
                    return false;
                };
                let (was_a, was_b) = (self.joints.points[edge.a], self.joints.points[edge.b]);
                let (new, old) = (
                    (b.x() - a.x(), b.y() - a.y()),
                    (was_b.x() - was_a.x(), was_b.y() - was_a.y()),
                );
                let joined = |p: Coordinate| to_segment(p, a, b).0 <= JOIN_MM;
                new.0 * old.0 + new.1 * old.1 > 0.0
                    && new.0.hypot(new.1) >= MIN_LENGTH_SHARE * old.0.hypot(old.1)
                    && is_exportable_direction(new, self.width, self.height)
                    && self
                        .joints
                        .on_edge
                        .iter()
                        .filter(|(_, on)| *on == e)
                        .all(|(p, _)| now(*p).is_some_and(joined))
                    && self
                        .joints
                        .through
                        .iter()
                        .filter(|(on, _)| *on == e)
                        .all(|(_, spot)| joined(*spot))
            })
    }

    fn farthest(&self, moved: &[Coordinate]) -> f64 {
        self.points
            .iter()
            .zip(moved)
            .map(|(&p, m)| self.joints.points[p].distance_to(m))
            .fold(0.0, f64::max)
    }

    /// The best new positions, or `None` when nothing works.
    fn fit(&self, repeating: &[f64]) -> Option<Vec<Coordinate>> {
        if self.points.len() > MAX_POINTS {
            return self.on_grid();
        }
        // What each edge may aim for. One that repeats already keeps its angle.
        let picks: Vec<Vec<f64>> = self
            .edges
            .iter()
            .map(|&e| {
                let edge = &self.joints.edges[e];
                let (a, b) = (self.joints.points[edge.a], self.joints.points[edge.b]);
                let angle = angle_of(a, b);
                // The whole step, not a unit one: `validate_exportable` asks
                // it that way, and is stricter with longer lines.
                let along = (b.x() - a.x(), b.y() - a.y());
                if is_exportable_direction(along, self.width, self.height) {
                    return vec![angle];
                }
                let mut near = repeating.to_vec();
                near.sort_by(|x, y| angle_gap(*x, angle).total_cmp(&angle_gap(*y, angle)));
                near.truncate(PICKS);
                near
            })
            .collect();
        let mut tries = (MAX_WORK / (4 * self.points.len().pow(3)).max(1)).max(1);
        let mut best: Option<(f64, Vec<usize>, Vec<Coordinate>)> = None;
        let mut try_picks = |chosen: &[usize]| -> Option<Vec<usize>> {
            let angles: Vec<f64> = picks.iter().zip(chosen).map(|(p, c)| p[*c]).collect();
            let left = tries > 0;
            tries = tries.saturating_sub(1);
            if let Some(moved) = left.then(|| self.solve(&angles)).flatten() {
                let far = self.farthest(&moved);
                if best.as_ref().is_none_or(|b| far < b.0 - 1e-12) {
                    best = Some((far, chosen.to_vec(), moved));
                }
            }
            best.as_ref().map(|b| b.1.clone())
        };
        let combinations = picks
            .iter()
            .try_fold(1usize, |n, p| n.checked_mul(p.len()))
            .filter(|n| *n <= MAX_COMBINATIONS);
        if let Some(count) = combinations {
            for mut n in 0..count {
                let chosen: Vec<usize> = picks
                    .iter()
                    .map(|p| {
                        let c = n % p.len();
                        n /= p.len();
                        c
                    })
                    .collect();
                try_picks(&chosen);
            }
        } else {
            let mut chosen = vec![0; picks.len()];
            try_picks(&chosen);
            for _ in 0..MAX_ROUNDS {
                let before = chosen.clone();
                for i in 0..picks.len() {
                    for c in 0..picks[i].len() {
                        let mut next = chosen.clone();
                        next[i] = c;
                        try_picks(&next);
                    }
                    if let Some(b) = try_picks(&chosen) {
                        chosen = b;
                    }
                }
                if chosen == before {
                    break;
                }
            }
        }
        best.map(|b| b.2).or_else(|| self.on_grid())
    }
}

fn unit(d: (f64, f64)) -> (f64, f64) {
    let length = d.0.hypot(d.1);
    (d.0 / length, d.1 / length)
}

/// Moves the ends of lines by the smallest amount found that makes every line
/// repeat on this tile, keeping what is joined joined. `tile` is not changed.
///
/// Curves and dots stay where they are, and hold a line end that touches
/// them. A point on a tile edge stays on that edge, and moves together with
/// the same point on the opposite edge. Groups in which every line repeats
/// already are left exactly as they are.
pub fn fit_to_repeat(tile: &PatternTile) -> RepeatFit {
    fit_lines_to_repeat(tile, &validate_exportable(tile, tile.width, tile.height))
}

/// [`fit_to_repeat`] for some of the lines, named by their indices into
/// `PatternTile::elements()`: for a host that repairs what the person just
/// drew, and leaves alone what they chose to keep.
///
/// Lines that are joined can only move together. So a line that is joined to
/// another one that cannot repeat, and is not in `lines`, stays as it is.
/// `AlreadyFits` then means that there was nothing to move.
pub fn fit_lines_to_repeat(tile: &PatternTile, lines: &[usize]) -> RepeatFit {
    let mut red = validate_exportable(tile, tile.width, tile.height);
    if red.iter().any(|r| !lines.contains(r)) {
        let joints = Joints::new(tile);
        let groups = joints.groups();
        let group_of = |line: usize| {
            let edge = joints.edges.iter().find(|e| e.element == line)?;
            Some(groups[edge.a])
        };
        let kept: Vec<_> = red
            .iter()
            .filter(|r| !lines.contains(r))
            .filter_map(|r| group_of(*r))
            .collect();
        red.retain(|r| lines.contains(r) && group_of(*r).is_none_or(|g| !kept.contains(&g)));
    }
    if red.is_empty() {
        return RepeatFit::AlreadyFits;
    }
    let joints = Joints::new(tile);
    let groups = joints.groups();
    let repeating = exportable_directions(tile.width, tile.height);
    let mut points = joints.points.clone();
    let mut touched = vec![false; points.len()];
    // A red line too short to have two joints is in no group.
    let mut failed: Vec<usize> = red
        .iter()
        .copied()
        .filter(|r| !joints.edges.iter().any(|e| e.element == *r))
        .collect();
    let mut wanted: Vec<usize> = joints
        .edges
        .iter()
        .filter(|e| red.contains(&e.element))
        .map(|e| groups[e.a])
        .collect();
    wanted.sort_unstable();
    wanted.dedup();
    for g in wanted {
        let members: Vec<usize> = (0..points.len()).filter(|p| groups[*p] == g).collect();
        let group = Group::new(&joints, tile, members);
        match group.fit(&repeating) {
            Some(moved) => {
                for (&p, at) in group.points.iter().zip(moved) {
                    points[p] = at;
                    touched[p] = true;
                }
            }
            None => failed.extend(
                group
                    .edges
                    .iter()
                    .map(|e| joints.edges[*e].element)
                    .filter(|e| red.contains(e)),
            ),
        }
    }
    failed.sort_unstable();
    if !failed.is_empty() {
        return RepeatFit::CannotFit { lines: failed };
    }

    let mut fitted = PatternTile::new_rectangular(tile.width, tile.height);
    let mut turns = Vec::new();
    for (index, el) in tile.elements().iter().enumerate() {
        let edge = joints
            .edges
            .iter()
            .find(|e| e.element == index && touched[e.a]);
        let new = match (edge, el) {
            (Some(edge), TileElement::Line { p0, p1 }) => {
                let (a, b) = (points[edge.a], points[edge.b]);
                let (old_angle, new_angle) = (angle_of(*p0, *p1), angle_of(a, b));
                if angle_gap(old_angle, new_angle) > 1e-9 {
                    turns.push(LineTurn {
                        index,
                        old_angle,
                        new_angle,
                    });
                }
                TileElement::Line { p0: a, p1: b }
            }
            _ => el.clone(),
        };
        if fitted.try_add(new).is_err() {
            // Every moved point was checked, so this is an element that was
            // already outside. Leave the drawing alone.
            return RepeatFit::CannotFit { lines: red };
        }
        fitted.set_style(index, tile.style(index));
    }
    let farthest_mm = joints
        .points
        .iter()
        .zip(&points)
        .map(|(a, b)| a.distance_to(b))
        .fold(0.0, f64::max);
    RepeatFit::Fitted {
        tile: fitted,
        turns,
        farthest_mm,
    }
}

/// How a line that repeats does it: `(over, up)`, whole tiles across and up
/// before it is back at the same spot of the tile. `up` is never negative,
/// and `over` is negative for a line that leans left. `None` when the
/// direction does not repeat on this tile.
pub fn repeat_steps(direction: (f64, f64), width: f64, height: f64) -> Option<(i32, i32)> {
    if direction.0.hypot(direction.1) < 1e-12 {
        return None;
    }
    let v = commensurate_lattice_vector(unit(direction), width, height, EXPORTABLE_MAX_K)?;
    let (over, up) = ((v.0 / width).round() as i32, (v.1 / height).round() as i32);
    Some(if up < 0 || (up == 0 && over < 0) {
        (-over, -up)
    } else {
        (over, up)
    })
}

/// The tile shapes, `width` kept, on which every one of `angles` (radians)
/// repeats exactly. The first is the nearest to the present shape. Empty when
/// no tile holds them all, as with 15 and 75 degrees.
///
/// Level and upright angles repeat on any tile, so on their own they give the
/// present shape back.
pub fn tile_shapes_for_angles(width: f64, height: f64, angles: &[f64]) -> Vec<TileShape> {
    let slanted: Vec<f64> = angles
        .iter()
        .copied()
        .filter(|a| angle_gap(*a, 0.0) > EXACT_RAD && angle_gap(*a, PI / 2.0) > EXACT_RAD)
        .collect();
    let Some(first) = slanted.first() else {
        return vec![TileShape { width, height }];
    };
    let slope = first.tan().abs();
    // The angle's distance from the nearest one this tile height repeats.
    let miss = |angle: f64, h: f64| {
        let mut least = f64::INFINITY;
        for over in 1..=EXPORTABLE_MAX_K {
            for up in 1..=EXPORTABLE_MAX_K {
                let a = (f64::from(up) * h).atan2(f64::from(over) * width);
                least = least.min((a - angle.tan().abs().atan()).abs());
            }
        }
        least
    };
    let mut heights: Vec<f64> = (1..=EXPORTABLE_MAX_K)
        .flat_map(|over| (1..=EXPORTABLE_MAX_K).map(move |up| (over, up)))
        .map(|(over, up)| slope * width * f64::from(over) / f64::from(up))
        .filter(|h| slanted.iter().all(|a| miss(*a, *h) <= EXACT_RAD))
        .collect();
    let change = |h: f64| (h / height).ln().abs();
    heights.sort_by(|a, b| change(*a).total_cmp(&change(*b)));
    heights.dedup_by(|a, b| (*a / *b - 1.0).abs() < 1e-9);
    heights
        .into_iter()
        .map(|height| TileShape { width, height })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::editor::{
        DEFAULT_CHORD_TOLERANCE_MM, parse_pat_text, pattern_contains_point,
        pattern_def_to_pat_text, tile_from_fill_pattern_def, to_fill_pattern_def,
    };

    type Seg = ((f64, f64), (f64, f64));

    fn tile_of(width: f64, height: f64, lines: &[Seg]) -> PatternTile {
        let mut tile = PatternTile::new_rectangular(width, height);
        for (a, b) in lines {
            tile.try_add(TileElement::Line {
                p0: Coordinate::new(a.0, a.1),
                p1: Coordinate::new(b.0, b.1),
            })
            .unwrap();
        }
        tile
    }

    fn ends(tile: &PatternTile, index: usize) -> (Coordinate, Coordinate) {
        tile.elements()[index].endpoints().unwrap()
    }

    fn fitted(tile: &PatternTile) -> (PatternTile, Vec<LineTurn>, f64) {
        match fit_to_repeat(tile) {
            RepeatFit::Fitted {
                tile: new,
                turns,
                farthest_mm,
            } => {
                assert!(validate_exportable(&new, new.width, new.height).is_empty());
                assert_eq!(new.elements().len(), tile.elements().len());
                (new, turns, farthest_mm)
            }
            other => panic!("expected a fit, got {other:?}"),
        }
    }

    /// Writes the tile as `.pat` text, reads it back, and checks that every
    /// line is there, in this tile and in copies of it. Returns what was read.
    fn assert_saved_pattern_draws(tile: &PatternTile) -> crate::model::fill::FillPatternDef {
        let def = to_fill_pattern_def(tile, DEFAULT_CHORD_TOLERANCE_MM);
        let read = parse_pat_text(&pattern_def_to_pat_text("FIT", "", &def, None));
        assert!(read.warnings.is_empty(), "{:?}", read.warnings);
        let def = read.patterns[0].def.clone();
        for el in tile.elements() {
            let (a, b) = el.endpoints().unwrap();
            for t in [0.02, 0.5, 0.98] {
                for (across, up) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (-3.0, 5.0)] {
                    let p = Coordinate::new(
                        a.x() + t * (b.x() - a.x()) + across * tile.width,
                        a.y() + t * (b.y() - a.y()) + up * tile.height,
                    );
                    assert!(pattern_contains_point(&def, p, 0.01), "{p:?} in {tile:?}");
                }
            }
        }
        def
    }

    /// Two uprights and three slanted lines that meet at a free point.
    fn three_slants() -> PatternTile {
        let (w, h) = (100.0, 178.0);
        let p = (36.6, 0.42 * h);
        tile_of(
            w,
            h,
            &[
                ((18.0, 0.0), (18.0, h)),
                ((82.2, 0.0), (82.2, h)),
                ((18.0, h), p),
                ((82.2, h), p),
                ((18.0, 0.0), p),
            ],
        )
    }

    #[test]
    fn three_slanted_lines_that_share_a_free_point_fit_with_a_move_too_small_to_see() {
        let tile = three_slants();
        assert_eq!(validate_exportable(&tile, 100.0, 178.0), vec![2, 3, 4]);
        let (new, turns, far) = fitted(&tile);
        assert!(far < 1.0, "moved {far} mm on a 100 mm tile");
        assert_eq!(
            turns.iter().map(|t| t.index).collect::<Vec<_>>(),
            vec![2, 3, 4]
        );
        let meet = ends(&new, 2).1;
        assert_eq!(ends(&new, 3).1, meet);
        assert_eq!(ends(&new, 4).1, meet);
        // Each slanted line still ends where its upright does.
        assert_eq!(ends(&new, 0).1, ends(&new, 2).0);
        assert_eq!(ends(&new, 1).1, ends(&new, 3).0);
        assert_eq!(ends(&new, 0).0, ends(&new, 4).0);
        // The uprights are still upright, on both tile edges.
        for i in [0, 1] {
            let (a, b) = ends(&new, i);
            assert!((a.x() - b.x()).abs() < 1e-9);
            assert!(a.y().abs() < 1e-9 && (b.y() - 178.0).abs() < 1e-9);
        }
        // Saved, it draws every line, and it opens for editing again.
        let again = tile_from_fill_pattern_def(&assert_saved_pattern_draws(&new)).unwrap();
        assert!((again.width - 100.0).abs() < 1e-3 && (again.height - 178.0).abs() < 1e-3);
    }

    #[test]
    fn a_tile_that_repeats_already_is_left_alone() {
        let tile = tile_of(100.0, 100.0, &[((10.0, 10.0), (60.0, 60.0))]);
        assert_eq!(fit_to_repeat(&tile), RepeatFit::AlreadyFits);
        assert_eq!(
            fit_to_repeat(&PatternTile::new_square(10.0)),
            RepeatFit::AlreadyFits
        );
    }

    #[test]
    fn thirty_degrees_on_a_square_tile_becomes_seven_over_and_four_up() {
        let (sin, cos) = 30f64.to_radians().sin_cos();
        let tile = tile_of(
            100.0,
            100.0,
            &[((10.0, 10.0), (10.0 + 80.0 * cos, 10.0 + 80.0 * sin))],
        );
        let (new, turns, _) = fitted(&tile);
        assert_eq!(turns.len(), 1);
        assert!((turns[0].old_angle.to_degrees() - 30.0).abs() < 1e-9);
        assert!((turns[0].new_angle.to_degrees() - 29.744_881).abs() < 1e-5);
        let (a, b) = ends(&new, 0);
        assert_eq!(
            repeat_steps((b.x() - a.x(), b.y() - a.y()), 100.0, 100.0),
            Some((7, 4))
        );
    }

    #[test]
    fn only_the_named_lines_move_and_never_one_that_is_kept() {
        let tile = tile_of(
            100.0,
            100.0,
            &[
                ((10.0, 10.0), (40.0, 27.0)),
                ((60.0, 60.0), (90.0, 77.0)),
                // Joined to the one before.
                ((90.0, 77.0), (71.0, 91.0)),
            ],
        );
        assert_eq!(validate_exportable(&tile, 100.0, 100.0), vec![0, 1, 2]);
        let RepeatFit::Fitted { tile: new, .. } = fit_lines_to_repeat(&tile, &[0]) else {
            panic!("the first line is free to turn");
        };
        assert_eq!(validate_exportable(&new, 100.0, 100.0), vec![1, 2]);
        assert_eq!(new.elements()[1..], tile.elements()[1..]);
        // The third would take the second along, which was not named.
        assert_eq!(fit_lines_to_repeat(&tile, &[2]), RepeatFit::AlreadyFits);
        let RepeatFit::Fitted { tile: new, .. } = fit_lines_to_repeat(&tile, &[1, 2]) else {
            panic!("both are free to turn");
        };
        assert_eq!(validate_exportable(&new, 100.0, 100.0), vec![0]);
        assert_eq!(new.elements()[0], tile.elements()[0]);
        assert_eq!(fit_lines_to_repeat(&tile, &[]), RepeatFit::AlreadyFits);
    }

    #[test]
    fn a_line_turns_about_its_joined_end_or_else_its_start() {
        let still = |a: Coordinate, b: (f64, f64)| a.distance_to(&Coordinate::new(b.0, b.1)) < 1e-4;
        // Alone: the start stays.
        let alone = tile_of(100.0, 100.0, &[((18.0, 24.0), (80.0, 59.8))]);
        let (new, _, _) = fitted(&alone);
        assert!(still(ends(&new, 0).0, (18.0, 24.0)));
        assert!(!still(ends(&new, 0).1, (80.0, 59.8)));
        // Its end joined to another line: the end stays, and so does the other.
        let joined = tile_of(
            100.0,
            100.0,
            &[
                ((18.0, 24.0), (80.0, 59.8)),
                ((80.0, 59.8), (80.0, 90.0)),
            ],
        );
        let (new, turns, _) = fitted(&joined);
        assert_eq!(turns.len(), 1);
        assert!(still(ends(&new, 0).1, (80.0, 59.8)));
        assert!(!still(ends(&new, 0).0, (18.0, 24.0)));
        // Started partway along another line: that spot stays.
        let on = tile_of(
            100.0,
            100.0,
            &[
                ((18.0, 0.0), (18.0, 100.0)),
                ((18.0, 24.0), (80.0, 59.8)),
            ],
        );
        let (new, _, _) = fitted(&on);
        assert!(still(ends(&new, 1).0, (18.0, 24.0)));
        // The same, drawn the other way: still that spot, now its end.
        let on = tile_of(
            100.0,
            100.0,
            &[((18.0, 0.0), (18.0, 100.0)), ((80.0, 59.8), (18.0, 24.0))],
        );
        let (new, _, _) = fitted(&on);
        assert!(still(ends(&new, 1).1, (18.0, 24.0)));
        // Ended on the tile edge, where the next copy goes on: that spot stays.
        let over = tile_of(
            100.0,
            100.0,
            &[((40.0, 8.0), (100.0, 31.0)), ((0.0, 31.0), (30.0, 31.0))],
        );
        let (new, _, _) = fitted(&over);
        assert!(still(ends(&new, 0).1, (100.0, 31.0)));
    }

    #[test]
    fn steps_point_up_and_follow_the_lean() {
        assert_eq!(repeat_steps((-3.0, -3.0), 10.0, 10.0), Some((1, 1)));
        assert_eq!(repeat_steps((3.0, -3.0), 10.0, 10.0), Some((-1, 1)));
        assert_eq!(repeat_steps((-5.0, 0.0), 10.0, 10.0), Some((1, 0)));
        assert_eq!(repeat_steps((0.0, 0.0), 10.0, 10.0), None);
        assert_eq!(repeat_steps((1.0, 0.577_35), 10.0, 10.0), None);
    }

    #[test]
    fn an_end_partway_along_a_line_stays_on_it() {
        // The first line is red and turns; the second ends on it.
        let on = (10.0 + 0.4 * 70.0, 10.0 + 0.4 * 41.0);
        let tile = tile_of(
            100.0,
            100.0,
            &[((10.0, 10.0), (80.0, 51.0)), (on, (45.0, 90.0))],
        );
        let (new, _, far) = fitted(&tile);
        let (a, b) = ends(&new, 0);
        assert!(to_segment(ends(&new, 1).0, a, b).0 < 1e-7);
        assert!(far < 2.0, "{far}");
    }

    #[test]
    fn a_point_on_a_tile_edge_stays_there_and_takes_its_twin_along() {
        // One zigzag that leaves on the right and comes back on the left.
        let tile = tile_of(
            100.0,
            100.0,
            &[((0.0, 31.0), (47.0, 63.0)), ((47.0, 63.0), (100.0, 31.0))],
        );
        let (new, turns, _) = fitted(&tile);
        assert!(!turns.is_empty());
        let (left, right) = (ends(&new, 0).0, ends(&new, 1).1);
        assert!(left.x().abs() < 1e-9 && (right.x() - 100.0).abs() < 1e-9);
        assert!((left.y() - right.y()).abs() < 1e-9);
    }

    #[test]
    fn a_curve_holds_the_line_end_that_touches_it() {
        let mut tile = tile_of(100.0, 100.0, &[((50.0, 50.0), (83.0, 70.3))]);
        tile.try_add(TileElement::Arc {
            center: Coordinate::new(50.0, 50.0),
            radius: 5.0,
            start_angle: 0.0,
            end_angle: std::f64::consts::TAU,
        })
        .unwrap();
        let (new, _, _) = fitted(&tile);
        assert_eq!(ends(&new, 0).0, Coordinate::new(50.0, 50.0));
        assert_eq!(new.elements()[1], tile.elements()[1]);

        // Held at both ends, it cannot be turned.
        tile.try_add(TileElement::Arc {
            center: Coordinate::new(83.0, 70.3),
            radius: 5.0,
            start_angle: 0.0,
            end_angle: std::f64::consts::TAU,
        })
        .unwrap();
        assert_eq!(
            fit_to_repeat(&tile),
            RepeatFit::CannotFit { lines: vec![0] }
        );
    }

    #[test]
    fn a_line_keeps_passing_through_the_spot_where_a_curve_ends_on_it() {
        let mut tile = tile_of(100.0, 100.0, &[((10.0, 20.0), (90.0, 63.0))]);
        // A quarter of the way along: a turn about the middle would miss it.
        let spot = Coordinate::new(30.0, 30.75);
        tile.try_add(TileElement::Sketch {
            points: vec![spot, Coordinate::new(32.0, 70.0)],
        })
        .unwrap();
        let (new, _, _) = fitted(&tile);
        let (a, b) = ends(&new, 0);
        assert!(to_segment(spot, a, b).0 < 1e-7);
    }

    #[test]
    fn lines_that_are_not_joined_to_a_red_one_keep_every_digit_and_style() {
        let mut tile = tile_of(
            100.0,
            100.0,
            &[
                ((10.123_456_789, 5.0), (10.123_456_789, 95.0)),
                ((20.0, 10.0), (91.0, 47.0)),
            ],
        );
        let style = crate::model::line_pattern::LinePattern {
            name: "Mine".into(),
            ..crate::model::line_pattern::LinePattern::continuous()
        };
        tile.set_style(1, style.clone());
        let (new, turns, _) = fitted(&tile);
        assert_eq!(new.elements()[0], tile.elements()[0]);
        assert_eq!(new.style(1), style);
        assert_eq!(turns.len(), 1);
    }

    #[test]
    fn more_joints_than_angles_can_share_go_to_the_grid() {
        // Four points, all six lines between them: too many angles to meet
        // at once, so only the grid can hold them.
        let p = [(11.0, 13.0), (83.0, 22.0), (71.0, 87.0), (23.0, 64.0)];
        let mut lines = Vec::new();
        for i in 0..4 {
            for j in i + 1..4 {
                lines.push((p[i], p[j]));
            }
        }
        let tile = tile_of(100.0, 100.0, &lines);
        let (new, _, far) = fitted(&tile);
        assert!(far <= 100.0 / 24.0 * 2f64.sqrt() + 1e-9, "{far}");
        assert_eq!(ends(&new, 0).0, ends(&new, 1).0);
        assert_eq!(ends(&new, 3).1, ends(&new, 5).0);
    }

    #[test]
    fn the_grid_never_breaks_a_joint_partway_along_a_line() {
        // The same four points, too many for the projection, with something
        // ending partway along the first line. The grid would leave it behind.
        let p = [(11.0, 13.0), (83.0, 22.0), (71.0, 87.0), (23.0, 64.0)];
        let mut lines = Vec::new();
        for i in 0..4 {
            for j in i + 1..4 {
                lines.push((p[i], p[j]));
            }
        }
        let on = (11.0 + 72.0 * 0.3, 13.0 + 9.0 * 0.3);
        let mut with_curve = tile_of(100.0, 100.0, &lines);
        with_curve
            .try_add(TileElement::Sketch {
                points: vec![Coordinate::new(on.0, on.1), Coordinate::new(30.0, 2.0)],
            })
            .unwrap();
        assert!(matches!(
            fit_to_repeat(&with_curve),
            RepeatFit::CannotFit { .. }
        ));
        lines.push((on, (30.0, 2.0)));
        assert!(matches!(
            fit_to_repeat(&tile_of(100.0, 100.0, &lines)),
            RepeatFit::CannotFit { .. }
        ));
    }

    #[test]
    fn a_line_end_on_the_rim_of_a_circle_stays_there() {
        let rim = Coordinate::new(50.0 + 5.0 * 0.3f64.cos(), 50.0 + 5.0 * 0.3f64.sin());
        let mut tile = tile_of(100.0, 100.0, &[((rim.x(), rim.y()), (91.0, 73.0))]);
        tile.try_add(TileElement::Arc {
            center: Coordinate::new(50.0, 50.0),
            radius: 5.0,
            start_angle: 0.0,
            end_angle: std::f64::consts::TAU,
        })
        .unwrap();
        assert_eq!(ends(&fitted(&tile).0, 0).0, rim);
    }

    #[test]
    fn a_curve_that_continues_over_the_tile_edge_holds_the_line_there() {
        let mut tile = tile_of(100.0, 100.0, &[((60.0, 50.0), (100.0, 31.0))]);
        tile.try_add(TileElement::Sketch {
            points: vec![Coordinate::new(0.0, 31.0), Coordinate::new(20.0, 40.0)],
        })
        .unwrap();
        assert_eq!(ends(&fitted(&tile).0, 0).1, Coordinate::new(100.0, 31.0));
    }

    #[test]
    fn a_line_close_to_the_tile_edge_turns_the_way_that_stays_inside() {
        // The nearest angle, 5 over and 2 up, would push the end past the edge.
        let mut tile = tile_of(100.0, 100.0, &[((50.0, 50.0), (99.99, 70.096))]);
        tile.try_add(TileElement::Point {
            at: Coordinate::new(50.0, 50.0),
        })
        .unwrap();
        let (new, _, _) = fitted(&tile);
        let (a, b) = ends(&new, 0);
        assert_eq!(
            repeat_steps((b.x() - a.x(), b.y() - a.y()), 100.0, 100.0),
            Some((12, 5))
        );
    }

    #[test]
    fn a_short_line_never_turns_around() {
        // A free point close to a fixed one, and joined to a far fixed one.
        // The smallest move would often carry it past the near one.
        let (far, near) = ((10.0, 12.0), (50.0, 50.0));
        let mut fits = 0;
        for step in 0..48 {
            let (sin, cos) = (f64::from(step) * PI / 24.0 + 0.01).sin_cos();
            let free = (near.0 + 0.3 * cos, near.1 + 0.3 * sin);
            let mut tile = tile_of(100.0, 100.0, &[(far, free), (near, free)]);
            for p in [far, near] {
                tile.try_add(TileElement::Point {
                    at: Coordinate::new(p.0, p.1),
                })
                .unwrap();
            }
            if let RepeatFit::Fitted { tile: new, .. } = fit_to_repeat(&tile) {
                let (a, b) = ends(&new, 1);
                assert!(
                    (b.x() - a.x()) * cos + (b.y() - a.y()) * sin > 0.0,
                    "{step}"
                );
                fits += 1;
            }
        }
        assert!(fits > 24, "{fits}");
    }

    #[test]
    fn a_tile_shape_can_keep_an_angle_exact() {
        let deg = |d: f64| d.to_radians();
        let shapes = tile_shapes_for_angles(100.0, 100.0, &[deg(30.0)]);
        // The nearest is one percent taller: 30 degrees is close to 7 and 4.
        assert!((shapes[0].height - 101.036_297).abs() < 1e-5);
        assert!(shapes.iter().any(|s| (s.height - 173.205_081).abs() < 1e-5));
        for s in &shapes {
            assert!(is_exportable_direction(
                (deg(30.0).cos(), deg(30.0).sin()),
                s.width,
                s.height
            ));
        }
        let both = tile_shapes_for_angles(100.0, 100.0, &[deg(30.0), deg(60.0), deg(90.0)]);
        assert!(both.iter().any(|s| (s.height - 173.205_081).abs() < 1e-5));
        // Leaning left is the same shape as leaning right.
        assert_eq!(
            tile_shapes_for_angles(100.0, 100.0, &[deg(150.0)]).len(),
            shapes.len()
        );
    }

    #[test]
    fn some_angles_can_never_share_a_tile() {
        let deg = |d: f64| d.to_radians();
        assert!(tile_shapes_for_angles(100.0, 100.0, &[deg(15.0), deg(75.0)]).is_empty());
        assert!(tile_shapes_for_angles(100.0, 100.0, &[deg(30.0), deg(45.0)]).is_empty());
        assert_eq!(
            tile_shapes_for_angles(100.0, 50.0, &[0.0, deg(90.0)]),
            vec![TileShape {
                width: 100.0,
                height: 50.0
            }]
        );
    }

    /// A small fixed-seed generator, so a failure repeats.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self, low: f64, high: f64) -> f64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            low + (high - low) * ((self.0 >> 33) as f64 / (1u64 << 31) as f64)
        }
    }

    #[test]
    fn a_crowded_joined_drawing_is_answered_with_small_moves() {
        let mut rng = Rng(3);
        let p: Vec<(f64, f64)> = (0..100)
            .map(|i| {
                let (row, col) = (i / 10, i % 10);
                let x = if row % 2 == 0 { col } else { 9 - col };
                (
                    8.0 + 9.0 * f64::from(x) + rng.next(-2.0, 2.0),
                    8.0 + 9.0 * f64::from(row) + rng.next(-2.0, 2.0),
                )
            })
            .collect();
        let lines: Vec<Seg> = p.windows(2).map(|q| (q[0], q[1])).collect();
        let started = std::time::Instant::now();
        let (_, _, far) = fitted(&tile_of(100.0, 100.0, &lines));
        println!("crowded: {far:.3} mm in {:?}", started.elapsed());
        assert!(far < 2.0, "{far}");
    }

    #[test]
    fn random_drawings_fit_and_keep_their_joints_through_pat_text() {
        let mut rng = Rng(7);
        let mut far_share = Vec::new();
        for round in 0..500 {
            let (w, h) = (rng.next(20.0, 200.0), rng.next(20.0, 200.0));
            let n = 3 + round % 5;
            let p: Vec<(f64, f64)> = (0..n)
                .map(|_| (rng.next(0.05, 0.95) * w, rng.next(0.05, 0.95) * h))
                .collect();
            let mut lines: Vec<Seg> = p.windows(2).map(|q| (q[0], q[1])).collect();
            let joints = lines.len();
            if round % 3 == 0 {
                // One more line, from partway along the first.
                let on = (0.6 * p[0].0 + 0.4 * p[1].0, 0.6 * p[0].1 + 0.4 * p[1].1);
                lines.push((on, (rng.next(0.05, 0.95) * w, rng.next(0.05, 0.95) * h)));
            }
            let tile = tile_of(w, h, &lines);
            let new = match fit_to_repeat(&tile) {
                RepeatFit::Fitted {
                    tile, farthest_mm, ..
                } => {
                    far_share.push(farthest_mm / w.min(h));
                    tile
                }
                RepeatFit::AlreadyFits => continue,
                RepeatFit::CannotFit { .. } => panic!("round {round}: a free chain must fit"),
            };
            assert!(validate_exportable(&new, w, h).is_empty(), "round {round}");
            for i in 1..joints {
                assert_eq!(ends(&new, i - 1).1, ends(&new, i).0, "round {round}");
            }
            if lines.len() > joints {
                let (a, b) = ends(&new, 0);
                let off = to_segment(ends(&new, joints).0, a, b).0;
                assert!(off < 1e-6, "round {round}: {off}");
            }
            assert_saved_pattern_draws(&new);
        }
        far_share.sort_by(f64::total_cmp);
        let middle = far_share[far_share.len() / 2];
        println!(
            "moves: middle {middle:.5}, 9 in 10 under {:.5}, worst {:.5}",
            far_share[far_share.len() * 9 / 10],
            far_share[far_share.len() - 1]
        );
        assert!(middle < 0.01, "typical move {middle} of the short side");
    }
}
