#!/bin/sh
set -eu
dir=$(CDPATH='' cd -- "$(dirname "$0")" && pwd)
export _RJEM_MALLOC_CONF=narenas:1,dirty_decay_ms:0,muzzy_decay_ms:0
export CARGO_NET_OFFLINE=true
exec "${CARGO_TARGET_DIR:-$dir/target}/release/codegraph-native" "$@"
