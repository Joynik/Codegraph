"""Generate a self-contained HTML, JSON and CSV report from measured rows."""

import csv
import json
from html import escape
from math import ceil
from pathlib import Path
from statistics import median


def fmt(x):
    if x is None:
        return "—"
    if type(x) is float:
        return f"{x:,.3f}".rstrip("0").rstrip(".")
    if type(x) is int:
        return f"{x:,}"
    return escape(str(x))


def table(rows, columns):
    head = "".join(f"<th>{escape(title)}</th>" for k, title in columns)
    body = "".join(
        "<tr>"
        + "".join(f"<td>{fmt(row.get(k))}</td>" for k, title in columns)
        + "</tr>"
        for row in rows
    )
    return f'<div class="scroll"><table><thead><tr>{head}</tr></thead><tbody>{body}</tbody></table></div>'


def bars(rows, key, title, unit):
    top = max([r.get(key) or 0 for r in rows] + [1])
    return (
        "<section><h3>"
        + title
        + "</h3>"
        + "".join(
            f'<p>{fmt(r["project"])} · {fmt(r["build"])} / {fmt(r["mode"])} #{fmt(r["trial"])} <b>{fmt(r[key])} {unit}</b></p><div class="track"><i style="width:{100 * r[key] / top:.2f}%"></i></div>'
            for r in rows
            if key in r and "build" in r and "trial" in r
        )
        + "</section>"
    )


def distribution(rows):
    groups = {}
    for r in rows:
        if r.get("status") == "ok" and "seconds" in r:
            key = (r["project"], r["build"], r["mode"])
            groups.setdefault(key, []).append(r["seconds"])
    return [
        {
            "project": key[0],
            "build": key[1],
            "mode": key[2],
            "count": len(times),
            "median": median(times),
            "p95": sorted(times)[ceil(len(times) * 0.95) - 1],
        }
        for key, times in groups.items()
        if len(times) > 1
    ]


