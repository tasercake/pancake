"""Create and independently authenticate native update and Debian release metadata."""
import argparse
import gzip
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
from urllib.error import HTTPError
from urllib.request import Request, urlopen
from zipfile import ZipFile, ZIP_DEFLATED

from release_support import SOURCE, VERSION_PATTERN

ORIGIN = 'https://apt.pancake.penukonda.me'
VPK_VERSION = '1.2.161'
VPK_DIGEST = 'ac9be73846d9a7a76483f8684abd1503cd50703b992727429dcdc045589c5e08'
KEY = SOURCE / 'crates/pancake-updater/public.hex'
APT_KEY = SOURCE / 'scripts/pancake.asc'
VPK_LICENSE = SOURCE / 'scripts/Velopack-LICENSE.txt'
TARGETS = ('windows-x64', 'macos-arm64')


def run(*args, **options):
    """Require each native tool to succeed."""
    return subprocess.run(args, check=True, **options)


def asset(path):
    """Sign the exact file size and digest that clients must enforce."""
    size = path.stat().st_size
    if not 0 < size <= 2**31 or not re.fullmatch(r'pancake[.a-zA-Z0-9_-]{1,153}', path.name):
        raise ValueError(f'Invalid package {path.name}')
    with path.open('rb') as stream:
        return dict(name=path.name, size=size, sha256=hashlib.file_digest(stream, 'sha256').hexdigest())


def package_sources(root, version):
    """Keep the third-party key scoped to this archive and the archive scoped to Pancake."""
    for path in ['etc/apt/sources.list.d', 'etc/apt/preferences.d', 'usr/share/keyrings']:
        (root / path).mkdir(exist_ok=True, parents=True)
    shutil.copyfile(APT_KEY, root / 'usr/share/keyrings/pancake.asc')
    suite = 'preview' if '~rc.' in version else 'stable'
    (root / 'etc/apt/sources.list.d/pancake.sources').write_text(
        f'Types: deb\nURIs: {ORIGIN}\nSuites: {suite}\nComponents: main\nArchitectures: amd64\n'
        'Signed-By: /usr/share/keyrings/pancake.asc\n', encoding='ascii')
    (root / 'etc/apt/preferences.d/pancake').write_text(
        'Package: pancake\nPin: origin apt.pancake.penukonda.me\nPin-Priority: 500\n\n'
        'Package: *\nPin: origin apt.pancake.penukonda.me\nPin-Priority: -1\n', encoding='ascii')


def tools(root):
    """Verify the exact NuGet distribution before extracting executable tools."""
    root.mkdir(parents=True, exist_ok=True)
    archive = root / 'vpk.nupkg'
    with urlopen(f'https://api.nuget.org/v3-flatcontainer/vpk/{VPK_VERSION}/vpk.{VPK_VERSION}.nupkg',
                 timeout=180) as src, archive.open('wb') as dst:
        shutil.copyfileobj(src, dst)
    with archive.open('rb') as stream:
        if hashlib.file_digest(stream, 'sha256').hexdigest() != VPK_DIGEST:
            raise ValueError('Unexpected Velopack tool digest')
    with ZipFile(archive) as bundle:
        bundle.extractall(root)
    for path in (root / 'vendor').iterdir():
        if path.is_file():
            path.chmod(0o755)


def vpk(root, *args):
    """Use the bundled CLI with its pinned helper binaries."""
    run('dotnet', root / 'tools/net8.0/any/vpk.dll', *args, '--skip-updates', '--yes',
        env={**os.environ, 'DOTNET_ROLL_FORWARD': 'Major'})


def mac_metadata(contents, version, tool_dir):
    """Install Velopack metadata and helper before signing the enclosing bundle."""
    helper = contents / 'MacOS/UpdateMac'
    shutil.copy2(tool_dir / 'vendor/UpdateMac', helper)
    helper.chmod(0o755)
    run('codesign', '--force', '--sign', '-', '--timestamp=none', helper)
    shutil.copy2(VPK_LICENSE, contents / 'Resources/Velopack-LICENSE.txt')
    (contents / 'Resources/sq.version').write_text(
        '<package><metadata><id>PancakeStacker</id><title>Pancake Stacker</title>'
        '<description>Pancake Stacker</description><authors>Pancake Stacker</authors>'
        f'<version>{version}</version><channel>macos-arm64</channel><mainExe>pancake-gui</mainExe>'
        '<os>osx</os><rid>osx-arm64</rid><machineArchitecture>arm64</machineArchitecture>'
        '</metadata></package>', encoding='utf-8')


def full_name(version, target):
    return f'pancake-{version}-{target}-full.nupkg'


