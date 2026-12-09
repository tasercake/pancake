"""Apply a pinned local vision model to the shuffled, source-blind review deck."""

import argparse
import json
from pathlib import Path
import re

from PIL import Image
import torch
from transformers import AutoProcessor, Qwen3VLForConditionalGeneration

from benchmark import AXES, fingerprint, read_json, write_json

MODEL = 'Qwen/Qwen3-VL-4B-Instruct'
REVISION = 'ebb281ec70b05090aa6165b016eac8ec08e71b17'
RUBRIC = Path(__file__).with_name('rubric.txt')
WEIGHTS = {
    'model-00001-of-00002.safetensors': '30a01a0556622645a3cce87b655bbbbbc1f170c196099f1b666c93202c3339a9',
    'model-00002-of-00002.safetensors': '046296a2a387efb43b0c997d5833c789604d168834f6e0d3064bf7bb13d002a6',
}


def validated_scores(scores):
    limits = dict.fromkeys(AXES, 4) | {'readable': 1}
    if not isinstance(scores, dict) or set(scores) != set(limits):
        raise ValueError('Rating keys must match the rubric')
    for key, maximum in limits.items():
        if type(scores[key]) is not int or not 0 <= scores[key] <= maximum:
            raise ValueError(f'Invalid {key} score: {scores[key]!r}')
    return scores


def parse_rating(text):
    object_match = re.fullmatch(r'\s*(?:```(?:json)?\s*)?(\{[^{}]*\})(?:\s*```)?\s*', text)
    if not object_match:
        raise ValueError('Reviewer did not return a single rating object')
    return validated_scores(json.loads(object_match[1]))


def infer(model, processor, image, prompt):
    conversation = [{'role': 'user', 'content': [{'type': 'image', 'image': image},
                                                  {'type': 'text', 'text': prompt}]}]
    inputs = processor.apply_chat_template(conversation, tokenize=True, add_generation_prompt=True,
                                           return_dict=True, return_tensors='pt').to(model.device)
    with torch.inference_mode():
        tokens = model.generate(**inputs, do_sample=False, max_new_tokens=85)
    return processor.decode(tokens[0][inputs.input_ids.shape[1]:], skip_special_tokens=True)


def evaluate(deck, report_path, device, snapshot):
    receipt = {'model': MODEL, 'revision': REVISION, 'rubric_sha256': fingerprint(RUBRIC),
               'torch': torch.__version__, 'device': device, 'decode': 'greedy, 85 tokens, 602112 px maximum'}
    report = {'grader': receipt, 'images': {}}
    if report_path.is_file():
        report = read_json(report_path)
        if report['grader'] != receipt:
            raise ValueError('Existing scores were produced using another grader configuration')
    known = {entry['sha256']: entry for entry in report['images'].values()}
    if snapshot is not None:
        for name, checksum in WEIGHTS.items():
            if fingerprint(snapshot / name) != checksum:
                raise ValueError(f'Model weights changed: {name}')
    model_source = snapshot or MODEL
    processor = AutoProcessor.from_pretrained(model_source, revision=REVISION, local_files_only=True,
                                              max_pixels=602112)
    model = Qwen3VLForConditionalGeneration.from_pretrained(
        model_source, revision=REVISION, local_files_only=True,
        dtype=torch.bfloat16 if device == 'cuda' else torch.float32,
    ).to(device).eval()
    prompt = RUBRIC.read_text(encoding='utf-8')
    for path in sorted(deck.glob('*.png')):
        identity = fingerprint(path)
        if prior := known.get(identity):
            entry = prior
        else:
            with Image.open(path) as image:
                raw = infer(model, processor, image.convert('RGB'), prompt)
            try:
                scores = parse_rating(raw)
            except (ValueError, json.JSONDecodeError) as error:
                raise ValueError(f'{path.name}: {raw!r}') from error
            entry = {'sha256': identity, 'scores': scores, 'output': raw}
            known[identity] = entry
        report['images'][path.stem] = entry
        write_json(report_path, report)
        print(path.stem, entry['scores'], flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('image_deck', type=Path)
    parser.add_argument('output', type=Path)
    parser.add_argument('--device', choices=('cpu', 'cuda'), default='cuda')
    parser.add_argument('--snapshot', type=Path, help='Local directory containing the pinned model snapshot')
    args = parser.parse_args()
    evaluate(args.image_deck, args.output, args.device, args.snapshot)


if __name__ == '__main__':
    main()
