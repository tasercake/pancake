#!/usr/bin/env python3
"""Exercise the installed desktop's public AT-SPI tree in a private X11 session."""

from pathlib import Path
import os
import re
import struct
import subprocess
import sys
import tempfile
import zlib

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, GLib


def children(node):
    try:
        for index in range(node.get_child_count()):
            yield node.get_child_at_index(index)
    except GLib.GError as error:
        # A closing popup can disappear between the two AT-SPI calls.
        if error.domain != "atspi_error" or error.message != "The application no longer exists":
            raise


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

    def wait(self, condition, description, *, timeout=12):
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
            # The bus can coalesce notifications while the workspace redraws.
            # Read the current tree at the deadline before reporting a failure.
            advance()
            loop.quit()
            return GLib.SOURCE_CONTINUE

        self.advance = advance
        deadline = GLib.timeout_add_seconds(timeout, expired)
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

    def entry(self, identity, role, name=None):
        def named():
            node = self.control(identity)
            return node if node is not None and (name is None or node.get_name() == name) else None

        node = self.wait(named, name or identity)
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
        close_tab = desktop.entry("project.close", role.PUSH_BUTTON, "Close project tab")
        close_window = desktop.entry("window.close", role.PUSH_BUTTON, "Close window")
        if (close_tab.get_description(), close_window.get_description()) != ("Ctrl+W", "Ctrl+Shift+W"):
            raise RuntimeError("File should expose the keyboard shortcuts for closing the tab and window")
        desktop.key("Up", "Return")
        desktop.entry("confirmation.dialog", role.PANEL, "Close this workspace?")
        desktop.entry("dialog.cancel", role.PUSH_BUTTON, "Keep working")
        desktop.wait(lambda: desktop.focused("dialog.cancel"), "safe focus on Keep working")

    def dismissed():
        return (not desktop.control("confirmation.dialog") and desktop.focused("file.menu")
                and not desktop.control("window.close"))

    open_prompt()
    desktop.key("Shift+Tab")
    desktop.wait(lambda: desktop.focused("retouch.save-only"), "focus stays in the confirmation")
    desktop.key("Escape")
    desktop.wait(dismissed, "Escape to dismiss the confirmation and restore focus to File")

    open_prompt()
    subprocess.run(["xdotool", "mousemove", "--window", window, "20", "18", "click", "1"], check=True)
    desktop.wait(dismissed, "a click over the toolbar to dismiss the confirmation without opening File")
    desktop.entry("stack.status", role.LABEL, "Stack complete")

    for shortcut, title in (("ctrl+w", "Close this project tab?"),
                            ("ctrl+shift+w", "Close this workspace?")):
        desktop.key(shortcut)
        desktop.entry("confirmation.dialog", role.PANEL, title)
        desktop.wait(lambda: desktop.focused("dialog.cancel"), "safe focus on Keep working")
        desktop.key("Escape")
        desktop.wait(dismissed, "Escape to cancel the keyboard close and restore focus")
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


def select_alignment_off(desktop):
    """Verify the alignment and crop controls through the keyboard."""
    role = Atspi.Role
    state = Atspi.StateType
    def current_state(identity, flag):
        control = desktop.control(identity)
        return None if control is None else control.get_state_set().contains(flag)

    alignment = desktop.entry("alignment", role.CHECK_BOX, "Align images")
    crop = desktop.entry("autocrop", role.CHECK_BOX, "Crop to alignment margins")
    if not alignment.get_state_set().contains(state.CHECKED):
        raise RuntimeError("Align images should be selected by default")
    if not crop.get_state_set().contains(state.CHECKED):
        raise RuntimeError("Crop to alignment margins should be selected by default")
    if not alignment.grab_focus():
        raise RuntimeError("Align images must accept accessibility focus")
    desktop.wait(lambda: desktop.focused("alignment"), "focus on Align images")
    desktop.key("Tab")
    desktop.wait(lambda: desktop.focused("autocrop"), "Tab to Crop to alignment margins")
    desktop.key("space")
    desktop.wait(lambda: current_state("autocrop", state.CHECKED) is False, "turn cropping off")
    desktop.key("space")
    desktop.wait(lambda: current_state("autocrop", state.CHECKED), "turn cropping back on")

    desktop.key("Shift+Tab", "space")
    desktop.wait(lambda: current_state("alignment", state.CHECKED) is False
                 and current_state("autocrop", state.SENSITIVE) is False
                 and current_state("autocrop", state.CHECKED) is False,
                 "switch alignment off and disable its crop control")


