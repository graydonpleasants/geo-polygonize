//! Whole-line pre-snap used by `SnapStrategy::GeosCompat`.
//!
//! This reproduces the observable behaviour of Shapely/GEOS
//! `snap(line, unary_union(all_lines), tolerance)`. It was derived from that
//! behaviour and checked by black-box comparison; it is not a port of GEOS code.
//!
//! Every source polyline is snapped as a unit, in two ordered passes over the
//! reference vertices:
//!
//! 1. **Vertex pass.** A reference vertex moves the closest line vertex that is
//!    strictly within tolerance, unless some line vertex already equals it.
//! 2. **Segment pass.** A reference vertex that is not yet a line vertex is
//!    inserted once, into the closest segment strictly within tolerance. When it
//!    projects past the end of that segment it takes over the end vertex, and the
//!    old vertex is re-inserted into the closer of the two adjacent segments.
//!
//! Both passes depend on reference order, which is the order in which the noded
//! vertices are first met when walking the input lines from start to end.

use crate::error::PolygonizeError;
use crate::index::{IndexedEnvelope, RStarBackend};
use crate::noding::snap::SnapNoder;
use crate::noding::validate::ValidatingNoder;
use crate::options::{ExecutionPolicy, ZPolicy};
use crate::types::{Coord3D, Line3D, SourceChainKind, SourceLineString};
use geo::Coord;
use rstar::{RTree, AABB};
use smallvec::SmallVec;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;

const STAGE: &str = "pre_snap";
const NONE: usize = usize::MAX;
/// Pieces are scanned linearly until a line has more than this many.
const LINEAR_SCAN_LIMIT: usize = 64;
/// Upper bound on the boxes used to query around one diagonal segment.
const MAX_QUERY_BOXES: usize = 64;
/// Merge distance, per unit of the largest coordinate, when plain noding is inexact.
const MERGE_FRACTION: f64 = 1e-12;
/// Upper bound on the crossings recomputed per segment at one shared node.
const MAX_CROSSING_PARTNERS: usize = 16;

type Xy = [f64; 2];

fn xy(coord: Coord3D) -> Xy {
    [coord.x, coord.y]
}

fn is_finite(line: &Line3D) -> bool {
    line.start.x.is_finite()
        && line.start.y.is_finite()
        && line.end.x.is_finite()
        && line.end.y.is_finite()
}

fn distance(a: Xy, b: Xy) -> f64 {
    let (dx, dy) = (a[0] - b[0], a[1] - b[1]);
    (dx * dx + dy * dy).sqrt()
}

