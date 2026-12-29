"""Generate the large synthetic fixtures.

The geometry is invented: rounded blocks, lots and a curved corridor are laid
out from the constants and seeds below, then drafting defects (joint gaps,
overshoots, stubs) are added with a seeded random generator.

    python scripts/generate_synthetic_fixtures.py            # rewrite `lines`
    python scripts/generate_synthetic_fixtures.py --check    # fail if out of date

Only `lines` is generated. The reviewed `expected` block and all other metadata
in each fixture are preserved, so an intended behaviour change is reviewed by
editing `expected` alone.
"""

import json
import math
import random
import sys
from pathlib import Path

CASES = Path(__file__).resolve().parents[1] / "fixtures" / "cfb" / "cases"
ARC_POINTS = 24
# Two ends of one joint each move by at most this much, so every joint gap stays
# below the 0.5 pre-snap tolerance of `cfb_robust_v1`.
END_SHIFT = 0.17


class Drawing:
    def __init__(self, seed, defects=True):
        self.random = random.Random(seed)
        self.defects = defects
        self.lines = []

    def uniform(self, low, high):
        return low + (high - low) * self.random.random()

    def add(self, family, points):
        coords = [[round(x, 4), round(y, 4)] for x, y in points]
        self.lines.append({"id": len(self.lines) + 1, "family": family, "coords": coords})

    def shifted(self, point):
        """Move a line end slightly so that it misses the joint."""
        angle, distance = self.uniform(0, math.tau), self.uniform(0.02, END_SHIFT)
        if not self.defects:
            return point
        return point[0] + distance * math.cos(angle), point[1] + distance * math.sin(angle)

    def jointed(self, family, points):
        self.add(family, [self.shifted(points[0]), *points[1:-1], self.shifted(points[-1])])

    def tee(self, family, start, end):
        """Line whose far end meets another line: exact, short, or overshooting."""
        length = math.dist(start, end)
        choice = self.random.random()
        change = 0.0
        if choice < 0.35:
            change = -self.uniform(0.05, 0.35)
        elif choice < 0.65:
            change = self.uniform(2.0, 5.0)
        if not self.defects:
            change = 0.0
        scale = (length + change) / length
        far = (start[0] + (end[0] - start[0]) * scale, start[1] + (end[1] - start[1]) * scale)
        self.add(family, [start, far])


def frame(origin, angle):
    cos, sin = math.cos(angle), math.sin(angle)
    return lambda x, y: (origin[0] + x * cos - y * sin, origin[1] + x * sin + y * cos)


def rounded_outline(place, half_width, half_height, radius):
    """Yield the four sides and four corner arcs of a rounded rectangle."""
    corners = [(1, -1, -90), (1, 1, 0), (-1, 1, 90), (-1, -1, 180)]
    arcs = []
    for sx, sy, first in corners:
        cx, cy = sx * (half_width - radius), sy * (half_height - radius)
        arc = []
        for step in range(ARC_POINTS):
            a = math.radians(first + 90 * step / (ARC_POINTS - 1))
            arc.append(place(cx + radius * math.cos(a), cy + radius * math.sin(a)))
        arcs.append(arc)
    for index, arc in enumerate(arcs):
        yield arc
        yield [arc[-1], arcs[(index + 1) % 4][0]]


