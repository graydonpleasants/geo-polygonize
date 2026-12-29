# Pre-snap fixtures

The CFB fixtures below protect how pre-snap closes small gaps. All of their
geometry is invented.

- `SnapStrategy::GeosCompat`, and so `cfb_robust_v1`, snaps whole source lines as
  GEOS does; see [pre-snap](guide/noding-guarantees.md#pre-snap-and-execution-controls).
- `SnapStrategy::Grid` snaps each segment. Since #1561 it also keeps references that
  lie just beyond a moved end, so that moving the end does not reopen a gap that is
  within tolerance.

## Small exact cases

- `endpoint_region_microface`: two lines cross just before their ends. Whole-line
  snapping closes no face. `Grid` closes one triangle of area 0.005.
- `grid_restored_microfaces`: three lines cross each other just before their ends.
  Whole-line snapping closes one triangle of area 0.0059107422358875; the profile
  returns that exact area because it restores source coordinates after the 0.1
  topology grid. `Grid` closes two triangles of areas 0.005 and 0.01.

Face counts with `Grid` and the other `cfb_robust_v1` options:

| Fixture | Faces | Faces without endpoint-region insertion |
| --- | ---: | ---: |
| `endpoint_region_microface` | 1 | 0 |
| `grid_restored_microfaces` | 2 | 0 |
| `synthetic_corridor` | 61 | 37 |
| `synthetic_blocks` | 1,345 | 946 |

The last column comes from running each fixture with only that change undone.
`grid_endpoint_reference_insertions_retain_reviewed_microfaces` checks the first two
rows, with areas, simple triangular structure and exact boundary source IDs.

## Large generated cases

`scripts/generate_synthetic_fixtures.py` lays out `synthetic_blocks` and
`synthetic_corridor` from constants and fixed seeds. It writes only `lines`; the
`expected` block is reviewed and edited by hand. After changing the generator:

```sh
python scripts/generate_synthetic_fixtures.py
cargo test --locked -p geo-polygonize-core --test cfb_fixtures
python -m pytest tests/test_cfb_fixtures.py
```

## Comparison with GEOS

Checked with Shapely 2.1.2 / GEOS 3.13.1, using a 0.5 snap, `unary_union` and
`polygonize_full`.

With floating precision, every fixture named here has the same face, dangle,
cut-edge and owned-hole counts as GEOS, and every face matches by area and centroid
within 0.0001. `whole_line_pre_snap_matches_geos_without_the_topology_grid` checks the
face and dangle counts and total areas.

`cfb_robust_v1` adds a 0.1 topology grid, which the Shapely recipe does not have. Its
face, cut-edge and owned-hole counts are still the same. The differences are:

- `synthetic_blocks`: 753 dangles instead of 755, because the grid absorbs two that
  are shorter than 0.03. The total area differs by 0.011 in 17,313,542.
- `synthetic_corridor`: the total area differs by 2.0 in 213,208.
- `near_coincident_endpoints`: 3 dangles instead of 5.

## Interpretation limits

The profile returns raw bounded faces without a minimum-area filter, so
microfaces are not lot-sized regions. These fixtures record reviewed native
output; matching GEOS here does not prove parity on other inputs. Store the library
version and repository commit alongside the profile ID when comparing geometry or
provenance across versions.

For the combination with point-touch ring extraction (#1562), see
`pre_snap_point_touch_integration.rs` and the
[point-touch notes](point-touch-ring-regression.md).
