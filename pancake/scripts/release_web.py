"""Validate the static browser bundle and hand stable releases to Cloudflare Pages."""

import argparse
import hashlib
import os
import re
import shutil
import subprocess
import tempfile
from pathlib import Path

from release_support import SOURCE, VERSION_PATTERN, browser_licenses, file_sha256


BRANCH = "pancake-web-release"
REF = f"refs/heads/{BRANCH}"
SUBJECT = "Deploy Pancake v"
MAX_ASSET_BYTES = 25 * 1024 ** 2
CLIENT_ASSETS = (
    "slint.css", "slint-host.js", "slint-files.js", "slint-accessibility.js", "local-files.js",
    "sample-catalog.js", "worker.js", "wiggle-worker.js",
)
BINDING_ASSETS = ("slint-workspace.js", "slint-workspace_bg.wasm", "engine.js", "engine_bg.wasm")
BRANDING_ASSETS = ("pancake-stacker-icon.png", "pancake-stacker-wordmark.png")
BUNDLE_ASSETS = (*CLIENT_ASSETS, *BINDING_ASSETS, *BRANDING_ASSETS, "workspace.json")
ROOT_ASSETS = (
    "index.html", "404.html", "_headers",
    "LICENSE.txt", "RAWLER-LICENSE.txt", "OCTICONS-LICENSE.txt",
    "source.html", "fonts/IBMPlexMono-OFL.txt", "fonts/SpaceGrotesk-OFL.txt",
)
ENTRY = re.compile(r'src="\./(bundle/[a-f0-9]{32})/slint-host\.js"')
IMMUTABLE = "/bundle/*\n  Cache-Control: public, max-age=31536000, immutable\n"


def require_assets(directory, names):
    """Reject absent or empty files before reading or publishing a bundle."""
    for name in names:
        path = directory / name
        if not path.is_file() or not path.stat().st_size:
            raise ValueError(f"{name} is missing or empty in {directory}")


def bundle_id(assets):
    """Give each coherent set of browser modules a reproducible cache key."""
    digest = hashlib.sha256()
    for name, path in sorted(assets.items()):
        digest.update(name.encode("utf-8") + b"\0")
        digest.update(bytes.fromhex(file_sha256(path)))
    return digest.hexdigest()[:32]


def validate(site, release=True):
    """Check the immutable entry point and Cloudflare Pages' per-file limit."""
    require_assets(site, ROOT_ASSETS)
    if release:
        require_assets(site, ("dependency-notices.zip",))
    match = ENTRY.search((site / "index.html").read_text(encoding="utf-8"))
    if not match:
        raise ValueError("The browser entry point must refer to a content-addressed bundle")
    bundle = site / match[1]
    require_assets(bundle, BUNDLE_ASSETS)
    for path in site.rglob("*"):
        if path.is_file() and path.stat().st_size > MAX_ASSET_BYTES:
            raise ValueError(f"{path.relative_to(site)} exceeds the Cloudflare Pages limit of 25 MiB")
    if bundle.name != bundle_id({name: bundle / name for name in BUNDLE_ASSETS}):
        raise ValueError(f"{bundle.name} does not match the content of the browser bundle")
    if IMMUTABLE not in (site / "_headers").read_text(encoding="utf-8"):
        raise ValueError("The browser bundle is missing its immutable cache header")


def assemble(site, bindings, release):
    """Stage and validate one standalone site before replacing the previous build."""
    client = SOURCE / "crates/pancake-web/site"
    assets = {name: client / name for name in CLIENT_ASSETS}
    assets.update({name: bindings / name for name in BINDING_ASSETS})
    assets.update({name: SOURCE.parent / "assets" / name for name in BRANDING_ASSETS})
    assets["workspace.json"] = SOURCE / "workspace.json"
    relative = f"bundle/{bundle_id(assets)}"

    with tempfile.TemporaryDirectory(prefix="pancake-site-", dir=site.parent) as temporary:
        stage = Path(temporary) / "site"
        bundle = stage / relative
        bundle.mkdir(parents=True)
        for name, path in assets.items():
            shutil.copyfile(path, bundle / name)

        entry = (client / "index.html").read_text(encoding="utf-8")
        (stage / "index.html").write_text(entry.replace("./bundle/", f"./{relative}/"), encoding="utf-8")
        # Pages can reuse this Link header as a 103 Early Hint when enabled on the zone.
        (stage / "_headers").write_text(
            f"/\n  Link: </{relative}/slint-workspace_bg.wasm>; rel=preload; as=fetch; crossorigin=anonymous\n"
            f"\n{IMMUTABLE}",
            encoding="utf-8",
        )
        shutil.copyfile(client / "404.html", stage / "404.html")
        shutil.copyfile(SOURCE.parent / "LICENSE", stage / "LICENSE.txt")
        shutil.copyfile(SOURCE / "vendor/rawler-0.8.0/LICENSE", stage / "RAWLER-LICENSE.txt")
        shutil.copyfile(SOURCE / "crates/pancake-gui/licenses/octicons.txt", stage / "OCTICONS-LICENSE.txt")
        (stage / "fonts").mkdir()
        fonts = SOURCE.parent / "bokehforge/src/bokehforge/review/static/fonts"
        for path in fonts.glob("*-OFL.txt"):
            shutil.copyfile(path, stage / "fonts" / path.name)
        browser_licenses(stage, release)
        validate(stage, release)
        previous = Path(temporary) / "previous"
        if site.exists():
            site.rename(previous)
        try:
            stage.rename(site)
        except OSError:
            if previous.exists():
                previous.rename(site)
            raise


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
    """Assemble or validate a site, or publish a stable bundle to the Pages branch."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("site", type=Path)
    action = parser.add_mutually_exclusive_group()
    action.add_argument("--publish", metavar="VERSION")
    action.add_argument("--assemble", type=Path, metavar="BINDINGS")
    parser.add_argument("--release", action="store_true")
    args = parser.parse_args()
    try:
        if args.assemble is not None:
            assemble(args.site, args.assemble, args.release)
        else:
            validate(args.site)
            if args.publish is not None:
                publish(Path.cwd(), args.site, args.publish)
    except ValueError as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
