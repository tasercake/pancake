#!/usr/bin/env python3
"""Exercise the installed desktop's public AT-SPI tree in a private X11 session."""

from pathlib import Path
import os
import subprocess
import sys
import tempfile

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, GLib


def children(node):
    return (node.get_child_at_index(index) for index in range(node.get_child_count()))


def descendants(node):
    for child in children(node):
        if child is not None:
            yield child
            yield from descendants(child)


class Desktop:
    """Wait for announcements from the accessibility bus and send ordinary keys."""

    def __init__(self, pid):
        self.pid = pid
        self.root = Atspi.get_desktop(0)
        self.listener = Atspi.EventListener.new(self.changed)
        self.advance = None
        for event in ("object:children-changed", "object:state-changed",
                      "object:property-change", "object:text-changed", "window"):
            if not self.listener.register(event):
                raise RuntimeError(f"Could not observe {event}")

    def changed(self, _event, _data=None):
        if self.advance is not None:
            GLib.idle_add(self.advance)

    def app(self):
        return next((node for node in children(self.root)
                     if node is not None and node.get_process_id() == self.pid), None)

    def control(self, identity):
        app = self.app()
        if app is None:
            return None
        return next((node for node in descendants(app)
                     if node.get_accessible_id() == identity), None)

    def wait(self, condition, description):
        """Resolve immediately or on an AT-SPI event, with a diagnostic deadline."""
        result = None
        loop = GLib.MainLoop()

        def advance():
            nonlocal result
            if self.advance is not None:
                result = condition()
                if result:
                    loop.quit()
            return GLib.SOURCE_REMOVE

        def expired():
            loop.quit()
            return GLib.SOURCE_CONTINUE

        self.advance = advance
        deadline = GLib.timeout_add_seconds(12, expired)
        try:
            advance()
            if not result:
                loop.run()
        finally:
            self.advance = None
            GLib.source_remove(deadline)
        if not result:
            raise RuntimeError(f"Did not observe {description}")
        return result

    def entry(self, identity, role, name):
        def named():
            node = self.control(identity)
            return node if node is not None and node.get_name() == name else None

        node = self.wait(named, name)
        if node.get_role() != role:
            raise RuntimeError(f"{identity} exposes {node.get_role_name()} {node.get_name()!r}")
        return node

    def key(self, *keys):
        subprocess.run(["xdotool", "key", *keys], check=True)

    def focused(self, identity):
        node = self.control(identity)
        return node is not None and node.get_state_set().contains(Atspi.StateType.FOCUSED)


def verify_close_confirmation(desktop, window):
    role = Atspi.Role
    file = desktop.entry("file.menu", role.PUSH_BUTTON, "File")

    def open_prompt():
        if not file.grab_focus():
            raise RuntimeError("File should accept accessibility focus")
        desktop.wait(lambda: desktop.focused("file.menu"), "focus on File")
        desktop.key("Return")
        desktop.entry("window.close", role.PUSH_BUTTON, "Close window")
        desktop.key("Up", "Return")
        desktop.entry("confirmation.dialog", role.PANEL, "Close this workspace?")
        desktop.entry("dialog.cancel", role.PUSH_BUTTON, "Keep working")
        desktop.wait(lambda: desktop.focused("dialog.cancel"), "safe focus on Keep working")

    def dismissed():
        return (not desktop.control("confirmation.dialog") and desktop.focused("file.menu")
                and not desktop.control("window.close"))

    open_prompt()
    desktop.key("Shift+Tab")
    desktop.wait(lambda: desktop.focused("dialog.discard_close"), "focus stays in the confirmation")
    desktop.key("Escape")
    desktop.wait(dismissed, "Escape to dismiss the confirmation and restore focus to File")

    open_prompt()
    subprocess.run(["xdotool", "mousemove", "--window", window, "20", "18", "click", "1"], check=True)
    desktop.wait(dismissed, "a click over the toolbar to dismiss the confirmation without opening File")
    desktop.entry("stack.status", role.LABEL, "Stack complete")


def verify_quality(desktop):
    role = Atspi.Role
    opened = desktop.wait(lambda: desktop.control("quality.open"), "quality report")
    if opened.get_role() != role.PUSH_BUTTON or not opened.get_name().startswith("Stack quality"):
        raise RuntimeError("The result should expose a named quality report button")
    if not opened.grab_focus():
        raise RuntimeError("The quality report should accept accessibility focus")
    desktop.wait(lambda: desktop.focused("quality.open"), "focus on the quality report")
    desktop.key("Return")
    desktop.entry("quality.details", role.PANEL, "Stack quality")
    frames = desktop.control("quality.show-frames")
    if frames is not None:
        if frames.get_role() != role.TOGGLE_BUTTON or not frames.grab_focus():
            raise RuntimeError("The quality frames tab should expose a keyboard control")
        desktop.wait(lambda: desktop.focused("quality.show-frames"), "focus on the quality frames tab")
        desktop.key("space")
    frame = desktop.wait(lambda: desktop.control("quality.frame.0"), "first quality row")
    if "Sharpness" not in frame.get_name():
        raise RuntimeError("Frame quality should expose measured sharpness")
    close = desktop.entry("quality.close", role.PUSH_BUTTON, "Close")
    if not close.grab_focus():
        raise RuntimeError("Close quality report should accept accessibility focus")
    desktop.wait(lambda: desktop.focused("quality.close"), "focus inside the quality report")
    desktop.key("Escape")
    desktop.wait(lambda: not desktop.control("quality.details") and desktop.focused("quality.open"),
                 "Escape to dismiss the quality report and restore focus")


