"""Prepare a Pancake release candidate from Git history."""

import argparse
import hashlib
import html
import json
import re
import subprocess
import sys
import tomllib
from dataclasses import dataclass
from pathlib import Path

from miri_host_policy import validate as validate_assurance
from release_support import RELEASE_CRATES, RELEASE_MANIFESTS, VERSION_PATTERN, release_version

SOURCE = Path(__file__).resolve().parents[1]
WORKSPACE_MANIFEST = Path("crates/pancake-workspace/Cargo.toml")
PR_SUFFIX = re.compile(r" \(#([1-9][0-9]*)\)$")


@dataclass(frozen=True)
class Change:
    """One first-parent commit, with an optional pull request number in its subject."""

    revision: str
    subject: str
    body: str
    product: bool


@dataclass(frozen=True)
class PublishedRelease:
    """A published version and the corresponding first-parent source revision."""

    tag: str
    source: str
    prerelease: bool


def git(root, *args):
    """Read Git metadata using UTF-8 replacement for legacy commit messages."""
    return subprocess.check_output(["git", *args], cwd=root, encoding="utf-8", errors="replace")


def version_key(tag):
    """Sort a stable version after its numbered release candidates."""
    base, _, rc = tag.removeprefix("v").partition("-rc.")
    return (*map(int, base.split(".")), not rc, int(rc or 0))


def inventory(root, revision, releases, *, build_only=False):
    """Inventory the source line and resolve published tags back to their source."""
    raw = git(root, "log", "--first-parent", "-z", "--format=%H%x00%s%x00%b", revision).split("\0")[:-1]
    changes = []
    for sha, subject, body in zip(raw[::3], raw[1::3], raw[2::3], strict=True):
        paths = git(root, "diff-tree", "--root", "--diff-merges=first-parent", "--no-commit-id",
                    "--name-only", "-r", "-z", sha).split("\0")
        product = any(path == "README.md" or path.startswith(("pancake/", ".github/workflows/pancake"))
                      for path in paths)
        changes.append(Change(sha, subject, body, product))

    order = {change.revision: -index for index, change in enumerate(changes)}
    tags = set(git(root, "tag", "--list", "v*").splitlines())
    published = []
    for release in releases:
        tag = release["tag_name"]
        if re.fullmatch(VERSION_PATTERN, tag.removeprefix("v")) is None or not tag.startswith("v"):
            continue
        if release["draft"]:
            tags.add(tag)
            continue
        if tag not in tags:
            continue
        target = git(root, "rev-parse", f"refs/tags/{tag}^{{commit}}").strip()
        if target not in order:
            commit = git(root, "show", "-s", "--format=%P%x00%s", target).rstrip("\n")
            parent, subject = commit.split("\0", 1)
            if subject == f"Release Pancake {tag}":
                target = parent
        if target not in order and not build_only:
            is_ancestor = subprocess.run(
                ["git", "merge-base", "--is-ancestor", revision, target], cwd=root,
            )
            if is_ancestor.returncode == 0:
                raise ValueError(f"{tag} already ships newer source. Dispatch again from the default branch.")
            if is_ancestor.returncode != 1:
                is_ancestor.check_returncode()
        if target in order:
            published.append(PublishedRelease(tag, target, release["prerelease"]))
    published.sort(key=lambda release: (order[release.source], version_key(release.tag)), reverse=True)
    return changes, published, tags


def baseline(releases, channel):
    """Find the latest eligible published release on the source line."""
    return next((release for release in releases if channel == "prerelease" or not release.prerelease), None)


def changes_since(changes, release):
    """Return the first-parent entries strictly after the chosen release source."""
    if release is None:
        return changes
    boundary = next(index for index, change in enumerate(changes) if change.revision == release.source)
    return changes[:boundary]


def allocate_version(releases, occupied, bump, channel):
    """Bump from the last numeric tag and continue any newer release-candidate series."""
    versions = [version_key(tag) for tag in occupied | {release.tag for release in releases}
                if tag.startswith("v") and re.fullmatch(VERSION_PATTERN, tag[1:])]
    base = max((version[:3] for version in versions if version[3]), default=(0, 0, 0))
    major, minor, patch = base
    if bump == "major" and major:
        target = (major + 1, 0, 0)
    elif bump in ("major", "minor"):
        target = (major, minor + 1, 0)
    else:
        target = (major, minor, patch + 1)
    open_series = (version_key(release.tag)[:3] for release in releases
                   if release.prerelease and not version_key(release.tag)[3])
    target = max(target, *open_series, (0, 0, 0))
    version = ".".join(map(str, target))
    if channel == "stable":
        return version
    numbers = (candidate[4] for candidate in versions if candidate[:3] == target and not candidate[3])
    return f"{version}-rc.{max(numbers, default=0) + 1}"


def version_bump(changes):
    """Apply explicit breaking and feature commit conventions, then default to a patch."""
    product = [change for change in changes if change.product]
    if any(re.search(r"(?m)^BREAKING[ -]CHANGE:", change.body)
           or re.match(r"^[\w-]+(?:\([^)]*\))?!:", change.subject) for change in product):
        return "major"
    if any(re.match(r"^(?:feat(?:\([^)]*\))?:|add |introduce |redesign )", change.subject, re.I)
           for change in product):
        return "minor"
    return "patch"


def plain(text):
    """Render Git subjects literally inside Markdown."""
    text = html.escape(" ".join(text.split()), quote=False)
    return re.sub(r"([\\`*_{}\[\]()#!|~])", r"\\\1", text).replace("@", "&#64;")


def reference(repo, change):
    """Link a recognized squash-merge PR or the exact direct commit."""
    if match := PR_SUFFIX.search(change.subject):
        return f"[#{match[1]}]({repo}/pull/{match[1]})"
    return f"[`{change.revision[:12]}`]({repo}/commit/{change.revision})"


