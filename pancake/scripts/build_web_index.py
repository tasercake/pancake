"""Assemble the browser entry point with its critical styles and startup code."""

import base64
import hashlib
import sys
from pathlib import Path


def csp_hash(content):
    """Return the CSP source expression for the exact inline content."""
    digest = hashlib.sha256(content.encode("utf-8")).digest()
    return "sha256-" + base64.b64encode(digest).decode("ascii")


def build_index(site, distribution):
    """Bind the byte progress totals to the Wasm assets in this distribution."""
    style = "\n" + (site / "slint.css").read_text(encoding="utf-8")
    script = "\n" + (site / "startup.js").read_text(encoding="utf-8")
    inline = {
        "STARTUP_STYLE": style,
        "STARTUP_STYLE_HASH": csp_hash(style),
        "STARTUP_SCRIPT": script,
        "STARTUP_SCRIPT_HASH": csp_hash(script),
        "STARTUP_WORDMARK": base64.b64encode((site / "startup-wordmark.webp").read_bytes()).decode("ascii"),
        "WORKSPACE_BYTES": str((distribution / "slint-workspace_bg.wasm").stat().st_size),
        "ENGINE_BYTES": str((distribution / "engine_bg.wasm").stat().st_size),
    }
    page = (site / "index.html").read_text(encoding="utf-8")
    for marker, value in inline.items():
        page = page.replace(f"@{marker}@", value)
    (distribution / "index.html").write_text(page, encoding="utf-8")


if __name__ == "__main__":
    source = Path(__file__).resolve().parent.parent / "crates" / "pancake-web" / "site"
    build_index(source, Path(sys.argv[1]))
