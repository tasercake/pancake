#!/usr/bin/env bash
# Provision the native desktop development dependencies on an ephemeral Linux runner.
set -euo pipefail
if [[ ${GITHUB_ACTIONS:-} != true || ${RUNNER_OS:-} != Linux || $(uname -s) != Linux ]]; then
    printf 'Native dependency provisioning requires a Linux GitHub Actions runner.\n' >&2
    exit 1
fi
install_packages() (
    apt_options=(-o Acquire::Retries=1 -o Acquire::http::Timeout=20 -o Acquire::https::Timeout=20)
    if ! sudo timeout 120 apt-get "${apt_options[@]}" install --yes --no-install-recommends "$@"; then
        if [[ -f /etc/apt/sources.list.d/ubuntu.sources ]]; then
            fallback_sources=$(mktemp --suffix=.sources)
            trap 'rm -f "$fallback_sources"' EXIT
            sed -E \
                -e 's#mirror\+file:/etc/apt/apt-mirrors\.txt#https://archive.ubuntu.com/ubuntu#g' \
                -e 's#https?://([a-z0-9.-]+\.ec2|azure)\.archive\.ubuntu\.com/ubuntu#https://archive.ubuntu.com/ubuntu#g' \
                /etc/apt/sources.list.d/ubuntu.sources > "$fallback_sources"
            chmod a+r "$fallback_sources"
            apt_options+=(-o "Dir::Etc::sourcelist=$fallback_sources" -o Dir::Etc::sourceparts=-)
        fi
        sudo timeout 120 apt-get "${apt_options[@]}" update
        sudo timeout 120 apt-get "${apt_options[@]}" install --yes --no-install-recommends "$@"
    fi
)

if [[ $# == 1 && $1 == --fontconfig-only ]]; then
    if ! pkg-config --exists fontconfig; then
        install_packages pkg-config libfontconfig-dev
    fi
    pkg-config --exists fontconfig
    exit
fi

# Slint 1.19's docs/building.md Linux prerequisites. No Qt/FFmpeg/GStreamer
# examples are enabled. Fontconfig supplies FreeType. GTK 3 provides the file panels.
install_packages pkg-config libfontconfig1-dev libxcb-shape0-dev libxcb-xfixes0-dev \
    libxkbcommon-dev libxkbcommon-x11-0 libssl-dev libgtk-3-dev "$@"
pkg-config --exists fontconfig xcb-shape xcb-xfixes xkbcommon openssl 'gtk+-3.0 >= 3.24' \
    'atk >= 2.34' 'gdk-x11-3.0 >= 3.22' x11