def verify_alignment_warning(desktop):
    """Verify that the warned result can be exported by keyboard."""
    role = Atspi.Role
    alignment = desktop.entry("alignment", role.CHECK_BOX, "Align images")
    if not alignment.grab_focus():
        raise RuntimeError("Align images must accept accessibility focus")
    desktop.wait(lambda: desktop.focused("alignment"), "focus on Align images")
    if not alignment.get_state_set().contains(Atspi.StateType.CHECKED):
        desktop.key("space")
    desktop.wait(lambda: alignment.get_state_set().contains(Atspi.StateType.CHECKED),
                 "automatically align the bracket")
    start = desktop.entry("stack.start", role.PUSH_BUTTON, "Stack again")
    if not start.grab_focus():
        raise RuntimeError("Stack again must accept accessibility focus")
    desktop.wait(lambda: desktop.focused("stack.start"), "focus on Stack again")
    desktop.key("Return")
    warning = desktop.wait(lambda: desktop.control("alignment.warning"),
                           "completed alignment warning", timeout=45)
    if (warning.get_role() != role.LABEL or "unaligned" not in warning.get_name()
            or warning.get_state_set().contains(Atspi.StateType.FOCUSABLE)):
        raise RuntimeError("The alignment warning must be a readable status label")
    if desktop.control("alignment.review-applied"):
        raise RuntimeError("Completed stacks should not offer an applied alignment comparison")
    export = desktop.entry("export.start", role.PUSH_BUTTON, "Export")
    if not export.grab_focus():
        raise RuntimeError("Export must accept accessibility focus")
    desktop.wait(lambda: desktop.focused("export.start"), "focus on Export")
    desktop.key("Return")
    desktop.entry("export.sheet", role.PANEL, "Export result")
    folder = desktop.entry("export.folder", role.PUSH_BUTTON, "Choose folder…")
    if (desktop.control("export.approve_review")
            or not folder.get_state_set().contains(Atspi.StateType.SENSITIVE)):
        raise RuntimeError("The alignment warning must leave destination selection available")
    desktop.key("Escape")
    desktop.wait(lambda: not desktop.control("export.sheet") and desktop.focused("export.start"),
                 "close Export and restore toolbar focus")


def verify_result_actions(desktop):
    """Restore the first stack's settings and confirm removal using the result row."""
    role = Atspi.Role

    def restore_button():
        return next((node for node in descendants(desktop.app())
                     if (node.get_accessible_id() or "").startswith("result.")
                     and node.get_accessible_id().endswith(".restore")), None)

    restore = desktop.wait(restore_button, "Restore settings on the first result")
    restore_id = restore.get_accessible_id()
    recorded = restore.get_name().removeprefix("Restore settings for ")
    if not re.fullmatch(r"\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}\.\d{3} UTC", recorded):
        raise RuntimeError(f"The result should be named by completion time, got {recorded!r}")
    if restore.get_role() != role.PUSH_BUTTON or not restore.grab_focus():
        raise RuntimeError("Restore settings should be an accessible keyboard button")
    desktop.wait(lambda: desktop.focused(restore_id), "focus on Restore settings")
    desktop.key("Return")
    confirm = desktop.entry("dialog.restore_settings", role.PUSH_BUTTON, "Restore settings")
    if not confirm.grab_focus():
        raise RuntimeError("Confirm restore should accept keyboard focus")
    desktop.wait(lambda: desktop.focused("dialog.restore_settings"), "focus on Confirm restore")
    desktop.key("Return")
    desktop.entry("stack.status", role.LABEL, "Settings restored")
    alignment = desktop.entry("alignment", role.CHECK_BOX, "Align images")
    desktop.wait(lambda: not alignment.get_state_set().contains(Atspi.StateType.CHECKED),
                 "alignment is off after restoring the first result")
    desktop.wait(lambda: desktop.focused(restore_id), "focus to return to Restore settings")
    desktop.key("ctrl+z")
    desktop.entry("stack.status", role.LABEL, "Settings restore undone")
    desktop.wait(lambda: alignment.get_state_set().contains(Atspi.StateType.CHECKED),
                 "undo restored the original alignment setting")

    identity = restore_id.removesuffix(".restore") + ".delete"
    delete = desktop.entry(identity, role.PUSH_BUTTON, f"Delete {recorded}")
    if not delete.grab_focus():
        raise RuntimeError("Delete result should accept keyboard focus")
    desktop.wait(lambda: desktop.focused(identity), "focus on Delete result")
    desktop.key("space")
    desktop.entry("confirmation.dialog", role.PANEL, f"Delete {recorded}?")
    desktop.key("Escape")
    desktop.wait(lambda: desktop.focused(identity), "cancel returning focus to Delete result")
    desktop.key("Return")
    confirm = desktop.entry("dialog.delete_result", role.PUSH_BUTTON, "Delete")
    if not confirm.grab_focus():
        raise RuntimeError("Confirm deletion should accept keyboard focus")
    desktop.wait(lambda: desktop.focused("dialog.delete_result"), "focus on Confirm deletion")
    desktop.key("Return")
    desktop.entry("stack.status", role.LABEL, "Result deleted")
    if desktop.control(identity):
        raise RuntimeError("The deleted result's actions are still present")
    desktop.entry("results.count", role.LABEL, "1")