def mac_archive(app, dist, version):
    """Preserve the exact ad-hoc signed app from the DMG, including nested signatures."""
    with ZipFile(dist / full_name(version, 'macos-arm64'), 'x', ZIP_DEFLATED) as out:
        out.write(app / 'Contents/Resources/sq.version', 'PancakeStacker.nuspec')
        for path in sorted(app.rglob('*')):
            if path.is_symlink():
                raise ValueError(f'Unexpected app symlink: {path}')
            if path.is_file():
                out.write(path, 'lib/osx/' + path.relative_to(app).as_posix())


def windows_archive(payload, dist, version, tool_dir):
    """Package GUI, CLI and notices together. Keep standalone downloads for compatibility."""
    for name in ('pancake-gui', 'pancake-cli'):
        shutil.copy2(dist / f'{name}-{version}-windows-x64.exe', payload / f'{name}.exe')
    shutil.copy2(VPK_LICENSE, payload / VPK_LICENSE.name)
    with tempfile.TemporaryDirectory() as directory:
        out = Path(directory)
        vpk(tool_dir, 'pack', '--packId', 'PancakeStacker', '--packVersion', version,
            '--packTitle', 'Pancake Stacker', '--packDir', payload, '--mainExe', 'pancake-gui.exe',
            '--channel', 'windows-x64', '--runtime', 'win-x64', '--noPortable', '--outputDir', out)
        shutil.copyfile(next(out.glob('*-Setup.exe')), dist / f'pancake-setup-{version}-windows-x64.exe')
        shutil.copyfile(next(out.glob('*-full.nupkg')), dist / full_name(version, 'windows-x64'))


def verify(envelope, key=KEY):
    """Verify the exact Ed25519 signed bytes before consuming a previous feed."""
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        (root / 'pub').write_bytes(bytes.fromhex('302a300506032b6570032100' + key.read_text().strip()))
        (root / 'sig').write_bytes(bytes.fromhex(envelope['signature']))
        (root / 'body').write_bytes(envelope['body'].encode())
        run('openssl', 'pkeyutl', '-verify', '-rawin', '-pubin', '-keyform', 'DER', '-inkey',
            root / 'pub', '-sigfile', root / 'sig', '-in', root / 'body')
    return json.loads(envelope['body'])


def sign(payload, secret, key=KEY):
    """Use stdin for private key material and check the result with the shipped key."""
    body = json.dumps(payload, sort_keys=True, separators=(',', ':'))
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / 'body'
        path.write_bytes(body.encode())
        signature = run('openssl', 'pkeyutl', '-sign', '-rawin', '-inkey', '/dev/stdin', '-in', path,
                        input=secret.encode(), stdout=subprocess.PIPE).stdout
    envelope = dict(body=body, signature=signature.hex())
    verify(envelope, key)
    return json.dumps(envelope).encode()


def release_payload(dist, version, notes):
    """Require all three architectures before publishing a release."""
    if not re.fullmatch(VERSION_PATTERN, version):
        raise ValueError('Invalid version')
    packages = {target: dict(full=asset(dist / full_name(version, target))) for target in TARGETS}
    packages['linux-amd64'] = dict(full=asset(dist / f'pancake_{version}_amd64.deb'))
    return dict(version=version, notes=notes.strip()[:1800], packages=packages)


def zip_hashes(path):
    """Compare all files independently of ZIP entry order and compression."""
    with ZipFile(path) as bundle:
        entries = {}
        for name in bundle.namelist():
            if name.endswith('/'):
                continue
            if name in entries:
                raise ValueError('Duplicate ZIP entry')
            with bundle.open(name) as stream:
                entries[name] = hashlib.file_digest(stream, 'sha256').digest()
        return entries


def make_delta(tool_dir, base, full, patch):
    """Ship a patch only when the actual updater reproduces every packaged byte."""
    vpk(tool_dir, 'delta', 'generate', '--base', base, '--new', full, '--output', patch)
    rebuilt = base.parent / 'rebuilt.nupkg'
    run(tool_dir / 'vendor/UpdateNix_x64', 'patch', '--old', base, '--delta', patch, '--output', rebuilt)
    if zip_hashes(rebuilt) != zip_hashes(full):
        raise ValueError('Delta produced different package files')
    return patch.stat().st_size < full.stat().st_size


def archive_request(path):
    """Identify the publisher to the archive for both metadata and package reads."""
    agent = 'Pancake-Release/1.0 (+https://github.com/bureauofmissingtools/pancake)'
    return Request(f'{ORIGIN}/{path}', headers={'User-Agent': agent})


