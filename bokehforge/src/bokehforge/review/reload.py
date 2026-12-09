"""Watch a Stackroom checkout and supervise its development server."""

from contextlib import suppress
import os
from pathlib import Path
from queue import Queue
from shutil import which
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Event, Thread


RESTART = 75
WEB_BUILD_FILES = {"build.mjs", "package.json", "package-lock.json", "tsconfig.json", "splat-viewer.js"}


def build_web(web):
    npm = which("npm")
    if npm is None or not (web / "node_modules" / "typescript").is_dir():
        print(f"Stackroom reload · install frontend dependencies with npm --prefix {web} ci", file=sys.stderr)
        return False
    try:
        return subprocess.run([npm, "run", "build"], cwd=web, check=False).returncode == 0
    except OSError as exc:
        print(f"Stackroom reload · could not run the frontend build: {exc}", file=sys.stderr)
        return False


def supervise(argv, static, assets):
    try:
        from watchfiles import DefaultFilter, watch
    except ImportError as exc:
        raise RuntimeError("Stackroom --reload requires the dev dependencies. Run uv sync --group dev.") from exc

    static = static.resolve()
    package = static.parent.parent
    web = package.parents[1] / "web"
    if not (web / "package.json").is_file():
        raise RuntimeError("Stackroom --reload requires an editable installation from a BokehForge checkout.")

    asset_paths = {static / name for name, _ in assets.values()}
    default_filter = DefaultFilter()
    messages = Queue()
    stop = Event()

    def classify(path):
        if path in asset_paths:
            return "assets"
        if path.is_relative_to(package) and path.suffix == ".py":
            return "python"
        if path.is_relative_to(web) and (path.suffix == ".ts" or path.name in WEB_BUILD_FILES):
            return "web"
        return None

    def watch_sources():
        def relevant(change, path):
            return default_filter(change, path) and classify(Path(path)) is not None

        try:
            for changes in watch(package, web, watch_filter=relevant, stop_event=stop, rust_timeout=1000):
                messages.put(("change", {classify(Path(path)) for _, path in changes}))
        except Exception as exc:
            messages.put(("error", exc))

    watcher = Thread(target=watch_sources, daemon=True, name="stackroom-watch")
    watcher.start()
    with TemporaryDirectory(prefix="stackroom-pycache-") as cache:
        # Ignore timestamp-based bytecode from before a rapid edit of the same size.
        command = [sys.executable, "-B", "-X", f"pycache_prefix={cache}", "-m", __name__, *argv]

        def launch():
            child = subprocess.Popen(command, stdin=subprocess.PIPE)
            Thread(target=lambda: messages.put(("exit", child.wait())), daemon=True).start()
            return child

        child = None
        reloading = False
        edited_since_launch = False
        try:
            child = launch()
            while True:
                event, data = messages.get()
                if event == "error":
                    raise RuntimeError(f"Stackroom source watcher failed: {data}") from data
                if event == "exit":
                    with suppress(BrokenPipeError):
                        child.stdin.close()
                    child = None
                    if data == RESTART or (data != 0 and edited_since_launch):
                        reloading = True
                        child = launch()
                        edited_since_launch = False
                    elif not reloading or data == 0:
                        return data
                    else:
                        print("Stackroom reload · server exited. Waiting for an edit to retry.", file=sys.stderr)
                    continue

                changes = data
                built = "web" in changes and build_web(web)
                if child is None:
                    child = launch()
                    edited_since_launch = False
                    continue
                edited_since_launch = True
                command_bytes = b"a" if built or "assets" in changes else b""
                if "python" in changes:
                    command_bytes += b"r"
                if command_bytes:
                    with suppress(BrokenPipeError):
                        child.stdin.write(command_bytes)
                        child.stdin.flush()
        except KeyboardInterrupt:
            return 0
        finally:
            stop.set()
            if child is not None:
                with suppress(BrokenPipeError):
                    child.stdin.close()
                child.wait()
            watcher.join()


class ReloadWorker:
    def __init__(self):
        self.exit_code = 0

    def start(self, server):
        Thread(target=self.receive, args=(server,), daemon=True, name="stackroom-reload").start()

    def receive(self, server):
        restart = None
        while commands := os.read(sys.stdin.fileno(), 4096):
            if b"a" in commands:
                try:
                    server.refresh_assets()
                except OSError as exc:
                    print(f"Stackroom reload · keeping the previous assets: {exc}", file=sys.stderr)
            if b"r" in commands and restart is None:
                restart = Thread(target=self.restart, args=(server,), daemon=True, name="stackroom-restart")
                restart.start()
        server.shutdown()

    def restart(self, server):
        server.app.wait_for_jobs()
        self.exit_code = RESTART
        server.shutdown()


if __name__ == "__main__":
    from .server import main

    try:
        raise SystemExit(main(reload_worker=ReloadWorker()))
    except (OSError, RuntimeError, ValueError) as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        raise SystemExit(2) from exc