def verify_retouch_keyboard(desktop):
    """Retouch, undo and save through named native controls and real key events."""
    role = Atspi.Role
    retouch = desktop.entry("mode.retouch", role.TOGGLE_BUTTON, "Retouch")
    if not retouch.grab_focus():
        raise RuntimeError("Retouch must accept focus")
    desktop.wait(lambda: desktop.focused("mode.retouch"), "focus on Retouch")
    desktop.key("Return")
    source = desktop.entry("retouch.source.original.0", role.TOGGLE_BUTTON)
    desktop.entry("retouch.save-now", role.PUSH_BUTTON, "Save project")
    if not source.grab_focus():
        raise RuntimeError("The original thumbnail must accept focus")
    desktop.wait(lambda: desktop.focused("retouch.source.original.0"), "focus on repair source")
    desktop.key("Return")
    desktop.wait(lambda: desktop.control("retouch.source-status"), "show the pinned source")
    viewer = desktop.entry("viewer", role.PANEL)
    if not viewer.grab_focus():
        raise RuntimeError("The Retouch canvas must accept keyboard focus")
    desktop.wait(lambda: desktop.focused("viewer"), "focus on the Retouch canvas")
    desktop.key("Right", "Return", "Right", "Right", "Return")
    desktop.entry("retouch.dirty", role.LABEL, "Unsaved edits")
    desktop.key("ctrl+z")
    redo = desktop.entry("retouch.redo", role.PUSH_BUTTON, "Redo")
    desktop.wait(lambda: redo.get_state_set().contains(Atspi.StateType.SENSITIVE), "Retouch redo after keyboard undo")
    desktop.key("ctrl+shift+z")
    desktop.wait(lambda: not redo.get_state_set().contains(Atspi.StateType.SENSITIVE), "Retouch redo commits the edit")
    desktop.key("ctrl+s")
    desktop.entry("export.sheet", role.PANEL, "Save project")
    desktop.key("Escape")
    desktop.wait(lambda: not desktop.control("export.sheet"), "the Retouch save sheet closes with Escape")
    done = desktop.entry("mode.retouch", role.TOGGLE_BUTTON, "Back to Stack")
    if not done.grab_focus():
        raise RuntimeError("Back to Stack must accept focus")
    desktop.wait(lambda: desktop.focused("mode.retouch"), "focus on Back to Stack")
    desktop.key("Return")
    desktop.entry("mode.retouch", role.TOGGLE_BUTTON, "Retouch")
    desktop.entry("export.start", role.PUSH_BUTTON, "Export edited photo")
    desktop.entry("retouch.dirty", role.LABEL, "Unsaved edits")


