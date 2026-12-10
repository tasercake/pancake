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
bindings=$(mktemp -d "$build/.web-bindings.XXXXXXXX")
trap 'rm -rf -- "$bindings"' EXIT
bindgen=(wasm-bindgen --target web --no-typescript --remove-name-section --out-dir "$bindings")
"${bindgen[@]}" --out-name engine "$compiled/pancake_web.wasm"
"${bindgen[@]}" --out-name slint-workspace "$compiled/pancake_workspace.wasm"
if [[ ${1:-} == --release ]]; then
    # Notice collection also reads metadata for the native build-script host.
    host=$(rustc -vV | sed -n 's/^host: //p')
    cargo fetch --locked --target wasm32-unknown-unknown --target "$host"
fi
python3 -B scripts/release_web.py "$build/web" --assemble "$bindings" "$@"
printf 'Browser distribution written to %s\n' "$build/web"
