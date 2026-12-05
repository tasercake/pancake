"""Render procedural focus sweeps and publish them to the local data store."""

import argparse
import json
from pathlib import Path
from random import Random
import shutil
import subprocess
from tempfile import TemporaryDirectory

from ._config import DEFAULT_CONFIG, data_root, read_config
from ._files import digest, safe_path
from ._focus_sweep import MAX_SWEEP_FRAMES, MIN_SWEEP_FRAMES, sample_sweep_size
from ._photo_assets import CONTEXTS, prepare_assets
from .datasets import DATASET_PROCEDURAL
from .download import save_json
from .layout import METADATA, data_run, exclusive


PREVIOUS_SCENARIOS = {"rail-macro": "detail-macro"}


def _render(executable, threads, request, blender_log, out):
    renderer = Path(__file__).with_name("_render_stacks.py")
    command = [executable, "--background", "--factory-startup", "--python-exit-code", "1"]
    if threads is not None:
        command += ["--threads", str(threads)]
    command += ["--python", str(renderer), "--", str(request)]
    with blender_log.open("a", encoding="utf-8", buffering=1) as log, subprocess.Popen(
        command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, errors="replace",
    ) as process:
        try:
            for line in process.stdout:
                log.write(line)
                if line.startswith(("Rendering scene ", "Rendered ", "Cannot render ")):
                    out.write(line)
                    out.flush()
        except BaseException:
            process.terminate()
            raise
        if process.wait():
            raise RuntimeError(f"Blender rendering failed. See {blender_log}")


def _publish(raw, stage, source, previous, expected):
    output = stage / "frames"
    report = json.loads((stage / "rendered.json").read_text())
    scenes = report["scenes"]
    if set(scenes) != expected:
        raise ValueError("Blender did not render every requested scene")

    # Publish a new directory first. A reader sees it only after the manifest
    # changes, and existing catalog instances can still read their old files.
    directory = stage.name
    files = [file for file in previous.get("files", ()) if file.get("scene_id") not in expected]
    for item in report["files"]:
        path = safe_path(output, item["path"])
        files.append({**item, "path": f"{directory}/{item['path']}", "size": path.stat().st_size,
                      "sha256": digest(path)})
    output.rename(raw / directory)
    snapshot = {
        **source, "status": "available", "files": files, "scenes": {**previous.get("scenes", {}), **scenes},
    }
    save_json(raw / "download-manifest.json", snapshot)
    return snapshot


