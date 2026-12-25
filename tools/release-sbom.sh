#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
#
# The software bill of materials of the images, CycloneDX, on the standard
# output: every image with its digest, what it is made from, and the sources
# of each part with the digest of the archive.
#
# usage: release-sbom.sh <version> <build output> <images directory>
#
# The versions and the digests are those of the archives the build used, in
# the sources and openwrt-sources directories of the build output; the list of
# the packages of OpenWrt is the one its build writes.
#
# Needs jq. SOURCE_DATE_EPOCH is the date of the document.
set -eu

usage="usage: release-sbom.sh <version> <build output> <images directory>"
version=${1:?$usage} in=${2:?$usage} images=${3:?$usage}
here=$(CDPATH='' cd "$(dirname "$0")" && pwd)
root=$(dirname "$here")
archive=saturn-sfu-$version-sources
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

digest() { sha256sum "$1" | cut -d' ' -f1; }

# upstream <ref> <type> <name> <licence> <cpe> <archive> <file pattern> [prefix]:
# the component whose sources are in the one file that matches the pattern,
# "*" being its version. The prefix is what the file name has before it.
upstream() {
	dir=$in/sources
	case $6 in *-openwrt) dir=$in/openwrt-sources ;; esac
	# shellcheck disable=SC2086
	set -- "$1" "$2" "$3" "$4" "$5" "$6" "$7" "$dir"/$7
	if [ $# -ne 8 ] || [ ! -f "$8" ]; then
		echo "release-sbom.sh: not one file for $7 in $dir" >&2
		exit 1
	fi
	path=${8#"$dir"/}
	ver=${path#"${7%%\**}"}
	ver=${ver%"${7#*\*}"}
	jq -cn --arg ref "$1" --arg type "$2" --arg name "$3" --arg licence "$4" \
		--arg cpe "$5" --arg url "$6.tar#$path" --arg version "$ver" \
		--arg sha256 "$(digest "$8")" '{
			"bom-ref": $ref, type: $type, name: $name, version: $version,
			licenses: [{expression: $licence}],
			externalReferences: [{type: "source-distribution", url: $url,
				hashes: [{alg: "SHA-256", content: $sha256}]}]
		} + if $cpe == "" then {} else {cpe: ($cpe + ":" + $version)} end'
}

# own <ref> <type> <name> <licence>: a part of this repository.
own() {
	jq -cn --arg ref "$1" --arg type "$2" --arg name "$3" --arg licence "$4" \
		--arg version "$version" --arg url "$archive.tar#saturn-sfu-$version.tar.gz" '{
			"bom-ref": $ref, type: $type, name: $name, version: $version,
			licenses: [{expression: $licence}],
			externalReferences: [{type: "source-distribution", url: $url}]
		}'
}

{
	own bl2 firmware saturn-bl2 GPL-2.0-or-later
	own oamd application oamd GPL-2.0-only
	upstream u-boot firmware u-boot GPL-2.0-or-later \
		cpe:/a:denx:u-boot "$archive" 'u-boot-*.tar.bz2'
	upstream linux operating-system linux 'GPL-2.0-only WITH Linux-syscall-note' \
		cpe:/o:linux:linux_kernel "$archive" 'linux-*.tar.xz'
	upstream busybox application busybox GPL-2.0-only \
		cpe:/a:busybox:busybox "$archive" 'busybox-*.tar.bz2'
	upstream musl library musl MIT \
		cpe:/a:musl-libc:musl "$archive" 'musl-*.tar.gz'
	upstream llvm-runtimes library 'compiler-rt and libunwind' \
		'Apache-2.0 WITH LLVM-exception' '' "$archive" \
		'llvm-project-*.src.tar.xz'
	upstream rust-library library 'Rust standard library' 'MIT OR Apache-2.0' \
		'' "$archive" 'rust-library-*.tar.xz'
	upstream openwrt operating-system openwrt GPL-2.0-only \
		'' "$archive-openwrt" 'openwrt-*.tar.gz'
	upstream openwrt-rust-library library 'Rust standard library' \
		'MIT OR Apache-2.0' '' "$archive-openwrt" 'dl/rustc-*-src.tar.xz'
} > "$tmp/parts"

