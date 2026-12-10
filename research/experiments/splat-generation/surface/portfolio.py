"""Rebuild the pinned macro splat portfolio and optional review fixtures."""

from argparse import ArgumentParser
from hashlib import file_digest
import json
from pathlib import Path
import subprocess
from tempfile import NamedTemporaryFile


HERE = Path(__file__).resolve().parent
PORTFOLIO_SEED = 461921
PORTFOLIO_VIEWS = ["soft", "rake", "front", "rear", "under", "underfill", "over", "repeat", "detail", "cross"]


def sha256(path):
    with path.open("rb") as stream:
        return file_digest(stream, "sha256").hexdigest()


def fetch(cache, file):
    path = cache / file["path"]

    def verified(candidate):
        return candidate.stat().st_size == file["size"] and sha256(candidate) == file["sha256"]

    if path.is_file():
        if not verified(path):
            raise ValueError(f"Cached file differs from the pinned input: {path}")
        return path
    path.parent.mkdir(parents=True, exist_ok=True)
    with NamedTemporaryFile(dir=path.parent, prefix=".download-", delete=False) as tmp:
        pending = Path(tmp.name)
    try:
        subprocess.run(["curl", "--fail", "--silent", "--show-error", "--location", "--retry", "2",
                        "--max-time", "180", "--output", str(pending), file["url"]], check=True)
        if not verified(pending):
            raise ValueError(f"Download differs from the pinned input: {file['url']}")
        pending.replace(path)
    finally:
        pending.unlink(missing_ok=True)
    return path


def blender(blender_bin, script, args, log):
    log.parent.mkdir(parents=True, exist_ok=True)
    # Single-thread mesh preparation keeps Blender's tangent reductions stable.
    cmd = [blender_bin, "-b", "--factory-startup", "-t", "1", "--python-exit-code", "1",
           "--python", str(HERE / script), "--"]
    with log.open("w") as console:
        result = subprocess.run([*cmd, *map(str, args)], stdout=console, stderr=subprocess.STDOUT)
    if result.returncode:
        raise RuntimeError(f"Blender exited with code {result.returncode}. See {log}")


def build(name, record, args):
    source = args.sources / record["source_file"]
    for entry in record.get("files", ()):
        fetch(args.sources, entry)
    if record.get("recipe") == "brass-insert":
        blender(args.blender, "brass_insert.py", [source, "--seed", record["source_seed"]],
                args.output / "logs" / f"{name}-source.log")
    bundle = args.output / name
    command = [source, bundle, "--id", name, "--extent", record["extent_m"], "--package",
               "--device", args.device, "--resolution", args.resolution, "--samples", args.samples,
               "--scene-seed", PORTFOLIO_SEED, "--framing", 1.10, "--exposure", -.58,
               "--modes", record["mode"], "--views", *PORTFOLIO_VIEWS, *record["settings"]]
    if not args.renders:
        command.append("--bake-only")
    blender(args.blender, "run.py", command, args.output / "logs" / f"{name}.log")
    manifest = json.loads((bundle / "manifest.json").read_text())
    manifest["source"] = {key: record[key] for key in ("page", "credit", "license")}
    manifest["source_files"] = record.get("files", [])
    if "recipe" in record:
        manifest["source_recipe"] = {"name": record["recipe"], "seed": str(record["source_seed"])}
    manifest["declared_role"] = record["declared_role"]
    (bundle / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    print(f"{name} · {manifest['splat_count']:,} Gaussians · {bundle}", flush=True)


def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("--sources", type=Path, required=True, help="Shared cache of immutable source files")
    parser.add_argument("--asset", action="append", help="Build only this asset ID. May be repeated.")
    parser.add_argument("--blender", default="blender")
    parser.add_argument("--device", choices=("CPU", "CUDA", "OPTIX"), default="CPU")
    parser.add_argument("--renders", action="store_true")
    parser.add_argument("--resolution", type=int, default=1120)
    parser.add_argument("--samples", type=int, default=48)
    args = parser.parse_args()
    args.output = args.output.resolve()
    args.sources = args.sources.resolve()
    catalog = json.loads((HERE / "catalog.json").read_text())
    names = args.asset or list(catalog["assets"])
    for name in names:
        if name not in catalog["assets"]:
            parser.error(f"Unknown catalog asset {name}")
        build(name, catalog["assets"][name], args)


if __name__ == "__main__":
    main()
