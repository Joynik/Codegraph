"""Report incoming calls from simple one-line functions in the opened buffer."""

import json
import re
import sys


def send(**msg):
    body = json.dumps({"jsonrpc": "2.0", **msg}).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(body)}\r\n\r\n".encode() + body)
    sys.stdout.buffer.flush()


def span(row, col):
    point = {"line": row, "character": col}
    return {"start": point, "end": point}


def item(name, row, col):
    site = span(row, col)
    return dict(name=name, uri=doc["uri"], kind=12, range=site, selectionRange=site)


stream = sys.stdin.buffer
while header := stream.readline():
    size = int(header.split(b":")[1])
    assert stream.readline() == b"\r\n"
    req = json.loads(stream.read(size))
    method = req["method"]
    if method == "initialized":
        send(method="experimental/serverStatus", params={"quiescent": True})
    elif method == "textDocument/didOpen":
        doc = req["params"]["textDocument"]
    elif method == "initialize":
        send(id=req["id"], result={"capabilities": {"callHierarchyProvider": True}})
    elif method == "textDocument/prepareCallHierarchy":
        send(id=req["id"], result=[item("leaf", 0, 4)])
    elif method == "callHierarchy/incomingCalls":
        calls = []
        for row, line in enumerate(doc["text"].splitlines()[1:], 1):
            match = re.search(r"(?:fn|def) (\w+)\(", line)
            if match and "leaf()" in line:
                calls.append({"from": item(match[1], row, match.start(1)),
                              "fromRanges": [span(row, line.index("leaf()"))]})
        send(id=req["id"], result=calls)
