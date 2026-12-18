"""Deterministic LSP reference sets for batch and focus regression tests."""
import json
import sys

stream = sys.stdin.buffer
while header := stream.readline():
    size = int(header.split(b":")[1])
    stream.readline()
    request = json.loads(stream.read(size))
    if request["method"] == "exit":
        break
    if "id" not in request:
        continue
    result = None
    if request["method"] == "initialize":
        result = {"capabilities": {"referencesProvider": True}}
    if request["method"] == "textDocument/references":
        params = request["params"]
        uri = params["textDocument"]["uri"]
        result = []
        for line in range(1 if uri.endswith("single.py") else 40):
            pos = {"line": line, "character": 0}
            result.append({"uri": uri, "range": {"start": pos, "end": pos}})
    body = json.dumps({"jsonrpc": "2.0", "id": request["id"], "result": result}).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(body)}\r\n\r\n".encode() + body)
    sys.stdout.buffer.flush()
