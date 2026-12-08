"""Prepare known evaluation tools without modifying system packages."""

from hashlib import file_digest, sha256
import json
import os
from pathlib import Path
import re
import shlex
from shutil import which
import signal
import subprocess
from tempfile import TemporaryDirectory
from threading import Condition, Event, Thread

from . import _helicon, _x11, _zerene

REPO = Path(__file__).resolve().parents[4]
BIN_DIR = "Scripts" if os.name == "nt" else "bin"
EXE = ".exe" if os.name == "nt" else ""

SUBMODULES = {
    "lapstack": (".submodules/lapstack", "https://github.com/ragtux/LAPSTACK.git"),
    "openfocus": (".submodules/OpenFocus", "https://github.com/Xinzhe99/OpenFocus.git"),
}


class RunStopped(Exception):
    pass


class RunSignal:
    """Wake a running command immediately when evaluation is cancelled."""

    def __init__(self):
        self.condition = Condition()
        self.cancelled = False

    def set(self):
        with self.condition:
            self.cancelled = True
            self.condition.notify_all()

    def clear(self):
        with self.condition:
            self.cancelled = False

    def is_set(self):
        with self.condition:
            return self.cancelled


def executable(*candidates):
    for candidate in candidates:
        if candidate and (found := which(str(candidate))):
            # Resolving a venv's Python symlink would discard its environment.
            return str(Path(found).absolute())
    return None


def _require(name, hint):
    if found := executable(name):
        return found
    raise RuntimeError(f"{name} is required for automatic setup. {hint}")


def _installed_program(tool):
    if tool.id == "zerene":
        program = _zerene.launch_command(_zerene.preferences_directory())[0]
    elif not (program := _helicon.available(tool.candidates)):
        raise ValueError(_helicon.install_hint())
    _x11.xvfb_runner()
    return program


def _terminate(process, exited):
    if exited.is_set():
        return
    if os.name == "nt":
        subprocess.run(["taskkill", "/PID", str(process.pid), "/T", "/F"],
                       stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                       stderr=subprocess.DEVNULL, check=False, timeout=5)
    else:
        try:
            os.killpg(process.pid, signal.SIGTERM)
        except ProcessLookupError:
            return
    if not exited.wait(5):
        if os.name == "nt":
            process.kill()
        else:
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass


def run_logged(command, cwd, log, stop, action, *, timeout=None, env=None, on_output=None):
    if stop.is_set():
        raise RunStopped()
    log.parent.mkdir(parents=True, exist_ok=True)
    with log.open("ab") as stream:
        stream.write((json.dumps(command) + "\n").encode())
        stream.flush()
        process = subprocess.Popen(command, cwd=cwd, stdin=subprocess.DEVNULL,
                                   stdout=subprocess.PIPE if on_output else stream, stderr=subprocess.STDOUT,
                                   start_new_session=os.name != "nt", env=env)
        exited = Event()
        output_error = None

        def reap():
            nonlocal output_error
            if on_output:
                try:
                    with process.stdout as output:
                        for line in output:
                            stream.write(line)
                            stream.flush()
                            on_output(line)
                except Exception as exc:
                    output_error = exc
            process.wait()
            with stop.condition:
                exited.set()
                stop.condition.notify_all()

        reaper = Thread(target=reap, name="bokehforge-stacker-exit")
        reaper.start()
        with stop.condition:
            finished = stop.condition.wait_for(lambda: exited.is_set() or stop.cancelled, timeout)
            cancelled = stop.cancelled
        if cancelled or not finished:
            _terminate(process, exited)
        reaper.join()
        if cancelled:
            raise RunStopped()
        if not finished:
            raise RuntimeError(f"{action} timed out. See the stacker log.")
        if output_error is not None:
            raise output_error
        if process.returncode:
            raise RuntimeError(f"{action} exited with code {process.returncode}. See the stacker log.")


def _file_hash(path):
    with path.open("rb") as stream:
        return file_digest(stream, "sha256").hexdigest()


def _openfocus_python(launcher):
    path = launcher.resolve()
    if os.name != "nt":
        with path.open("rb") as stream:
            first = stream.readline(1024)
        if first.startswith(b"#!"):
            with_python = shlex.split(os.fsdecode(first[2:]))
            if with_python and "python" in Path(with_python[0]).name.lower():
                return Path(with_python[0])
    return path.with_name("python" + EXE)


