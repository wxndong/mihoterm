#!/bin/sh
# Launch from Finder without depending on its working directory.
cd "$(dirname "$0")" || exit 1
if ! command -v python3 >/dev/null 2>&1; then
    echo "需要 Python 3.8 或更高版本 / Python 3.8+ required."
    exit 1
fi
exec python3 ./mihoterm-share --setup "$@"
