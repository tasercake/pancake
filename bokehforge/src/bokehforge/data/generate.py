"""Render seeded focus sweeps and publish them to the local data store."""

import argparse
import json
from hashlib import sha256
from pathlib import Path
from secrets import randbits
import shutil
import subprocess

from ._asset_packs import SCENE_ROLES, load_packs
from ._config import DEFAULT_CONFIG, data_root, read_config
from ._files import digest, safe_path
from ._focus_sweep import MIN_SWEEP_FRAMES
from ._photo_assets import prepare_assets, restore_pack_assets
from ._synth import DATASET_SYNTH, SYNTH_GENERATE_COMMAND, SYNTH_NAME
from ._synth_models import PHOTO_CAPTURE_REVISION, REVISION, seed_type
from .download import save_json
from .layout import METADATA, data_run, exclusive


def _render(blender, threads, request, blender_log, out):
    executable = shutil.which(blender)
    if executable is None:
        raise FileNotFoundError(f"Blender executable '{blender}' was not found. Install Blender or pass --blender.")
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
    destination = raw / stage.name
    output = destination if destination.exists() else stage / "frames"
    report = json.loads((stage / "rendered.json").read_text())
    scenes = report["scenes"]
    if set(scenes) != expected:
        raise ValueError("Renderer did not finish every requested scene")

    files = [file for file in previous.get("files", ()) if file.get("scene_id") not in expected]
    for item in report["files"]:
        path = safe_path(output, item["path"])
        files.append({**item, "path": f"{stage.name}/{item['path']}", "size": path.stat().st_size,
                      "sha256": digest(path)})
    # Keep the resolved request beside the generated stack. A crash between
    # the rename and the manifest write leaves the receipt in the work area.
    if output != destination:
        request_path = stage / "request.json"
        request = json.loads(request_path.read_text())
        cache = request.pop("asset_cache_root", None)
        receipt = output / "generation-request.json"
        if cache is None:
            shutil.copyfile(request_path, receipt)
        else:
            request["assets"] = {
                name: {role: Path(value).relative_to(cache).as_posix()
                       if isinstance(value, str) and Path(value).is_absolute() else value
                       for role, value in asset.items()}
                for name, asset in request["assets"].items()
            }
            request["asset_path_base"] = "asset-cache"
            save_json(receipt, request)
        output.rename(destination)
    snapshot = {
        **source, "status": "available", "files": files, "scenes": {**previous.get("scenes", {}), **scenes},
    }
    save_json(raw / "download-manifest.json", snapshot)
    return snapshot


def _reserve_seeds(root, count):
    cursor = root / METADATA / "generation-seeds.json"
    first = json.loads(cursor.read_text())["next_seed"] if cursor.exists() else randbits(96)
    save_json(cursor, {"next_seed": first + count})
    return first


def capture_height(width, pack):
    """Default to the photographic subject's framing when present."""
    capture = pack.get("ingredients", {}).get("photographic-scene")
    frame = pack["assets"][capture]["framing_px"] if capture else (16, 9)
    return max(16, round(width * frame[1] / frame[0]))