/// Distance from `p` to segment `a`-`b`, and the unclamped projection parameter.
fn segment_distance(p: Xy, a: Xy, b: Xy) -> (f64, f64) {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let len_sq = dx * dx + dy * dy;
    if len_sq == 0.0 {
        return (distance(p, a), 0.0);
    }
    let t = ((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len_sq;
    if t <= 0.0 {
        (distance(p, a), t)
    } else if t >= 1.0 {
        (distance(p, b), t)
    } else {
        // Near-ties are decided by the last bit, so keep this evaluation order.
        let offset = ((a[1] - p[1]) * dx - (a[0] - p[0]) * dy) / len_sq;
        (offset.abs() * len_sq.sqrt(), t)
    }
}

/// Distance from `p` to the bounding box of `a`-`b`.
fn box_distance(p: Xy, a: Xy, b: Xy) -> f64 {
    let gap = |axis: usize| {
        let (low, high) = (a[axis].min(b[axis]), a[axis].max(b[axis]));
        (low - p[axis]).max(p[axis] - high).max(0.0)
    };
    distance([gap(0), gap(1)], [0.0, 0.0])
}

/// Segment distance as the segment pass compares it.
///
/// Rounding can put a point nearer to an axis-aligned segment than to the segment's
/// own bounding box. GEOS never does that, which matters exactly at the tolerance.
fn piece_distance(p: Xy, a: Xy, b: Xy) -> (f64, f64) {
    let (distance, t) = segment_distance(p, a, b);
    (distance.max(box_distance(p, a, b)), t)
}

/// An unevaluated sum of two `f64`s, giving about 106 significant bits.
#[derive(Clone, Copy)]
struct DoubleDouble(f64, f64);

impl DoubleDouble {
    fn sum(a: f64, b: f64) -> Self {
        let sum = a + b;
        let b_part = sum - a;
        Self(sum, (a - (sum - b_part)) + (b - b_part))
    }

    fn add(self, other: Self) -> Self {
        let high = Self::sum(self.0, other.0);
        let low = Self::sum(self.1, other.1);
        let high = Self::sum(high.0, high.1 + low.0);
        Self::sum(high.0, high.1 + low.1)
    }

    fn sub(self, other: Self) -> Self {
        self.add(Self(-other.0, -other.1))
    }

    fn mul(self, other: Self) -> Self {
        let high = self.0 * other.0;
        let error = self.0.mul_add(other.0, -high);
        Self::sum(high, error + (self.0 * other.1 + self.1 * other.0))
    }

    fn div(self, other: Self) -> Self {
        let first = self.0 / other.0;
        let rest = self.sub(other.mul(Self(first, 0.0)));
        let second = rest.0 / other.0;
        let rest = rest.sub(other.mul(Self(second, 0.0)));
        Self::sum(first, second).add(Self(rest.0 / other.0, 0.0))
    }
}

/// The interior crossing of two segments, correctly rounded in practice.
fn accurate_crossing(first: &Line3D, second: &Line3D) -> Option<Xy> {
    let between = |from: f64, to: f64| DoubleDouble::sum(to, -from);
    let direction = |line: &Line3D| {
        (
            between(line.start.x, line.end.x),
            between(line.start.y, line.end.y),
        )
    };
    let cross = |a: (DoubleDouble, DoubleDouble), b: (DoubleDouble, DoubleDouble)| {
        a.0.mul(b.1).sub(a.1.mul(b.0))
    };
    let (r, s) = (direction(first), direction(second));
    let offset = (
        between(first.start.x, second.start.x),
        between(first.start.y, second.start.y),
    );
    let denominator = cross(r, s);
    if denominator.0 == 0.0 {
        return None;
    }
    let t = cross(offset, s).div(denominator);
    let u = cross(offset, r).div(denominator);
    if !(t.0 > 0.0 && t.0 < 1.0 && u.0 > 0.0 && u.0 < 1.0) {
        return None;
    }
    let at = |start: f64, delta: DoubleDouble| DoubleDouble(start, 0.0).add(t.mul(delta)).0;
    Some([at(first.start.x, r.0), at(first.start.y, r.1)])
}

/// Group flattened segments into the source polylines that must snap as a unit.
///
/// Declared line strings are used as given. Loose segments carry no boundaries,
/// so consecutive ones are joined while they share a line ID and meet
/// end-to-start; a run that returns to its own start is a finished ring.
pub(crate) fn source_polylines(
    lines: &[Line3D],
    source_line_strings: &[SourceLineString],
) -> Vec<Range<usize>> {
    let mut polylines = Vec::new();
    let mut covered = 0;
    let mut declared = source_line_strings
        .iter()
        .filter(|chain| chain.kind != SourceChainKind::Synthetic && chain.segment_count > 0)
        .collect::<Vec<_>>();
    declared.sort_by_key(|chain| chain.segment_start);
    for chain in declared {
        let start = chain.segment_start.max(covered).min(lines.len());
        let end = chain
            .segment_start
            .saturating_add(chain.segment_count)
            .min(lines.len());
        join_loose_segments(lines, covered..start, &mut polylines);
        // Never bridge a discontinuity, even if the declaration spans one.
        let mut run = start;
        for index in start + 1..end {
            if xy(lines[index - 1].end) != xy(lines[index].start) {
                polylines.push(run..index);
                run = index;
            }
        }
        if run < end {
            polylines.push(run..end);
        }
        covered = covered.max(end);
    }
    join_loose_segments(lines, covered..lines.len(), &mut polylines);
    polylines
}

fn join_loose_segments(lines: &[Line3D], range: Range<usize>, out: &mut Vec<Range<usize>>) {
    let mut run = range.start;
    for index in range.start + 1..range.end {
        let (previous, next) = (&lines[index - 1], &lines[index]);
        let closed = index - run >= 3 && xy(previous.end) == xy(lines[run].start);
        if closed || previous.line_id != next.line_id || xy(previous.end) != xy(next.start) {
            out.push(run..index);
            run = index;
        }
    }
    if run < range.end {
        out.push(run..range.end);
    }
}

/// The unique noded vertices, in the order an input walk first meets them.
///
/// The noder only finds which segments meet. One pass over the input finds every
/// pair; further passes would only add spurious crossings between rounded pieces of
/// nearly parallel lines. Its crossings can be off by a few ulps, so each is
/// recomputed from its two input segments. That matches GEOS, whose crossings are
/// correctly rounded; one ulp is enough to decide a tie later on.
///
/// Rounding can leave pieces that still cross or touch away from their ends. GEOS
/// then merges nearly coincident vertices, so the list is folded the same way.
fn reference_vertices(
    lines: &[Line3D],
    execution_policy: Option<&ExecutionPolicy>,
) -> crate::Result<Vec<Xy>> {
    // Node with segment positions as IDs, to get from nodes back to input segments.
    let indexed = lines
        .iter()
        .enumerate()
        .map(|(index, line)| {
            let index = u32::try_from(index).map_err(|_| PolygonizeError::InvalidGeometry {
                reason: "more than u32::MAX pre-snap segments".to_string(),
            })?;
            Ok(Line3D::new(line.start, line.end, index))
        })
        .collect::<crate::Result<Vec<_>>>()?;
    let mut noder = SnapNoder::new(0.0);
    noder.max_iter = 1;
    let noded = match execution_policy {
        Some(policy) => noder.node_with_execution_policy(indexed, policy)?,
        None => noder.node(indexed),
    };

    // Adding 0.0 merges negative zero into zero.
    let key = |p: Xy| [(p[0] + 0.0).to_bits(), (p[1] + 0.0).to_bits()];
    let input = lines
        .iter()
        .flat_map(|line| [key(xy(line.start)), key(xy(line.end))])
        .collect::<HashSet<_>>();

    // Nodes by the segment they lie on and their position along it.
    let mut nodes = Vec::with_capacity(noded.len().saturating_mul(2));
    let mut on_segment = |segment: u32, p: Xy| {
        let line = &lines[segment as usize];
        let t = segment_distance(p, xy(line.start), xy(line.end)).1;
        nodes.push((segment, t, p));
    };
    let mut crossed = HashMap::<_, SmallVec<[u32; 4]>>::new();
    for (index, piece) in noded.iter().enumerate() {
        poll(execution_policy, index)?;
        for p in [xy(piece.start), xy(piece.end)] {
            if input.contains(&key(p)) {
                on_segment(piece.line_id, p);
                continue;
            }
            let others = crossed.entry(key(p)).or_default();
            if others.contains(&piece.line_id) {
                continue;
            }
            for &other in others.iter().take(MAX_CROSSING_PARTNERS) {
                let (first, second) = (piece.line_id.min(other), piece.line_id.max(other));
                let crossing = accurate_crossing(&lines[first as usize], &lines[second as usize]);
                if let Some(crossing) = crossing {
                    on_segment(first, crossing);
                    on_segment(second, crossing);
                }
            }
            others.push(piece.line_id);
        }
    }
    if let Some(policy) = execution_policy {
        policy.check_cancelled(STAGE)?;
    }
    nodes.sort_unstable_by(|(line_a, t_a, a), (line_b, t_b, b)| {
        line_a
            .cmp(line_b)
            .then(t_a.total_cmp(t_b))
            .then(a[0].total_cmp(&b[0]))
            .then(a[1].total_cmp(&b[1]))
    });
    let pieces = nodes
        .windows(2)
        .filter(|pair| pair[0].0 == pair[1].0 && key(pair[0].2) != key(pair[1].2))
        .map(|pair| {
            let coord = |p: Xy| Coord3D::new(p[0], p[1], 0.0);
            Line3D::new(coord(pair[0].2), coord(pair[1].2), pair[0].0)
        })
        .collect::<Vec<_>>();
    let validator = ValidatingNoder::new();
    let validation = match execution_policy {
        Some(policy) => validator.validate_with_execution_policy(&pieces, policy),
        None => validator.validate(&pieces),
    };
    let fully_noded = match validation {
        Ok(()) => true,
        Err(PolygonizeError::NodingValidationFailure { .. }) => false,
        Err(error) => return Err(error),
    };

    let mut seen = HashSet::with_capacity(noded.len());
    let mut vertices = nodes
        .into_iter()
        .map(|(_, _, p)| [p[0] + 0.0, p[1] + 0.0])
        .collect::<Vec<_>>();
    if !fully_noded {
        fold_near_vertices(lines, &mut vertices, execution_policy)?;
    }
    vertices.retain(|&p| seen.insert(key(p)));
    Ok(vertices)
}

/// Replace every vertex by the first one kept within the merge distance.
///
/// Input vertices are kept first, in input order, so crossings yield to them.
fn fold_near_vertices(
    lines: &[Line3D],
    vertices: &mut [Xy],
    execution_policy: Option<&ExecutionPolicy>,
) -> crate::Result<()> {
    let input = || {
        lines
            .iter()
            .filter(|line| is_finite(line))
            .flat_map(|line| [xy(line.start), xy(line.end)])
    };
    let largest = input().flatten().fold(0.0, |max: f64, v| max.max(v.abs()));
    let reach = largest * MERGE_FRACTION;
    if reach == 0.0 {
        return Ok(());
    }
    let mut kept = HashMap::<[i64; 2], SmallVec<[Xy; 1]>>::new();
    let mut fold = |p: Xy| {
        // Cells are `reach` wide, so anything closer is in an adjacent one.
        let cell = p.map(|v| (v / reach).floor() as i64);
        for x in cell[0] - 1..=cell[0] + 1 {
            for y in cell[1] - 1..=cell[1] + 1 {
                let near = kept
                    .get(&[x, y])
                    .and_then(|cell| cell.iter().find(|&&q| distance(p, q) < reach));
                if let Some(&q) = near {
                    return q;
                }
            }
        }
        kept.entry(cell).or_default().push(p);
        p
    };
    for (index, p) in input().enumerate() {
        poll(execution_policy, index)?;
        fold([p[0] + 0.0, p[1] + 0.0]);
    }
    for (index, p) in vertices.iter_mut().enumerate() {
        poll(execution_policy, index)?;
        if p.iter().all(|v| v.is_finite()) {
            *p = fold(*p);
        }
    }
    Ok(())
}

fn poll(execution_policy: Option<&ExecutionPolicy>, work: usize) -> crate::Result<()> {
    match execution_policy {
        Some(policy) => policy.check_cancelled_every(STAGE, work),
        None => Ok(()),
    }
}

/// Reference vertices in snapping order, with a spatial index over them.
struct References<'a> {
    vertices: Vec<Xy>,
    index: RStarBackend,
    tolerance: f64,
    execution_policy: Option<&'a ExecutionPolicy>,
    candidates: usize,
}

impl References<'_> {
    fn count_candidate(&mut self) -> crate::Result<()> {
        self.candidates = self.candidates.checked_add(1).ok_or_else(|| {
            PolygonizeError::InternalInvariantViolation {
                reason: "pre-snap candidate counter overflow".to_string(),
            }
        })?;
        poll(self.execution_policy, self.candidates)
    }

    /// Visit every reference within `reach` of segment `a`-`b`.
    fn near_segment(
        &mut self,
        a: Xy,
        b: Xy,
        reach: f64,
        mut visit: impl FnMut(usize),
    ) -> crate::Result<()> {
        // One box around a long diagonal would cover mostly empty space.
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let boxes = (dx.abs().min(dy.abs()) / (4.0 * reach)).ceil();
        let boxes = (boxes as usize).clamp(1, MAX_QUERY_BOXES);
        let at = |step: usize| {
            if step == boxes {
                b
            } else {
                let t = step as f64 / boxes as f64;
                [a[0] + t * dx, a[1] + t * dy]
            }
        };
        let mut hits = Vec::new();
        for step in 0..boxes {
            let (p, q) = (at(step), at(step + 1));
            let query = AABB::from_corners(
                [p[0].min(q[0]) - reach, p[1].min(q[1]) - reach],
                [p[0].max(q[0]) + reach, p[1].max(q[1]) + reach],
            );
            hits.clear();
            hits.extend(self.index.locate_in_envelope_intersecting(&query));
            for &reference in &hits {
                self.count_candidate()?;
                if segment_distance(self.vertices[reference], a, b).0 <= reach {
                    visit(reference);
                }
            }
        }
        Ok(())
    }
}

