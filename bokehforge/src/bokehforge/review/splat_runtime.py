"""Prepare the native dependencies for a Stackroom splat viewing session."""

from dataclasses import dataclass
from hashlib import sha256
import json
import logging
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
from tempfile import TemporaryDirectory
from threading import Lock
from urllib.request import urlopen

from filelock import FileLock


LOG = logging.getLogger(__name__)
MEDIA_WORKER = Path(__file__).with_name("splat_media.py")
LINUX_PACKAGES = (
    "python3-gi", "gir1.2-gstreamer-1.0", "gir1.2-gst-plugins-base-1.0",
    "gir1.2-gst-plugins-bad-1.0", "gstreamer1.0-plugins-base",
    "gstreamer1.0-plugins-good", "gstreamer1.0-plugins-bad", "gstreamer1.0-nice", "xvfb", "xauth",
)
RTP_VERSION = "0.12.7"
RTP_SHA256 = "7b291ab099d71ee664fe57b537c6017ae18b19f05cb768f935ce1e276600aed4"


def _run_setup(command, description, *, cwd=None, env=None, timeout=180):
    try:
        result = subprocess.run(command, cwd=cwd, env=env, timeout=timeout,
                                capture_output=True, text=True, check=True)
    except (OSError, subprocess.SubprocessError) as error:
        LOG.warning("%s failed: %s\n%s", description, error, getattr(error, "stderr", None) or "")
        raise ValueError(f"{description} failed. See the Stackroom server log for details.") from error
    return result.stdout


def _chromium(progress):
    if path := os.environ.get("STACKROOM_CHROMIUM"):
        return path
    for name in ("chromium", "chromium-browser", "google-chrome", "chrome", "chrome.exe"):
        if path := shutil.which(name):
            return path
    paths = [Path("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome")]
    for environment in ("PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"):
        if root := os.environ.get(environment):
            paths.append(Path(root) / "Google/Chrome/Application/chrome.exe")
    for path in paths:
        if path.is_file():
            return str(path)

    from playwright.sync_api import sync_playwright

    with sync_playwright() as playwright:
        path = Path(playwright.chromium.executable_path)
    if not path.is_file():
        progress("Downloading Chromium for Stackroom…")
        _run_setup([sys.executable, "-m", "playwright", "install", "chromium", "--no-shell"],
                   "The Stackroom Chromium download", timeout=360)
        if not path.is_file():
            raise ValueError("The downloaded Stackroom Chromium executable is missing.")
    return str(path)


def _media_probe(python, env):
    result = _run_setup([python, str(MEDIA_WORKER), "--probe"], "The Stackroom media check", env=env)
    report = json.loads(result)
    if error := report.get("error"):
        raise ValueError(error)
    return report["missing"]


def _media_issue(python, env):
    try:
        missing = _media_probe(python, env)
    except ValueError as error:
        return str(error)
    if missing == ["nvh264enc"]:
        return "Stackroom could not open NVIDIA's H.264 encoder. Check the GPU driver on the server."
    if missing:
        return f"The Stackroom media runtime is missing {', '.join(missing)}."
    return None


def _prepend(env, name, *paths):
    values = [str(path) for path in paths if path.is_dir()]
    if values:
        if previous := env.get(name):
            values.append(previous)
        env[name] = os.pathsep.join(values)


def _driver_env(cache, env):
    drivers = cache / "nvidia"
    version_file = Path("/proc/driver/nvidia/version")
    if drivers.is_dir() and version_file.is_file():
        # Some hosts keep a user-local copy of the libraries for the loaded
        # kernel module while a newer system driver is awaiting activation.
        if version := re.search(r"Kernel Module\s+([\d.]+)", version_file.read_text()):
            _prepend(env, "LD_LIBRARY_PATH", drivers / version[1])


