#!/bin/bash
set -e

cd "$(dirname "$0")"

BIN="target/release/spotify-lyrics-rpc"
if [ ! -x "$BIN" ]; then
    cargo build --release
fi

echo "Starting in background..."
nohup "./$BIN" > /dev/null 2>&1 &
echo "Started (PID: $!)"
