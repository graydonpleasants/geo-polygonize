# Reviewed endpoint-reference fixture changes

> **Superseded for `GeosCompat`.** This page records the per-segment pre-snap of
> 1.3.0. `SnapStrategy::GeosCompat`, and so `cfb_robust_v1`, now snaps whole lines as
> GEOS does; see [pre-snap](guide/noding-guarantees.md#pre-snap-and-execution-controls)
> and [the fixture review below](#whole-line-pre-snap). `SnapStrategy::Grid` still
> behaves as described here.

The endpoint-region insertion correction changes one existing public CFB fixture,
`large_lot_block_anon_curb_snap_gap`. Its original source coordinates, line IDs,
`cfb_robust_v1` options, and area tolerance are unchanged. Only the reviewed
expected polygon count, summed area, dangle count, and explanation are updated.

| Metric | Previous output | Corrected output |
| --- | ---: | ---: |
| Polygons | 1,253 | 1,256 |
| Summed polygon area | 8,797,796.79145574 | 8,797,796.791472947 |
| Dangles | 2,570 | 2,569 |
| Cuts | 49 | 49 |
| Invalid rings | 0 | 0 |
| Owned holes | 10 | 10 |

All 1,256 polygons were independently checked with Shapely 2.1.2 / GEOS 3.13.1:
they are valid, and there are no positive-area overlapping polygon pairs. The
union gains approximately 0.00001722032380155 square input units and loses no
area. The other three public CFB fixtures retain their geometry and all asserted
metrics, including the Z-conflict and boundary-source-ID checks.

## Small exact reductions

Two subsets of the original public fixture reproduce the three added faces:

- Source IDs `207, 2803`: one triangle of area 0.000185459140050504. It is split
  from an existing face, and its short edge accounts for the removed dangle.
  The old pre-snap result has an open boundary; corrected pre-snap contains all
  three sides. GEOS independently polygonizes that same prepared face exactly.
- Source IDs `2262, 3038, 3057`: two triangles of areas 0.000015179968006478 and
  0.000002040355795070. These depend on both the corrected pre-snap insertion
  and the existing grid/source-coordinate-restoration policy. They are valid
  native boundaries, but are not claimed to match GEOS whole-LineString snapping.

At the time, the `cfb_endpoint_reference_insertions_retain_reviewed_microfaces`
regression used those original source groups and asserted triangle counts, positive areas,
simple triangular structure, and exact boundary source IDs. Both groups produce
zero faces before the endpoint correction. Run it together with the complete
fixture gates:

```sh
cargo test --locked -p geo-polygonize-core --test cfb_fixtures
```

## Interpretation limits

The profile returns raw bounded faces without an application minimum-area filter.
These are three microfaces, not three recovered lot-sized regions. The historical
comparison with 1,253 area-filtered GEOS polygons is no longer a claim of equal
raw counts. Source attribution can also gain IDs on retained faces when inserted
connectors overlap their boundaries; unchanged geometry does not imply unchanged
provenance.

This is a deliberately reviewed geometry expectation change, not a blanket golden
regeneration or proof of GEOS topology parity. Application filtering, source
priority, grading, and the versioned profile/release contract remain adoption
decisions outside this correctness patch.

## Integration with point-touch ring extraction

The endpoint fix is stacked above the ring-extraction correction in #1562.
The joint regression closes a gapped outer boundary containing an inner triangle
that touches the opposite corner. With both corrections, the outer polygon has
area 41.55 and owns the triangular hole; the inner face has area 3. Each fix
alone fails this regression.

The test checks 512 combinations of precision, tolerance, feature order and edge
direction. Every combination retains simple boundaries, exact source sets, and
an identical full topology fingerprint within its selected options. No dangles,
cuts or invalid rings remain. The unchanged `cfb_robust_v1` options are covered;
modified options are tested without claiming that profile identifier.

This qualifies the combined core behavior on the retained fixtures. It does not
qualify application filters, source-priority rules or grading. Store the library
version and repository commit alongside the options/profile ID when comparing
geometry and provenance across this correction; a profile ID alone does not
identify the implementation that produced a stored result.

## Whole-line pre-snap

Whole-line pre-snap changes `cfb_robust_v1` output for one of the four public CFB
fixtures, `large_lot_block_anon_curb_snap_gap`. The other three keep the same
geometry, boundary source IDs and asserted metrics. In
`large_lot_block_anon_rw_unassigned_hole`, 66 per-edge representative IDs change where
coincident lines share an edge.

| Metric | Per-segment (1.3.0) | Whole-line |
| --- | ---: | ---: |
| Polygons | 1,256 | 1,258 |
| Summed polygon area | 8,797,796.791472947 | 8,797,798.458213639 |
| Dangles | 2,569 | 2,623 |
| Cuts | 49 | 46 |
| Invalid rings | 0 | 0 |

Of the polygons, 1,225 are identical, 31 are gone and 33 are new. Six identical
polygons gain or lose a boundary source ID. All 1,258 are valid and none overlap.

Shapely 2.1.2 / GEOS 3.13.1 returns 1,261 faces for the same lines and tolerance.
Faces are matched by area (4 decimals) and centroid (3 decimals):

| Native configuration | Per-segment (1.3.0) | Whole-line |
| --- | ---: | ---: |
| Floating precision | 1,194 | 1,251 |
| `cfb_robust_v1` (0.1 grid) | 1,033 | 1,045 |

The fixed grid, which Shapely's recipe does not have, accounts for most of the
profile's remaining difference. The ten faces that differ in floating precision come
from 20 of the 3,774 source lines, which GEOS snaps differently. On this input GEOS's
union drops crossings that lie within about 1e-7 of a vertex, although it keeps them
when the two lines are unioned alone. The reference vertices here keep them.

The two source groups above were rechecked against GEOS. Lines `207, 2803` close no
face in either library. Lines `2262, 3038, 3057` give the same two microfaces in both
when the grid is off. `cfb_endpoint_microface_groups_match_geos_whole_line_snapping`
asserts this.