def _native_env(prefix, multiarch, env):
    env = env.copy()
    usr = prefix / "usr"
    lib = usr / "lib" / multiarch
    _prepend(env, "PATH", usr / "bin")
    _prepend(env, "LD_LIBRARY_PATH", lib, prefix / "lib" / multiarch, usr / "lib")
    _prepend(env, "PYTHONPATH", usr / "lib/python3/dist-packages")
    _prepend(env, "GI_TYPELIB_PATH", lib / "girepository-1.0")
    _prepend(env, "GST_PLUGIN_PATH", lib / "gstreamer-1.0")
    scanner = lib / "gstreamer1.0/gstreamer-1.0/gst-plugin-scanner"
    if scanner.is_file():
        env["GST_PLUGIN_SCANNER"] = str(scanner)
    env["GST_REGISTRY"] = str(prefix / "registry.bin")
    return env


def _has_display(env):
    return all(shutil.which(executable, path=env.get("PATH")) for executable in ("xvfb-run", "Xvfb", "xauth"))


def _apt_packages(names, destination, work):
    """Stage APT's selected packages without executing their install scripts."""
    work.mkdir()
    env = {**os.environ, "LC_ALL": "C"}
    description = "Preparing Linux packages for Stackroom"
    architecture = _run_setup(["dpkg", "--print-architecture"], description, env=env).strip()
    apt = ["apt-get"]
    try:
        _download_debs(apt, names, architecture, work, description, env)
    except ValueError:
        # Minimal Debian/Ubuntu installs can have missing or stale APT lists.
        lists = work / "lists"
        lists.mkdir()
        apt.extend(["-o", f"Dir::State::Lists={lists}", "-o", "Acquire::Languages=none"])
        _run_setup([*apt, "update"], description, env=env)
        _download_debs(apt, names, architecture, work, description, env)
    for package in sorted(work.glob("*.deb")):
        _run_setup(["dpkg-deb", "-x", str(package), str(destination)], description)


def _download_debs(apt, names, architecture, work, description, env):
    plan = _run_setup([*apt, "-s", "--no-install-recommends", "install", *names], description, env=env)
    packages = [f"{name}={version}" for name, version in re.findall(r"^Inst (\S+)(?: \[[^\]]*\])? \((\S+)", plan, re.M)
                if ":" not in name or name.endswith(f":{architecture}")]
    if packages:
        _run_setup([*apt, "download", *packages], description, cwd=work, env=env)


def _build_rtp(prefix, multiarch, work, progress):
    progress("Preparing Stackroom’s adaptive bitrate plugin…")
    if not shutil.which("cargo"):
        raise ValueError("Stackroom needs Cargo to build the GStreamer RTP plugin on this Linux release.")
    sdk = work / "sdk"
    _apt_packages(("libgstreamer1.0-dev", "libgstreamer-plugins-base1.0-dev"),
                  sdk, work / "sdk-debs")
    lib = sdk / "usr/lib" / multiarch
    pkgconfig = lib / "pkgconfig"
    for pc in pkgconfig.glob("*.pc"):
        pc.write_text(pc.read_text().replace("prefix=/usr", f"prefix={sdk / 'usr'}", 1))
    for link in lib.glob("*.so"):
        if link.is_symlink() and not link.exists():
            # A development symlink may target a runtime library already
            # installed in /usr and therefore absent from the staging area.
            target = (Path("/") / link.parent.relative_to(sdk) / os.readlink(link)).resolve()
            if target.is_file():
                link.unlink()
                link.symlink_to(target)

    name = f"gst-plugin-rtp-{RTP_VERSION}"
    archive = work / "rtp.crate"
    with urlopen(f"https://static.crates.io/crates/gst-plugin-rtp/{name}.crate", timeout=30) as response:
        data = response.read()
    if sha256(data).hexdigest() != RTP_SHA256:
        raise ValueError("The Stackroom RTP plugin download failed its checksum.")
    archive.write_bytes(data)
    with tarfile.open(archive) as crate:
        crate.extractall(work, filter="data")
    source = work / name
    shutil.copyfile(Path(__file__).with_name("splat_rtp.Cargo.lock"), source / "Cargo.lock")
    toolchain = Path(__file__).resolve().parents[3] / "rust-toolchain.toml"
    if toolchain.is_file():
        shutil.copyfile(toolchain, source / toolchain.name)
    env = {**os.environ, "CARGO_TARGET_DIR": str(work / "rtp-target")}
    _prepend(env, "PKG_CONFIG_PATH", pkgconfig)
    _run_setup(["cargo", "build", "--release", "--locked"], "Building Stackroom’s adaptive bitrate plugin",
               cwd=source, env=env, timeout=480)
    plugins = prefix / "usr/lib" / multiarch / "gstreamer-1.0"
    plugins.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(work / "rtp-target/release/libgstrsrtp.so", plugins / "libgstrsrtp.so")


