#!/usr/bin/env bash
# Build a standalone static browser distribution.
set -euo pipefail
root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
cd "$root"
export PATH="$root/target/tools/bin:$PATH"
# shellcheck source=tool-versions.sh
source "$root/scripts/tool-versions.sh"
if [[ $(wasm-bindgen --version 2>/dev/null || true) != "wasm-bindgen $PANCAKE_WASM_BINDGEN_VERSION" ]]; then
    printf 'Install wasm-bindgen-cli %s. See DEVELOPING.md.\n' "$PANCAKE_WASM_BINDGEN_VERSION" >&2
    exit 1
fi

build="$root/target"
compiled="$build/wasm32-unknown-unknown/wasm-release"
cargo build --locked --profile wasm-release -p pancake-web -p pancake-workspace --target wasm32-unknown-unknown --target-dir "$build"
distribution=$(mktemp -d "$build/web-stage.XXXXXXXX")
trap 'rm -rf -- "$distribution"' EXIT
mkdir "$distribution/fonts"
bindgen=(wasm-bindgen --target web --no-typescript --remove-name-section --out-dir "$distribution")
"${bindgen[@]}" --out-name engine "$compiled/pancake_web.wasm"
"${bindgen[@]}" --out-name slint-workspace "$compiled/pancake_workspace.wasm"
install -m 644 crates/pancake-web/site/{404.html,slint-host.js,slint-files.js,slint-accessibility.js} "$distribution/"
install -m 644 crates/pancake-web/site/{worker.js,wiggle-worker.js,local-files.js,sample-catalog.js,startup-wasm.js,favicon.png} "$distribution/"
python3 -B scripts/build_web_index.py "$distribution"
install -m 644 workspace.json "$distribution/"
install -m 644 ../bokehforge/src/bokehforge/review/static/fonts/*-OFL.txt "$distribution/fonts/"
install -m 644 ../assets/pancake-stacker-{icon,wordmark}.png "$distribution/"
install -m 644 ../LICENSE "$distribution/LICENSE.txt"
install -m 644 vendor/rawler-0.8.0/LICENSE "$distribution/RAWLER-LICENSE.txt"
install -m 644 crates/pancake-gui/licenses/octicons.txt "$distribution/OCTICONS-LICENSE.txt"
if [[ ${1:-} == --release ]]; then
    # Notice collection also reads metadata for the native build-script host.
    host=$(rustc -vV | sed -n 's/^host: //p')
    cargo fetch --locked --target wasm32-unknown-unknown --target "$host"
fi
python3 -B scripts/release_support.py browser-licenses "$distribution" "$@"
python3 -B scripts/release_web.py "$distribution" --prepare-runtime "$@"
chmod 755 "$distribution"
rm -rf -- "$build/web"
mv -- "$distribution" "$build/web"
printf 'Browser distribution written to %s\n' "$build/web"