def notes(repository, revision, previous, changes):
    """Render the full changelog for the selected source."""
    repo = f"https://github.com/{repository}"
    lines = ["## Full changelog", ""]
    if previous is not None:
        lines.extend((f"Changes since [{previous.tag}]({repo}/releases/tag/{previous.tag}).", ""))
    else:
        lines.extend(("Changes through this release.", ""))
    for product, heading in ((True, "Pancake Stacker"), (False, "Other repository changes")):
        entries = [change for change in changes if change.product == product]
        if entries:
            lines.extend((f"### {heading}", ""))
            lines.extend(f"- {plain(PR_SUFFIX.sub('', change.subject))} ({reference(repo, change)})"
                         for change in entries)
            lines.append("")
    if previous is not None:
        lines.extend((f"[Compare source commits]({repo}/compare/{previous.source}...{revision})", ""))
    return "\n".join(lines)


def update_manifests(source, version):
    """Update package fields and exact internal requirements, preserving other TOML."""
    if re.fullmatch(VERSION_PATTERN, version) is None:
        raise ValueError(f"Invalid release version: {version}")
    previous = release_version(source)
    changes = {}
    for manifest in (*RELEASE_MANIFESTS, WORKSPACE_MANIFEST):
        path = source / manifest
        content = path.read_text(encoding="utf-8")
        updated = content
        if manifest in RELEASE_MANIFESTS:
            updated, count = re.subn(r'(?m)^(version[ \t]*=[ \t]*")' + re.escape(previous) + r'(")',
                                     lambda match: f"{match[1]}{version}{match[2]}", content, count=1)
            if count != 1 or tomllib.loads(updated)["package"]["version"] != version:
                raise ValueError(f"Could not set the package version in {path}")
        if manifest != RELEASE_MANIFESTS[0]:
            dependency_scope = tomllib.loads(content)
            if manifest.parent.name == "pancake-web":
                dependency_scope = dependency_scope["target"]['cfg(target_family = "wasm")']
            dependency = dependency_scope["dependencies"]["pancake"]
            if dependency != {"path": "../..", "version": f"={previous}"}:
                raise ValueError(f"Unexpected internal Pancake dependency in {path}")
            updated, count = re.subn(r'(?m)^(pancake\s*=\s*\{[^\n]*?version\s*=\s*"=)'
                                     + re.escape(previous) + r'(")',
                                     lambda match: f"{match[1]}{version}{match[2]}", updated)
            if count != 1:
                raise ValueError(f"Could not set the internal Pancake requirement in {path}")
        changes[path] = updated
    for path, updated in changes.items():
        path.write_text(updated, encoding="utf-8")
    return changes


def prepare_source(source, version):
    """Write and return the files for a reviewed version-only Cargo change."""
    policy = validate_assurance(source)
    previous = release_version(source)
    lock = source / "Cargo.lock"
    expected_lock = lock.read_text(encoding="utf-8")
    for name in RELEASE_CRATES:
        before = f'[[package]]\nname = "{name}"\nversion = "{previous}"\n'
        after = f'[[package]]\nname = "{name}"\nversion = "{version}"\n'
        if expected_lock.count(before) != 1:
            raise ValueError(f"Missing reviewed workspace package {name} in Cargo.lock")
        expected_lock = expected_lock.replace(before, after, 1)

    ledger = source / "dependency-policy.json"
    reviews = json.loads(ledger.read_text(encoding="utf-8"))
    for entry in (*reviews["duplicate_exceptions"], *reviews["advisory_exceptions"]):
        for parent in entry["parents"]:
            if parent["name"] in RELEASE_CRATES and parent["version"] == previous:
                parent["version"] = version

    expected = update_manifests(source, version)
    # Every downstream Cargo invocation uses --locked to verify the candidate graph.
    lock.write_text(expected_lock, encoding="utf-8")
    ledger.write_text(json.dumps(reviews, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    expected[lock] = expected_lock
    for path, content in expected.items():
        actual = path.read_bytes()
        if actual != content.encode("utf-8"):
            raise ValueError(f"Unexpected release change in {path}")
        policy["reviewed_files"][path.relative_to(source).as_posix()] = hashlib.sha256(actual).hexdigest()

    receipt = source / "assurance-platforms.json"
    receipt.write_text(json.dumps(policy, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    validate_assurance(source)
    return (*expected, ledger, receipt)


def prepare(output, revision, mode, releases, repository):
    """Write the versioned candidate files and return the chosen version."""
    channel = "stable" if mode == "stable" else "prerelease"
    history, published, occupied = inventory(SOURCE, revision, releases, build_only=mode == "build-only")
    previous = baseline(published, channel)
    changes = changes_since(history, previous)
    if not changes and mode != "build-only":
        return None

    version_changes = changes_since(history, baseline(published, "stable"))
    version = allocate_version(published, occupied, version_bump(version_changes), channel)
    candidate_files = prepare_source(SOURCE, version)
    output.mkdir(parents=True, exist_ok=True)
    (output / "candidate-files.txt").write_text(
        "".join(f"{path.relative_to(SOURCE).as_posix()}\n" for path in candidate_files),
        encoding="utf-8",
    )
    (output / "changelog.md").write_text(
        notes(repository, revision, previous, changes), encoding="utf-8",
    )
    return version


def main():
    """Prepare one candidate using the GitHub release inventory on standard input."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("revision")
    parser.add_argument("mode", choices=("build-only", "prerelease", "stable"))
    parser.add_argument("repository")
    args = parser.parse_args()
    version = prepare(args.output, args.revision, args.mode, json.load(sys.stdin), args.repository)
    if version is not None:
        print(version)


if __name__ == "__main__":
    main()
