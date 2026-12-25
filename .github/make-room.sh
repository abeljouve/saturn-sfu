#!/bin/sh
# SPDX-License-Identifier: GPL-2.0-or-later
# Remove from a GitHub-hosted runner the large tools no build here uses: the
# trees of the images need more than what is left beside them.
set -eu
df -h /
sudo rm -rf /usr/share/dotnet /usr/local/lib/android /opt/ghc /usr/local/.ghcup \
	/opt/hostedtoolcache /usr/share/swift /usr/lib/jvm /usr/local/share/powershell \
	/usr/local/share/chromium /opt/microsoft /opt/google /opt/az
df -h /
