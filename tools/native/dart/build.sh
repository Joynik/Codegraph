#!/bin/sh
# Build in the same output directory as the CLI by default.
set -eu
out=${1:-${CARGO_TARGET_DIR:-target}/release}
mkdir -p "$out"
out=$(cd "$out" && pwd)
cd "$(dirname "$0")"
dart pub get --enforce-lockfile
dart analyze
dart compile exe bin/codegraph_native_dart.dart -o "$out/codegraph-native-dart"
dart test/graph.dart "$out/codegraph-native-dart"
dart test/incremental.dart "$out/codegraph-native-dart"
dart test/delta.dart "$out/codegraph-native-dart"
dart test/retention.dart
dart test/recovery.dart
dart test/validation.dart
dart test/memory.dart
dart test/sdk.dart "$out/codegraph-native-dart"
python3 - "$out/LICENSE-dart" <<'PY'
import json, pathlib, sys, urllib.parse
config = pathlib.Path(".dart_tool/package_config.json").resolve()
with open(sys.argv[1], "w", encoding="utf-8") as output:
    for package in json.loads(config.read_text())["packages"]:
        if package["name"] == "codegraph_native_dart":
            continue
        uri = urllib.parse.urljoin(config.as_uri(), package["rootUri"])
        folder = pathlib.Path(urllib.parse.unquote(urllib.parse.urlparse(uri).path))
        print(package["name"], (folder / "LICENSE").read_text(), sep="\n\n", file=output)
PY
