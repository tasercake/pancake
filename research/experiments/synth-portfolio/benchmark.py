"""Render and package the fixed Synth portfolio comparison."""

import argparse
from hashlib import file_digest, sha256
from io import BytesIO
import json
from pathlib import Path
from random import Random
import subprocess

from PIL import Image, ImageCms
import requests

from bokehforge.data._canonical import decode
from bokehforge.data._config import data_root
from bokehforge.review.images import srgb_samples

SUITE = Path(__file__).with_name('suite.json')
PROJECT = SUITE.parents[3] / 'bokehforge'
AXES = ('anatomy', 'surface', 'framing', 'lighting')


def write_json(path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    pending = path.with_suffix('.tmp')
    pending.write_text(json.dumps(value, indent=2, ensure_ascii=False) + '\n', encoding='utf-8')
    pending.replace(path)


def read_json(path):
    return json.loads(path.read_text(encoding='utf-8'))


def fingerprint(path):
    with path.open('rb') as file:
        return file_digest(file, 'sha256').hexdigest()


def render(options, suite):
    cases = [case for case in suite['cases'] if not options.seed or case['seed'] in options.seed]
    if options.seed and {case['seed'] for case in cases} != set(options.seed):
        raise ValueError('All requested seeds must belong to suite.json')
    target = options.root / options.version
    target.mkdir(parents=True, exist_ok=True)

    def task(case):
        seed = case['seed']
        command = ['uv', 'run', '--frozen', '--no-sync', 'bokehforge', 'synth', 'generate',
                   '--root', str(target / str(seed)), '--seed', str(seed), '--device', options.device,
                   '--threads', str(options.threads), '--blender', options.blender,
                   '--asset-cache', str(options.asset_cache.resolve())]
        for setting, value in suite['render'].items():
            command += [f"--{setting.replace('_', '-')}", str(value)]
        log = target / f'{seed}.log'
        with log.open('a', encoding='utf-8') as output:
            result = subprocess.run(command, cwd=options.project, stdout=output, stderr=subprocess.STDOUT)
        print(f'{options.version} {seed}: {"done" if not result.returncode else log}', flush=True)
        return result.returncode

    failures = [task(case) for case in cases]
    return int(any(failures))


def portfolio(root, photo_id, pin):
    path = root / 'portfolio-source' / f'{photo_id}.jpg'
    if not path.is_file():
        headers = {'Referer': 'https://photos.penukonda.me/', 'Origin': 'https://photos.penukonda.me',
                   'User-Agent': 'Mozilla/5.0'}
        response = requests.get(pin['url'], headers=headers, timeout=(10, 30))
        response.raise_for_status()
        if sha256(response.content).hexdigest() != pin['sha256']:
            raise ValueError(f'Portfolio file changed: {photo_id}')
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(response.content)
    if fingerprint(path) != pin['sha256']:
        raise ValueError(f'Portfolio file changed: {photo_id}')
    with Image.open(path) as source:
        image = source.convert('RGB')
        if profile := source.info.get('icc_profile'):
            image = ImageCms.profileToProfile(image, ImageCms.ImageCmsProfile(BytesIO(profile)),
                                              ImageCms.createProfile('sRGB'), outputMode='RGB')
    return image, pin['sha256']


def load_reference(root, version, case, settings):
    seed = case['seed']
    raw = root / version / str(seed) / 'raw' / 'synth'
    manifest = read_json(raw / 'download-manifest.json')
    (scene_id, capture), = manifest['scenes'].items()
    (reference,) = [entry for entry in manifest['files'] if entry['role'] == 'reference']
    path = raw / reference['path']
    receipt = read_json(raw / Path(reference['path']).parts[0] / 'generation-request.json')
    if any(receipt[k] != value for k, value in settings.items()):
        raise ValueError(f'Unexpected render settings: {scene_id}')
    if capture['seed'] != seed or capture['scenario'] != case['family']:
        raise ValueError(f'Unexpected render scene: {scene_id}')
    roles = capture['asset_roles']
    subject = next((roles[role] for role in ('mounted-insect', 'field-plant', 'fungus-hero', 'fungus-form')
                    if role in roles), None)
    if subject and subject != case['subject']:
        raise ValueError(f'Unexpected scene subject: {subject}')
    if fingerprint(path) != reference['sha256']:
        raise ValueError(f'Reference bytes changed: {path}')
    pixels, _, _ = next(decode(path, 'linear'))
    return Image.fromarray(srgb_samples(pixels, 8)), reference['sha256'], scene_id, capture


def prepare(options, suite):
    root = options.root
    deck = root / 'blind' / 'images'
    deck.mkdir(parents=True, exist_ok=True)
    settings = suite['render']
    album = {}
    samples = [('portfolio', photo_id) for photo_id in suite['photos']]
    samples.extend((version, case['seed']) for version in ('before', 'after') for case in suite['cases'])
    Random(f"portfolio review order {suite['version']}").shuffle(samples)
    selected = {case['seed']: case for case in suite['cases']}
    for index, (version, key) in enumerate(samples):
        name = f'{index + 1:03}'
        if version == 'portfolio':
            image, source_sha = portfolio(root, key, suite['photos'][key])
            row = {'photo': key}
        else:
            image, source_sha, scene_id, capture = load_reference(root, version, selected[key], settings)
            row = {'seed': key, 'scene_id': scene_id, 'renderer': capture['renderer'],
                   'blender_build': capture['renderer_build']}
        path = deck / f'{name}.png'
        image.save(path, compress_level=3)
        album[name] = {'version': version, **row, 'sha256': fingerprint(path), 'source_sha256': source_sha}
    write_json(root / 'image-key.json', album)
    write_json(root / 'blind' / 'rating-template.json', {
        'reviewer': '', 'images': {name: dict.fromkeys((*AXES, 'readable')) for name in album},
    })
    print(f'{len(album)} images packaged in {deck}', flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--root', type=Path, required=True, help='Experiment artifacts directory')
    commands = parser.add_subparsers(dest='command', required=True)
    run = commands.add_parser('render', help='Render a labelled version of the fixed suite')
    run.add_argument('version', choices=('before', 'after'))
    run.add_argument('--project', type=Path, default=PROJECT, help='BokehForge workspace to render from')
    run.add_argument('--asset-cache', type=Path, default=data_root() / '.bokehforge' / 'photo-assets')
    run.add_argument('--device', choices=('auto', 'cpu', 'gpu'), default='auto')
    run.add_argument('--blender', default='blender')
    run.add_argument('--threads', type=int, default=6)
    run.add_argument('--seed', type=int, action='append', help='Render an individual suite seed')
    commands.add_parser('prepare', help='Export shuffled source-blind SDR PNG images')
    options = parser.parse_args()
    options.root = options.root.resolve()
    suite = read_json(SUITE)
    return render(options, suite) if options.command == 'render' else prepare(options, suite)


if __name__ == '__main__':
    raise SystemExit(main())