def blocks(defects=True):
    """96 rotated blocks. Each has a curb outline around a group of lots."""
    drawing = Drawing(20261, defects)
    columns, rows, lots = 12, 8, 6
    for index in range(columns * rows):
        origin = (1000 + 330 * (index % columns), 2000 + 260 * (index // columns))
        place = frame(origin, drawing.uniform(-0.3, 0.3))
        width, height = drawing.uniform(110, 125), drawing.uniform(65, 80)
        for piece in rounded_outline(place, width + 14, height + 14, 30):
            drawing.jointed("curb", piece)
        for piece in rounded_outline(place, width, height, 24):
            drawing.jointed("lot_line", piece)

        # Lots on both sides of a shared rear line.
        drawing.tee("lot_line", place(0, 0), place(width, 0))
        drawing.tee("lot_line", place(0, 0), place(-width, 0))
        for lot in range(1, lots):
            x = -width + 30 + (2 * width - 60) * lot / lots + drawing.uniform(-3, 3)
            drawing.tee("lot_line", place(x, 0), place(x, height))
            drawing.tee("lot_line", place(x, 0), place(x, -height))

        # Walks join the lots to the curb. No walk leaves the lots as an island
        # (an owned hole), one walk is a cut edge, and several split the verge.
        walks = (0, 1, 2, 4)[index % 4]
        for x, side in ((-40, 1), (45, -1), (35, 1), (-50, -1))[:walks]:
            drawing.add("edge_of_pavement", [place(x, side * height), place(x, side * (height + 14))])
        # Stubs that end in open space.
        for stub in range(4):
            x = -60 + 40 * stub + drawing.uniform(-5, 5)
            drawing.add(
                "edge_of_pavement",
                [place(x, height + 14), place(x + 2, height + 14 + drawing.uniform(5, 20))],
            )

    # One long curved boundary around everything: its islands are owned holes of
    # a shell with well over 257 coordinates.
    scallops, points = 60, []
    centre = (1000 + 330 * (columns - 1) / 2, 2000 + 260 * (rows - 1) / 2)
    steps = scallops * (ARC_POINTS - 1)
    for step in range(steps):
        a = math.tau * step / steps
        bulge = 1 + 0.02 * math.cos(scallops / 2 * a)
        points.append((centre[0] + 2900 * bulge * math.cos(a), centre[1] + 1900 * bulge * math.sin(a)))
    points.append(points[0])
    for start in range(0, steps, ARC_POINTS - 1):
        drawing.jointed("edge_of_pavement", points[start : start + ARC_POINTS])
    return drawing.lines


def corridor(defects=True):
    """A long curved band with lots along one side.

    The band is one face bounded by every corridor joint. Its other side faces
    open space, so one unclosed joint there loses the whole band.
    """
    drawing = Drawing(20262, defects)
    arcs, half_width, rear = 60, 9, 94
    place = frame((5000, 7000), 0.35)
    steps = arcs * (ARC_POINTS - 1)
    centre = [(1.5 * s, 25 * math.sin(s / 55)) for s in range(steps + 1)]
    edges = [[place(x, y + offset) for x, y in centre] for offset in (half_width, -half_width)]
    stations = range(0, steps + 1, ARC_POINTS - 1)
    for edge in edges:
        for start in stations[:-1]:
            drawing.jointed("right_of_way", edge[start : start + ARC_POINTS])
    for end in (0, -1):
        drawing.add("right_of_way", [edges[0][end], edges[1][end]])

    for near, far in zip(stations, stations[1:]):
        drawing.add("lot_line", [place(1.5 * near, rear), place(1.5 * far, rear)])
    # Side lines meet the corridor between its joints, except at both ends.
    for number, station in enumerate(stations):
        at_end = number in (0, arcs)
        step = station if at_end else station + ARC_POINTS // 2
        top, foot = place(centre[step][0], rear), edges[0][step]
        if at_end:
            drawing.add("lot_line", [top, foot])
        else:
            drawing.tee("lot_line", top, foot)
    return drawing.lines


GENERATORS = {"synthetic_blocks": blocks, "synthetic_corridor": corridor}


def render(fixture):
    """Compact JSON with one source line per text line."""
    lines = ",\n".join("    " + json.dumps(line, separators=(",", ":")) for line in fixture["lines"])
    expected = ",\n".join(
        f"    {json.dumps(key)}: {json.dumps(value)}" for key, value in fixture["expected"].items()
    )
    body = json.dumps({**fixture, "lines": "@lines", "expected": "@expected"}, indent=2)
    body = body.replace('"@lines"', "[\n" + lines + "\n  ]")
    return body.replace('"@expected"', "{\n" + expected + "\n  }") + "\n"


def stale(case):
    path = CASES / f"{case}.fixture.json"
    return json.loads(path.read_text())["lines"] != GENERATORS[case]()


def main():
    for case, generate in GENERATORS.items():
        path = CASES / f"{case}.fixture.json"
        if "--check" in sys.argv[1:]:
            if stale(case):
                sys.exit(f"{path.name} is out of date; run {Path(__file__).name}")
            continue
        fixture = json.loads(path.read_text())
        fixture["lines"] = generate()
        path.write_text(render(fixture))


if __name__ == "__main__":
    main()