def verify_source_controls(desktop):
    """Select a named source and verify its separate Include control in AT-SPI."""
    role = Atspi.Role
    desktop.entry("viewer.actual", role.PUSH_BUTTON, "Actual pixels (1:1)")
    sidebar = desktop.entry("layout.sidebar", role.TOGGLE_BUTTON, "Source files")

    def sidebar_open():
        return sidebar.get_state_set().contains(Atspi.StateType.PRESSED)

    if not sidebar_open():
        if not sidebar.grab_focus():
            raise RuntimeError("Source files should accept accessibility focus")
        desktop.wait(lambda: desktop.focused("layout.sidebar"), "focus on Source files")
        desktop.key("space")
    desktop.wait(sidebar_open, "the pressed Source files toggle")

    def named_source():
        return next((node for node in descendants(desktop.app())
                     if (node.get_accessible_id() or "").startswith("source-list.")
                     and node.get_name() == "focus-near.png"), None)

    source = desktop.wait(named_source, "focus-near.png in Source files")
    source_id = source.get_accessible_id()
    if source.get_role() != role.TOGGLE_BUTTON or not source.grab_focus():
        raise RuntimeError("A source row should accept accessibility focus")
    desktop.wait(lambda: desktop.focused(source_id), "focus on the named source row")
    desktop.key("space", "Tab")
    include = desktop.wait(lambda: next((node for node in descendants(desktop.app())
                           if node.get_name() == "Include focus-near.png"
                           and node.get_state_set().contains(Atspi.StateType.FOCUSED)), None),
                           "Tab from the source row to its Include checkbox")
    if include.get_role() != role.CHECK_BOX:
        raise RuntimeError("Including a source should use a separately named checkbox")
    desktop.key("space")
    desktop.entry(source_id, role.TOGGLE_BUTTON, "focus-near.png, excluded")
    desktop.wait(lambda: (count := desktop.control("frames.count")) and "included" in count.get_name(),
                 "included count after excluding a source")
    desktop.wait(lambda: any((node.get_accessible_id() or "").startswith("frame.")
                             and node.get_name() == "focus-near.png, excluded"
                             for node in descendants(desktop.app())),
                 "filmstrip exposes the excluded source by name")
    add_selected = desktop.entry("frames.include_selected", role.PUSH_BUTTON,
                                 "Include selected frames in next stack")
    if not add_selected.grab_focus():
        raise RuntimeError("Include selected frames should accept focus")
    desktop.wait(lambda: desktop.focused("frames.include_selected"), "focus on Include selected frames")
    desktop.key("Return")
    desktop.entry(source_id, role.TOGGLE_BUTTON, "focus-near.png")
    if not sidebar.grab_focus():
        raise RuntimeError("Source files should accept focus again")
    desktop.wait(lambda: desktop.focused("layout.sidebar"), "return focus to Source files")
    desktop.key("space")
    desktop.wait(lambda: not sidebar_open(), "the released Source files toggle")
    desktop.wait(lambda: not desktop.control(source_id), "close Source files")


def verify_stack_frame_choice(desktop):
    """Check the shared frame choice through native keyboard and accessibility actions."""
    role = Atspi.Role
    sidebar = desktop.entry("layout.sidebar", role.TOGGLE_BUTTON, "Source files")
    if not sidebar.grab_focus():
        raise RuntimeError("Source files should accept focus")
    desktop.wait(lambda: desktop.focused("layout.sidebar"), "focus on Source files")
    desktop.key("Return")
    select_all = desktop.entry("frames.select_all", role.TOGGLE_BUTTON, "Select all")
    if not select_all.grab_focus():
        raise RuntimeError("Select all should accept focus")
    desktop.wait(lambda: desktop.focused("frames.select_all"), "focus on Select all")
    desktop.key("space")

    start = desktop.entry("stack.start", role.PUSH_BUTTON, "Start stack")
    if not start.grab_focus():
        raise RuntimeError("Start stack should accept focus")
    desktop.wait(lambda: desktop.focused("stack.start"), "focus on Start stack")
    desktop.key("Return")
    desktop.entry("confirmation.dialog", role.PANEL, "Which frames should Pancake stack?")
    desktop.entry("stack.confirm_all", role.PUSH_BUTTON, "Stack all frames")
    desktop.entry("stack.confirm_selected", role.PUSH_BUTTON, "Stack 3 selected frames")
    desktop.key("Escape")
    desktop.wait(lambda: not desktop.control("confirmation.dialog") and desktop.focused("stack.start"),
                 "cancel the frame choice and return focus to Start stack")
    if desktop.control("stack.choose-frames") or desktop.control("stack.selected"):
        raise RuntimeError("The previous frame-selection buttons are still present")


