"""Validate the static browser bundle and hand stable releases to Cloudflare Pages."""

import argparse
import hashlib
import os
import re
import shutil
import subprocess
import tempfile
from pathlib import Path

from package_notices import file_sha256
from release_support import VERSION_PATTERN


BRANCH = "pancake-web-release"
REF = f"refs/heads/{BRANCH}"
SUBJECT = "Deploy Pancake v"
MAX_ASSET_BYTES = 25 * 1024 ** 2
RUNTIME_ASSETS = (
    "startup-wasm.js", "slint-host.js", "slint-files.js", "slint-accessibility.js",
    "slint-workspace.js", "slint-workspace_bg.wasm", "local-files.js", "sample-catalog.js", "workspace.json",
    "worker.js", "wiggle-worker.js", "engine.js", "engine_bg.wasm",
)
ENTRY_ASSETS = (
    "slint-host.js", "slint-workspace_bg.wasm", "slint-workspace.js", "workspace.json",
    "slint-accessibility.js", "slint-files.js", "local-files.js", "sample-catalog.js", "startup-wasm.js",
)
REQUIRED_ASSETS = (
    "index.html", "404.html", "_headers", "favicon.png", "LICENSE.txt", "RAWLER-LICENSE.txt", "OCTICONS-LICENSE.txt",
    "source.html", "fonts/IBMPlexMono-OFL.txt", "fonts/SpaceGrotesk-OFL.txt",
)
IMMUTABLE = "/runtime/*\n  Cache-Control: public, max-age=31536000, immutable\n"


def require_asset(directory, name):
    """Return the path of a nonempty required browser file."""
    asset = directory / name
    if not asset.is_file() or asset.stat().st_size == 0:
        raise ValueError(f"{name} is missing or empty in {directory}")
    return asset


def runtime_digest(directory):
    """Hash every file addressed by the fingerprinted runtime path."""
    digest = hashlib.sha256()
    for name in RUNTIME_ASSETS:
        digest.update(f"{name}\0{file_sha256(require_asset(directory, name))}\n".encode("ascii"))
    return digest.hexdigest()


def prepare_runtime(site, release=False):
    """Fingerprint the runtime and validate the staged browser distribution."""
    runtime = Path("runtime") / runtime_digest(site)
    index_path = require_asset(site, "index.html")
    index = index_path.read_text(encoding="utf-8")
    for name in ENTRY_ASSETS:
        original = f'"./{name}"'
        if original not in index:
            raise ValueError(f"index.html must reference {name}")
        index = index.replace(original, f'"./{runtime.as_posix()}/{name}"')
    (site / runtime).mkdir(parents=True)
    for name in RUNTIME_ASSETS:
        (site / name).replace(site / runtime / name)
    index_path.write_text(index, encoding="utf-8")
    # Cloudflare can reuse the Link header as a 103 Early Hint.
    (site / "_headers").write_text(
        f"/\n  Link: </{runtime.as_posix()}/slint-workspace_bg.wasm>; rel=preload; as=fetch; crossorigin=anonymous\n"
        f"\n{IMMUTABLE}",
        encoding="utf-8",
    )
    validate(site, release)


def validate(site, release=True):
    """Check the entry points and Cloudflare Pages' per-file upload limit."""
    for name in REQUIRED_ASSETS:
        require_asset(site, name)
    if release:
        require_asset(site, "dependency-notices.zip")
    runtimes = list((site / "runtime").glob("*"))
    if len(runtimes) != 1 or not re.fullmatch(r"[0-9a-f]{64}", runtimes[0].name):
        raise ValueError("The browser bundle must contain one fingerprinted runtime directory")
    runtime = runtimes[0]
    for name in RUNTIME_ASSETS:
        require_asset(runtime, name)
    index = (site / "index.html").read_text(encoding="utf-8")
    for name in ENTRY_ASSETS:
        if f'"./{runtime.relative_to(site).as_posix()}/{name}"' not in index:
            raise ValueError(f"index.html must reference the fingerprinted {name}")
    for path in site.rglob("*"):
        if path.is_file() and path.stat().st_size > MAX_ASSET_BYTES:
            raise ValueError(f"{path.relative_to(site)} exceeds the Cloudflare Pages limit of 25 MiB")
    if runtime.name != runtime_digest(runtime):
        raise ValueError(f"{runtime.name} does not match the content of the browser runtime")
    if IMMUTABLE not in (site / "_headers").read_text(encoding="utf-8"):
        raise ValueError("The browser runtime is missing its immutable cache header")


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
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--prepare-runtime", action="store_true")
    mode.add_argument("--publish", metavar="VERSION")
    parser.add_argument("--release", action="store_true")
    args = parser.parse_args()
    try:
        if args.prepare_runtime:
            prepare_runtime(args.site, args.release)
        else:
            validate(args.site)
            if args.publish is not None:
                publish(Path.cwd(), args.site, args.publish)
    except ValueError as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
