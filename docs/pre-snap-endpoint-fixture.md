# Endpoint-region pre-snap fixtures

Pre-snap moves each line end to a nearby reference vertex. Since #1561 it also
keeps references that lie just beyond a moved end, so that moving the end does
not reopen a gap that is within tolerance. The CFB fixtures below protect that
behaviour. All of their geometry is invented.

| Fixture | Faces | Faces without endpoint-region insertion |
| --- | ---: | ---: |
| `endpoint_region_microface` | 1 | 0 |
| `grid_restored_microfaces` | 2 | 0 |
| `synthetic_corridor` | 61 | 37 |
| `synthetic_blocks` | 1,345 | 946 |

The last column comes from running each fixture with only that change undone.

## Small exact cases

- `endpoint_region_microface`: two lines cross just before their ends. Pre-snap
  moves both ends back to the crossing. Keeping the original end positions as
  references closes one triangle of area 0.0016195950138719.
- `grid_restored_microfaces`: three lines cross each other just before their
  ends, giving triangles of areas 0.0031930827795351 and 0.0059107422358875.
  They also depend on the 0.1 topology grid and on restoring source coordinates.

`cfb_endpoint_reference_insertions_retain_reviewed_microfaces` checks triangle
counts, areas, simple triangular structure and exact boundary source IDs.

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
`polygonize_full`:

- `synthetic_blocks`: the same face, dangle, cut-edge and owned-hole counts. The
  total area differs by 0.011 in 17,313,542.
- `synthetic_corridor`: the same face, cut-edge and owned-hole counts. GEOS
  reports 17 dangles instead of 15, and the total area differs by 1.8 in 213,206.
- `bridged_island`: identical counts and geometry.
- `near_coincident_endpoints`: no faces in either.
- The two microface cases differ by design. GEOS snaps whole lines and returns 0
  faces and 1 face. Native output is valid and has no overlapping faces.

## Interpretation limits

The profile returns raw bounded faces without a minimum-area filter, so
microfaces are not lot-sized regions. These fixtures record reviewed native
output, not GEOS topology parity. Store the library version and repository commit
alongside the profile ID when comparing geometry or provenance across versions.

For the combination with point-touch ring extraction (#1562), see
`pre_snap_point_touch_integration.rs` and the
[point-touch notes](point-touch-ring-regression.md).
