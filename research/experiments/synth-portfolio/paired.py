"""Build and score source-blind, counterbalanced photographic preference decks."""

import argparse
from collections import defaultdict
from html import escape
from math import sqrt
from pathlib import Path
from random import Random
from statistics import mean

from PIL import Image, ImageOps

from benchmark import SUITE, fingerprint, load_reference, portfolio, read_json, write_json


INSTRUCTIONS = "Which image looks more like a real photograph? Judge the surface detail, lighting and physical cues."


def _viewer(root, form, trials):
    rows = []
    for trial in trials:
        tag = trial["id"]
        cells = []
        for option, image in zip(("left", "right"), trial["images"], strict=True):
            src = "images/" + image
            cells.append(f'<figure><a href="{src}" target="_blank" rel="noopener">'
                         f'<img loading="lazy" src="{src}" alt="{option} image"></a>'
                         f'<label><input type="radio" name="{tag}" value="{option}"> {option.title()}</label></figure>')
        rows.append(f'<fieldset><legend>Pair {escape(tag)}</legend><div>{"".join(cells)}</div>'
                    f'<label><input type="radio" name="{tag}" value="tie"> Equally photographic</label></fieldset>')
    html = f'''<!doctype html><html lang="en"><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1"><title>Photographic preference review</title>
<style>
body{{background:#171a20;color:#f3f4f6;font:17px system-ui;max-width:1440px;margin:2rem auto;padding:0 1rem}}
fieldset{{margin:2rem 0;border:1px solid #637382;padding:1rem}} fieldset div{{display:grid;grid-template-columns:1fr 1fr;gap:1rem}}
figure{{margin:0;display:grid;align-content:end;min-width:0}} img{{width:100%;height:36vh;object-fit:contain}}
label{{display:inline-block;padding:.5rem}} button,input{{font:inherit}} footer{{position:sticky;bottom:0;background:#171a20;padding:1rem}}
</style><h1>Photographic preference review</h1><p>{INSTRUCTIONS} Click any image to inspect it at full size.</p>
<form id="review"><label>Reviewer name or identifier <input id="reviewer" required></label>{''.join(rows)}
<footer><button>Save review</button> <output id="status" aria-live="polite"></output></footer></form>
<script>
document.getElementById('review').addEventListener('submit',event=>{{
  event.preventDefault();
  const votes=Object.fromEntries(new FormData(event.currentTarget));
  if(Object.keys(votes).length!=={len(trials)}){{document.getElementById('status').textContent='Choose a response for every pair.';return;}}
  const record={{reviewer:document.getElementById('reviewer').value,form:'{form}',votes}};
  document.getElementById('status').textContent='Review saved.';
  const url=URL.createObjectURL(new Blob([JSON.stringify(record,null,2)],{{type:'application/json'}}));
  const link=document.createElement('a');link.href=url;link.download='paired-review-{form}.json';link.click();
  setTimeout(()=>URL.revokeObjectURL(url),1000);
}});
</script></html>'''
    (root / f"review-{form}.html").write_text(html, encoding="utf-8")


def prepare(specification, root):
    cases = read_json(specification)["pairs"]
    if len({case["id"] for case in cases}) != len(cases):
        raise ValueError("Pair identifiers must be unique")
    deck = root / "blind"
    images = deck / "images"
    images.mkdir(parents=True, exist_ok=True)
    rng = Random("BokehForge photographic preferences v1")
    file_names = Random("BokehForge blind image identifiers v1")
    key, forms = {}, {"A": [], "B": []}
    for i, case in enumerate(rng.sample(cases, len(cases)), 1):
        tag = f"{i:03}"
        filenames = []
        for filename in case["images"]:
            name = f"{file_names.getrandbits(80):020x}.png"
            with Image.open(specification.parent / filename) as im:
                rgb = ImageOps.exif_transpose(im).convert("RGB")
                clean = Image.new("RGB", rgb.size)
                clean.paste(rgb)
                clean.save(images / name, compress_level=3)
            filenames.append(name)
        key[tag] = {**case, "files": filenames, "sha256": [fingerprint(images / n) for n in filenames], "orders": {}}
        order = rng.choice(((0, 1), (1, 0)))
        for form in forms:
            forms[form].append({"id": tag, "images": [filenames[j] for j in order]})
            key[tag]["orders"][form] = order
            order = order[::-1]
    for form, trials in forms.items():
        write_json(deck / f"deck-{form}.json", {"trials": trials})
        _viewer(deck, form, trials)
    write_json(root / "pair-key.json", key)
    return key


