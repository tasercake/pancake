"""Apply the pinned local reviewer to both orders of a blind preference deck."""

import argparse
from pathlib import Path

from PIL import Image
import torch
from transformers import AutoProcessor, Qwen3VLForConditionalGeneration

from benchmark import fingerprint, read_json, write_json
from judge import MODEL, REVISION, WEIGHTS
from paired import INSTRUCTIONS


TIE_MARGIN = .25


def evidence(model, processor, directory, trial, tokens):
    content = []
    for label, filename in zip(("A", "B"), trial["images"], strict=True):
        with Image.open(directory / filename) as source:
            rgb = source.convert("RGB")
        w, h = rgb.size
        detail = rgb.crop((w//4, h//4, 3*w//4, 3*h//4))
        content.extend((
            {"type": "text", "text": f"Image {label} overview"},
            {"type": "image", "image": rgb},
            {"type": "text", "text": f"Image {label} central detail"},
            {"type": "image", "image": detail},
        ))
    content.append({"type": "text", "text": INSTRUCTIONS + " Choose A or B. Reply with only the letter."})
    inputs = processor.apply_chat_template([{"role": "user", "content": content}], tokenize=True,
                                           add_generation_prompt=True, return_dict=True,
                                           return_tensors="pt").to(model.device)
    with torch.inference_mode():
        a, b = model(**inputs, logits_to_keep=1).logits[0, -1, tokens].float().cpu().tolist()
    return a-b


def run(deck, snapshot, output, device):
    for name, expected in WEIGHTS.items():
        if fingerprint(snapshot / name) != expected:
            raise ValueError(f"Model weights changed: {name}")
    first, opposite = (read_json(deck / f"deck-{form}.json")["trials"] for form in ("A", "B"))
    processor = AutoProcessor.from_pretrained(snapshot, revision=REVISION, local_files_only=True, max_pixels=486400)
    tokens = [processor.tokenizer.encode(letter, add_special_tokens=False) for letter in ("A", "B")]
    if any(len(token) != 1 for token in tokens):
        raise ValueError("The reviewer requires one token per answer")
    token_ids = [token[0] for token in tokens]
    model = Qwen3VLForConditionalGeneration.from_pretrained(
        snapshot, revision=REVISION, local_files_only=True, dtype=torch.bfloat16 if device == "cuda" else torch.float32
    ).to(device).eval()
    votes, diagnostics = {}, {}
    for trial, reverse in zip(first, opposite, strict=True):
        tag = trial["id"]
        if reverse["id"] != tag or reverse["images"] != trial["images"][::-1]:
            raise ValueError(f"Form B must reverse the image order for {tag}")
        forward = evidence(model, processor, deck / "images", trial, token_ids)
        backward = evidence(model, processor, deck / "images", reverse, token_ids)
        # The average keeps scene evidence and cancels a constant preference
        # for the first position. Preserve both responses for calibration.
        margin = (forward-backward)/2
        votes[tag] = "tie" if abs(margin) <= TIE_MARGIN else "left" if margin > 0 else "right"
        diagnostics[tag] = {"left_logit_margin_a": forward, "left_logit_margin_b": backward, "margin": margin}
        print(tag, votes[tag], round(margin, 2), flush=True)
    write_json(output, {"reviewer": MODEL, "revision": REVISION, "form": "A", "votes": votes,
                        "diagnostics": diagnostics, "tie_margin": TIE_MARGIN})


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("deck", type=Path)
    parser.add_argument("snapshot", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--device", default="cuda", choices=("cuda", "cpu"))
    args = parser.parse_args()
    run(args.deck, args.snapshot, args.output, args.device)


if __name__ == "__main__":
    main()