def verify(pid):
    role = Atspi.Role
    desktop = Desktop(pid)
    opened = desktop.entry("import.files", role.PUSH_BUTTON, "Add photos…")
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
    desktop.entry("retouch.open", role.PUSH_BUTTON, "Open project…")
    if desktop.control("recipe.open") or desktop.control("recipe.save"):
        raise RuntimeError("File should route saved work through projects")
    desktop.key("Escape")
    desktop.wait(lambda: not desktop.control("retouch.open") and desktop.focused("file.menu"),
                 "Escape to dismiss File and restore its focus")
    select_alignment_off(desktop)
    advanced = desktop.entry("advanced", role.PUSH_BUTTON, "Advanced settings")
    if advanced.get_description() != "Show blending options.":
        raise RuntimeError("Advanced settings should start collapsed")
    desktop.entry("alignment.settings", role.PANEL, "Alignment and framing")
    desktop.entry("alignment.preview", role.PUSH_BUTTON, "Preview framing…")
    if any(desktop.control(identity) for identity in ("alignment.reference", "alignment.region", "alignment.precision")):
        raise RuntimeError("Framing still exposes removed controls")
    if desktop.control("delivery.require_review"):
        raise RuntimeError("Advanced settings still exposes the delivery review checkbox")
    desktop.key("Tab")
    desktop.wait(lambda: desktop.focused("alignment.preview"), "Tab past disabled crop to Preview framing")
    desktop.key("Return")
    close_preview = desktop.entry("review.close", role.PUSH_BUTTON, "Close alignment preview")
    desktop.entry("review.frame", role.COMBO_BOX, "Frame to compare")
    if any(desktop.control(f"review.{suffix}")
           for suffix in ("shift-x", "shift-y", "preview-shift", "apply-shift")):
        raise RuntimeError("Framing still exposes manual alignment controls")
    if not close_preview.grab_focus():
        raise RuntimeError("Close alignment preview should accept accessibility focus")
    desktop.wait(lambda: desktop.focused("review.close"), "focus on Close alignment preview")
    desktop.key("Escape")
    desktop.wait(lambda: not desktop.control("review.close") and desktop.focused("alignment.preview"),
                 "Escape to close the comparison and return to Preview framing")
    desktop.key("Tab")
    desktop.wait(lambda: desktop.focused("advanced"), "Tab to Advanced settings")
    desktop.key("space")
    desktop.wait(lambda: (control := desktop.control("advanced"))
                 and control.get_description() == "Hide blending options.",
                 "expand Advanced settings")
    desktop.key("space")
    desktop.wait(lambda: (control := desktop.control("advanced"))
                 and control.get_description() == "Show blending options.",
                 "collapse Advanced settings")
    start = desktop.entry("stack.start", role.PUSH_BUTTON, "Start stack")
    if not start.grab_focus():
        raise RuntimeError("Start stack should accept accessibility focus")
    desktop.wait(lambda: desktop.focused("stack.start"), "focus on Start stack")
    desktop.key("Return")
    desktop.entry("stack.status", role.LABEL, "Stack complete")
    desktop.entry("stack.export-result", role.PUSH_BUTTON, "Export result…")
    desktop.entry("stack.start", role.PUSH_BUTTON, "Stack again")
    verify_quality(desktop)
    verify_close_confirmation(desktop, window)
    verify_alignment_warning(desktop)
    inspect = desktop.entry("mode.inspect-source", role.TOGGLE_BUTTON, "Inspect source")
    if not inspect.grab_focus():
        raise RuntimeError("Inspect source should accept accessibility focus")
    desktop.wait(lambda: desktop.focused("mode.inspect-source"), "focus on Inspect source")
    desktop.key("Return")
    viewer = desktop.entry("viewer", role.PANEL)
    if not viewer.grab_focus():
        raise RuntimeError("The source inspector canvas must accept focus")
    desktop.key("Right", "Down")
    if desktop.control("inspect.column") or desktop.control("inspect.row"):
        raise RuntimeError("The source inspector exposes coordinate fields")
    desktop.key("Escape")
    verify_result_actions(desktop)
    verify_retouch_keyboard(desktop)
    verify_source_controls(desktop)
    verify_stack_frame_choice(desktop)
    print("AT-SPI roles, names, keyboard navigation, stack completion, and focus restoration passed.")


def flat_original(path):
    """Create a deterministic grayscale original with the sample bracket's dimensions."""
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    shape = struct.pack(">IIBBBBB", 192, 128, 8, 0, 0, 0, 0)
    data = zlib.compress((b"\x00" + b"\x79" * 192) * 128)
    path.write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", shape) + chunk(b"IDAT", data) + chunk(b"IEND", b""))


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
        flat = Path(profile) / "zz-low-detail.png"
        flat_original(flat)
        app = subprocess.Popen([binary, fixtures / "focus-near.png", fixtures / "focus-far.png", flat],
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
