//! `SnapStrategy::GeosCompat` pre-snap behaves like Shapely/GEOS
//! `snap(line, unary_union(all_lines), tolerance)` on whole source polylines.
//! Expected values were read from Shapely 2.1.2 / GEOS 3.13.1.

use geo::{line_string, Coord, Geometry, LineString, Rect};
use geo_polygonize_core::noding::snap::SnapNoder;
use geo_polygonize_core::tiling::TiledPolygonizer;
use geo_polygonize_core::{
    polygonize, polygonize_grouped_lines_with_execution_policy, polygonize_line_strings, Coord3D,
    ExecutionPolicy, Line3D, Polygon3D, PolygonizerOptions, PolygonizerResult, SnapStrategy,
};

fn square() -> LineString<f64> {
    line_string![(x: 0., y: 0.), (x: 10., y: 0.), (x: 10., y: 10.), (x: 0., y: 10.), (x: 0., y: 0.)]
}

fn options(tolerance: f64, snap_strategy: SnapStrategy) -> PolygonizerOptions {
    PolygonizerOptions {
        node_input: true,
        pre_snap_tolerance: tolerance,
        snap_strategy,
        ..Default::default()
    }
}

fn areas(result: &PolygonizerResult) -> Vec<f64> {
    polygon_areas(&result.polygons)
}

fn polygon_areas(polygons: &[Polygon3D]) -> Vec<f64> {
    let mut areas = polygons
        .iter()
        .map(|polygon| {
            let ring = &polygon.exterior;
            let twice: f64 = ring
                .windows(2)
                .map(|w| w[0].x * w[1].y - w[1].x * w[0].y)
                .sum();
            (twice.abs() / 2.0 * 1e4).round() / 1e4
        })
        .collect::<Vec<_>>();
    areas.sort_by(f64::total_cmp);
    areas
}

fn segments(line_id: u32, points: &[(f64, f64, f64)]) -> Vec<Line3D> {
    points
        .windows(2)
        .map(|w| {
            Line3D::new(
                Coord3D::new(w[0].0, w[0].1, w[0].2),
                Coord3D::new(w[1].0, w[1].1, w[1].2),
                line_id,
            )
        })
        .collect()
}

#[test]
fn reference_near_a_corner_keeps_the_corner() {
    let lines = [square(), line_string![(x: 9.95, y: 0.06), (x: 5., y: 5.)]];
    let result = polygonize_line_strings(&lines, &options(0.1, SnapStrategy::GeosCompat)).unwrap();
    assert_eq!(areas(&result), [99.75]);
    assert!(result.polygons[0]
        .exterior
        .iter()
        .any(|c| (c.x, c.y) == (10.0, 0.0)));
}

#[test]
fn tolerance_is_exclusive() {
    let lines = [square(), line_string![(x: 5., y: 0.125), (x: 5., y: 10.)]];
    let faces = |tolerance| {
        areas(
            &polygonize_line_strings(&lines, &options(tolerance, SnapStrategy::GeosCompat))
                .unwrap(),
        )
    };
    assert_eq!(faces(0.125), [100.0]);
    assert_eq!(faces(0.126), [49.6875, 49.6875]);
}

#[test]
fn divider_ending_outside_a_corner_adds_no_sliver() {
    let lines = [
        square(),
        line_string![(x: 10.04, y: -0.05), (x: 0., y: 10.)],
    ];
    let result = polygonize_line_strings(&lines, &options(0.1, SnapStrategy::GeosCompat)).unwrap();
    assert_eq!(areas(&result), [49.9502, 50.2498]);
}

#[test]
fn grid_strategy_keeps_per_segment_pre_snap() {
    let faces = |line, tolerance| {
        areas(
            &polygonize_line_strings([square(), line], &options(tolerance, SnapStrategy::Grid))
                .unwrap(),
        )
    };
    assert_eq!(
        faces(line_string![(x: 9.95, y: 0.06), (x: 5., y: 5.)], 0.1),
        [99.45]
    );
    assert_eq!(
        faces(line_string![(x: 5., y: 0.125), (x: 5., y: 10.)], 0.125),
        [49.6875, 49.6875]
    );
    assert_eq!(
        faces(line_string![(x: 10.04, y: -0.05), (x: 0., y: 10.)], 0.1),
        [0.0002, 49.9502, 50.0498]
    );
}

