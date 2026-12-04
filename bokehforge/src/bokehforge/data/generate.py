"""Render procedural focus sweeps and publish them to the local data store."""

import argparse
import json
from pathlib import Path
import shutil
import subprocess
from tempfile import TemporaryDirectory

from ._config import DEFAULT_CONFIG, data_root, read_config
from ._files import digest, safe_path
from .datasets import DATASET_PROCEDURAL
from .download import save_json
from .layout import METADATA, data_run

SCENARIOS = ("landscape", "interior", "tabletop", "studio-product", "field-macro", "rail-macro")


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
                if line.startswith("Rendering scene "):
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
    save_json(raw / "download-manifest.json", {
        **source, "status": "available", "files": files, "scenes": {**previous.get("scenes", {}), **scenes},
    })


def generate_dataset(root, *, scenarios, seed, variants, width, samples, blender, threads):
    source = next(item for item in read_config(DEFAULT_CONFIG)["datasets"] if item["id"] == DATASET_PROCEDURAL)
    raw = safe_path(root / "raw", DATASET_PROCEDURAL)
    wanted = {}
    for scenario in scenarios:
        for variant in range(variants):
            family = f"{scenario}/{seed}-{variant:02d}"
            scene = f"{family}/w{width}-s{samples}"
            wanted[scene] = {"scenario": scenario, "seed": seed, "variant": variant, "source_family": family}
    with data_run(root, "generate") as (out, _):
        manifest = raw / "download-manifest.json"
        previous = json.loads(manifest.read_text()) if manifest.is_file() else {}
        indexed = {}
        for file in previous.get("files", ()):
            indexed.setdefault(file.get("scene_id"), []).append(file)
        for scene in tuple(wanted):
            files = indexed.get(scene, ())
            if files and all((path := safe_path(raw, file["path"])).is_file()
                             and path.stat().st_size == file["size"] and digest(path) == file["sha256"]
                             for file in files):
                del wanted[scene]
        if not wanted:
            print(f"Requested scenes already exist in {raw}", file=out)
            return 0

        executable = shutil.which(blender)
        if executable is None:
            raise FileNotFoundError(f"Blender executable '{blender}' was not found. Install Blender or pass --blender.")
        raw.mkdir(parents=True, exist_ok=True)
        print(f"Rendering {len(wanted)} focus stacks", file=out, flush=True)
        with TemporaryDirectory(prefix="render-", dir=root / METADATA / "work") as temporary:
            stage = Path(temporary)
            request = stage / "request.json"
            save_json(request, {"scenes": wanted, "width": width, "samples": samples})
            _render(executable, threads, request, root / METADATA / "logs" / "generate-blender.log", out)
            _publish(raw, stage, source, previous, set(wanted))
        print(f"Published {len(wanted)} focus stacks in {raw}", file=out)
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(prog="bokehforge data generate", description=__doc__)
    parser.add_argument("--root", type=Path, help="Dataset directory (default: the shared BokehForge data location)")
    parser.add_argument("--scenario", choices=SCENARIOS, action="append", dest="scenarios",
                        help="Scenario to render, repeatable (default: all six)")
    parser.add_argument("--seed", type=int, default=0, help="Scene seed (default: %(default)s)")
    parser.add_argument("--variants", type=int, default=1, help="Scenes per scenario (default: %(default)s)")
    parser.add_argument("--width", type=int, default=960, help="Image width in pixels (default: %(default)s)")
    parser.add_argument("--samples", type=int, default=24, help="Cycles samples per pixel (default: %(default)s)")
    parser.add_argument("--threads", type=int, help="Blender render threads (default: Blender's automatic setting)")
    parser.add_argument("--blender", default="blender", help="Blender executable (default: %(default)s)")
    args = parser.parse_args(argv)
    if min(args.variants, args.width, args.samples) < 1 or (args.threads is not None and args.threads < 1):
        parser.error("--variants, --width, --samples, and --threads must be positive")
    if args.width < 16:
        parser.error("--width must be at least 16 pixels")
    root = args.root.expanduser().resolve() if args.root is not None else data_root()
    return generate_dataset(root, scenarios=args.scenarios or SCENARIOS, seed=args.seed, variants=args.variants,
                            width=args.width, samples=args.samples, blender=args.blender, threads=args.threads)
