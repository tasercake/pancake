#!/usr/bin/env python3
"""Prepare ordered, metadata-free browser samples from developed photographs."""

import argparse
import hashlib
import io
import json
from pathlib import Path
import re
import subprocess

from PIL import Image, ImageCms, ImageOps

SOURCE_RECIPE = Path(__file__).resolve().parents[1] / "infra/browser-samples/sources.json"
IMAGE_SUFFIXES = {".jpg", ".jpeg", ".png", ".tif", ".tiff"}


def save_jpeg(source, target, long_edge, quality):
    """Honor orientation and color, then encode a plain sRGB JPEG."""
    with Image.open(source) as decoded:
        image = ImageOps.exif_transpose(decoded)
        profile = image.info.get("icc_profile")
        if profile:
            image = ImageCms.profileToProfile(
                image, ImageCms.ImageCmsProfile(io.BytesIO(profile)),
                ImageCms.createProfile("sRGB"), outputMode="RGB",
            )
        else:
            image = image.convert("RGB")
        image.thumbnail((long_edge, long_edge), Image.Resampling.LANCZOS)
        clean = Image.frombytes("RGB", image.size, image.tobytes())
        clean.save(target, quality=quality, subsampling=0, optimize=True, progressive=True)
        return clean.size


def prepare_stack(sources, output, stacker, sample):
    """Encode one bracket and return its content-versioned catalog entry."""
    sample_id, title = sample["id"], sample["title"]
    if not re.fullmatch(r"[a-z0-9]+(?:-[a-z0-9]+)*", sample_id) or not title.strip():
        raise ValueError("Each sample needs a lowercase hyphenated ID and a title.")
    captures = sorted(path for path in (sources / sample_id).iterdir()
                      if path.is_file() and path.suffix.lower() in IMAGE_SUFFIXES)
    if not 2 <= len(captures) <= 120:
        raise ValueError(f"{sample_id} requires 2 to 120 developed frames.")

    stack = output / "stacks" / sample_id / "preparing"
    (stack / "frames").mkdir(parents=True)
    frames = [f"frames/{index:03}.jpg" for index in range(1, len(captures) + 1)]
    dimensions = {save_jpeg(source, stack / frame, 2048, 88)
                  for source, frame in zip(captures, frames, strict=True)}
    if len(dimensions) != 1:
        raise ValueError(f"{sample_id} has inconsistent frame dimensions.")
    width, height = dimensions.pop()
    bytes_to_load = sum((stack / frame).stat().st_size for frame in frames)
    if bytes_to_load > 48 * 1024**2:
        raise ValueError(f"{sample_id} exceeds the browser sample download budget.")

    rendered = stack / "render.jpg"
    subprocess.run(
        [stacker, "--cpu", "--keep-order", "--delivery-policy", "allow-warnings",
         "--output", rendered, "--input", *(stack / frame for frame in frames)],
        check=True,
    )
    save_jpeg(rendered, stack / "cover.jpg", 480, 84)
    rendered.unlink()

    digest = hashlib.sha256()
    for name in ["cover.jpg", *frames]:
        with (stack / name).open("rb") as file:
            digest.update(hashlib.file_digest(file, "sha256").digest())
    published = stack.with_name("r-" + digest.hexdigest()[:16])
    stack.rename(published)
    return {
        "id": sample_id, "title": title, "path": published.relative_to(output).as_posix() + "/",
        "cover": "cover.jpg", "width": width, "height": height, "downloadBytes": bytes_to_load,
        "frames": frames,
    }


def main():
    """Write a publishable object tree with a catalog at pancake/v1/catalog.json."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("sources", type=Path, help="Folder containing the source folders named in sources.json")
    parser.add_argument("stage", type=Path, help="Empty staging folder")
    parser.add_argument("--stacker", type=Path, required=True, help="Built pancake-cli for the covers")
    args = parser.parse_args()
    args.stage.mkdir(parents=True, exist_ok=True)
    if any(args.stage.iterdir()):
        parser.error("The staging folder must be empty.")
    recipes = json.loads(SOURCE_RECIPE.read_text(encoding="utf-8"))
    if not recipes or len({recipe["id"] for recipe in recipes}) != len(recipes):
        parser.error("The source recipe must list distinct sample IDs.")
    root = args.stage.resolve() / "pancake/v1"
    entries = [prepare_stack(args.sources, root, args.stacker.resolve(), recipe)
               for recipe in recipes]
    (root / "catalog.json").write_text(
        json.dumps({"schemaVersion": 1, "stacks": entries}, indent=2) + "\n", encoding="utf-8",
    )
    for entry in entries:
        print(f"{entry['title']}: {len(entry['frames'])} frames, {entry['downloadBytes']:,} bytes")


if __name__ == "__main__":
    main()