def _python_code(python, package):
    if not python.is_file():
        return []
    # Locate the package without importing it or starting its GUI or models.
    probe = (
        "from importlib import metadata, util; import json, sys; "
        "name = sys.argv[1]; entries = metadata.entry_points(group='console_scripts', name=name); "
        "package = next((entry.module.split('.')[0] for entry in entries), name); "
        "spec = util.find_spec(package); "
        "version = next((dist.version for dist in metadata.distributions(name=name)), None); "
        "print(json.dumps([version, list(spec.submodule_search_locations or [spec.origin]) if spec else []]))"
    )
    try:
        found = subprocess.check_output([str(python), "-c", probe, package], text=True, timeout=10,
                                        stdin=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        version, paths = json.loads(found)
        locations = [Path(path) for path in paths if path]
    except (OSError, subprocess.SubprocessError, ValueError):
        # An explicitly configured executable may be a standalone wrapper.
        return []
    files = [version] if version else []
    for location in locations:
        if location.is_file():
            files.append((location.name, _file_hash(location)))
        else:
            files.extend((path.relative_to(location).as_posix(), _file_hash(path))
                         for path in sorted(location.rglob("*"))
                         if path.is_file() and path.suffix in {".py", ".so", ".pyd"})
    return files


class StackerSetup:
    def __init__(self, store, repo=REPO):
        self.root = store / "tools"
        self.repo = repo
        self.pins = self._read_pins()

    def _read_pins(self):
        if not (self.repo / ".gitmodules").is_file() or not executable("git"):
            return {}
        try:
            data = subprocess.check_output(["git", "ls-tree", "HEAD", "--", *(
                path for path, _ in SUBMODULES.values())], cwd=self.repo, text=True, timeout=5)
        except (OSError, subprocess.SubprocessError):
            return {}
        return {path: revision for revision, path in
                re.findall(r"^160000 commit ([0-9a-f]+)\t(.+)$", data, re.MULTILINE)}

    def _directory(self, stacker):
        if stacker == "pancake":
            return self.repo / "pancake/target"
        pin = self.pins.get(SUBMODULES[stacker][0])
        return self.root / stacker / pin if pin else None

    def available(self, tool):
        if tool.id in {"zerene", "helicon"}:
            try:
                return _installed_program(tool)
            except (OSError, ValueError):
                return None
        if configured := executable(*tool.candidates):
            return configured
        directory = self._directory(tool.id)
        # The provisioner only publishes a path after its tool smoke check succeeds.
        receipt = directory / "ready" if directory is not None and tool.id != "pancake" else None
        if receipt is not None and receipt.is_file():
            return executable(directory / receipt.read_text(encoding="utf-8").strip())
        return None

    def version(self, tool, program):
        """Identify the installed stacker, including code behind a shared launcher."""
        path = Path(program)
        parts = []
        if tool.id == "zerene":
            java = _zerene.launch_command(_zerene.preferences_directory())
            for flag, value in zip(java, java[1:]):
                if flag in {"-cp", "-classpath", "--class-path"}:
                    for entry in value.split(os.pathsep):
                        entry = Path(entry)
                        jars = sorted(entry.parent.glob("*.jar")) if entry.name == "*" else (entry,)
                        parts.extend(_file_hash(jar) for jar in jars if jar.is_file())
        elif tool.id == "openfocus":
            parts.extend(_python_code(_openfocus_python(path), tool.id))
        if not parts:
            parts.append(_file_hash(path))
        return sha256(json.dumps(parts).encode()).hexdigest()

    def _checkout(self, stacker_id, directory, log, stop):
        path, origin = SUBMODULES[stacker_id]
        git = _require("git", "Install Git and run Stackroom from the repository checkout.")
        pin = self.pins.get(path)
        if not pin:
            raise RuntimeError(f"Could not read the pinned source for {stacker_id}. Run Stackroom from the repository checkout.")
        local = self.repo / path
        # Use an initialized local submodule if it has the pinned commit.
        if (local / ".git").exists():
            try:
                subprocess.run([git, "cat-file", "-e", f"{pin}^{{commit}}"], cwd=local, check=True,
                               stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                               stderr=subprocess.DEVNULL, timeout=5)
                origin = str(local)
            except (OSError, subprocess.SubprocessError):
                pass
        run_logged([git, "init", "--quiet"], directory, log, stop, "Initializing the source directory")
        run_logged([git, "fetch", "--no-tags", "--depth=1", origin, pin],
                   directory, log, stop, "Fetching the pinned stacker source")
        run_logged([git, "checkout", "--quiet", "--detach", "FETCH_HEAD"], directory,
                   log, stop, "Checking out the pinned stacker source")

    def _pancake(self, log, stop, tell):
        cargo = _require("cargo", "Install Rust with rustup for this host.")
        work = self.repo / "pancake"
        if not (work / "Cargo.toml").is_file():
            raise RuntimeError("Run Stackroom from the Pancake Stacker repository to build Pancake Stacker")
        tell("Building Pancake Stacker with its pinned toolchain")
        run_logged([cargo, "build", "--locked", "--release", "--package", "pancake-cli",
                    "--target-dir", str(work / "target")], work, log, stop, "Building Pancake Stacker")
        return work / "target/release" / ("pancake-cli" + EXE)

    def _openfocus(self, directory, log, stop, tell):
        uv = _require("uv", "Install uv or point Stackroom at an existing stacker.")
        venv = directory / ".venv"
        python = venv / BIN_DIR / ("python" + EXE)
        with TemporaryDirectory(prefix="source-", dir=directory) as scratch:
            scratch = Path(scratch)
            tell("Fetching the pinned source")
            self._checkout("openfocus", scratch, log, stop)
            tell("Installing the Python environment and dependencies")
            run_logged([uv, "venv", "--allow-existing", "--python", "3.12", str(venv)],
                       directory, log, stop, "Creating the stacker environment")
            run_logged([uv, "pip", "install", "--python", str(python), str(scratch)],
                       directory, log, stop, "Installing the stacker dependencies")
        return venv / BIN_DIR / ("openfocus" + EXE)

    def _lapstack(self, directory, log, stop, tell):
        cargo = _require("cargo", "Install Rust with rustup or use --lapstack to point to an existing binary.")
        with TemporaryDirectory(prefix="source-", dir=directory) as scratch:
            scratch = Path(scratch)
            tell("Fetching the pinned source")
            self._checkout("lapstack", scratch, log, stop)
            tell("Building Lapstack")
            target = scratch / "target"
            run_logged([cargo, "build", "--locked", "--release", "--package", "lapstack-cli",
                        "--features", "wgpu", "--target-dir", str(target)],
                       scratch, log, stop, "Building Lapstack")
            binary = directory / ("lapstack" + EXE)
            (target / "release" / binary.name).replace(binary)
            return binary

    def _should_check_managed_parfait(self, tool):
        """Probe a discovered build when the checkout can supply a Parfait-capable replacement."""
        if tool.id != "pancake" or (tool.options or {}).get("method") != "parfait":
            return False
        name = "pancake-cli" + EXE
        managed = self._directory("pancake") / "release" / name
        return tool.candidates == (managed, name) and (self.repo / "pancake/Cargo.toml").is_file()

    def prepare(self, tool, log, stop, tell):
        if tool.id in {"zerene", "helicon"}:
            return _installed_program(tool)
        if found := self.available(tool):
            if not self._should_check_managed_parfait(tool):
                return found
            try:
                run_logged([found, "--method", "parfait", "--help"], self.repo, log, stop,
                           "Checking Pancake Stacker for Parfait", timeout=10)
            except (OSError, RuntimeError):
                tell("Updating Pancake Stacker for Parfait")
            else:
                return found
        if tool.id == "pancake":
            binary = self._pancake(log, stop, tell)
        else:
            directory = self._directory(tool.id)
            if directory is None:
                raise RuntimeError(f"Could not read the pinned {tool.label} source. Run Stackroom from the repository checkout with Git installed.")
            directory.mkdir(parents=True, exist_ok=True)
            if tool.id == "lapstack":
                binary = self._lapstack(directory, log, stop, tell)
            else:
                binary = self._openfocus(directory, log, stop, tell)
        tell("Checking the installation")
        check = [str(binary), "--version" if tool.id == "pancake" else "--help"]
        run_logged(check, self.repo, log, stop, f"Checking {tool.label}", timeout=60)
        if tool.id != "pancake":
            pending = directory / "ready.tmp"
            pending.write_text(binary.relative_to(directory).as_posix(), encoding="utf-8")
            pending.replace(directory / "ready")
        return str(binary)
