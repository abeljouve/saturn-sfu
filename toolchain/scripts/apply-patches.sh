#!/bin/sh
# Apply a patch series to a source tree, or stop at the first patch that does
# not apply exactly.
#
#   apply-patches.sh SOURCE_DIR PATCH_DIR [EXPECTED_VERSION]
#
# Patches are applied in name order, without fuzz, each one checked as a whole
# before any file is touched: on failure the tree holds the previous patches
# only. The names of the applied patches go to SOURCE_DIR/.applied-patches; a
# second run skips them, so the script can resume once a patch is refreshed.
# EXPECTED_VERSION is compared with the version of an llvm-project tree.
set -eu
src=$1 patches=$(cd "$2" && pwd) want=${3:-}
cd "$src"

v=cmake/Modules/LLVMVersion.cmake
if [ -n "$want" ] && [ -f $v ]; then
  have=$(sed -nE 's/.*set\(LLVM_VERSION_(MAJOR|MINOR|PATCH) ([0-9]+)\).*/\2/p' $v | paste -sd. -)
  [ "$have" = "$want" ] || echo "note: the series is written for $want, this tree is $have" >&2
fi

touch .applied-patches
n=0
for p in "$patches"/*.patch; do
  [ -e "$p" ] || { echo "error: no patch in $patches" >&2; exit 1; }
  name=$(basename "$p")
  if grep -qxF "$name" .applied-patches; then
    echo "already applied: $name"
    continue
  fi
  if ! out=$(patch -p1 --forward --fuzz=0 --batch --dry-run < "$p" 2>&1); then
    {
      echo "error: $name does not apply to $src"
      echo "$out" | grep -E 'FAILED|failed while|No file to patch|previously applied|malformed' || echo "$out"
      echo "Applied before it: $(paste -sd' ' .applied-patches)"
      echo "Refresh this patch, or drop it if upstream has the change, then run again."
    } >&2
    exit 1
  fi
  patch -p1 --forward --fuzz=0 --batch --silent < "$p"
  echo "$name" >> .applied-patches
  echo "applied: $name"
  n=$((n + 1))
done
echo "$n patch(es) applied"
