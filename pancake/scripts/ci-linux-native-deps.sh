#!/usr/bin/env bash
# Install native dependencies or the finished Debian package on an Ubuntu 24.04 runner.
set -euo pipefail
if [[ ${GITHUB_ACTIONS:-} != true || ${RUNNER_OS:-} != Linux || $(uname -s) != Linux ]]; then
    printf 'Native dependency provisioning requires a Linux GitHub Actions runner.\n' >&2
    exit 1
fi
install_packages() (
    # The runner's cached indexes can outlive packages on its rotating mirrors.
    # Use the same signed, freshly updated sources to resolve every install.
    sources_dir=$(mktemp -d)
    sources="$sources_dir/ubuntu.sources"
    trap 'rm -f "$sources"; rmdir "$sources_dir"' EXIT
    cat > "$sources" <<'SOURCES'
Types: deb
URIs: https://archive.ubuntu.com/ubuntu
Suites: noble noble-updates
Components: main universe
Targets: Packages
Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg

Types: deb
URIs: https://security.ubuntu.com/ubuntu
Suites: noble-security
Components: main universe
Targets: Packages
Signed-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg
SOURCES
    apt_options=(
        -o "Dir::Etc::sourcelist=$sources" -o Dir::Etc::sourceparts=-
        -o Acquire::Retries=1 -o Acquire::https::Timeout=20
    )
    install_options=(--yes --no-install-recommends "$@")
    sudo timeout 120 apt-get "${apt_options[@]}" update --error-on=any --no-list-cleanup
    # Bound the transfer separately so a slow download cannot interrupt dpkg.
    sudo timeout 300 apt-get "${apt_options[@]}" install --download-only "${install_options[@]}"
    sudo apt-get "${apt_options[@]}" install --no-download "${install_options[@]}"
)

if [[ $# == 2 && $1 == --install-package ]]; then
    install_packages "$2"
    exit
fi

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
