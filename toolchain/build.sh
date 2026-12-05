#!/bin/sh
# Build the toolchain image. Extra arguments go to docker build, for example
# --build-arg JOBS=8 or --no-cache.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
IMAGE=${IMAGE:-saturn-sfu/taroko-toolchain}
exec docker build -t "$IMAGE" "$@" "$here"