def _linux_media(media_python, env, progress):
    cache = Path(os.environ.get("XDG_CACHE_HOME") or Path.home() / ".cache") / "bokehforge/stackroom"
    _driver_env(cache, env)
    system_python = "/usr/bin/python3"
    candidates = [media_python] if media_python else dict.fromkeys((sys.executable, system_python))
    for python in candidates:
        issue = _media_issue(python, env)
        if issue is None and _has_display(env):
            return python, env

    if not all(shutil.which(name) for name in ("apt-get", "apt-cache", "dpkg", "dpkg-deb")):
        raise ValueError(issue or "Stackroom could not find Xvfb for its private display.")
    python = media_python or system_python
    multiarch = _run_setup([system_python, "-I", "-c", "import sysconfig; print(sysconfig.get_config_var('MULTIARCH'))"],
                           "Checking the Linux package architecture").strip()
    release = Path("/etc/os-release").read_bytes()
    prefix = cache / f"gstreamer-{sha256(release).hexdigest()[:12]}-{multiarch}-{RTP_VERSION}"
    cache.mkdir(parents=True, exist_ok=True)
    with FileLock(f"{prefix}.lock", timeout=900):
        if prefix.is_dir():
            native = _native_env(prefix, multiarch, env)
            if issue := _media_issue(python, native):
                raise ValueError(issue)
            if not _has_display(native):
                raise ValueError("Stackroom could not find Xvfb for its private display.")
            return python, native

        progress("Installing the Stackroom media runtime…")
        with TemporaryDirectory(dir=cache, prefix=".setup-") as directory:
            work = Path(directory)
            stage = work / "runtime"
            stage.mkdir()
            packaged_rtp = subprocess.run(["apt-cache", "show", "gstreamer1.0-plugins-rs"], timeout=15,
                                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0
            packages = (*LINUX_PACKAGES, "gstreamer1.0-plugins-rs") if packaged_rtp else LINUX_PACKAGES
            _apt_packages(packages, stage, work / "runtime-debs")
            native = _native_env(stage, multiarch, env)
            if "rtpgccbwe" in _media_probe(python, native):
                _build_rtp(stage, multiarch, work, progress)
            if issue := _media_issue(python, native):
                raise ValueError(issue)
            if not _has_display(native):
                raise ValueError("Stackroom could not find Xvfb for its private display.")
            (stage / "registry.bin").unlink(missing_ok=True)
            stage.rename(prefix)
        return python, _native_env(prefix, multiarch, env)


@dataclass(frozen=True)
class ViewerRuntime:
    chrome: str
    python: str
    env: dict


class RuntimeSetup:
    def __init__(self, media_python):
        self.media_python = str(media_python) if media_python else None
        self.lock = Lock()
        self.runtime = None

    def prepare(self, progress):
        with self.lock:
            if self.runtime is None:
                progress("Checking the Stackroom viewer runtime…")
                env = os.environ.copy()
                if sys.platform == "linux":
                    python, env = _linux_media(self.media_python, env, progress)
                else:
                    python = self.media_python or sys.executable
                    if issue := _media_issue(python, env):
                        raise ValueError(issue)
                self.runtime = ViewerRuntime(_chromium(progress), python, env)
            return self.runtime
