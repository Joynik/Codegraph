#!/usr/bin/env bash
# Export the pinned ty sources without changing the supplied Ruff checkout.
set -euo pipefail
revision=3945055f401c53bfb392732823518ce29e0aaba9
source_repo="${1:?Pass a Ruff Git checkout containing the pinned revision}"
tools="$(cd "$(dirname "$0")/.." && pwd)"
destination="$tools/ty-upstream"
if [[ -e "$destination" ]]; then
    echo "Move the existing ty-upstream tree aside before preparing another copy." >&2
    exit 1
fi
scratch="$(mktemp -d "$tools/.ty-source.XXXXXXXX")"
trap 'rm -rf -- "$scratch"' EXIT
git -C "$source_repo" archive "$revision" | tar -xf - -C "$scratch"
mv "$scratch" "$destination"
