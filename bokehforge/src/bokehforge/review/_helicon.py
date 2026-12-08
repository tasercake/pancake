"""Locate the local Helicon Focus installation and launch its CLI."""

import os
from pathlib import Path
import platform
from shutil import which

from ._x11 import HEADLESS_HINT


METHOD_CODES = {"a": 0, "b": 1, "c": 2}
MAC_BINARY = Path("Contents/MacOS/HeliconFocus")
WINDOWS_BINARY = "HeliconFocus.exe"
WINDOWS_LOCATIONS = (
    Path("Helicon Software/Helicon Focus 8"),
    Path("Helicon Software/Helicon Focus 9"),
    Path("Helicon Software/Helicon Focus"),
    Path("Helicon Focus"),
)


def supported():
    return platform.system() in {"Darwin", "Linux", "Windows"}


def install_hint():
    if platform.system() == "Linux":
        return ("Install the Windows version of Helicon Focus in Wine and use an active trial or license. "
                "Set WINEPREFIX or use --helicon to select a custom installation. " + HEADLESS_HINT)
    return ("Install Helicon Focus on the computer running Stackroom and use an active trial or license. "
            "Use --helicon to select a custom installation.")


def candidates(override):
    system = platform.system()
    if override:
        path = Path(override).expanduser()
        return (path / MAC_BINARY if system == "Darwin" and path.suffix.lower() == ".app" else path,)
    if system == "Darwin":
        applications = (Path.home() / "Applications", Path("/Applications"))
        return tuple(folder / bundle / MAC_BINARY for folder in applications
                     for bundle in ("HeliconFocus.app", "Helicon Focus.app"))
    if system == "Windows":
        roots = [Path(folder) for key in ("ProgramW6432", "ProgramFiles") if (folder := os.environ.get(key))]
        if local := os.environ.get("LOCALAPPDATA"):
            roots.append(Path(local) / "Programs")
        paths = (root / relative / WINDOWS_BINARY for root in roots for relative in WINDOWS_LOCATIONS)
        return (*dict.fromkeys(paths), WINDOWS_BINARY)
    prefix = os.environ.get("WINEPREFIX")
    data_home = Path(os.environ.get("XDG_DATA_HOME") or Path.home() / ".local/share").expanduser()
    prefixes = (Path(prefix).expanduser(),) if prefix else (
        data_home / "wineprefixes/helicon-focus", Path.home() / ".wine",
    )
    return tuple(prefix / "drive_c" / program_files / relative / WINDOWS_BINARY
                 for prefix in prefixes for program_files in ("Program Files", "Program Files (x86)")
                 for relative in WINDOWS_LOCATIONS)


def _wine_prefix(binary):
    for directory in binary.resolve().parents:
        if directory.name == "drive_c":
            return directory.parent
    return Path(os.environ.get("WINEPREFIX") or Path.home() / ".wine").expanduser().absolute()


def _wine_loader(prefix):
    if loader := os.environ.get("WINELOADER"):
        return which(str(Path(loader).expanduser()))
    return which(str(prefix / "runtime/bin/wine")) or which("wine")


def available(paths):
    linux = platform.system() == "Linux"
    for candidate in paths:
        if linux:
            # Wine can load a Windows binary even when its Unix execute bit is clear.
            binary = Path(candidate).absolute()
            if binary.is_file() and _wine_loader(_wine_prefix(binary)):
                return str(binary)
        elif found := which(str(candidate)):
            return str(Path(found).absolute())
    return None


def launch(command):
    if platform.system() != "Linux":
        return command, None
    prefix = _wine_prefix(Path(command[0]))
    loader = _wine_loader(prefix)
    if not loader:
        raise ValueError(install_hint())
    wine = Path(loader).absolute()
    env = dict(os.environ, WINEPREFIX=str(prefix), WINELOADER=str(wine))
    wineserver = wine.with_name("wineserver")
    if wineserver.is_file():
        env["WINESERVER"] = str(wineserver)
    return [str(wine), *command], env