/// A polyline under edit: nodes in a doubly linked list.
///
/// A *piece* is the segment from a node to its successor and is named by that node.
struct Polyline<'a> {
    lines: &'a [Line3D],
    z_resolver: &'a SnapNoder,
    position: Vec<Xy>,
    z: Vec<f64>,
    next: Vec<usize>,
    previous: Vec<usize>,
    /// Increases along the line, so any two pieces can be put in line order.
    label: Vec<u128>,
    /// The input segment a piece came from: supplies its line ID and Z.
    source: Vec<usize>,
    /// How far a piece may lie outside the segment whose surroundings were queried.
    drift: Vec<f64>,
    last: usize,
    closed: bool,
    tree: Option<RTree<IndexedEnvelope>>,
}

impl<'a> Polyline<'a> {
    fn new(lines: &'a [Line3D], range: Range<usize>, z_resolver: &'a SnapNoder) -> Self {
        let segments = &lines[range.clone()];
        let last = segments.len();
        let coords = std::iter::once(segments[0].start).chain(segments.iter().map(|l| l.end));
        let position = coords.clone().map(xy).collect::<Vec<_>>();
        let mut line = Self {
            lines,
            z_resolver,
            closed: position[0] == position[last],
            position,
            z: coords.map(|coord| coord.z).collect(),
            next: (1..=last).chain([NONE]).collect(),
            previous: std::iter::once(NONE).chain(0..last).collect(),
            label: Vec::new(),
            // The final node starts no piece; its source is never read.
            source: range.clone().chain([range.end - 1]).collect(),
            drift: vec![0.0; last + 1],
            last,
            tree: None,
        };
        line.relabel();
        line
    }

