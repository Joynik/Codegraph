#!/usr/bin/env bash
# Export the pinned ty sources without changing the supplied Ruff checkout.
set -euo pipefail
source_repo="${1:?Pass --fetch or a Ruff checkout containing the pinned revision}"
tools="$(cd "$(dirname "$0")/.." && pwd)"
revision="$(cat "$tools/python-native/upstream.rev")"
[[ "$revision" =~ ^[a-f0-9]{40}$ ]] || { echo "Invalid Ruff revision" >&2; exit 1; }
destination="$tools/ty-upstream"
if [[ -e "$destination" ]]; then
    echo "Move the existing ty-upstream tree aside before preparing another copy." >&2
    exit 1
fi
scratch="$(mktemp -d "$tools/.ty-source.XXXXXXXX")"
trap 'rm -rf -- "$scratch"' EXIT
if [[ "$source_repo" == --fetch ]]; then
    source_repo="$scratch/repository.git"
    git init --quiet --bare "$source_repo"
    git -C "$source_repo" fetch --depth=1 --no-tags https://github.com/astral-sh/ruff.git "$revision"
fi
test "$(git -C "$source_repo" rev-parse --verify "$revision^{commit}")" = "$revision"
mkdir "$scratch/tree"
git -C "$source_repo" archive "$revision" | tar -xf - -C "$scratch/tree"
mv "$scratch/tree" "$destination"
