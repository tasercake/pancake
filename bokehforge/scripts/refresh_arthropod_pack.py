#!/usr/bin/env python3
"""Refresh the Bokehforge Synth arthropod catalog's size and ETag pins with HTTP HEAD.

Pass asset IDs to inspect a subset. Supply --output to write a candidate pack
for review. A changed revision, URL, or license requires a fresh intake check.
The catalog pins remain local and this command transfers headers only.
"""

import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import sys
from time import sleep
from urllib.error import HTTPError
from urllib.request import Request, urlopen


PACK = Path(__file__).resolve().parents[1] / "src/bokehforge/data/asset_packs/arthropods.json"
HEADERS = {
    "Accept-Encoding": "identity",
    "User-Agent": "Bokehforge Synth arthropod pack catalog check (https://github.com/bureauofmissingtools/pancake)",
}


def file_headers(pin):
    request = Request(pin["url"], headers=HEADERS, method="HEAD")
    for attempt in range(3):
        try:
            with urlopen(request, timeout=15) as response:
                if response.status != 200 or response.headers.get_content_type() == "text/html":
                    raise ValueError(f"expected a binary asset response for {pin['path']}")
                return int(response.headers.get("Content-Length", 0)), response.headers.get("ETag")
        except OSError as error:
            permanent = isinstance(error, HTTPError) and error.code < 500 and error.code not in (408, 429)
            if permanent or attempt == 2:
                raise
            sleep(.5 * (attempt + 1))


def check_file(job):
    asset_id, role, pin = job
    try:
        size, etag = file_headers(pin)
        if size <= 0:
            raise ValueError("publisher omitted the exact file size")
        if (size, etag) == (pin["size"], pin.get("etag")):
            return asset_id, role, pin, None
        if pin.get("sha256") or pin.get("md5"):
            raise ValueError(f"publisher headers changed for checksummed {pin['path']}")
        observed = {**pin, "size": size}
        if etag is not None:
            observed["etag"] = etag
        else:
            observed.pop("etag", None)
        return asset_id, role, observed, None
    except (OSError, ValueError) as exc:
        return asset_id, role, pin, str(exc)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ids", nargs="*", help="check these asset IDs (default: entire catalog)")
    parser.add_argument("--output", type=Path, help="write a reviewed-candidate manifest to this path")
    args = parser.parse_args()

    pack = json.loads(PACK.read_text(encoding="utf-8"))
    records = {row["id"]: row for row in pack["assets"]}
    selected = set(args.ids) or set(records)
    if unknown := selected - records.keys():
        parser.error(f"unknown asset IDs: {', '.join(sorted(unknown))}")
    jobs = [(asset_id, role, pin) for asset_id in sorted(selected)
            for role, pin in records[asset_id]["files"].items()]
    changed, errors = 0, 0
    with ThreadPoolExecutor(max_workers=6) as workers:
        for asset_id, role, observed, error in workers.map(check_file, jobs):
            if error is not None:
                print(f"{asset_id}:{role}: {error}", file=sys.stderr)
                errors += 1
                continue
            old = records[asset_id]["files"][role]
            if old != observed:
                print(f"{asset_id}:{role}: size {old['size']} -> {observed['size']}, "
                      f"ETag {old.get('etag')} -> {observed.get('etag')}")
                records[asset_id]["files"][role] = observed
                changed += 1
    counts = Counter(records[asset_id]["provider"]["name"] for asset_id in selected)
    print(f"Checked {len(jobs)} files across {len(selected)} assets ({dict(sorted(counts.items()))}).")
    if errors:
        return 1
    if args.output is not None:
        args.output.write_text(json.dumps(pack, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
        print(f"Wrote {args.output} with {changed} changed file pins.")
    return int(changed > 0 and args.output is None)


if __name__ == "__main__":
    sys.exit(main())
