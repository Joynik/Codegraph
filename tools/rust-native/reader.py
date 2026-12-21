"""Offline adjacency index for a completed Native HIR run; no analyzer at query time."""

import json
import os
import sqlite3
import subprocess
import sys
import tempfile
from pathlib import Path


def build(job):
    _name, status, *_ = json.loads((job / "metrics.json").read_text())
    if status != 0:
        raise ValueError("failed run")
    with tempfile.TemporaryDirectory(dir=job) as tmp:
        path = Path(tmp) / "links.sqlite"
        db = sqlite3.connect(path)
        try:
            db.executescript("""
            CREATE TABLE files(id INTEGER PRIMARY KEY,path TEXT NOT NULL UNIQUE);
            CREATE TABLE defs(id INTEGER PRIMARY KEY,file INTEGER,line INTEGER,col INTEGER, UNIQUE(file,line,col));
            CREATE TABLE edges(src INTEGER,dst INTEGER,line INTEGER,col INTEGER);
            """)
            files = {}
            defs = {}
            count = 0
            with open(job / "edges.jsonl") as data:
                for line in data:
                    kind, *r = json.loads(line)
                    if kind == "file":
                        i, pathstr = r
                        files[i] = db.execute(
                            "insert into files(path) values(?)", (pathstr,)
                        ).lastrowid
                    elif kind == "def":
                        i, y, x = r[0]
                        key = (files[i], y, x)
                        defs[key] = db.execute(
                            "insert into defs(file,line,col) values(?,?,?)", key
                        ).lastrowid
                    elif kind == "site":
                        caller, site, dest = r
                        count += 1
                        if dest is None:
                            continue

                        def lookup(pt):
                            return defs[files[pt[0]], pt[1], pt[2]]

                        db.execute(
                            "insert into edges values(?,?,?,?)",
                            (lookup(caller), lookup(dest), *site[1:]),
                        )
                    else:
                        raise ValueError(kind)
            log = (job / "log").read_text()
            import re

            queries = re.findall(r"\bqueries=(\d+)\b", log)
            hits = re.findall(r"\bhits=(\d+)\b", log)
            if (
                not files
                or not queries
                or len(hits) != len(queries)
                or sum(map(int, queries)) != count
                or sum(map(int, hits))
                != db.execute("select count(*) from edges").fetchone()[0]
            ):
                raise ValueError("incomplete run")
            db.executescript(
                "create index src on edges(src);create index dst on edges(dst);"
            )
            db.commit()
        finally:
            db.close()
        os.replace(path, job / "links.sqlite")


def query(job, side, path, line, col):
    a, b = {"callers": ("dst", "src"), "callees": ("src", "dst")}[side]
    db = sqlite3.connect(
        (job / "links.sqlite").resolve().as_uri() + "?mode=ro", uri=True
    )
    try:
        return list(
            db.execute(
                f"""select f.path,t.line,t.col,e.line,e.col from files p join defs d on d.file=p.id
        join edges e on e.{a}=d.id join defs t on t.id=e.{b} join files f on f.id=t.file
        where p.path=? and d.line=? and d.col=? order by 1,2,3,4,5""",
                (path, int(line), int(col)),
            )
        )
    finally:
        db.close()


def index(job, roots):
    """Keep the completed stream and its offline reader together in a fresh directory."""
    if not roots:
        raise ValueError("missing project root")
    job.mkdir()
    with (job / "edges.jsonl").open("wb") as output, (job / "log").open("wb") as log:
        result = subprocess.run(
            [Path(__file__).resolve().with_name("native.sh"), *roots],
            check=False,
            stdout=output,
            stderr=log,
        )
    (job / "metrics.json").write_text(json.dumps(["native", result.returncode]))
    result.check_returncode()
    build(job)


if __name__ == "__main__":
    job = Path(sys.argv[1])
    if sys.argv[2] == "index":
        index(job, sys.argv[3:])
    elif sys.argv[2] == "build":
        build(job)
    else:
        print(json.dumps(query(job, *sys.argv[2:])))
