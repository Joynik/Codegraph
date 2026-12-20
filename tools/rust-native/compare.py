"""Compare complete Native streams, including unresolved sites and both endpoints."""

import argparse
import json
from pathlib import Path


def graph(path):
    files = {}
    definitions = set()
    paths = set()
    calls = {}

    def point(value):
        if value is None:
            return None
        i, y, x = value
        return files[i], y, x

    with path.open() as source:
        for line in source:
            kind, *row = json.loads(line)
            if kind == "file":
                index, name = row
                if index == 0:
                    files.clear()
                if name in paths or index in files:
                    raise ValueError("duplicate file")
                paths.add(name)
                files[index] = name
            elif kind == "def":
                definitions.add(point(row[0]))
            elif kind == "site":
                caller, site, target = map(point, row)
                if site in calls:
                    raise ValueError("duplicate site")
                calls[site] = (caller, target)
            else:
                raise ValueError(kind)
    if not paths:
        raise ValueError("empty input")
    if any(
        a not in definitions or (b and b not in definitions) for a, b in calls.values()
    ):
        raise ValueError("unknown endpoint")
    return paths, definitions, calls


def compare(old, new):
    left = graph(old)
    right = graph(new)

    def pairs(calls):
        return {tuple(sorted((a, b))) for a, b in calls.values() if b}

    before, after = pairs(left[2]), pairs(right[2])
    delta = sum(
        left[2].get(k) != right[2].get(k) for k in left[2].keys() | right[2].keys()
    )
    print(
        json.dumps(
            {
                "files": len(right[0]),
                "definitions": len(right[1]),
                "sites": len(right[2]),
                "changed_sites": delta,
                "pairs": len(after),
                "added": len(after - before),
                "lost": len(before - after),
            }
        )
    )
    return left == right


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reference", type=Path)
    parser.add_argument("candidate", type=Path)
    args = parser.parse_args()
    if not compare(args.reference, args.candidate):
        raise SystemExit(1)
