#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
#
# Make a kernel tree for the boards of this repository.
#
# usage: apply.sh <kernel tree>
#
# The tree is Linux 7.4, from the release archive or from the v7.4 tag. The
# files of files/ are copied into it at the same paths, then the patches of
# patches/ change the files it already has.
set -eu

here=$(CDPATH='' cd "$(dirname "$0")" && pwd)
tree=${1:?usage: apply.sh <kernel tree>}
[ -f "$tree/rust/kernel/lib.rs" ] || { echo "not a kernel tree: $tree" >&2; exit 1; }
[ ! -e "$tree/arch/mips/cortina-saturn" ] || { echo "already done: $tree" >&2; exit 1; }

cp -R "$here/files/." "$tree/"
for p in "$here"/patches/*.patch; do
	patch -d "$tree" -p1 -s --no-backup-if-mismatch < "$p"
done