    fn piece(&self, node: usize) -> (Xy, Xy) {
        (self.position[node], self.position[self.next[node]])
    }

    fn pieces(&self) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(Some(0), |&node| Some(self.next[node]))
            .take_while(|&node| self.next[node] != NONE)
    }

    /// The pieces ending and starting at `node`, wrapping around a closed line.
    fn adjacent_pieces(&self, node: usize) -> (Option<usize>, Option<usize>) {
        let seam = self.closed && (node == 0 || node == self.last);
        let before = self.previous[if seam { self.last } else { node }];
        let after = if seam { 0 } else { node };
        (
            (before != NONE).then_some(before),
            (self.next[after] != NONE).then_some(after),
        )
    }

    fn move_node(&mut self, node: usize, to: Xy, z: f64) {
        let seam = self.closed && (node == 0 || node == self.last);
        for node in if seam { [0, self.last] } else { [node, node] } {
            self.position[node] = to;
            self.z[node] = z;
        }
    }

    fn z_on_source(&self, p: Xy, source: usize) -> f64 {
        self.z_resolver
            .interpolate_z(Coord { x: p[0], y: p[1] }, self.lines[source])
    }

    /// Z for a point replacing `node`, from the closer adjacent input segment.
    fn z_at_node(&self, p: Xy, node: usize) -> f64 {
        let (before, after) = self.adjacent_pieces(node);
        let distance_to = |piece: usize| {
            let source = &self.lines[self.source[piece]];
            segment_distance(p, xy(source.start), xy(source.end)).0
        };
        let piece = match (before, after) {
            (Some(before), Some(after)) if distance_to(after) < distance_to(before) => after,
            (Some(piece), _) | (None, Some(piece)) => piece,
            (None, None) => return self.z[node],
        };
        self.z_on_source(p, self.source[piece])
    }

    fn relabel(&mut self) {
        self.label.resize(self.position.len(), 0);
        let mut node = 0;
        let mut label = 0;
        while node != NONE {
            self.label[node] = label;
            // Room for 64 halvings between neighbours before the next relabel.
            label += 1 << 64;
            node = self.next[node];
        }
    }

    /// Split the piece at `node` with a new node.
    fn insert_after(&mut self, node: usize, p: Xy, z: f64) -> usize {
        let new = self.position.len();
        let next = self.next[node];
        self.position.push(p);
        self.z.push(z);
        self.next.push(next);
        self.previous.push(node);
        self.source.push(self.source[node]);
        self.drift.push(self.drift[node]);
        self.next[node] = new;
        self.previous[next] = new;
        let (low, high) = (self.label[node], self.label[next]);
        self.label.push(low + (high - low) / 2);
        if self.label[new] == low {
            self.relabel();
        }
        new
    }

    fn envelope(&self, node: usize) -> IndexedEnvelope {
        let (a, b) = self.piece(node);
        IndexedEnvelope {
            aabb: AABB::from_corners(a, b),
            index: node,
        }
    }

    fn unindex(&mut self, node: usize) {
        let envelope = self.envelope(node);
        if let Some(tree) = &mut self.tree {
            tree.remove(&envelope);
        }
    }

    fn reindex(&mut self, node: usize) {
        let envelope = self.envelope(node);
        if let Some(tree) = &mut self.tree {
            tree.insert(envelope);
        }
    }

    /// The first closest piece strictly within tolerance, with the projection of `p`.
    ///
    /// Returns `None` when `p` is already a vertex. As in GEOS, pieces are
    /// inspected in line order and an exact hit on a piece ends the search.
    fn closest_piece(&mut self, p: Xy, tolerance: f64) -> Option<(usize, f64, f64)> {
        if self.tree.is_none() && self.position.len() > LINEAR_SCAN_LIMIT {
            let envelopes = self.pieces().map(|node| self.envelope(node)).collect();
            self.tree = Some(RTree::bulk_load(envelopes));
        }
        let mut best = None;
        let mut best_distance = tolerance;
        // Returns false once the search is over.
        let mut inspect = |node: usize| {
            let (a, b) = self.piece(node);
            if a == p || b == p {
                best = None;
                return false;
            }
            let (distance, t) = piece_distance(p, a, b);
            if distance < best_distance {
                best_distance = distance;
                best = Some((node, distance, t));
            }
            distance != 0.0
        };
        if let Some(tree) = &self.tree {
            let query = AABB::from_corners(
                [p[0] - tolerance, p[1] - tolerance],
                [p[0] + tolerance, p[1] + tolerance],
            );
            let mut nearby = tree
                .locate_in_envelope_intersecting(&query)
                .map(|entry| entry.index)
                .collect::<Vec<_>>();
            nearby.sort_unstable_by_key(|&node| self.label[node]);
            nearby.into_iter().all(&mut inspect);
        } else {
            self.pieces().all(&mut inspect);
        }
        best
    }

    fn snap_vertices(&mut self, references: &mut References) -> crate::Result<()> {
        let tolerance = references.tolerance;
        // The seam of a closed line is one vertex.
        let vertices = if self.closed {
            self.last
        } else {
            self.last + 1
        };
        let mut pending = BTreeSet::new();
        for (node, &p) in self.position.iter().enumerate().take(vertices) {
            references.near_segment(p, p, tolerance, |reference| {
                pending.insert((reference, node));
            })?;
        }
        while let Some(&(reference, _)) = pending.first() {
            let p = references.vertices[reference];
            let mut best = None;
            let mut best_distance = tolerance;
            let mut exact = false;
            while let Some(&(_, node)) = pending.first().filter(|entry| entry.0 == reference) {
                pending.pop_first();
                // An earlier reference may have moved this node, so measure again.
                let distance = distance(self.position[node], p);
                exact |= distance == 0.0;
                if distance < best_distance {
                    best_distance = distance;
                    best = Some(node);
                }
            }
            let Some(node) = best.filter(|_| !exact) else {
                continue;
            };
            let z = self.z_at_node(p, node);
            self.move_node(node, p, z);
            references.near_segment(p, p, tolerance, |later| {
                if later > reference {
                    pending.insert((later, node));
                }
            })?;
        }
        Ok(())
    }

    fn snap_segments(&mut self, references: &mut References) -> crate::Result<()> {
        let tolerance = references.tolerance;
        // Query one extra tolerance outwards. Until a piece drifts further than
        // that, every reference it can reach is already pending.
        let reach = 2.0 * tolerance;
        let mut pending = BTreeSet::new();
        for node in 0..self.last {
            let (a, b) = self.piece(node);
            references.near_segment(a, b, reach, |reference| {
                pending.insert(reference);
            })?;
        }
        while let Some(reference) = pending.pop_first() {
            references.count_candidate()?;
            let p = references.vertices[reference];
            let Some((piece, distance, t)) = self.closest_piece(p, tolerance) else {
                continue;
            };
            let changed = if t > 0.0 && t < 1.0 {
                let z = self.z_on_source(p, self.source[piece]);
                self.unindex(piece);
                let new = self.insert_after(piece, p, z);
                self.drift[piece] += distance;
                self.drift[new] += distance;
                [Some(piece), Some(new), None]
            } else {
                self.displace_vertex(p, piece, distance, t >= 1.0)
            };
            for node in changed.into_iter().flatten() {
                self.reindex(node);
                if self.drift[node] >= tolerance {
                    self.drift[node] = 0.0;
                    let (a, b) = self.piece(node);
                    references.near_segment(a, b, reach, |later| {
                        if later > reference {
                            pending.insert(later);
                        }
                    })?;
                }
            }
        }
        Ok(())
    }

    /// Put `p` in place of an end vertex of `piece` and re-insert the old vertex.
    fn displace_vertex(
        &mut self,
        p: Xy,
        piece: usize,
        distance: f64,
        at_end: bool,
    ) -> [Option<usize>; 3] {
        let node = if at_end { self.next[piece] } else { piece };
        let (before, after) = self.adjacent_pieces(node);
        let (old, old_z) = (self.position[node], self.z[node]);
        let to_before = before.map_or(f64::INFINITY, |piece| {
            segment_distance(old, self.position[piece], p).0
        });
        let to_after = after.map_or(f64::INFINITY, |piece| {
            segment_distance(old, p, self.position[self.next[piece]]).0
        });
        // On a tie the old vertex stays in the piece that was hit.
        let into_before = to_before < to_after || (to_before == to_after && at_end);

        let z = self.z_at_node(p, node);
        for piece in [before, after].into_iter().flatten() {
            self.unindex(piece);
        }
        self.move_node(node, p, z);
        for piece in [before, after].into_iter().flatten() {
            self.drift[piece] += distance;
        }
        let split = if into_before { before } else { after };
        let new = split.map(|piece| self.insert_after(piece, old, old_z));
        [before, after, new]
    }

    fn emit(&self, out: &mut Vec<Line3D>) {
        let coord = |node: usize| {
            let [x, y] = self.position[node];
            Coord3D::new(x, y, self.z[node])
        };
        for node in self.pieces() {
            let next = self.next[node];
            if self.position[node] != self.position[next] {
                let line_id = self.lines[self.source[node]].line_id;
                out.push(Line3D::new(coord(node), coord(next), line_id));
            }
        }
    }
}