def write(out, result):
    out = Path(out)
    result["timing_groups"] = distribution(result["rows"])
    (out / "results.json").write_text(json.dumps(result, indent=2))
    rows = [
        dict(r, confirmed_pairs=None) if r["mode"] == "graphify" else r
        for r in result["rows"]
    ]
    cols = [
        ("project", "Project"),
        ("build", "Build"),
        ("trial", "Trial"),
        ("mode", "Mode"),
        ("status", "Status"),
        ("seconds", "Wall s"),
        ("cpu_seconds", "CPU s"),
        ("peak_mib", "Peak MiB"),
        ("sources", "Sources"),
        ("pairs", "Pairs"),
        ("confirmed_pairs", "LSP pairs"),
        ("ipc", "IPC"),
        ("skipped", "Skipped"),
        ("incomplete_files", "Partial files"),
        ("shared", "Shared with Graphify"),
    ]
    with (out / "results.csv").open("w", newline="") as stream:
        w = csv.DictWriter(
            stream,
            fieldnames=[k for k, v in cols]
            + [
                "exit",
                "sites",
                "confirmed_sites",
                "matching_sites",
                "conflicts",
                "edit_seconds",
                "index_bytes",
            ],
            extrasaction="ignore",
        )
        w.writeheader()
        w.writerows(rows)
    parts = [
        """<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>Codegraph · Performance</title><style>
    *{box-sizing:border-box}body{margin:auto;max-width:1440px;padding:4vw;font:15px/1.5 system-ui;color:#173148;background:#f3f6fa}
    h1{letter-spacing:-.04em;font-size:36px;margin:0}h2{margin:28px 0 10px}h3{margin:0}
    section,.scroll,details{padding:18px;border:1px solid #d5e1ec;border-radius:14px;background:white;overflow:auto}
    .grid{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(380px,100%),1fr));gap:18px;margin-top:20px}
    .track{background:#edf2f7;height:10px;border-radius:8px}i{display:block;background:#087f78;border-radius:8px;height:100%}b{float:right}
    table{border-collapse:collapse;width:100%;font-size:13px;font-variant-numeric:tabular-nums}td,th{padding:9px;text-align:right;border-bottom:1px solid #d5e1ec}tr:hover{background:#eaf6f5}
    td:first-child,th:first-child{text-align:left}th{color:#405773}pre{white-space:pre-wrap;overflow-wrap:anywhere}
    small{color:#087f78;font-weight:700;letter-spacing:.1em}.error{color:#a42c17}summary{cursor:pointer}</style><body>
    <small>CODEGRAPH / BENCHMARKS</small><h1>Indexing and call resolution</h1>"""
    ]
    parts.append(
        f"<p>{fmt(result.get('platform'))} · Preparation {fmt(result.get('prepare_seconds'))} s · Run including setup {fmt(result.get('total_seconds'))} s</p>"
    )
    if result.get("quota"):
        parts.append("<section>" + escape(result["quota"]) + "</section>")
    if result.get("jobs"):
        sessions = []
        for number, job in enumerate(result["jobs"], 1):
            builds = job["config"]["builds"]
            sessions.append(
                {
                    "run": number,
                    "versions": ", ".join(
                        f"{k} {v.get('version', '?')}" for k, v in builds.items()
                    ),
                    "cached": ", ".join(k for k, v in builds.items() if v.get("cached"))
                    or "none",
                    "prepare": job.get("prepare_seconds"),
                    "elapsed": job.get("total_seconds"),
                    "disk": round(job["free_end"] / 1024**3, 2)
                    if "free_end" in job
                    else None,
                }
            )
        parts.append(
            "<h2>Environment</h2>"
            + table(
                sessions,
                [
                    ("run", "Run"),
                    ("versions", "Builds"),
                    ("cached", "Reused"),
                    ("prepare", "Setup s"),
                    ("elapsed", "Worker s"),
                    ("disk", "Free GiB after"),
                ],
            )
        )
        parts.append("<h2>Measurements</h2>")
    if result.get("errors"):
        parts.append(
            '<p class="error">' + escape(" · ".join(result["errors"])) + "</p>"
        )
    parts.extend(
        [
            table(rows, cols),
            '<div class="grid">',
            bars(rows, "seconds", "Elapsed time", "s"),
            bars(rows, "peak_mib", "Sampled process tree RSS", "MiB"),
            "</div>",
        ]
    )
    parts.append(
        "<p>Wall time includes process startup. Peak RSS can count shared pages twice. Query and watcher rows time initial indexing separately from the probes below. Pair counts are not precision scores. Missing values are not zero.</p>"
    )
    for r in rows:
        if r.get("mode") == "indexed":
            n = r.get("confirmed_sites", 0)
            parts.append(
                f"<h2>{fmt(r['project'])} · {fmt(r['build'])} · Indexed #{fmt(r['trial'])}</h2>"
            )
            if r.get("status") == "ok" and n:
                parts.append(
                    f"<p>Exact Syntax matches among sites with server evidence: {fmt(r['matching_sites'])} / {fmt(n)} ({100 * r['matching_sites'] / n:.2f}%). Conflicting targets: {fmt(r.get('conflicts'))}.</p>"
                )
            else:
                parts.append(
                    '<p class="error">Incomplete server evidence. Excluded from coverage comparisons.</p>'
                )
            languages = [
                dict(language=l, **v)
                for l, v in r.get("languages", {}).items()
                if isinstance(v, dict) and v.get("state") != "disabled"
            ]
            parts.append(
                table(
                    languages,
                    [
                        ("language", "Language"),
                        ("state", "Layer"),
                        ("files", "Files"),
                        ("definitions", "Definitions"),
                        ("confirmed_calls", "Calls"),
                    ],
                )
            )
            if "vs_syntax" in r and r.get("status") == "ok":
                parts.append(
                    "<p>Change from Syntax, in directed call sites · "
                    + fmt(r["vs_syntax"])
                    + "</p>"
                )
        if "queries" in r:
            parts.append(
                "<h2>Repeated requests</h2>"
                + table(
                    r["queries"],
                    [
                        ("seconds", "Seconds"),
                        ("exit", "Exit"),
                        ("status", "Result"),
                        ("rows", "Rows"),
                    ],
                )
            )
        if "edit_seconds" in r:
            parts.append(
                f"<p>Watcher edit to saved graph · {fmt(r['edit_seconds'])} s</p>"
            )
    if result["timing_groups"]:
        parts.append(
            "<h2>Repeated trials</h2>"
            + table(
                result["timing_groups"],
                [
                    ("project", "Project"),
                    ("build", "Build"),
                    ("mode", "Mode"),
                    ("count", "Successful samples"),
                    ("median", "Median s"),
                    ("p95", "p95 s"),
                ],
            )
        )
    if result.get("comparisons"):
        parts.append(
            "<h2>Candidate versus baseline</h2>"
            + table(
                result["comparisons"],
                [(k, k.replace("_", " ")) for k in result["comparisons"][0]],
            )
        )
    parts.append(
        "<details><summary>Revisions, environment and raw measurements</summary><pre>"
        + escape(json.dumps(result, indent=2))
        + "</pre></details></body></html>"
    )
    (out / "report.html").write_text("\n".join(parts))