def deltas(payload, pool, channel, tool_dir):
    """Bind an incremental package to its exact signed predecessor."""
    try:
        with urlopen(archive_request(f'updates/{channel}.json'), timeout=20) as response:
            previous = verify(json.loads(response.read(131072)))
    except HTTPError as error:
        if error.code == 404:
            return
        raise
    if previous['version'] == payload['version']:
        return
    tools(tool_dir)
    for target in TARGETS:
        old = previous['packages'][target]['full']
        if old['name'] != full_name(previous['version'], target) or not re.fullmatch(VERSION_PATTERN, previous['version']):
            raise ValueError('Invalid previous package')
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp) / old['name']
            with urlopen(archive_request(f'pool/{base.name}'), timeout=300) as src, base.open('wb') as dst:
                shutil.copyfileobj(src, dst)
            if asset(base) != old:
                raise ValueError('Unverified delta base')
            package = payload['packages'][target]
            full = pool / package['full']['name']
            patch = pool / full.name.replace('-full.', '-delta.')
            if make_delta(tool_dir, base, full, patch):
                package['delta'] = dict(base=old, patch=asset(patch))
            else:
                patch.unlink()


def apt_index(root, suite, secret, key=APT_KEY):
    """Build a by-hash archive. Clients continue using the old index until InRelease is replaced."""
    dist = root / 'dists' / suite
    directory = dist / 'main/binary-amd64'
    directory.mkdir(parents=True)
    index = run('dpkg-scanpackages', '--arch', 'amd64', 'pool', cwd=root, stdout=subprocess.PIPE).stdout
    if index.count(b'Package: pancake\n') != 1:
        raise ValueError('Expected one Pancake package')
    (directory / 'Packages').write_bytes(index)
    (directory / 'Packages.gz').write_bytes(gzip.compress(index, mtime=0))
    release = run('apt-ftparchive', 'release', '.', cwd=dist, stdout=subprocess.PIPE).stdout
    header = (f'Origin: Pancake Stacker\nLabel: Pancake\nSuite: {suite}\nCodename: {suite}\n'
              'Architectures: amd64\nComponents: main\nAcquire-By-Hash: yes\n').encode()
    (dist / 'Release').write_bytes(header + release)
    for algorithm in ('SHA256', 'SHA512'):
        by_hash = directory / 'by-hash' / algorithm
        by_hash.mkdir(parents=True)
        for path in (directory / 'Packages', directory / 'Packages.gz'):
            shutil.copyfile(path, by_hash / hashlib.new(algorithm, path.read_bytes()).hexdigest())
    with tempfile.TemporaryDirectory() as home:
        gpg = ['gpg', '--homedir', home, '--batch']
        run(*gpg, '--import', input=secret.encode())
        run(*gpg, '--clearsign', '-o', dist / 'InRelease', dist / 'Release')
        public = Path(home) / 'public.gpg'
        run(*gpg, '--dearmor', '-o', public, key)
        run('gpgv', '--keyring', public, dist / 'InRelease')


def stage(dist, root, version, changelog):
    """Stage the exact release and cryptographically verify both delivery channels."""
    signing = os.environ.pop('PANCAKE_UPDATE_KEY')
    apt_secret = os.environ.pop('PANCAKE_APT_KEY')
    payload = release_payload(dist, version, changelog.read_text(encoding='utf-8'))
    pool = root / 'pool'
    pool.mkdir(parents=True)
    for package in payload['packages'].values():
        shutil.copyfile(dist / package['full']['name'], pool / package['full']['name'])
    channel = 'preview' if '-rc.' in version else 'stable'
    deltas(payload, pool, channel, root.parent / 'delta-tools')
    signed = sign(payload, signing)
    (root / 'updates').mkdir()
    shutil.copyfile(APT_KEY, root / 'pancake.asc')
    for suite in (['preview'] if channel == 'preview' else ['stable', 'preview']):
        apt_index(root, suite, apt_secret)
        (root / 'updates' / f'{suite}.json').write_bytes(signed)


def main():
    """Invoke only the operation for the current OS and release job."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('operation', choices=['tools', 'windows', 'mac', 'stage'])
    parser.add_argument('path', type=Path)
    args = parser.parse_args()
    runner = Path(os.environ['RUNNER_TEMP'])
    tool_dir = runner / 'velopack'
    version = os.environ['RELEASE_VERSION']
    if args.operation == 'tools':
        tools(tool_dir)
    elif args.operation == 'windows':
        windows_archive(args.path, runner / 'pancake-dist', version, tool_dir)
    elif args.operation == 'mac':
        mac_archive(args.path, runner / 'pancake-dist', version)
    else:
        stage(runner / 'pancake-dist', args.path, version, runner / 'pancake-release-candidate/changelog.md')


if __name__ == '__main__':
    main()