def generate_dataset(root, *, seed, count, width, height, samples, max_frames, blender, threads, device, asset_cache,
                     macro_source="auto"):
    source = next(item for item in read_config(DEFAULT_CONFIG)["datasets"] if item["id"] == DATASET_SYNTH)
    raw = safe_path(root / "raw", DATASET_SYNTH)
    asset_cache = asset_cache.resolve()
    with data_run(root, "generate", command=SYNTH_GENERATE_COMMAND) as (out, _):
        first = _reserve_seeds(root, count) if seed is None else seed
        print(f"{SYNTH_NAME} is generating {count} seed(s) starting at {first}", file=out, flush=True)
        raw.mkdir(parents=True, exist_ok=True)
        manifest = raw / "download-manifest.json"
        previous = json.loads(manifest.read_text()) if manifest.is_file() else {}
        # Identity-based reuse for explicit replay and recovery. Different
        # seeds always go through the production render path.
        for scene_seed in range(first, first + count):
            scenario = seed_type(scene_seed)
            family = f"v{REVISION}/{scenario}/{scene_seed}"
            if scenario in SCENE_ROLES or macro_source not in {"auto", "authored"}:
                pack = load_packs().select(scenario, scene_seed, width, macro_source=macro_source)
            else:
                pack = {}
            render_height = capture_height(width, pack) if height is None else height
            version = f"/p{pack['identity'][:24]}" if pack else f"/c{PHOTO_CAPTURE_REVISION}"
            cap = "" if max_frames is None else f"-n{max_frames}"
            scene_id = f"{family}{version}/w{width}h{render_height}-s{samples}{cap}-{device}"
            if scene_id in previous.get("scenes", {}):
                print(f"Focus stack {scene_id} already exists", file=out, flush=True)
                continue
            spec = {"scenario": scenario, "seed": scene_seed, "source_family": family, "generator_revision": REVISION}
            if pack:
                spec["asset_pack_identity"] = pack["identity"]
            name = "scene-" + sha256(scene_id.encode()).hexdigest()[:24]
            stage = root / METADATA / "work" / name
            stage.mkdir(exist_ok=True)
            request = stage / "request.json"
            rendered = stage / "rendered.json"
            if not request.exists():
                scenes = {scene_id: spec}
                plans = {scene_id: {**spec, "asset_pack": pack}} if pack else scenes
                with exclusive(asset_cache, "assets.lock"):
                    styles, assets = prepare_assets(asset_cache, plans, width, out)
                payload = {"width": width, "height": render_height, "samples": samples, "max_frames": max_frames,
                           "device": device, "assets": assets, "scenes": scenes, "styles": styles}
                if pack:
                    payload.update(asset_pack=pack, asset_cache_root=str(asset_cache))
                save_json(request, payload)
            elif pack and not rendered.exists():
                payload = json.loads(request.read_text())
                records = {name: record for name, record in payload["asset_pack"]["assets"].items()
                           if name in payload["assets"]}
                if records:
                    cache = Path(payload["asset_cache_root"])
                    with exclusive(cache, "assets.lock"):
                        restored = restore_pack_assets(cache, records, payload["assets"])
                    if any(payload["assets"][name] != asset for name, asset in restored.items()):
                        payload["assets"].update(restored)
                        save_json(request, payload)
            if not rendered.exists():
                _render(blender, threads, request, root / METADATA / "logs" / "generate-blender.log", out)
            previous = _publish(raw, stage, source, previous, {scene_id})
            shutil.rmtree(stage)
            print(f"Published focus stack {scene_id} in {raw}", file=out, flush=True)
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(prog=SYNTH_GENERATE_COMMAND, description=f"{SYNTH_NAME}. {__doc__}")
    parser.add_argument("--root", type=Path, help="Dataset directory (default: the shared BokehForge data location)")
    parser.add_argument("--seed", type=int, help="First scene seed (default: allocate fresh seeds)")
    parser.add_argument("--count", type=int, default=1, help="Render this many consecutive seeds (default: %(default)s)")
    parser.add_argument("--width", type=int, default=3840, help="Image width in pixels (default: %(default)s)")
    parser.add_argument("--height", type=int, help="Image height (default: capture aspect or 16:9)")
    parser.add_argument("--samples", type=int, default=40, help="Cycles samples per pixel (default: %(default)s)")
    parser.add_argument("--max-frames", type=int, help="Sample a sparse sweep if a complete sweep needs more frames")
    parser.add_argument("--device", choices=("auto", "gpu", "cpu"), default="auto", help="Cycles compute device")
    parser.add_argument("--asset-cache", type=Path, help="Scene asset cache (default: inside the dataset directory)")
    parser.add_argument("--macro-source", default="auto",
                        help="Macro asset source: auto, authored, or a specific capture ID")
    parser.add_argument("--threads", type=int, help="Blender render threads (default: Blender's automatic setting)")
    parser.add_argument("--blender", default="blender", help="Blender executable (default: %(default)s)")
    args = parser.parse_args(argv)
    if min(args.count, args.samples) < 1 or (args.threads is not None and args.threads < 1):
        parser.error("--count, --samples, and --threads must be positive")
    if args.width < 16 or (args.height is not None and args.height < 16):
        parser.error("image dimensions must be at least 16")
    if args.max_frames is not None and args.max_frames < MIN_SWEEP_FRAMES:
        parser.error(f"--max-frames must be at least {MIN_SWEEP_FRAMES}")
    root = args.root.expanduser().resolve() if args.root is not None else data_root()
    asset_cache = args.asset_cache.expanduser().resolve() if args.asset_cache else root / METADATA / "photo-assets"
    return generate_dataset(root, seed=args.seed, count=args.count,
                            width=args.width, height=args.height, samples=args.samples, max_frames=args.max_frames,
                            blender=args.blender,
                            threads=args.threads, device=args.device, asset_cache=asset_cache,
                            macro_source=args.macro_source)
