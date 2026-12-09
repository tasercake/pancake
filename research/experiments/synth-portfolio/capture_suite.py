"""Render and review macro scenes from the normal Synth generator."""

import argparse
from pathlib import Path

from PIL import Image

from benchmark import SUITE, fingerprint, load_reference, portfolio, read_json, write_json
from bokehforge.data._asset_packs import load_packs
from bokehforge.data._canonical import decode
from bokehforge.data._config import data_root
from bokehforge.data._synth_models import seed_type
from bokehforge.data.generate import capture_height, generate_dataset
from bokehforge.review.images import srgb_samples
from paired import prepare


CAPTURE_SUITE = Path(__file__).with_name("capture-suite.json")


def render(root, cases, options, panel):
    for case in cases:
        height = case["height"] if panel == "fixed" else None
        generate_dataset(root, seed=case["seed"], count=1, width=case["width"], height=height,
                         samples=40, max_frames=3, blender=options.blender, threads=options.threads,
                         device=options.device, asset_cache=options.asset_cache,
                         macro_source=case["asset"] if panel == "fixed" else "auto")


def _references(root):
    raw = root / "raw" / "synth"
    manifest = read_json(raw / "download-manifest.json")
    entries = {}
    for item in manifest["files"]:
        if item["role"] != "reference":
            continue
        capture = manifest["scenes"][item["scene_id"]]
        reference = raw / item["path"]
        request = read_json(raw / Path(item["path"]).parts[0] / "generation-request.json")
        pack = request.get("asset_pack", {})
        key = (capture["seed"], _source(pack), request["width"], request["height"],
               request["samples"], request["max_frames"])
        if key in entries:
            raise ValueError(f"Several rendered scenes match {key}. Use a fresh dataset root for this panel.")
        entries[key] = (reference, item["sha256"])
    return entries


def make_deck(root, cases, options, panel):
    fixed = read_json(SUITE)
    anchors = {case["seed"]: case for case in fixed["cases"]}
    references = _references(root)
    deck = options.deck.resolve()
    inputs = deck / "pair-source"
    inputs.mkdir(parents=True, exist_ok=True)
    pairs = []
    for case in cases:
        seed = case["seed"]
        key = (seed, case["asset"], case["width"], case["height"], 40, 3)
        reference, expected = references[key]
        if fingerprint(reference) != expected:
            raise ValueError(f"Modified reference at {reference}")
        pixels = next(decode(reference, "linear"))[0]
        output = f"{seed}-reconstructed.png"
        Image.fromarray(srgb_samples(pixels, 8)).save(inputs / output, compress_level=3)
        if panel in {"fixed", "automatic"}:
            photo = anchors[seed]["photo"]
            pin = fixed["photos"][photo]
            group = "fixed portfolio pairs" if panel == "fixed" else "automatic fixed portfolio pairs"
        else:
            photo = case["photo"]
            pin = {"url": case["photo_url"], "sha256": case["photo_sha256"]}
            group = case["holdout"]
        image, _ = portfolio(deck, photo, pin)
        photo_file = f"{photo}-portfolio.png"
        image.save(inputs / photo_file, compress_level=3)
        pairs.append({"id": f"{seed}-portfolio", "set": group, "block": photo, "target": 1,
                      "images": [photo_file, output]})
        if panel in {"fixed", "automatic"} and options.previous:
            image, _, _, _ = load_reference(options.previous, "after", anchors[seed], fixed["render"])
            prior = f"{seed}-previous.png"
            image.save(inputs / prior, compress_level=3)
            pairs.append({"id": f"{seed}-previous", "set": "previous Synth pairs", "block": str(seed),
                          "target": 1, "images": [prior, output]})
    if options.controls:
        control_root = options.controls.resolve()
        for pair in read_json(control_root / "pair-key.json").values():
            if pair["set"].endswith("controls"):
                images = [control_root / "blind" / "images" / name for name in pair["files"]]
                if [fingerprint(image) for image in images] != pair["sha256"]:
                    raise ValueError(f"Modified control images for {pair['id']}")
                pairs.append({key: pair[key] for key in ("id", "set", "block", "target")}
                             | {"images": [str(image) for image in images]})
    specification = inputs / "pairs.json"
    write_json(specification, {"pairs": pairs})
    prepare(specification, deck)
    print(f"Prepared {len(pairs)} pairs", flush=True)


def _source(pack):
    ingredients = pack.get("ingredients", {})
    return (ingredients.get("photographic-scene") or ingredients.get("captured-fly")
            or pack.get("assembler", "authored"))


def _automatic_cases(cases):
    packs = load_packs()
    for case in cases:
        seed, width = case["seed"], case["width"]
        selection = packs.select(seed_type(seed), seed, width, macro_source="auto")
        yield {**case, "asset": _source(selection), "height": capture_height(width, selection)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path, help="Synth dataset directory for the capture panel")
    parser.add_argument("panel", choices=("fixed", "automatic", "holdout"))
    commands = parser.add_subparsers(dest="action", required=True)
    run = commands.add_parser("render")
    run.add_argument("--asset-cache", type=Path, default=data_root() / ".bokehforge" / "photo-assets")
    run.add_argument("--blender", default="blender")
    run.add_argument("--device", choices=("auto", "gpu", "cpu"), default="auto")
    run.add_argument("--threads", type=int, default=6)
    deck = commands.add_parser("prepare")
    deck.add_argument("--deck", type=Path, required=True)
    deck.add_argument("--previous", type=Path, help="Previous fixed benchmark root with renders under after/")
    deck.add_argument("--controls", type=Path, help="An existing paired deck with known photo controls")
    options = parser.parse_args()
    panel = read_json(CAPTURE_SUITE)
    cases = panel["holdout"] if options.panel == "holdout" else panel["fixed"]
    if options.panel != "fixed":
        cases = list(_automatic_cases(cases))
    root = options.root.resolve()
    if options.action == "render":
        render(root, cases, options, options.panel)
    else:
        make_deck(root, cases, options, options.panel)


if __name__ == "__main__":
    main()
