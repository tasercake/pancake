#!/usr/bin/env bash
# Build the optional local Stackroom CUDA renderer against BokehForge's PyTorch.
set -euo pipefail

scripts_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
bokehforge_python="${BOKEHFORGE_PYTHON:-$scripts_dir/../.venv/bin/python}"
store=${1:?Usage: install-flashgs.sh /path/to/splat-store}
revision=cdfc4e4002318423eda356eed02df8e01fa32cb6
tool="$store/tools/flashgs-${revision:0:7}"
runtime="$tool/runtime-v2"
if [[ -f "$runtime/revision" ]]; then
  printf 'Stackroom FlashGS is installed in %s\n' "$tool"
  exit 0
fi
mkdir -p -- "$tool"
staging=$(mktemp -d "$tool/.install.XXXXXX")
trap 'rm -r -- "$staging"' EXIT

git init -q "$staging/FlashGS"
git -C "$staging/FlashGS" fetch -q --depth 1 https://github.com/InternLandMark/FlashGS.git "$revision"
git -C "$staging/FlashGS" checkout -q --detach FETCH_HEAD
git -C "$staging/FlashGS" apply --unidiff-zero "$scripts_dir/flashgs/stackroom.patch"
(
  cd -- "$staging/FlashGS"
  "$bokehforge_python" setup.py build_ext --inplace
)
uv pip install --no-deps --python "$bokehforge_python" --target "$staging/runtime" 'av==17.0.0'
cp -- "$staging"/FlashGS/flash_gaussian_splatting*.so "$staging/runtime/"
cp -- "$staging/FlashGS/LICENSE" "$staging/runtime/FlashGS-LICENSE.txt"
printf '%s\n' "$revision" > "$staging/runtime/revision"
mv -T -- "$staging/runtime" "$runtime"
printf 'Installed Stackroom FlashGS in %s\n' "$tool"