def verify(pid):
    role = Atspi.Role
    desktop = Desktop(pid)
    opened = desktop.entry("import.files", role.PUSH_BUTTON, "Open files…")
    window = subprocess.check_output(["xdotool", "search", "--pid", str(pid), "--name",
                                     "^Pancake Stacker$"], text=True).splitlines()[0]
    subprocess.run(["xdotool", "windowfocus", "--sync", window], check=True)
    method = desktop.entry("stack.method", role.COMBO_BOX, "Stack method")
    if not method.get_state_set().contains(Atspi.StateType.ENABLED):
        raise RuntimeError("Stack method should be available")
    if not opened.grab_focus():
        raise RuntimeError("Open files should accept accessibility focus")
    desktop.wait(lambda: desktop.focused("import.files"), "focus on Open files")
    desktop.key("Tab")
    desktop.wait(lambda: desktop.focused("toolbar.import.folder"), "Tab to Open folder")
    desktop.key("Shift+Tab", "Shift+Tab")
    desktop.wait(lambda: desktop.focused("file.menu"), "Shift+Tab to File")
    desktop.key("Return")
    desktop.entry("recipe.open", role.PUSH_BUTTON, "Open stack recipe…")
    desktop.key("Escape")
    desktop.wait(lambda: not desktop.control("recipe.open") and desktop.focused("file.menu"),
                 "Escape to dismiss File and restore its focus")
    advanced = desktop.entry("advanced", role.CHECK_BOX, "Advanced settings")
    if any(desktop.control(identity) for identity in ("alignment.open", "alignment.preview", "autocrop")):
        raise RuntimeError("Alignment details should be hidden while Advanced settings is closed")
    if not advanced.grab_focus():
        raise RuntimeError("Advanced settings should accept accessibility focus")
    desktop.wait(lambda: desktop.focused("advanced"), "focus on Advanced settings")
    desktop.key("space")
    desktop.entry("alignment.settings", role.PANEL, "Alignment details")
    desktop.entry("alignment.preview", role.PUSH_BUTTON, "Preview alignment…")
    desktop.entry("autocrop", role.CHECK_BOX, "Crop aligned margins")
    desktop.key("Tab")
    desktop.wait(lambda: desktop.focused("alignment.preview"), "Tab to Preview alignment")
    desktop.key("Return")
    close_preview = desktop.entry("review.close", role.PUSH_BUTTON, "Close alignment preview")
    desktop.entry("review.frame", role.COMBO_BOX, "Frame to compare")
    horizontal_shift = desktop.entry("review.shift-x", role.ENTRY, "Move frame horizontally in pixels")
    desktop.entry("review.shift-y", role.ENTRY, "Move frame vertically in pixels")
    desktop.entry("review.preview-shift", role.PUSH_BUTTON, "Preview shift")
    if not horizontal_shift.grab_focus():
        raise RuntimeError("Horizontal shift should accept keyboard focus")
    desktop.wait(lambda: desktop.focused("review.shift-x"), "focus on horizontal shift")
    desktop.key("3", "Return")
    apply_shift = desktop.entry("review.apply-shift", role.PUSH_BUTTON, "Use shift in next stack")
    desktop.wait(lambda: apply_shift.get_state_set().contains(Atspi.StateType.SENSITIVE),
                 "the confirmed comparison enables applying the shift")
    if not close_preview.grab_focus():
        raise RuntimeError("Close alignment preview should accept accessibility focus")
    desktop.wait(lambda: desktop.focused("review.close"), "focus on Close alignment preview")
    desktop.key("Escape")
    desktop.wait(lambda: not desktop.control("review.close") and desktop.focused("alignment.preview"),
                 "Escape to close the comparison and return to Preview alignment")
    start = desktop.entry("stack.start", role.PUSH_BUTTON, "Start stack")
    if not start.grab_focus():
        raise RuntimeError("Start stack should accept accessibility focus")
    desktop.wait(lambda: desktop.focused("stack.start"), "focus on Start stack")
    desktop.key("Return")
    desktop.entry("stack.status", role.LABEL, "Stack complete")
    verify_quality(desktop)
    verify_close_confirmation(desktop, window)
    inspect = desktop.entry("mode.inspect-source", role.TOGGLE_BUTTON, "Inspect source")
    if not inspect.grab_focus():
        raise RuntimeError("Inspect source should accept accessibility focus")
    desktop.wait(lambda: desktop.focused("mode.inspect-source"), "focus on Inspect source")
    desktop.key("Return")
    desktop.entry("inspect.column", role.ENTRY, "Pixel column")
    desktop.entry("inspect.row", role.ENTRY, "Pixel row")
    desktop.entry("inspect.commit", role.PUSH_BUTTON, "Inspect pixel")
    print("AT-SPI roles, names, keyboard navigation, stack completion, and focus restoration passed.")


def main():
    if len(sys.argv) != 2:
        raise SystemExit("Pass the built pancake-gui binary")
    binary = Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="pancake-accessibility-") as profile:
        subprocess.run(
            ["gdbus", "call", "--session", "--dest", "org.a11y.Bus",
             "--object-path", "/org/a11y/bus", "--method",
             "org.freedesktop.DBus.Properties.Set", "org.a11y.Status",
             "IsEnabled", "<true>"],
            check=True, stdout=subprocess.DEVNULL,
        )
        Atspi.init()
        fixtures = Path(__file__).resolve().parents[2] / "assets" / "quickstart"
        app = subprocess.Popen([binary, fixtures / "focus-near.png", fixtures / "focus-far.png"],
                               env=os.environ | {"PANCAKE_STATE_DIR": profile,
                                                 "PANCAKE_DEFAULT_DEVICE": "cpu",
                                                 "SLINT_BACKEND": "winit-software",
                                                 "GDK_BACKEND": "x11"})
        try:
            verify(app.pid)
        finally:
            app.terminate()
            app.wait(timeout=10)


if __name__ == "__main__":
    main()
