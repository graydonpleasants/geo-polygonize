mod common {
    pub mod cfb_fixture;
}

use common::cfb_fixture::{
    cfb_fixture_paths, fixture_lines, read_cfb_fixture, run_cfb_fixture, CfbFixture,
};
use geo_polygonize_core::polygonize;
use geo_polygonize_core::{
    NodingGuarantee, PolygonizerOptions, PolygonizerResult, PrecisionModel, SnapStrategy,
};

#[test]
fn cfb_fixtures_match_expected_output() {
    let paths = cfb_fixture_paths();
    assert!(!paths.is_empty(), "expected at least one CFB fixture");

    for path in paths {
        let fixture = read_cfb_fixture(&path);
        run_cfb_fixture(&fixture);
    }
}

fn cfb_fixture(case_id: &str) -> CfbFixture {
    cfb_fixture_paths()
        .into_iter()
        .map(|path| read_cfb_fixture(&path))
        .find(|fixture| fixture.case_id == case_id)
        .unwrap_or_else(|| panic!("fixture {case_id} must exist"))
}

fn sorted_areas(result: &PolygonizerResult) -> Vec<f64> {
    let mut areas: Vec<_> = result
        .polygons
        .iter()
        .map(|polygon| polygon.unsigned_area_2d())
        .collect();
    areas.sort_by(f64::total_cmp);
    areas
}

#[test]
fn grid_endpoint_reference_insertions_retain_reviewed_microfaces() {
    // `Grid` pre-snap works per segment. Neither group has any face without
    // endpoint-region reference insertion.
    for (case_id, expected_areas) in [
        ("endpoint_region_microface", vec![0.005]),
        ("grid_restored_microfaces", vec![0.005, 0.01]),
    ] {
        let fixture = cfb_fixture(case_id);
        let options = PolygonizerOptions {
            snap_strategy: SnapStrategy::Grid,
            ..PolygonizerOptions::cfb_robust_v1()
        };
        let result = polygonize(fixture_lines(&fixture), &options).unwrap();
        assert_eq!(result.polygons.len(), expected_areas.len(), "{case_id}");
        for (actual, expected) in sorted_areas(&result).into_iter().zip(expected_areas) {
            assert!((actual - expected).abs() < 1e-10, "{case_id}");
        }
        let expected_ids: Vec<u64> = fixture.lines.iter().map(|l| u64::from(l.id)).collect();
        for polygon in result.polygons {
            assert_eq!(polygon.exterior.len(), 4);
            assert!(polygon.interiors.is_empty());
            assert_eq!(polygon.provenance.unwrap().boundary_line_ids, expected_ids);
        }
        assert!(result.invalid_rings.is_empty());
    }
}

#[test]
fn whole_line_pre_snap_matches_geos_without_the_topology_grid() {
    // Face count, dangle count, total area and area tolerance from Shapely 2.1.2 /
    // GEOS 3.13.1: `snap(line, unary_union(lines), 0.5)`, then `polygonize_full`.
    for (case_id, faces, dangles, area, tolerance) in [
        ("bridged_island", 3, 1, 1300.0, 1e-10),
        ("endpoint_region_microface", 0, 4, 0.0, 1e-10),
        ("grid_restored_microfaces", 1, 4, 0.0059107422358875, 1e-10),
        ("near_coincident_endpoints", 0, 5, 0.0, 1e-10),
        ("synthetic_blocks", 1345, 755, 17_313_542.414_944_54, 1e-6),
        ("synthetic_corridor", 61, 17, 213_207.866_543_267, 1e-6),
    ] {
        let options = PolygonizerOptions {
            precision_model: PrecisionModel::Floating,
            ..PolygonizerOptions::cfb_robust_v1()
        };
        let result = polygonize(fixture_lines(&cfb_fixture(case_id)), &options).unwrap();
        assert_eq!(result.polygons.len(), faces, "{case_id} faces");
        assert_eq!(result.dangles.len(), dangles, "{case_id} dangles");
        let actual: f64 = sorted_areas(&result).into_iter().sum();
        assert!(
            (actual - area).abs() < tolerance,
            "{case_id} area: {actual}"
        );
        assert!(result.invalid_rings.is_empty(), "{case_id}");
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