def generate_dataset(root, *, scenarios, seed, count, width, height, samples, max_frames, blender, threads, device,
                     asset_cache):
    source = next(item for item in read_config(DEFAULT_CONFIG)["datasets"] if item["id"] == DATASET_PROCEDURAL)
    raw = safe_path(root / "raw", DATASET_PROCEDURAL)
    max_frames = MAX_SWEEP_FRAMES if max_frames is None else max_frames
    wanted = {}
    # Keep the same seeded draw order for contexts named in previous releases.
    previous_names = {current: old for old, current in PREVIOUS_SCENARIOS.items()}
    scenarios = sorted({PREVIOUS_SCENARIOS.get(name, name) for name in scenarios},
                       key=lambda name: previous_names.get(name, name))
    for scene_seed in range(seed, seed + count):
        scenario = Random(f"BokehForge photographic context {scene_seed}").choice(scenarios)
        family = f"photo/{previous_names.get(scenario, scenario)}/{scene_seed}"
        scene = f"{family}/w{width}h{height}-s{samples}"
        wanted[scene] = {
            "scenario": scenario, "seed": scene_seed, "source_family": family,
            "sweep_size": sample_sweep_size(scene_seed, scenario, max_frames),
        }
    with data_run(root, "generate") as (out, _):
        manifest = raw / "download-manifest.json"
        previous = json.loads(manifest.read_text()) if manifest.is_file() else {}
        indexed = {}
        for file in previous.get("files", ()):
            indexed.setdefault(file.get("scene_id"), []).append(file)
        for scene in tuple(wanted):
            files = indexed.get(scene, ())
            capture = previous.get("scenes", {}).get(scene, {})
            if capture.get("sweep_size") != wanted[scene]["sweep_size"]:
                continue
            if files and all("rail_offset_m" not in file and (path := safe_path(raw, file["path"])).is_file()
                             and path.stat().st_size == file["size"] and digest(path) == file["sha256"] for file in files):
                del wanted[scene]
        if not wanted:
            print(f"Requested scenes already exist in {raw}", file=out)
            return 0

        executable = shutil.which(blender)
        if executable is None:
            raise FileNotFoundError(f"Blender executable '{blender}' was not found. Install Blender or pass --blender.")
        raw.mkdir(parents=True, exist_ok=True)
        with exclusive(asset_cache, "assets.lock"):
            styles, assets = prepare_assets(asset_cache, wanted, width, out)
        settings = {"width": width, "height": height, "samples": samples, "max_frames": max_frames, "device": device,
                    "assets": assets}
        print(f"Rendering {len(wanted)} focus stacks", file=out, flush=True)
        # Keep Cycles' render data for the focus sweep. End the process between
        # scenes so unrelated meshes and decoded texture maps cannot accumulate.
        for scene_id, spec in wanted.items():
            with TemporaryDirectory(prefix="render-", dir=root / METADATA / "work") as temporary:
                stage = Path(temporary)
                request = stage / "request.json"
                save_json(request, {**settings, "scenes": {scene_id: spec}, "styles": {scene_id: styles[scene_id]}})
                _render(executable, threads, request, root / METADATA / "logs" / "generate-blender.log", out)
                previous = _publish(raw, stage, source, previous, {scene_id})
            print(f"Published focus stack {scene_id} in {raw}", file=out, flush=True)
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(prog="bokehforge data generate", description=__doc__)
    parser.add_argument("--root", type=Path, help="Dataset directory (default: the shared BokehForge data location)")
    parser.add_argument("--scenario", choices=sorted(CONTEXTS.keys() | PREVIOUS_SCENARIOS.keys()), action="append", dest="scenarios",
                        help="Limit the random scene to these contexts, repeatable")
    parser.add_argument("--seed", type=int, default=0, help="First scene seed (default: %(default)s)")
    parser.add_argument("--count", type=int, default=1, help="Render this many consecutive seeds (default: %(default)s)")
    parser.add_argument("--width", type=int, default=3840, help="Image width in pixels (default: %(default)s)")
    parser.add_argument("--height", type=int, help="Image height in pixels (default: 16:9, or 2160 at 4K)")
    parser.add_argument("--samples", type=int, default=40, help="Cycles samples per pixel (default: %(default)s)")
    parser.add_argument("--max-frames", type=int, default=MAX_SWEEP_FRAMES,
                        help="Upper bound on the sampled sweep size (2–150, default: %(default)s)")
    parser.add_argument("--device", choices=("auto", "gpu", "cpu"), default="auto", help="Cycles compute device")
    parser.add_argument("--asset-cache", type=Path, help="Poly Haven cache (default: inside the dataset directory)")
    parser.add_argument("--threads", type=int, help="Blender render threads (default: Blender's automatic setting)")
    parser.add_argument("--blender", default="blender", help="Blender executable (default: %(default)s)")
    args = parser.parse_args(argv)
    if min(args.count, args.samples) < 1 or (args.threads is not None and args.threads < 1):
        parser.error("--count, --samples, and --threads must be positive")
    height = args.height if args.height is not None else round(args.width * 9 / 16)
    if min(args.width, height) < 16:
        parser.error("image dimensions must be at least 16")
    if not MIN_SWEEP_FRAMES <= args.max_frames <= MAX_SWEEP_FRAMES:
        parser.error(f"--max-frames must be {MIN_SWEEP_FRAMES} to {MAX_SWEEP_FRAMES}")
    root = args.root.expanduser().resolve() if args.root is not None else data_root()
    asset_cache = args.asset_cache.expanduser().resolve() if args.asset_cache else root / METADATA / "photo-assets"
    return generate_dataset(root, scenarios=args.scenarios or CONTEXTS, seed=args.seed, count=args.count,
                            width=args.width, height=height, samples=args.samples, max_frames=args.max_frames,
                            blender=args.blender,
                            threads=args.threads, device=args.device, asset_cache=asset_cache)
