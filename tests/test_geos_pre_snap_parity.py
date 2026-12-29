"""Seeded comparison of GeosCompat pre-snap with Shapely on synthetic linework.

The reference is `polygonize(unary_union([snap(line, unary_union(lines), tol)]))`.
Run this file directly to print the match rate of the installed wheel:

    python tests/test_geos_pre_snap_parity.py [scenes per family]
"""

import random
import sys

import numpy as np
import pytest

shapely = pytest.importorskip("shapely")

import geo_polygonize  # noqa: E402

SQUARE = [(0, 0), (10, 0), (10, 10), (0, 10), (0, 0)]


def native_faces(lines, tolerance, snap_strategy="GeosCompat"):
    options = geo_polygonize.cfb_robust_options()
    options.update(
        precision_model={"type": "floating"},
        pre_snap_tolerance=tolerance,
        snap_strategy=snap_strategy,
        input_profile_id=None,
    )
    options["diagnostics"] = {"enabled": False, "report_mode": False, "timings": False}
    coords = np.array([point for line in lines for point in line], dtype=np.float64)
    offsets = np.cumsum([0] + [len(line) for line in lines[:-1]]).astype(np.uint32)
    result = geo_polygonize.polygonize_with_options(
        coords=coords.ravel(), offsets=offsets, options=options, stride=2
    )
    return [shapely.Polygon(p.shell, p.holes) for p in result["polygons"]]


def geos_faces(lines, tolerance):
    lines = [shapely.LineString(line) for line in lines]
    reference = shapely.unary_union(lines)
    snapped = shapely.unary_union([shapely.snap(line, reference, tolerance) for line in lines])
    return list(shapely.get_parts(shapely.polygonize([snapped])))


def same_faces(left, right, tolerance=1e-6):
    """One-to-one match on area and centroid."""

    def keys(faces):
        faces = [(face.area, face.centroid.x, face.centroid.y) for face in faces]
        return [face for face in faces if face[0] > 1e-9]

    left, right = keys(left), keys(right)
    if len(left) != len(right):
        return False
    for face in left:
        match = next(
            (o for o in right if all(abs(a - b) <= tolerance for a, b in zip(face, o))), None
        )
        if match is None:
            return False
        right.remove(match)
    return True


def cad_scene(rng):
    """Rectangles with gaps, and dividers that under- or overshoot them."""

    def jitter():
        return rng.uniform(-0.12, 0.12)

    lines = []
    for _ in range(rng.randint(1, 3)):
        x, y = rng.uniform(0, 6), rng.uniform(0, 6)
        w, h = rng.uniform(3, 10), rng.uniform(3, 10)
        if rng.random() < 0.3:
            lines.append([(x, y), (x + w, y), (x + w, y + h)])
            lines.append(
                [(x + w + jitter(), y + h + jitter()), (x, y + h), (x + jitter(), y + jitter())]
            )
        else:
            lines.append([(x, y), (x + w, y), (x + w, y + h), (x, y + h), (x, y)])
        for _ in range(rng.randint(1, 4)):
            low, high = rng.random(), rng.random()
            if rng.random() < 0.3:
                low = rng.choice([0, 1])
            line = [(x + w * low + jitter(), y + jitter())]
            line += [
                (rng.uniform(x, x + w), rng.uniform(y, y + h)) for _ in range(rng.randint(0, 3))
            ]
            line.append((x + w * high + jitter(), y + h + jitter()))
            lines.append(line if rng.random() < 0.5 else line[::-1])
    rng.shuffle(lines)
    return lines, rng.choice([0.05, 0.1, 0.2])


def curve_scene(rng):
    """Finely sampled near-parallel curves whose spacing is close to the tolerance."""
    lines = []
    for _ in range(rng.randint(2, 4)):
        offset, phase, count = rng.uniform(0, 0.5), rng.uniform(0, 6), rng.randint(10, 40)
        lines.append(
            [
                (10 * i / count, offset + np.sin(10 * i / count + phase) * 0.3)
                for i in range(count + 1)
            ]
        )
    for _ in range(4):
        x = rng.uniform(0.5, 9.5)
        lines.append([(x, -1.0), (x + rng.uniform(-1, 1), 2.0)])
    lines.append([(-0.05, -0.9), (10.05, -0.9), (10.05, 1.9), (-0.05, 1.9), (-0.05, -0.9)])
    rng.shuffle(lines)
    return lines, rng.choice([0.05, 0.1])