/// Snap each source polyline to the noded vertices of all of them.
///
/// Returns the snapped segments and the number of reference candidates inspected.
pub(crate) fn snap_whole_lines(
    lines: &[Line3D],
    polylines: &[Range<usize>],
    tolerance: f64,
    z_policy: ZPolicy,
    execution_policy: Option<&ExecutionPolicy>,
) -> crate::Result<(Vec<Line3D>, usize)> {
    if let Some(policy) = execution_policy {
        policy.check_cancelled(STAGE)?;
    }
    if lines.is_empty() || tolerance <= 0.0 {
        return Ok((lines.to_vec(), 0));
    }

    let vertices = reference_vertices(lines, execution_policy)?;
    let entries = vertices
        .iter()
        .enumerate()
        .map(|(index, &vertex)| IndexedEnvelope {
            aabb: AABB::from_point(vertex),
            index,
        })
        .collect();
    let mut references = References {
        vertices,
        index: RStarBackend::new(entries),
        tolerance,
        execution_policy,
        candidates: 0,
    };
    let z_resolver = SnapNoder::new(0.0).with_z_policy(z_policy);
    let mut snapped = Vec::with_capacity(references.vertices.len().max(lines.len()));
    for (index, range) in polylines.iter().enumerate() {
        poll(execution_policy, index)?;
        let segments = &lines[range.clone()];
        if !segments.iter().all(is_finite) {
            snapped.extend_from_slice(segments);
            continue;
        }
        if segments.iter().all(|l| xy(l.start) == xy(l.end)) {
            continue;
        }
        let mut line = Polyline::new(lines, range.clone(), &z_resolver);
        line.snap_vertices(&mut references)?;
        line.snap_segments(&mut references)?;
        line.emit(&mut snapped);
    }
    if let Some(policy) = execution_policy {
        policy.check_cancelled(STAGE)?;
    }
    Ok((snapped, references.candidates))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::options::CancellationToken;
    use rand::{rngs::StdRng, Rng, SeedableRng};

    /// The two passes written directly over a coordinate list, without indexes.
    fn snap_by_scanning(line: &[Xy], references: &[Xy], tolerance: f64) -> Vec<Xy> {
        let mut c = line.to_vec();
        let closed = c[0] == c[c.len() - 1];
        for &r in references {
            let vertices = c.len() - usize::from(closed);
            let (mut best, mut best_distance) = (None, tolerance);
            for (i, &p) in c[..vertices].iter().enumerate() {
                let d = distance(p, r);
                if d == 0.0 {
                    best = None;
                    break;
                }
                if d < best_distance {
                    (best, best_distance) = (Some(i), d);
                }
            }
            if let Some(i) = best {
                c[i] = r;
                if closed && i == 0 {
                    c[vertices] = r;
                }
            }
        }
        for &r in references {
            let (mut best, mut best_distance) = (None, tolerance);
            for i in 0..c.len() - 1 {
                if c[i] == r || c[i + 1] == r {
                    best = None;
                    break;
                }
                let (d, t) = piece_distance(r, c[i], c[i + 1]);
                if d < best_distance {
                    (best, best_distance) = (Some((i, t)), d);
                }
                if d == 0.0 {
                    break;
                }
            }
            let Some((i, t)) = best else { continue };
            if t > 0.0 && t < 1.0 {
                c.insert(i + 1, r);
                continue;
            }
            let last = c.len() - 1;
            let v = if t >= 1.0 { i + 1 } else { i };
            let seam = closed && (v == 0 || v == last);
            let before = if seam {
                Some(last - 1)
            } else {
                v.checked_sub(1)
            };
            let after = if seam {
                Some(1)
            } else {
                Some(v + 1).filter(|&n| n <= last)
            };
            let old = c[v];
            let to_before = before.map_or(f64::INFINITY, |n| segment_distance(old, c[n], r).0);
            let to_after = after.map_or(f64::INFINITY, |n| segment_distance(old, r, c[n]).0);
            c[v] = r;
            if seam {
                (c[0], c[last]) = (r, r);
            }
            if to_before < to_after || (to_before == to_after && t >= 1.0) {
                c.insert(before.unwrap() + 1, old);
            } else {
                c.insert(after.unwrap(), old);
            }
        }
        c.dedup();
        c
    }

    fn flatten(polylines: &[Vec<Xy>]) -> (Vec<Line3D>, Vec<Range<usize>>) {
        let mut lines = Vec::new();
        let mut ranges = Vec::new();
        for (id, polyline) in polylines.iter().enumerate() {
            let start = lines.len();
            lines.extend(polyline.windows(2).map(|w| {
                Line3D::new(
                    Coord3D::new(w[0][0], w[0][1], 0.0),
                    Coord3D::new(w[1][0], w[1][1], 0.0),
                    id as u32,
                )
            }));
            ranges.push(start..lines.len());
        }
        (lines, ranges)
    }

    fn assert_matches_scan(polylines: &[Vec<Xy>], tolerance: f64) {
        let (lines, ranges) = flatten(polylines);
        let references = reference_vertices(&lines, None).unwrap();
        let (snapped, _) =
            snap_whole_lines(&lines, &ranges, tolerance, ZPolicy::Ignore, None).unwrap();
        for (id, polyline) in polylines.iter().enumerate() {
            let pieces = snapped
                .iter()
                .filter(|line| line.line_id == id as u32)
                .collect::<Vec<_>>();
            let actual = std::iter::once(xy(pieces[0].start))
                .chain(pieces.iter().map(|line| xy(line.end)))
                .collect::<Vec<_>>();
            assert_eq!(
                actual,
                snap_by_scanning(polyline, &references, tolerance),
                "{polylines:?} {tolerance}"
            );
        }
    }

    #[test]
    fn indexed_editing_matches_a_plain_scan() {
        let mut rng = StdRng::seed_from_u64(7);
        for case in 0..600 {
            // Odd cases use a coarse lattice, which is full of exact ties.
            let lattice = case % 2 == 1;
            let mut polylines = Vec::new();
            for _ in 0..rng.gen_range(1..6) {
                let mut polyline = (0..rng.gen_range(2..7))
                    .map(|_| {
                        if lattice {
                            [0, 1].map(|_| f64::from(rng.gen_range(0..7)) / 4.0)
                        } else {
                            [0, 1].map(|_| rng.gen_range(0.0..3.0))
                        }
                    })
                    .collect::<Vec<Xy>>();
                if rng.gen_bool(0.5) {
                    polyline.push(polyline[0]);
                }
                if polyline.iter().any(|p| *p != polyline[0]) {
                    polylines.push(polyline);
                }
            }
            if !polylines.is_empty() {
                // Tolerances up to the vertex spacing make lines drift a long way.
                let tolerance = [0.05, 0.2, 0.25, 0.3, 0.6][rng.gen_range(0..5)];
                assert_matches_scan(&polylines, tolerance);
            }
        }
    }

    #[test]
    fn long_lines_use_the_segment_index_without_changing_the_result() {
        let mut rng = StdRng::seed_from_u64(11);
        for _ in 0..4 {
            let curve = |offset: f64, count: usize| {
                (0..=count)
                    .map(|i| {
                        let x = 20.0 * i as f64 / count as f64;
                        [x, offset + x.sin() * 0.4]
                    })
                    .collect::<Vec<Xy>>()
            };
            let mut polylines = vec![curve(0.0, 300), curve(0.03, 170)];
            polylines.push(vec![[0.0, -1.0], [20.0, 1.0]]);
            for _ in 0..90 {
                let x = rng.gen_range(0.0..20.0);
                polylines.push(vec![[x, -1.5], [x + rng.gen_range(-0.5..0.5), 1.5]]);
            }
            assert_matches_scan(&polylines, 0.05);
        }
    }

    #[test]
    fn candidate_work_stays_local_and_observes_cancellation() {
        let polylines = (0..100)
            .flat_map(|i| {
                let y = f64::from(i) * 2.0;
                [
                    vec![[0.0, y], [100.0, y]],
                    vec![[50.0, y + 0.25], [50.5, y + 0.75]],
                ]
            })
            .collect::<Vec<_>>();
        let (lines, ranges) = flatten(&polylines);
        let (_, candidates) =
            snap_whole_lines(&lines, &ranges, 0.5, ZPolicy::Ignore, None).unwrap();
        assert!((1..4_000).contains(&candidates), "{candidates}");

        // Everything is within tolerance here, so candidates far outnumber noding work.
        let polylines = (0..60)
            .map(|i| vec![[f64::from(i), 0.0], [f64::from(i), 1.0]])
            .collect::<Vec<_>>();
        let (lines, ranges) = flatten(&polylines);
        let token = CancellationToken::new();
        let policy = ExecutionPolicy {
            cancel_at_work_item: Some((token.clone(), 4_096)),
            cancellation_token: Some(token),
            ..Default::default()
        };
        let error = snap_whole_lines(&lines, &ranges, 100.0, ZPolicy::Ignore, Some(&policy))
            .map(|(_, candidates)| candidates)
            .unwrap_err();
        assert!(
            matches!(&error, PolygonizeError::Cancelled { stage } if stage == "pre_snap"),
            "{error}"
        );
    }

    #[test]
    fn a_point_exactly_at_the_tolerance_stays_out_despite_rounding() {
        // The plain formula rounds this 0.05 offset down to 0.049999999999999996.
        let polylines = [
            vec![[-0.05, 1.9], [-0.05, -0.9]],
            vec![[0.0, 0.6813659821756526], [3.0, 0.0]],
        ];
        let (lines, ranges) = flatten(&polylines);
        let snap = |tolerance| {
            snap_whole_lines(&lines, &ranges, tolerance, ZPolicy::Ignore, None)
                .unwrap()
                .0
                .len()
        };
        assert_eq!((snap(0.05), snap(0.0501)), (2, 3));
    }

    #[test]
    fn crossings_are_correctly_rounded() {
        // Thirds are not representable, so the nearest f64 is the best possible answer.
        let line = |a: Xy, b: Xy| flatten(&[vec![a, b]]).0[0];
        let crossing =
            accurate_crossing(&line([0.0, 0.0], [1.0, 1.0]), &line([0.0, 1.0], [0.5, 0.0]));
        assert_eq!(crossing, Some([1.0 / 3.0, 1.0 / 3.0]));
        let offset = 1_048_576.0;
        let crossing = accurate_crossing(
            &line([offset, offset], [offset + 1.0, offset + 1.0]),
            &line([offset, offset + 1.0], [offset + 0.5, offset]),
        );
        assert_eq!(crossing, Some([offset + 1.0 / 3.0, offset + 1.0 / 3.0]));
        let parallel =
            accurate_crossing(&line([0.0, 0.0], [1.0, 1.0]), &line([0.0, 1.0], [1.0, 2.0]));
        assert_eq!(parallel, None);
    }

    #[test]
    fn nearly_parallel_lines_add_one_reference_per_crossing() {
        // Noding these to a fixed point makes their rounded pieces cross again and again.
        let polylines = (0..12)
            .map(|i| {
                let slope = f64::from(i) * 1e-9;
                vec![[1e6, 7.0 + slope], [1e6 + 97.0, 8.3 - slope * 1.7]]
            })
            .collect::<Vec<_>>();
        let (lines, _) = flatten(&polylines);
        let references = reference_vertices(&lines, None).unwrap();
        let ends = |line: &Line3D| [xy(line.start), xy(line.end)];
        for &p in &references {
            if lines.iter().any(|line| ends(line).contains(&p)) {
                continue;
            }
            assert!((1..lines.len()).any(|i| lines[..i]
                .iter()
                .any(|line| accurate_crossing(line, &lines[i]) == Some(p))));
        }
    }

    #[test]
    fn near_vertices_fold_only_when_plain_noding_is_inexact() {
        let base = 1e6;
        let near = |a: Xy, b: Xy| distance(a, b) < 1e-9;
        // Two vertices 4.7e-10 apart that no other line disturbs.
        let (first, second) = ([base, base], [base + 4.7e-10, base]);
        let pair = [
            vec![first, [base - 9.0, base + 1.0]],
            vec![second, [base + 9.0, base + 2.0]],
        ];
        let references = |polylines: &[Vec<Xy>]| {
            let (lines, _) = flatten(polylines);
            reference_vertices(&lines, None).unwrap()
        };
        let kept = references(&pair);
        assert!(kept.contains(&first) && kept.contains(&second));

        // An edge digitised twice: the copy's extra vertex is one ulp off the edge, and
        // the rounded crossings cannot separate the two.
        let sliver = [
            vec![[base + 50.0, base + 10.0], [base + 97.0, base + 43.0]],
            vec![
                [base + 50.0, base + 10.0],
                [base + 61.3, base + 10.0 + 33.0 * 11.3 / 47.0],
                [base + 80.1, base + 10.0 + 33.0 * 30.1 / 47.0],
                [base + 97.0, base + 43.0],
            ],
            vec![
                [base + 97.0, base + 43.0 + 1.2e-10],
                [base + 72.7, base + 10.0 + 33.0 * 22.7 / 47.0],
                [base + 50.0, base + 10.0 - 1.2e-10],
            ],
        ];
        let kept = references(&[&pair[..], &sliver[..]].concat());
        assert!(kept.contains(&first) && !kept.contains(&second));
        for (i, &p) in kept.iter().enumerate() {
            assert!(!kept[..i].iter().any(|&q| near(p, q)));
        }
        // The first vertex in the input wins, whatever line it belongs to.
        let kept = references(&[&sliver[..], &[pair[1].clone(), pair[0].clone()]].concat());
        assert!(kept.contains(&second) && !kept.contains(&first));
    }

    #[test]
    fn polylines_come_from_declarations_then_ids_and_shared_ends() {
        let line = |a: Xy, b: Xy, id| {
            Line3D::new(
                Coord3D::new(a[0], a[1], 0.0),
                Coord3D::new(b[0], b[1], 0.0),
                id,
            )
        };
        let (a, b, c) = ([0.0, 0.0], [1.0, 0.0], [1.0, 1.0]);
        let lines = [
            line(a, b, 0),
            line(b, c, 0),
            line(c, a, 0),
            line(a, [5.0, 5.0], 0),
            line([5.0, 5.0], [6.0, 5.0], 1),
        ];
        // The ring ends at its own start, and the ID changes before the last one.
        assert_eq!(source_polylines(&lines, &[]), [0..3, 3..4, 4..5]);
        let declared = |segment_start, segment_count| SourceLineString {
            segment_start,
            segment_count,
            source_id: Some(0),
            kind: SourceChainKind::Original,
        };
        assert_eq!(
            source_polylines(&lines, &[declared(0, 1), declared(1, 3)]),
            [0..1, 1..4, 4..5]
        );
        // A declaration that spans a gap is split there.
        assert_eq!(
            source_polylines(&[lines[0], lines[2]], &[declared(0, 2)]),
            [0..1, 1..2]
        );
    }
}