# The one crate of the OAM daemon, at the version of its lock file.
awk -F'"' '/^name = /{n = $2} /^version = /{v = $2} /^checksum = /{print n, v, $2}' \
	"$root/oamd/Cargo.lock" | while read -r crate ver sum; do
	jq -cn --arg name "$crate" --arg version "$ver" --arg sha256 "$sum" '{
		"bom-ref": ("crate:" + $name), type: "library", name: $name,
		version: $version, purl: ("pkg:cargo/" + $name + "@" + $version),
		hashes: [{alg: "SHA-256", content: $sha256}]}'
done > "$tmp/crates"

# The packages of the OpenWrt images. The version of the kernel packages
# carries a digest of its configuration after the version of Linux.
jq -c '.components[] | . + {"bom-ref": ("openwrt:" + .name),
		type: (.type // "application")}
	| if .name | test("^(kernel$|kmod-)") then
		.version |= sub("~.*"; "") | if .cpe then .cpe |= sub("~.*"; "") else . end
	  else . end' "$in"/openwrt/openwrt-*.bom.cdx.json > "$tmp/packages"
[ -s "$tmp/packages" ]

for f in "$images"/*; do
	case $f in *.manifest | *.json) continue ;; esac
	jq -cn --arg name "$(basename "$f")" --arg sha256 "$(digest "$f")" \
		--arg version "$version" '{
			"bom-ref": ("image:" + $name), type: "firmware", name: $name,
			version: $version, hashes: [{alg: "SHA-256", content: $sha256}]}'
done > "$tmp/images"

jq -n --arg version "$version" --argjson date "$SOURCE_DATE_EPOCH" \
	--arg id "$(sort "$tmp/images" | sha256sum)" \
	--slurpfile images "$tmp/images" --slurpfile parts "$tmp/parts" \
	--slurpfile crates "$tmp/crates" --slurpfile packages "$tmp/packages" '
	($packages | unique_by(."bom-ref")) as $packages
	| ($crates | map(."bom-ref")) as $crate_refs
	| ["linux", "busybox", "musl", "llvm-runtimes", "oamd"] as $linux
	# What an image is made from, by its name.
	| def parts:
		(if test("bl2") then ["bl2"] else [] end)
		+ (if test("u-?boot") then ["u-boot"] else [] end)
		+ (if test("linux") then $linux else [] end)
		+ (if test("openwrt") then ["openwrt"] else [] end);
	{
		bomFormat: "CycloneDX",
		specVersion: "1.6",
		serialNumber: ("urn:uuid:" + $id[0:8] + "-" + $id[8:12] + "-8"
			+ $id[13:16] + "-8" + $id[17:20] + "-" + $id[20:32]),
		version: 1,
		metadata: {
			timestamp: ($date | todate),
			component: {"bom-ref": "saturn-sfu", type: "firmware",
				name: "saturn-sfu", version: $version,
				licenses: [{expression: "GPL-2.0-only"}],
				externalReferences: [{type: "vcs",
					url: "https://github.com/abeljouve/saturn-sfu"}]}
		},
		components: ($images + $parts + $crates + $packages),
		dependencies: (
			[{ref: "saturn-sfu", dependsOn: ($images | map(."bom-ref"))}]
			+ ($images | map({ref: ."bom-ref", dependsOn: (.name | parts)}))
			+ [{ref: "bl2", dependsOn: ["rust-library"]},
			   {ref: "oamd", dependsOn: (["rust-library"] + $crate_refs)},
			   {ref: "openwrt",
			    dependsOn: ($packages | map(."bom-ref"))},
			   {ref: "openwrt:oamd",
			    dependsOn: (["openwrt-rust-library"] + $crate_refs)}])
	}
	| if [.dependencies[] | select(.ref | startswith("image:"))
	      | select(.dependsOn == [])] == [] then .
	  else error("an image without a part") end'