def prepare_suite(root):
    """Build pair inputs from both complete runs of the pinned macro suite."""
    suite = read_json(SUITE)
    sources = root / "pair-source"
    sources.mkdir(parents=True, exist_ok=True)
    for photo, pin in suite["photos"].items():
        image, _ = portfolio(root, photo, pin)
        image.save(sources / f"portfolio-{photo}.png")
    cases = []
    for case in suite["cases"]:
        seed, photo = case["seed"], case["photo"]
        for version in ("before", "after"):
            image, _, _, _ = load_reference(root, version, case, suite["render"])
            image.save(sources / f"{version}-{seed}.png")
        before, after, anchor = (f"before-{seed}.png", f"after-{seed}.png", f"portfolio-{photo}.png")
        cases.extend((
            {"id": f"before-after-{seed}", "images": [before, after],
             "set": "before-after", "block": str(seed), "target": 1},
            {"id": f"before-portfolio-{seed}", "images": [anchor, before],
             "set": "before-portfolio", "block": photo, "target": 1},
            {"id": f"after-portfolio-{seed}", "images": [anchor, after],
             "set": "after-portfolio", "block": photo, "target": 1},
        ))
    specification = sources / "pairs.json"
    write_json(specification, {"pairs": cases})
    return prepare(specification, root)


def _summarize(outcomes):
    # Give each unique comparison block the same weight, including where a
    # single portfolio image is used in several pairs or forms.
    grouped = defaultdict(list)
    for outcome in outcomes:
        grouped[outcome["block"]].append(outcome["preference"])
    blocks = [mean(votes) for votes in grouped.values()]
    n, mu, z = len(blocks), mean(blocks), 1.959964
    center = (mu + z*z/(2*n))/(1 + z*z/n)
    half = z*sqrt((mu*(1-mu) + z*z/(4*n))/n)/(1 + z*z/n)
    return {"pairs": len(outcomes), "blocks": n, "win_rate": mu,
            "wilson_95": [max(0., center-half), min(1., center+half)],
            "wins": sum(x["preference"] == 1 for x in outcomes),
            "ties": sum(x["preference"] == .5 for x in outcomes),
            "losses": sum(x["preference"] == 0 for x in outcomes)}


def report(root, reviews):
    key = read_json(root / "pair-key.json")
    images = root / "blind" / "images"
    for tag, pair in key.items():
        if [fingerprint(images / name) for name in pair["files"]] != pair["sha256"]:
            raise ValueError(f"Image changed after pair {tag} was prepared")
    groups, details = defaultdict(list), []
    for path in reviews:
        ratings = read_json(path)
        votes, form = ratings["votes"], ratings["form"]
        if set(votes) != set(key):
            raise ValueError(f"Incomplete pair review: {path}")
        for tag, pair in key.items():
            order = pair["orders"][form]
            vote = votes[tag]
            if vote not in {"left", "right", "tie"}:
                raise ValueError(f"Unknown vote {vote!r} on pair {tag}")
            position = 0 if vote == "left" else 1
            preference = .5 if vote == "tie" else float(order[position] == pair["target"])
            row = {"id": pair["id"], "block": pair["block"], "set": pair["set"],
                   "reviewer": ratings["reviewer"], "preference": preference}
            groups[pair["set"]].append(row)
            details.append(row)
    summary = {name: _summarize(rows) for name, rows in sorted(groups.items())}
    write_json(root / "paired-scores.json", {"summary": summary, "votes": details})
    return summary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    actions = parser.add_subparsers(dest="action", required=True)
    actions.add_parser("prepare").add_argument("specification", type=Path)
    actions.add_parser("prepare-suite")
    actions.add_parser("report").add_argument("reviews", nargs="+", type=Path)
    args = parser.parse_args()
    if args.action == "prepare":
        print(f"Prepared {len(prepare(args.specification, args.root))} image pairs")
    elif args.action == "prepare-suite":
        print(f"Prepared {len(prepare_suite(args.root))} fixed-suite pairs")
    else:
        for name, scores in report(args.root, args.reviews).items():
            print(name, scores)


if __name__ == "__main__":
    main()
