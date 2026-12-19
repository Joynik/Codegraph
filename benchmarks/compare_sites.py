"""Compare JSONL exports of resolved calls on identical source snapshots.

Each line contains [caller path, line, column, call line, column, target path,
line, column, callback]. Preserve duplicate sites and distinguish retargeting
from unchanged counts. Use --diff to print changed rows to stderr.
"""

import argparse
import json
import sys
from collections import Counter
from pathlib import Path


def sites(path):
    result = Counter()
    with path.open() as stream:
        for number, line in enumerate(stream, 1):
            row = json.loads(line)
            if not isinstance(row, list) or list(map(type, row)) != [
                str,
                int,
                int,
                int,
                int,
                str,
                int,
                int,
                bool,
            ]:
                raise ValueError(f"{path}:{number}: invalid call site")
            result[tuple(row)] += 1
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("--diff", action="store_true")
    args = parser.parse_args()
    before, after = sites(args.before), sites(args.after)
    changes = {"removed": before - after, "added": after - before}
    if args.diff:
        for kind, rows in changes.items():
            for row in sorted(rows.elements()):
                print(json.dumps([kind, *row]), file=sys.stderr)
    print(
        json.dumps(
            {
                "unchanged": sum((before & after).values()),
                **{k: sum(v.values()) for k, v in changes.items()},
            }
        )
    )


if __name__ == "__main__":
    main()
