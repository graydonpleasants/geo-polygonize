mod common {
    pub mod cfb_fixture;
}

use common::cfb_fixture::{cfb_fixture_paths, fixture_lines, read_cfb_fixture, run_cfb_fixture};
use geo_polygonize_core::polygonize;
use geo_polygonize_core::{NodingGuarantee, PolygonizerOptions, PrecisionModel, SnapStrategy};

#[test]
fn cfb_fixtures_match_expected_output() {
    let paths = cfb_fixture_paths();
    assert!(!paths.is_empty(), "expected at least one CFB fixture");

    for path in paths {
        let fixture = read_cfb_fixture(&path);
        run_cfb_fixture(&fixture);
    }
}

#[test]
fn cfb_endpoint_microface_groups_match_geos_whole_line_snapping() {
    let fixture = cfb_fixture_paths()
        .into_iter()
        .map(|path| read_cfb_fixture(&path))
        .find(|fixture| fixture.case_id == "large_lot_block_anon_curb_snap_gap")
        .expect("the public curb fixture must exist");

    // Per-segment pre-snap closed three microfaces in these source groups. Shapely
    // 2.1.2 / GEOS 3.13.1 snapping gives the areas below for the same lines.
    for (ids, expected_areas) in [
        (vec![207, 2803], vec![]),
        (
            vec![2262, 3038, 3057],
            vec![0.000000016298022857, 0.000003961186064881],
        ),
    ] {
        let lines = fixture_lines(&fixture)
            .into_iter()
            .filter(|line| ids.contains(&line.line_id));
        // Shapely has no counterpart to the profile's fixed grid.
        let options = PolygonizerOptions {
            precision_model: PrecisionModel::Floating,
            ..PolygonizerOptions::cfb_robust_v1()
        };
        let result = polygonize(lines, &options).unwrap();
        let mut areas: Vec<_> = result
            .polygons
            .iter()
            .map(|polygon| polygon.unsigned_area_2d())
            .collect();
        areas.sort_by(f64::total_cmp);
        assert_eq!(areas.len(), expected_areas.len(), "{ids:?}");
        for (actual, expected) in areas.into_iter().zip(expected_areas) {
            assert!((actual - expected).abs() < 1e-10);
        }
        assert!(result.invalid_rings.is_empty());
    }
}

#[test]
fn cfb_fixtures_pass_certified_fixed_precision_noding() {
    for path in cfb_fixture_paths() {
        let fixture = read_cfb_fixture(&path);
        let mut options = PolygonizerOptions::cfb_robust_v1();
        options.snap_strategy = SnapStrategy::Grid;
        options.noding.guarantee = NodingGuarantee::CertifiedFixedPrecision;

        polygonize(fixture_lines(&fixture), &options)
            .unwrap_or_else(|err| panic!("{} failed certification: {err}", fixture.case_id));
    }
}
