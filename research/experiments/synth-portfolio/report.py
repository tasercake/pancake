"""Verify blinded reviews and reveal the paired comparison."""

import argparse
from pathlib import Path
from statistics import mean

import numpy as np
from PIL import Image, ImageDraw, ImageFont

from benchmark import AXES, SUITE, fingerprint, read_json, write_json

VERSIONS = ('before', 'after', 'portfolio')
LABELS = {'before': 'Baseline', 'after': 'Revised Synth', 'portfolio': 'Bugs & Beans'}


def ratings(path, key):
    review = read_json(path)
    values = review['images']
    if set(values) != set(key):
        raise ValueError('The review must cover exactly the images in the blind deck')
    output = {}
    for identifier, row in values.items():
        if 'scores' in row:
            if row['sha256'] != key[identifier]['sha256']:
                raise ValueError(f'Image changed after scoring: {identifier}')
            row = row['scores']
        for axis, limit in (dict.fromkeys(AXES, 4) | {'readable': 1}).items():
            value = row.get(axis)
            if type(value) is not int or not 0 <= value <= limit:
                raise ValueError(f'Invalid {axis} rating for {identifier}: {value!r}')
        output[identifier] = row
    return review.get('grader') or {'reviewer': review['reviewer']}, output


def summarize(cases):
    overall = {}
    for version in VERSIONS:
        average = {axis: round(mean(case[version]['scores'][axis] for case in cases), 3) for axis in AXES}
        average['mean'] = round(mean(case[version]['scores'][axis] for case in cases for axis in AXES), 3)
        average['unreadable'] = sum(1 - case[version]['scores']['readable'] for case in cases)
        overall[version] = average
    overall['delta'] = {axis: round(overall['after'][axis] - overall['before'][axis], 3) for axis in AXES}
    overall['gap'] = {axis: round(overall['portfolio'][axis] - overall['after'][axis], 3) for axis in AXES}
    overall['within_score_margin'] = (max(abs(value) for value in overall['gap'].values()) <= .5
                                      and overall['after']['unreadable'] == 0)
    return overall


def _font(size, bold=False):
    try:
        return ImageFont.truetype('DejaVuSans-Bold.ttf' if bold else 'DejaVuSans.ttf', size)
    except OSError:
        return ImageFont.load_default(size=size)


def gallery(root, cases, title, filename, generator):
    caption_font, title_font, label_font = _font(17), _font(26, True), _font(21, True)
    width, row_height = 1500, 392
    sheet = Image.new('RGB', (width, 124 + len(cases)*row_height), '#181b20')
    draw = ImageDraw.Draw(sheet)
    draw.text((24, 21), title, font=title_font, fill='#ffffff')
    draw.text((24, 61), f'Mean rubric score out of 4  ·  {generator}', font=caption_font, fill='#aebdc5')
    for column, version in enumerate(VERSIONS):
        draw.text((24 + column*500, 95), LABELS[version], font=label_font, fill='#c3dae7')
    for row, case in enumerate(cases):
        y = 124 + row*row_height
        draw.line((24, y, width-24, y), fill='#4c515a')
        for column, version in enumerate(VERSIONS):
            item = case[version]
            x = 24 + column*500
            with Image.open(root / 'blind' / 'images' / f"{item['image']}.png") as image:
                image.thumbnail((452, 326), Image.Resampling.LANCZOS)
                sheet.paste(image, (x + (452-image.width)//2, y + 12 + (326-image.height)//2))
            score = mean(item['scores'][axis] for axis in AXES)
            label = f"Seed {case['seed']}" if version != 'portfolio' else case['portfolio_title']
            draw.text((x, y + 348), f'{label}  ·  {score:.2f}', font=caption_font, fill='#f4f5f6')
    sheet.save(root / filename, quality=94, subsampling=0)


def report(root, score_path):
    suite = read_json(SUITE)
    key = read_json(root / 'image-key.json')
    grader, scores = ratings(score_path, key)
    lookup = {}
    for identifier, item in key.items():
        version = item['version']
        locator = item['photo'] if version == 'portfolio' else item['seed']
        path = root / 'blind' / 'images' / f'{identifier}.png'
        if fingerprint(path) != item['sha256']:
            raise ValueError(f'Image changed after deck preparation: {identifier}')
        with Image.open(path) as image:
            white = float(100 * (np.array(image).min(axis=2) == 255).mean())
        lookup[version, locator] = {'image': identifier, 'scores': scores[identifier],
                                    'display_white_pct': round(white, 4), **item}
    cases = []
    for case in suite['cases']:
        key_by_version = (case['seed'], case['seed'], case['photo'])
        versions = {version: lookup[version, locator] for version, locator in zip(VERSIONS, key_by_version, strict=True)}
        cases.append({**case, **versions, 'portfolio_title': suite['photos'][case['photo']]['title']})
    if len({(case[v]['renderer'], case[v]['blender_build']) for case in cases for v in VERSIONS[:2]}) != 1:
        raise ValueError('The baseline and revised suite must use the same renderer and Blender build')
    groups = sorted({case['family'] for case in cases})
    summary = {'overall': summarize(cases)}
    model = grader.get('model', grader.get('reviewer', 'Independent review'))
    for group in groups:
        members = [case for case in cases if case['family'] == group]
        summary[group] = summarize(members)
        gallery(root, members, group.replace('-', ' ').capitalize(), f'{group}-comparison.jpg', model)
    write_json(root / 'scores.json', {'grader': grader, 'summary': summary, 'cases': cases,
                                    'distinct_portfolio_images': len(suite['photos'])})
    for name, group in summary.items():
        print(f'{name}: ' + ', '.join(f"{version} {group[version]['mean']:.2f}" for version in VERSIONS))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('root', type=Path)
    parser.add_argument('scores', type=Path)
    options = parser.parse_args()
    report(options.root, options.scores)


if __name__ == '__main__':
    main()
