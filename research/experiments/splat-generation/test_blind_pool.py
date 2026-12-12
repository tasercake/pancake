"""Offline tests for the frozen photo inputs and atomic pool publication."""

from collections import Counter
from hashlib import sha256
import json
from zipfile import ZipFile

from PIL import Image
import pytest

import build_blind_pool as pool


def test_versioned_pool_inputs():
    rows = json.loads(pool.PHOTO_MANIFEST.read_text(encoding="utf-8"))
    assert sha256((json.dumps(rows, indent=2) + "\n").encode()).hexdigest() == pool.MANIFEST_SHA256
    assert len(rows) == len({r["sha256"] for r in rows}) == pool.POOL_SIZE == 100
    assert sorted(Counter(r["group"] for r in rows).values()) == [4] * 25
    assert all(0 < r["max_cm"] <= 30 and r["size_basis"] in {"museum", "estimate"} for r in rows)
    with ZipFile(pool.MASKS) as masks:
        assert masks.namelist() == [r["sha256"] + ".png" for r in rows]
        for item, row in zip(masks.infolist(), rows, strict=True):
            assert json.loads(item.comment)["source"] == row["source"]
            with masks.open(item) as stream, Image.open(stream) as mask:
                assert mask.mode == "L" and max(mask.size) == 1280
                mask.verify()


def test_ready_marker_skips_all_work(tmp_path, monkeypatch):
    monkeypatch.setattr(pool, "blind_root", lambda: tmp_path)
    monkeypatch.setattr(pool, "build_pool", lambda _: pytest.fail("rebuilt a ready pool"))
    path = tmp_path / pool.POOL_VERSION
    path.mkdir()
    (path / "ready.json").touch()
    assert pool.ensure_pool() == path
    assert list(tmp_path.iterdir()) == [path]


def test_frozen_mask_is_the_same_as_live_segmentation(tmp_path, monkeypatch):
    image = Image.new("RGB", (1600, 1000), "white")
    path = tmp_path / "photo.jpg"
    image.save(path)
    mask = Image.new("L", (1280, 800))
    mask.paste(255, (0, 16, 720, 624))
    monkeypatch.setattr(pool, "segment", lambda _: mask)
    live = pool.normalize_lineup_image(path)
    monkeypatch.setattr(pool, "segment", lambda _: pytest.fail("ran inference for a real photo"))
    frozen = pool.normalize_lineup_image(path, mask)
    assert frozen.tobytes() == live.tobytes()
    assert frozen.mode == "RGB" and frozen.size == (768, 768) and not frozen.info
    assert frozen.getpixel((0, 384)) == pool.LINEUP_BACKGROUND
    bounds = frozen.getchannel("R").point(lambda v: 255 if v >= 192 else 0).getbbox()
    assert bounds == pytest.approx((38, 92, 730, 676), abs=1)


def test_checksum_failure_never_publishes_and_retry_reuses_original(tmp_path, monkeypatch):
    monkeypatch.setattr(pool, "blind_root", lambda: tmp_path)
    source = tmp_path / "photo.jpg"
    Image.new("RGB", (1280, 800), "white").save(source)
    photo = source.read_bytes()
    row = dict(sha256=sha256(photo).hexdigest(), url="https://example.invalid/photo.jpg")
    marker = (json.dumps([row], indent=2) + "\n").encode()
    manifest = tmp_path / "manifest.json"
    manifest.write_bytes(marker)
    monkeypatch.setattr(pool, "PHOTO_MANIFEST", manifest)
    monkeypatch.setattr(pool, "MANIFEST_SHA256", sha256(marker).hexdigest())
    monkeypatch.setattr(pool, "POOL_SIZE", 1)
    monkeypatch.setattr(pool, "MASKS", tmp_path / "masks.zip")
    mask = Image.new("L", (1280, 800), 255)
    with ZipFile(pool.MASKS, "x") as archive:
        pool.write_mask(archive, row, mask)
    expected = tmp_path / "expected.png"
    pool.normalize_lineup_image(source, mask).save(expected)
    published = tmp_path / pool.POOL_VERSION
    responses = iter([b"truncated", photo])

    def download(*args, **kwargs):
        response = pool.requests.Response()
        response.status_code = 200
        response._content = next(responses)
        response._content_consumed = True
        return response

    monkeypatch.setattr(pool.requests, "get", download)
    with pytest.raises(ValueError, match="Digest mismatch"):
        pool.ensure_pool()
    assert not published.exists()
    with pytest.raises(ValueError, match="Unexpected PNGs"):
        pool.ensure_pool()
    assert not published.exists()
    monkeypatch.setattr(pool, "POOL_SHA256", sha256(sha256(expected.read_bytes()).digest()).hexdigest())
    assert pool.ensure_pool() == published
    assert (published / "ready.json").read_bytes() == marker
    assert (published / "000.png").read_bytes() == expected.read_bytes()
