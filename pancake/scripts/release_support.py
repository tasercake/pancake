"""Prepare and smoke-test the packages built by the manual release workflow."""

import argparse
import os
import re
import shutil
import subprocess
import tarfile
import tempfile
import tomllib
from html import escape
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo

from package_notices import (
    LLVM_NOTICE_DIRECTORY, ROOTS, WEB_ROOTS, file_sha256, stage_notices, verify_notices,
)

SOURCE = Path(__file__).resolve().parents[1]
VERSION_PATTERN = r"(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}(?:-rc\.[1-9][0-9]*)?"
RELEASE_CRATES = ("pancake", *ROOTS, "pancake-web")
RELEASE_MANIFESTS = (Path("Cargo.toml"), *(Path("crates") / name / "Cargo.toml" for name in RELEASE_CRATES[1:]))


def debian_version(version):
    """Keep Debian release candidates ordered before the corresponding stable package."""
    return version.replace("-rc.", "~rc.")


def release_version(source):
    """Require every Pancake release crate to agree on the release version."""
    versions = set()
    for manifest in RELEASE_MANIFESTS:
        with (source / manifest).open("rb") as stream:
            versions.add(tomllib.load(stream)["package"]["version"])
    version = next(iter(versions))
    if len(versions) != 1 or re.fullmatch(VERSION_PATTERN, version) is None:
        raise ValueError("All Pancake release crates must have the same three-component version, optionally with an rc suffix")
    return version


def source_links(repository, revision):
    """Give recipients the source archive and dependency directions for this revision."""
    base = f"https://github.com/{repository}"
    return (
        f"{base}/archive/{revision}.tar.gz",
        f"{base}/blob/{revision}/pancake/docs/releases.md#corresponding-source",
    )


def browser_licenses(payload, release):
    """Offer the browser sources and stage locked dependency notices for distribution."""
    revision = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=SOURCE, text=True).strip()
    repository = os.environ.get("GITHUB_REPOSITORY", "bureauofmissingtools/pancake")
    archive_url, instructions = source_links(repository, revision)
    notice_archive = payload / "dependency-notices.zip"
    if release:
        lock_digest = file_sha256(SOURCE / "Cargo.lock")
        with tempfile.TemporaryDirectory(prefix="pancake-notices-", dir=payload.parent) as temporary:
            stage = Path(temporary)
            directory = Path("dependency-notices")
            receipt = stage_notices(stage, SOURCE, revision, lock_digest, target="wasm32-unknown-unknown",
                                    directory=directory, roots=WEB_ROOTS)
            verify_notices(stage, receipt)
            archive = stage / notice_archive.name
            with ZipFile(archive, "w") as output:
                for path in sorted((stage / directory).rglob("*")):
                    if path.is_file():
                        member = ZipInfo(path.relative_to(stage).as_posix())
                        output.writestr(member, path.read_bytes(), compress_type=ZIP_DEFLATED)
            archive.replace(notice_archive)
    else:
        notice_archive.unlink(missing_ok=True)

    notices = '<li><a href="dependency-notices.zip">Third-party notices</a></li>\n' if release else ""
    (payload / "source.html").write_text(
        '<!doctype html>\n<html lang="en">\n<meta charset="utf-8">\n'
        '<meta name="viewport" content="width=device-width, initial-scale=1">\n'
        '<title>Source and licenses · Pancake Stacker</title>\n<h1>Source and licenses</h1>\n<ul>\n'
        f'<li><a href="{escape(archive_url)}">Source archive</a></li>\n'
        f'<li><a href="{escape(instructions)}">Dependencies and build instructions</a></li>\n'
        '<li><a href="LICENSE.txt">GNU General Public License, version 3</a></li>\n'
        '<li><a href="fonts/IBMPlexMono-OFL.txt">IBM Plex Mono license</a></li>\n'
        '<li><a href="fonts/SpaceGrotesk-OFL.txt">Space Grotesk license</a></li>\n'
        '<li><a href="OCTICONS-LICENSE.txt">Octicons license</a></li>\n'
        f'{notices}</ul>\n</html>\n',
        encoding="utf-8",
    )


def package_windows(binaries, payload, dist, version):
    """Publish the built Windows executables directly, with a separate notices archive."""
    suffix = f"{version}-windows-x64"
    for name in ROOTS:
        shutil.copy2(binaries / f"{name}.exe", dist / f"{name}-{suffix}.exe")
    with tarfile.open(dist / f"pancake-notices-{suffix}.tar.gz", "x:gz") as archive:
        for name in ("LICENSE", "dependency-notices", "native-llvm"):
            archive.add(payload / name, arcname=name)


def smoke_stack(executable, frames):
    """Stack the prealigned sample frames on the CPU and verify the TIFF."""
    with tempfile.TemporaryDirectory(prefix="pancake-smoke-") as temporary:
        output = Path(temporary) / "stacked.tif"
        subprocess.run(
            [executable, "--cpu", "--alignment-mode", "off",
             "--input", frames / "focus-near.png", frames / "focus-far.png", "--output", output],
            check=True, timeout=60,
        )
        if output.is_file():
            with output.open("rb") as stream:
                if stream.read(4) in (b"II*\0", b"MM\0*"):
                    return
        raise ValueError("Pancake CLI did not write a TIFF")


def main():
    """Expose the shared release operations to GitHub Actions."""
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("version")
    notices = commands.add_parser("notices")
    notices.add_argument("payload", type=Path)
    notices.add_argument("target")
    notices.add_argument("--features")
    browser = commands.add_parser("browser-licenses")
    browser.add_argument("payload", type=Path)
    browser.add_argument("--release", action="store_true")
    windows = commands.add_parser("windows-assets")
    windows.add_argument("binaries", type=Path)
    windows.add_argument("payload", type=Path)
    windows.add_argument("dist", type=Path)
    windows.add_argument("version")
    smoke = commands.add_parser("smoke")
    smoke.add_argument("executable", type=Path)
    args = parser.parse_args()
    if args.command == "version":
        print(release_version(SOURCE))
    elif args.command == "notices":
        revision = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=SOURCE, text=True).strip()
        lock_digest = file_sha256(SOURCE / "Cargo.lock")
        receipt = stage_notices(args.payload, SOURCE, revision, lock_digest, target=args.target,
                                features=args.features, directory=Path("dependency-notices"))
        verify_notices(args.payload, receipt)
        shutil.copy2(SOURCE.parent / "LICENSE", args.payload)
        native = args.payload / "native-llvm"
        native.mkdir()
        for name in ("LICENSE.TXT", "BLAKE3-LICENSE", "Support-NOTICE.TXT"):
            shutil.copy2(SOURCE.parent / LLVM_NOTICE_DIRECTORY / name, native)
    elif args.command == "browser-licenses":
        browser_licenses(args.payload, args.release)
    elif args.command == "windows-assets":
        package_windows(args.binaries, args.payload, args.dist, args.version)
    else:
        smoke_stack(args.executable.resolve(strict=True), SOURCE.parent / "assets/quickstart")


if __name__ == "__main__":
    main()
