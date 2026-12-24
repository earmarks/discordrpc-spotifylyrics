#!/bin/bash
set -e

cd "$(dirname "$0")"

if [ ! -f id ]; then
    echo ""
    echo "=== First Time Setup ==="
    read -p "Enter your Discord User ID: " uid
    while [ -z "$uid" ]; do
        read -p "User ID cannot be empty: " uid
    done
    echo "$uid" > id
    echo ""
    echo "Setup complete!"
fi

BIN="target/release/spotify-lyrics-rpc"
if [ ! -x "$BIN" ]; then
    cargo build --release
fi

echo "Starting in background..."
nohup "./$BIN" > /dev/null 2>&1 &
echo "Started (PID: $!)"