def dense_scene(rng):
    """Random polylines whose vertices are often closer together than the tolerance."""

    def point():
        return rng.uniform(0, 3), rng.uniform(0, 3)

    lines = []
    for _ in range(rng.randint(3, 8)):
        line = [point() for _ in range(rng.randint(2, 6))]
        if len(line) > 2 and rng.random() < 0.5:
            line.append(line[0])
        lines.append(line)
    return lines, rng.choice([0.05, 0.1, 0.2])


def doubled_scene(rng):
    """Blocks near 1e6 whose shared edges are drawn twice, at most a few 1e-9 apart.

    Plain floating noding often fails here, and GEOS then merges near vertices.
    """
    origin = [rng.uniform(5e5, 1e6) for _ in range(2)]
    angle, gap = rng.uniform(0, np.pi), 10 ** rng.uniform(-10, -8.5)
    cos, sin = float(np.cos(angle)), float(np.sin(angle))

    def place(x, y):
        return origin[0] + cos * x - sin * y, origin[1] + sin * x + cos * y

    def jitter():
        return rng.uniform(-gap, gap)

    lines = []
    for _ in range(rng.randint(2, 5)):
        x, y = rng.choice([0, 50, 100]), rng.choice([0, 40, 80])
        ring = [(x, y), (x + 50, y), (x + 50, y + 40), (x, y + 40), (x, y)]
        line = []
        for (ax, ay), (bx, by) in zip(ring, ring[1:]):
            line.append(place(ax + jitter(), ay + jitter()))
            if rng.random() < 0.5:
                t = rng.random()
                line.append(place(ax + t * (bx - ax) + jitter(), ay + t * (by - ay) + jitter()))
        lines.append(line + line[:1])
    for _ in range(rng.randint(1, 4)):
        count = rng.randint(2, 4)
        lines.append([place(rng.uniform(-5, 155), rng.uniform(-5, 125)) for _ in range(count)])
    return lines, 0.1


FAMILIES = {
    "cad": cad_scene,
    "curve": curve_scene,
    "dense": dense_scene,
    "doubled": doubled_scene,
}
# Areas of faces near 1e6 are only repeatable to about 1e-5.
MATCH_TOLERANCE = {"doubled": 1e-4}


def match_count(family, scenes, snap_strategy="GeosCompat"):
    rng = random.Random(f"geos-pre-snap-{family}")
    matched = 0
    for _ in range(scenes):
        lines, tolerance = FAMILIES[family](rng)
        matched += same_faces(
            geos_faces(lines, tolerance),
            native_faces(lines, tolerance, snap_strategy),
            MATCH_TOLERANCE.get(family, 1e-6),
        )
    return matched


@pytest.mark.parametrize(
    "line, tolerance, areas",
    [
        ([(9.95, 0.06), (5, 5)], 0.1, [99.75]),
        ([(5, 0.125), (5, 10)], 0.125, [100.0]),
        ([(10.04, -0.05), (0, 10)], 0.1, [49.9502, 50.2498]),
    ],
)
def test_corner_and_tolerance_cases_match_geos(line, tolerance, areas):
    lines = [SQUARE, line]
    for faces in (geos_faces(lines, tolerance), native_faces(lines, tolerance)):
        assert sorted(face.area for face in faces) == pytest.approx(areas, abs=1e-4)


@pytest.mark.parametrize("family", FAMILIES)
def test_random_scenes_match_geos(family):
    # Other GEOS versions may break near-ties differently, so allow a small margin.
    scenes = 150
    assert match_count(family, scenes) >= 0.97 * scenes


def test_adjacent_lines_without_ids_stay_separate():
    # Without line_ids every line gets ID 0, and the second line starts where the
    # first ends. Only the offsets tell them apart.
    lines = [[(0, 0), (10, 0)], [(10, 0), (10, 10), (0, 10), (0, 0)], [(9.95, 0.06), (5, 5)]]
    assert same_faces(geos_faces(lines, 0.1), native_faces(lines, 0.1))


if __name__ == "__main__":
    count = int(sys.argv[1]) if len(sys.argv) > 1 else 500
    for name in FAMILIES:
        print(f"{name}: {match_count(name, count)}/{count}")
