"""A deterministic stdio peer for integration tests only."""

import json
import subprocess
import sys
from pathlib import Path


def send(obj):
    body = json.dumps({"jsonrpc": "2.0", **obj}).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(body)}\r\n\r\n".encode() + body)
    sys.stdout.buffer.flush()


def span(index):
    pos = {"line": index, "character": 2}
    return {"start": pos, "end": pos}


def item(index):
    return {
        "name": "abcd"[index],
        "uri": Path("sample.py").resolve().as_uri(),
        "range": span(index),
        "selectionRange": span(index),
        "kind": 12,
    }


child = subprocess.Popen(["sleep", "60"])
with open("starts", "a") as log:
    print(child.pid, file=log)
mode = sys.argv[1]
if mode == "stall":
    child.wait()

indexed = mode == "swift-legacy"
stream = sys.stdin.buffer
while header := stream.readline():
    size = int(header.split(b":")[1])
    assert stream.readline() == b"\r\n"
    request = json.loads(stream.read(size))
    if "id" not in request:
        continue
    method = request["method"]
    params = request["params"]
    if method == "initialize":
        result = {"capabilities": {"callHierarchyProvider": mode != "unsupported"}}
    elif method == "textDocument/prepareCallHierarchy":
        assert params["position"]["character"] == 2
        result = [item(params["position"]["line"])]
    elif method == "callHierarchy/incomingCalls":
        name = params["item"]["name"]
        with open("calls", "a") as log:
            print(name, file=log)
        result = [
            {"from": item(i), "fromRanges": [span(i)]}
            for i in {"a": [0, 1, 2], "b": [3], "c": [3], "d": []}[name]
        ]
    elif mode == "swift-definition" and method == "workspace/synchronize":
        indexed = params == {"index": True}
        result = None
    elif mode == "swift-definition" and method == "textDocument/definition":
        pos = {"line": 0, "character": 5}
        result = [{"uri": params["textDocument"]["uri"], "range": {"start": pos, "end": pos}}] if indexed else []
    elif mode == "swift-overlay" and method == "textDocument/references":
        uri = params["textDocument"]["uri"]
        assert uri == Path.cwd().as_uri() + "/Sources/App/Demo.swift"
        pos = {"line": 1, "character": 13}
        result = [{"uri": uri, "range": {"start": pos, "end": pos}}] if indexed else []
    elif mode == "swift-overlay" and method == "workspace/synchronize":
        indexed = (Path("Package.swift").is_file() and
                   (Path("Sources").is_symlink() or Path("Package.swift").read_text() == "// existing"))
        result = None
    elif mode == "swift" and method == "workspace/synchronize":
        indexed = params == {"index": True}
        result = None
    elif mode == "swift-legacy" and method == "workspace/synchronize":
        send({"id": request["id"], "error": {"code": -32601, "message": "Method not found"}})
        continue
    elif mode in ("swift", "swift-legacy") and method == "textDocument/references":
        pos = {"line": 1, "character": 13}
        result = [{"uri": params["textDocument"]["uri"], "range": {"start": pos, "end": pos}}] if indexed else []
    elif method == "textDocument/references":
        result = [{"uri": item(0)["uri"], "range": span(3)}]
    else:
        raise ValueError(method)
    send({"id": request["id"], "result": result})
