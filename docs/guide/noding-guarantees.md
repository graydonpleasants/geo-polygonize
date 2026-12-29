# Noding and precision guarantees

Noding makes every topological intersection an endpoint on every incident
segment and normalizes collinear overlap before graph construction. Precision
controls which XY coordinates participate in that topology. They are separate
choices: a fixed grid can round coordinates without noding, and floating noding
can insert intersections without rounding to a grid.

## Choosing a guarantee

| Configuration | Work performed | Contract |
| --- | --- | --- |
| `node_input = false`, `Unchecked` | No intersection insertion. Fixed precision still rounds endpoints. | The caller asserts that the resulting linework is already noded. |
| `node_input = false`, `Validate` | No intersection insertion, followed by the independent validator. | Returns a typed error if the supplied or rounded linework is not fully noded. |
| `node_input = true`, `Unchecked` | Iterative floating or grid candidate noding. | Produces the noder's result without certifying its postcondition. |
| `node_input = true`, `Validate` | Ordinary noding, followed by the independent validator. | Succeeds only when the produced segments pass the full-noding checks. |
| `CertifiedFixedPrecision` | Hot-pixel snap rounding, followed by the independent validator. | Succeeds only for a validated fixed-grid result. |

`CertifiedFixedPrecision` requires all of the following:

- `node_input = true`;
- `PrecisionModel::FixedGrid` with a finite positive `grid_size`;
- the `Snap` backend; and
- `SnapStrategy::Grid`.

Other combinations return `UnsupportedOptionCombination` before geometry work.
Certification is a postcondition for the selected grid, not a claim that the
grid preserves the application's intended narrow features or distinct points.

## Validator postcondition

The independent validator rejects the first deterministic segment pair that
contains:

- a zero-length segment;
- an intersection that is not an endpoint of both segments; or
- an unnormalized collinear overlap.

Failures use the structured noding-validation error family and retain segment
indices plus the failure kind. Validation checks the segments produced by
noding, precision rounding, coordinate restoration, and Z reconciliation; it
does not merely re-check the original input.

## Floating and fixed precision

`PrecisionModel::Floating` preserves source endpoints and computes inserted
intersection coordinates in `f64`. It avoids intentional quantization, but it
does not make floating predicates or constructed coordinates exact real-number
arithmetic.

`PrecisionModel::FixedGrid { grid_size }` maps topology coordinates to integer
grid indices separated by `grid_size` in the input coordinate units. A smaller
grid retains more coordinate detail but may require larger exact grid indices;
a larger grid is more aggressive and can collapse short segments, narrow gaps,
or nearby vertices. Certified inputs must fit the supported integer grid range.

Use `SnapStrategy::Grid` when grid coordinates are the desired output contract.
`GeosCompat` uses the grid for topology and then restores one deterministic
nearest source XY per snapped node. That improves source-coordinate fidelity for
compatibility work, but it is not `set_precision` emulation and is intentionally
ineligible for `CertifiedFixedPrecision`.

## Pre-snap and execution controls

`pre_snap_tolerance` optionally moves input linework onto nearby reference
vertices before noding and therefore requires `node_input = true`. It changes
semantic geometry and should use a tolerance expressed in the same units as the
input. The reference vertices are the vertices of the floating-noded input.
Pre-snap and the subsequent precision grid remain separate geometry-changing
policies. `snap_strategy` selects how pre-snap works.

### `Grid`: per-segment pre-snap

Every segment is handled alone. Pre-snap selects the nearest different reference
for each segment endpoint within the inclusive tolerance, and inserts nearby
reference vertices into the moved segments. Reference insertion includes the
finite segment's endpoint regions: a nearby reference just beyond a moved endpoint
extends the segment through both points. This prevents endpoint relocation from
discarding an in-tolerance gap connector. It is not a connected-cluster endpoint
merger, and it does not match GEOS whole-LineString snapping.

### `GeosCompat`: whole-line pre-snap

Every source polyline is handled as a unit, to match Shapely/GEOS
`snap(line, unary_union(all_lines), tolerance)`. The tolerance is exclusive: a
vertex exactly at the tolerance does not snap. Each polyline gets two passes over
the reference vertices, in order:

1. The closest line vertex strictly within tolerance moves to the reference. If
   the line already has a vertex exactly there, nothing moves. The first and last
   vertices of a closed line stay equal.
2. A reference that is not yet a line vertex is inserted once, into the closest
   segment strictly within tolerance. If it projects past the end of that segment,
   it replaces the end vertex, and the old vertex is re-inserted into the closer of
   the two adjacent segments.

**Reference order matters.** References are used in the order they are first met
when walking the input lines from start to end, which is also the order of GEOS's
own union. The result is deterministic for a given input, but reordering or
reversing input lines can change which vertex wins when several are within
tolerance, exactly as it does in GEOS.

**Line boundaries matter.** They come from the input:

| Entry point | What is snapped as one line |
| --- | --- |
| Python, Wasm buffers | each `offsets` entry (`line_ids` play no part) |
| GeoArrow, GeoParquet, FlatGeobuf | each LineString or MultiLineString member |
| Wasm GeoJSON, tiled geometries | each LineString, MultiLineString member or polygon ring |
| Rust `polygonize_line_strings` | each line string |
| Rust `Line3D` functions | consecutive segments with equal `line_id` that meet end-to-start; a run also ends where it closes a ring |

Loose segments with distinct IDs, or in shuffled order, are therefore snapped as
separate two-point lines. That is what GEOS does with the same two-point lines, but
it differs from snapping the polyline they came from. Tiled calls snap each tile
against the references that tile can see, so a line that extends beyond the halo
can snap differently from an untiled call.

Snapped points keep their line's source ID. Their Z comes from the closest input
segment of that line under the selected Z policy, and a vertex shared by two
segments of one line receives a single Z.

Three differences from Shapely remain:

- The final unchecked floating noding is iterative. After snapping, nearly coincident
  edges can leave a split unmade, which merges two faces, or add faces with
  near-zero area.
- Sometimes rounded crossings leave noded segments that still cross or touch away from
  their ends, mostly where edges nearly coincide. GEOS then merges vertices closer than
  1e-12 of the largest coordinate, keeping the one that comes first in the input. The
  reference vertices here follow the same rule, but a few merged crossings can still
  differ by about that distance or come in a different order.
- A fixed precision grid, which `cfb_robust_v1` enables, has no counterpart in the
  Shapely recipe.

When line vertices are closer together than the tolerance, a crossing or touching line
can follow them one by one. GEOS does this too. Keep the tolerance below the vertex
spacing to avoid it; the extra vertices also make pre-snap slower.

`tests/test_geos_pre_snap_parity.py` measures the match rate on seeded
synthetic linework.

Execution budgets and cancellation are non-semantic controls. They can stop
noding or validation with a structured resource/cancellation error, but raising
a budget does not change the selected precision or guarantee. Diagnostics and
bounded traces report physical candidate, predicate, split, and validation work
without selecting a different algorithm through public semantic options.
