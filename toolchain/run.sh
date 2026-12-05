#!/bin/sh
# Run a command in the toolchain image with the current directory mounted at
# the same path, as the calling user.
#   ./run.sh mipsel-taroko-linux-musl-clang -O2 hello.c -o hello
#   ./run.sh cargo build --release
#   ./run.sh               (interactive shell)
set -eu
IMAGE=${IMAGE:-saturn-sfu/taroko-toolchain}
tty=
[ -t 0 ] && [ -t 1 ] && tty=-it
[ $# -eq 0 ] && set -- bash
exec docker run --rm $tty -v "$PWD:$PWD" -w "$PWD" \
  --user "$(id -u):$(id -g)" -e HOME=/tmp \
  "$IMAGE" "$@"
