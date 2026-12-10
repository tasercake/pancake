"""Validate the static browser bundle and hand stable releases to Cloudflare Pages."""

import argparse
import os
import re
import shutil
import subprocess
import tempfile
from pathlib import Path

from release_support import VERSION_PATTERN


BRANCH = "pancake-web-release"
REF = f"refs/heads/{BRANCH}"
SUBJECT = "Deploy Pancake v"
MAX_ASSET_BYTES = 25 * 1024 ** 2
REQUIRED_ASSETS = (
    "index.html", "favicon.png", "startup-wasm.js", "slint-host.js", "slint-files.js", "slint-accessibility.js",
    "slint-workspace.js", "slint-workspace_bg.wasm", "local-files.js", "sample-catalog.js", "workspace.json",
    "worker.js", "wiggle-worker.js", "engine.js", "engine_bg.wasm",
    "LICENSE.txt", "RAWLER-LICENSE.txt", "OCTICONS-LICENSE.txt",
    "source.html", "dependency-notices.zip", "fonts/IBMPlexMono-OFL.txt", "fonts/SpaceGrotesk-OFL.txt",
)


def validate(site):
    """Check the entry points and Cloudflare Pages' per-file upload limit."""
    for name in REQUIRED_ASSETS:
        path = site / name
        if not path.is_file() or path.stat().st_size == 0:
            raise ValueError(f"{name} is missing or empty in {site}")
    for path in site.rglob("*"):
        if path.is_file() and path.stat().st_size > MAX_ASSET_BYTES:
            raise ValueError(f"{path.relative_to(site)} exceeds the Cloudflare Pages limit of 25 MiB")


def git(checkout, *args, env=None):
    """Run Git with the repository's existing remote credentials."""
    return subprocess.check_output(["git", *args], cwd=checkout, env=env, encoding="utf-8").strip()


def static_tree(checkout, site):
    """Write a tree containing only the build under public/, using a separate index."""
    git_dir = git(checkout, "rev-parse", "--absolute-git-dir")
    with tempfile.TemporaryDirectory(prefix="pancake-web-") as temporary:
        stage = Path(temporary)
        shutil.copytree(site, stage / "public")
        env = {**os.environ, "GIT_INDEX_FILE": str(stage / "index")}
        options = (f"--git-dir={git_dir}", f"--work-tree={stage}")
        git(stage, *options, "add", "--force", "--", "public", env=env)
        return git(stage, *options, "write-tree", env=env)


def stable_version(version):
    """Return the numeric components of a stable release version."""
    if re.fullmatch(VERSION_PATTERN, version) is None or "-" in version:
        raise ValueError(f"Expected a stable version, got {version!r}")
    return tuple(map(int, version.split(".")))


def publish(checkout, site, version):
    """Advance the Pages branch without letting an older retry replace a newer release."""
    release = stable_version(version)
    parent = None
    if git(checkout, "ls-remote", "--refs", "origin", REF):
        git(checkout, "fetch", "--no-tags", "--depth=1", "origin", REF)
        parent = git(checkout, "rev-parse", "FETCH_HEAD")
        subject = git(checkout, "show", "-s", "--format=%s", parent)
        if not subject.startswith(SUBJECT):
            raise ValueError(f"Expected a Pancake deployment commit on {BRANCH}")
        current = subject.removeprefix(SUBJECT)
        if stable_version(current) > release:
            print(f"`{BRANCH}` already contains the newer Pancake v{current}.")
            return

    tree = static_tree(checkout, site)
    if parent is not None and current == version:
        if tree != git(checkout, "rev-parse", f"{parent}^{{tree}}"):
            raise ValueError(f"Pancake v{version} already has different files on {BRANCH}")
        print(f"`{BRANCH}` already contains Pancake v{version}.")
        return

    parents = ("-p", parent) if parent is not None else ()
    commit = git(checkout, "-c", "user.name=github-actions[bot]",
                 "-c", "user.email=41898282+github-actions[bot]@users.noreply.github.com",
                 "commit-tree", tree, *parents, "-m", f"{SUBJECT}{version}")
    git(checkout, "push", "origin", f"{commit}:{REF}")
    print(f"Pushed Pancake v{version} to `{BRANCH}` for Cloudflare Pages.")


def main():
    """Validate a browser bundle and optionally publish it to the Pages branch."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("site", type=Path)
    parser.add_argument("--publish", metavar="VERSION")
    args = parser.parse_args()
    try:
        validate(args.site)
        if args.publish is not None:
            publish(Path.cwd(), args.site, args.publish)
    except ValueError as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