#[test]
fn loose_segments_are_joined_by_line_id_and_shared_ends() {
    let corners = [
        (0., 0., 0.),
        (10., 0., 0.),
        (10., 10., 0.),
        (0., 10., 0.),
        (0., 0., 0.),
    ];
    let divider = segments(2, &[(9.95, 0.06, 0.), (5., 5., 0.)]);
    let options = options(0.1, SnapStrategy::GeosCompat);

    let mut joined = segments(1, &corners);
    joined.extend(divider.clone());
    assert_eq!(areas(&polygonize(joined, &options).unwrap()), [99.75]);

    // Distinct IDs make every side its own two-point line, so both sides at the
    // corner are snapped separately. Shapely gives the same 99.75 with those lines.
    let mut loose = segments(1, &corners);
    for (index, line) in loose.iter_mut().enumerate() {
        line.line_id = 10 + index as u32;
    }
    loose.extend(divider);
    let loose = SnapNoder::pre_snap_whole_lines(&loose, 0.1);
    let touching = |id| loose.iter().filter(|line| line.line_id == id).count();
    assert_eq!((touching(10), touching(11)), (2, 2));
}

#[test]
fn declared_boundaries_override_matching_ids_and_ends() {
    // The second line starts where the first ends, and every line has ID 0.
    let mut lines = segments(0, &[(0., 0., 0.), (10., 0., 0.)]);
    lines.extend(segments(
        0,
        &[(10., 0., 0.), (10., 10., 0.), (0., 10., 0.), (0., 0., 0.)],
    ));
    lines.extend(segments(0, &[(9.95, 0.06, 0.), (5., 5., 0.)]));
    let options = options(0.1, SnapStrategy::GeosCompat);
    let run = |counts: &[usize]| {
        polygonize_grouped_lines_with_execution_policy(
            lines.clone(),
            counts,
            &options,
            &ExecutionPolicy::default(),
        )
    };
    // Both separate lines pick up the divider's end, which closes a sliver's worth
    // of extra boundary; one ring picks it up once.
    assert_eq!(areas(&run(&[1, 3, 1]).unwrap()), [99.45]);
    assert_eq!(areas(&run(&[4, 1]).unwrap()), [99.75]);
    assert!(run(&[4]).is_err());
}

#[test]
fn tiled_input_snaps_whole_lines() {
    let options = options(0.1, SnapStrategy::GeosCompat);
    let world = Rect::new(Coord { x: -2., y: -2. }, Coord { x: 12., y: 12. });
    for (line, expected) in [
        (
            line_string![(x: 9.95, y: 0.06), (x: 5., y: 5.)],
            vec![99.75],
        ),
        (
            line_string![(x: 10.04, y: -0.05), (x: 0., y: 10.)],
            vec![49.9502, 50.2498],
        ),
    ] {
        let geometries = [Geometry::LineString(square()), Geometry::LineString(line)];
        let mut tiler = TiledPolygonizer::new(world, 7.0)
            .with_buffer(14.0)
            .with_options(options.clone());
        for geometry in &geometries {
            tiler.add_geometry(geometry);
        }
        assert_eq!(
            polygon_areas(&tiler.polygonize().unwrap().polygons),
            expected
        );
    }
}

#[test]
fn snapping_keeps_source_ids_and_gives_each_vertex_one_z() {
    let mut lines = segments(7, &[(0., 0., 0.), (10., 0., 10.), (10., 10., 20.)]);
    lines.extend(segments(9, &[(5., 0.05, 100.), (5., 5., 100.)]));
    let snapped = SnapNoder::pre_snap_whole_lines(&lines, 0.1);
    let long = snapped
        .iter()
        .filter(|line| line.line_id == 7)
        .collect::<Vec<_>>();
    assert_eq!(long.len(), 3);
    assert_eq!(long[0].end, Coord3D::new(5., 0.05, 5.));
    for pair in long.windows(2) {
        assert_eq!(pair[0].end, pair[1].start);
    }
    assert_eq!(snapped.iter().filter(|line| line.line_id == 9).count(), 1);
}
