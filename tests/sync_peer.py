"""A minimal incremental UTF-16 document server with observable changes."""
import json
from pathlib import Path
import sys

stream = sys.stdin.buffer
while header := stream.readline():
    size = int(header.split(b":")[1])
    assert stream.readline() == b"\r\n"
    req = json.loads(stream.read(size))
    method, params = req["method"], req["params"]
    with Path("events").open("a") as log:
        print(method, file=log)
    if method == "initialize":
        result = {"capabilities": {"textDocumentSync": {"openClose": True, "change": 2}}}
    elif method == "textDocument/didOpen":
        doc = params["textDocument"]
        continue
    elif method == "textDocument/didChange":
        update = params["contentChanges"][0]
        last = doc["text"].split("\n")
        assert update["range"]["end"] == {
            "line": len(last)-1, "character": len(last[-1].encode("utf-16-le"))//2}
        assert params["textDocument"]["version"] > doc["version"]
        doc = dict(params["textDocument"], text=update["text"])
        continue
    elif method == "textDocument/definition":
        point = {"line": 0, "character": doc["text"].index("x")}
        result = {"uri": doc["uri"], "range": {"start": point, "end": point}}
    elif "id" not in req:
        continue
    else:
        result = None
    body = json.dumps({"jsonrpc": "2.0", "id": req["id"], "result": result}).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(body)}\r\n\r\n".encode() + body)
    sys.stdout.buffer.flush()
