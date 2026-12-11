"""Verify native alignment, project relinking, Retouch and RGB16 TIFF at capture size."""

import argparse
import json
from pathlib import Path
import random
import struct
import subprocess


PROFILES = {"61mp": (9504, 6336), "102mp": (11648, 8736)}
ROWS_PER_STRIP = 32
SHIFT = 12


def write_capture(path, width, height, shift):
    """Write deterministic RGB16 TIFF strips and an IFD after the pixels."""
    band_height = 127
    band_width = 191
    rng = random.Random(1943)
    rows = []
    for _ in range(height // band_height + 1):
        tiles = [rng.randrange(4096, 61_440) for _ in range(width // band_width + 1)]
        row = b"".join(struct.pack("<HHH", value, value, value) * band_width for value in tiles)
        rows.append((row[:6] * shift + row)[: width * 6])

    ends = list(range(0, height, ROWS_PER_STRIP))
    strip_offsets = [8 + y * width * 6 for y in ends]
    strip_lengths = [min(ROWS_PER_STRIP, height - y) * width * 6 for y in ends]
    directory = 8 + width * height * 6
    tags = 10
    bits_offset = directory + 2 + tags * 12 + 4
    offsets = bits_offset + 6
    lengths = offsets + len(ends) * 4

    with path.open("xb") as target:
        target.write(struct.pack("<2sHI", b"II", 42, directory))
        for y in range(height):
            target.write(rows[y // band_height])
        target.write(struct.pack("<H", tags))
        for tag, kind, count, value in [
            (256, 4, 1, width),
            (257, 4, 1, height),
            (258, 3, 3, bits_offset),
            (259, 3, 1, 1),
            (262, 3, 1, 2),
            (273, 4, len(ends), offsets),
            (277, 3, 1, 3),
            (278, 4, 1, ROWS_PER_STRIP),
            (279, 4, len(ends), lengths),
            (284, 3, 1, 1),
        ]:
            target.write(struct.pack("<HHII", tag, kind, count, value))
        target.write(struct.pack("<IHHH", 0, 16, 16, 16))
        target.write(struct.pack(f"<{len(ends)}I", *strip_offsets))
        target.write(struct.pack(f"<{len(ends)}I", *strip_lengths))


def check_tiff(path, width, height):
    """Confirm native pixel dimensions and the image's three 16-bit channels."""
    with path.open("rb") as source:
        marker, start = source.read(2), source.read(6)
        order = {b"II": "<", b"MM": ">"}[marker]
        magic, directory = struct.unpack(f"{order}HI", start)
        if magic != 42:
            raise RuntimeError(f"{path.name} is not a standard TIFF.")
        source.seek(directory)
        (count,) = struct.unpack(f"{order}H", source.read(2))
        fields = {}
        for _ in range(count):
            tag, kind, elements, value = struct.unpack(f"{order}HHII", source.read(12))
            if tag in (256, 257, 258):
                fields[tag] = (kind, elements, value)
        if [fields[256][2], fields[257][2]] != [width, height] or fields[258][:2] != (3, 3):
            raise RuntimeError(f"{path.name} did not retain full-resolution RGB.")
        source.seek(fields[258][2])
        if struct.unpack(f"{order}HHH", source.read(6)) != (16, 16, 16):
            raise RuntimeError(f"{path.name} lost 16-bit precision.")


def call(cli, *arguments):
    """Run the normal command-line entry point and retain its diagnostics."""
    return subprocess.run([str(cli), *map(str, arguments)], check=True, capture_output=False,
                          stdout=subprocess.PIPE, text=True).stdout


def qualify(cli, destination, profile):
    """Check registration and the flat deliverables before and after a real brush edit."""
    width, height = PROFILES[profile]
    folder = destination / profile
    folder.mkdir(parents=True, exist_ok=False)
    first, second = folder / "first.tif", folder / "second.tif"
    write_capture(first, width, height, 0)
    write_capture(second, width, height, SHIFT)
    project, fused = folder / "stack.pancake", folder / "fused.tif"
    report = json.loads(call(
        cli, "--cpu", "--keep-order", "--alignment-ref", "first", "--no-auto-crop",
        "--registration-report", "--json", "--input", first, second,
        "--output", fused, "--bit-depth", "16", "--project-output", project,
    ))
    motion = report["registration"]["frames"][1]
    if report["status"] != "completed" or motion["status"] != "aligned" \
            or abs(motion["transform"][0][2] - SHIFT) > 0.5:
        raise RuntimeError(f"{profile} failed to align the known shift: {motion}")
    check_tiff(fused, width, height)

    linked, painted = folder / "linked.pancake", folder / "painted.pancake"
    call(cli, "retouch", "edit", project, "--output", linked, "relink", 1, second)
    gesture = folder / "stroke.json"
    gesture.write_text(json.dumps({"tool": "brush", "donor": 1,
                                   "points": [[width - 48, height - 24]]}), encoding="utf-8")
    call(cli, "retouch", "edit", linked, "--output", painted, "stroke", gesture)
    finished = folder / "retouched.tif"
    call(cli, "retouch", "render", painted, "--output", finished)
    check_tiff(finished, width, height)
    print(f"{profile} {width} × {height} aligned, retouched and exported as RGB16 TIFF.", flush=True)


def main():
    """Keep generated originals and deliverables in a caller-owned artifact folder."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", type=Path, required=True)
    parser.add_argument("--output-directory", type=Path, required=True)
    parser.add_argument("--profile", choices=PROFILES, action="append")
    args = parser.parse_args()
    for profile in args.profile or PROFILES:
        qualify(args.cli.resolve(), args.output_directory.resolve(), profile)


if __name__ == "__main__":
    main()
