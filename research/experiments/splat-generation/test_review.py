"""Offline checks for concurrent grading and the anonymous directory handoff."""

from concurrent.futures import ThreadPoolExecutor
from fractions import Fraction
import json
from pathlib import Path
import shutil
from threading import Event

from PIL import Image, PngImagePlugin
import pytest

import review


POINTS = dict(form_scale=100, detail=65, response=100, consistency=100)
RANKING = [[label, 10] for label in review.LINEUP_IDS]


@pytest.fixture
def packets(tmp_path, monkeypatch):
    monkeypatch.setattr(review, "blind_root", lambda: tmp_path / "private")
    pool = tmp_path / "pool"
    pool.mkdir()
    monkeypatch.setattr(review, "ensure_pool", lambda: pool)
    monkeypatch.setattr(review, "LINEUP_SIDE", 32)
    metadata = PngImagePlugin.PngInfo()
    metadata.add_text("Title", "identifying information")
    for i in range(review.POOL_SIZE):
        Image.new("RGB", (32, 32), (i, 0, 0)).save(pool / f"{i:03d}.png", pnginfo=metadata)
    calls = []

    def normalize(path):
        calls.append(path.name)
        return Image.new("RGB", (32, 32), (255, 0, 0))

    monkeypatch.setattr(review, "normalize_lineup_image", normalize)
    candidate = "a" * 64
    packets = []
    directories = []
    try:
        for run in ("first", "second"):
            folder = tmp_path / run / "001"
            folder.mkdir(parents=True)
            packet = folder / "packet.png"
            packet.touch()
            lineup = review.prepare_lineup(candidate, folder, tmp_path / "cache")
            directories.append(lineup)
            record = dict(candidate=candidate, code="001", lineup=str(lineup))
            (folder.parent / "manifest.json").write_text(json.dumps([record]))
            packets.append(packet)
        assert calls == ["010.png"]
        yield packets
    finally:
        for path in directories:
            shutil.rmtree(path)


def test_handoff_contains_only_uniform_unlinked_images(packets):
    private, first = review.trial_for_packet(packets[0])
    _, second = review.trial_for_packet(packets[1])
    assert first != second and first.parent == second.parent == Path("/tmp")
    assert first.stat().st_mode & 0o777 == 0o700
    assert not (private / "attempt.json").exists()
    assert {p.name for p in first.iterdir()} == {f"{i}.png" for i in "ABCDEFGHIJ"}
    assert len({(p.stat().st_size, p.stat().st_mtime, p.stat().st_mode) for p in first.iterdir()}) == 1
    colors = []
    for p in first.iterdir():
        assert p.is_file() and not p.is_symlink() and p.stat().st_nlink == 1
        assert p.read_bytes() == (second / p.name).read_bytes()
        with Image.open(p) as image:
            assert image.mode == "RGB" and not image.info
            colors.append(image.getpixel((0, 0))[0])
    assert len(set(colors)) == 10 and colors.count(255) == 1


def test_no_trial_if_unavailable_or_unsafe(packets):
    packet = packets[0]
    private, lineup = review.trial_for_packet(packet)
    with pytest.raises(ValueError):
        review.reserve_blind_trial(packet, can_spawn=False)
    (lineup / "A.png").unlink()
    (lineup / "A.png").symlink_to(private / "key.json")
    with pytest.raises(ValueError):
        review.reserve_blind_trial(packet)
    assert not (private / "attempt.json").exists()


@pytest.mark.parametrize("reply", [json.dumps(RANKING), "bad JSON", None])
def test_concurrent_graders_share_one_terminal_result(packets, monkeypatch, reply):
    owner, other = packets
    assert review.reserve_blind_trial(owner) is None
    with pytest.raises(ValueError, match="does not own"):
        review.save_blind_ranking(other, json.dumps(RANKING))
    waiting = Event()
    select = review.select

    def registered(*args):
        waiting.set()
        return select(*args)

    monkeypatch.setattr(review, "select", registered)
    with ThreadPoolExecutor(max_workers=1) as pool:
        task = pool.submit(review.reserve_blind_trial, other)
        assert waiting.wait(3)
        if reply == json.dumps(RANKING):
            assert review.save_blind_ranking(owner, reply) == RANKING
            assert task.result(3) == RANKING
            assert review.reserve_blind_trial(other, can_spawn=False) == RANKING
        else:
            with pytest.raises(ValueError):
                review.save_blind_ranking(owner, reply)
            with pytest.raises(ValueError, match="failed"):
                task.result(3)
            with pytest.raises(ValueError, match="already attempted"):
                review.reserve_blind_trial(other)
    with pytest.raises(ValueError):
        review.save_blind_ranking(owner, json.dumps(RANKING))
    assert not list(review.trial_for_packet(owner)[0].glob("wait-*"))


def test_expiry_never_permits_another_dispatch(packets, monkeypatch):
    monkeypatch.setattr(review, "TRIAL_SECONDS", 0)
    assert review.reserve_blind_trial(packets[0]) is None
    with pytest.raises(ValueError, match="already attempted"):
        review.reserve_blind_trial(packets[1])
    with pytest.raises(ValueError, match="timed out"):
        review.save_blind_ranking(packets[0], json.dumps(RANKING))


def test_fixed_scoring_and_ties(packets):
    assert review.technical_score(POINTS) == Fraction(4805, 68)
    assert review.technical_score(dict(POINTS, detail=None)) == 100
    with pytest.raises(ValueError):
        review.technical_score(dict(POINTS, detail=63))
    owner, other = packets
    private, _ = review.trial_for_packet(owner)
    key = json.loads((private / "key.json").read_text())
    labels = sorted(key, key=lambda label: key[label] is None, reverse=True)
    reply = [[label, p] for label, p in zip(labels, [40, 40, 20] + [0] * 7, strict=True)]
    assert review.reserve_blind_trial(owner) is None
    review.save_blind_ranking(owner, json.dumps(reply))
    result = review.final_grade(other, POINTS)
    assert result["rank"] == 1.5 and result["probability"] == 40
    assert result["deduction"] == pytest.approx(40 / 9) and result["final"] == 66


def test_no_redraw_or_unblinding_with_a_missing_or_bad_key(packets, tmp_path):
    packet = packets[0]
    private, _ = review.trial_for_packet(packet)
    assert review.reserve_blind_trial(packet) is None
    review.save_blind_ranking(packet, json.dumps(RANKING))
    key = private / "key.json"
    key.write_text(json.dumps(dict.fromkeys(review.LINEUP_IDS)))
    with pytest.raises(ValueError, match="nine distinct"):
        review.final_grade(packet, POINTS)
    key.unlink()
    with pytest.raises(ValueError, match="Do not redraw"):
        review.prepare_lineup("a" * 64, packet.parent, tmp_path / "cache")
    assert not key.exists()


@pytest.mark.parametrize("values, expected", [
    ([10] * 10, (5.5, 0, 71)),
    ([100] + [0] * 9, (1.0, 20, 51)),
    ([40, 50, 10] + [0] * 7, (2.0, 10 / 3, 67)),
])
def test_final_grade_without_intermediate_rounding(packets, values, expected):
    private, _ = review.trial_for_packet(packets[0])
    key = review.read_assignment(private / "key.json")
    labels = sorted(key, key=lambda label: key[label] is None, reverse=True)
    ranking = sorted(zip(labels, values, strict=True), key=lambda pair: -pair[1])
    assert review.reserve_blind_trial(packets[0]) is None
    review.save_blind_ranking(packets[0], json.dumps(ranking))
    grade = review.final_grade(packets[1], POINTS)
    assert (grade["rank"], grade["deduction"], grade["final"]) == pytest.approx(expected)
    assert review.final_grade(packets[1], dict.fromkeys(POINTS, 0))["final"] == 0


def test_concurrent_render_shares_the_first_publish(tmp_path, monkeypatch):
    from types import SimpleNamespace

    source = tmp_path / "example.ply"
    source.write_bytes(b"example")
    asset = SimpleNamespace(data={"up": "y", "mesh": False, "gaussians": 1, "ply_version": "1"},
                            mesh=None, path=source)
    monkeypatch.setattr(review, "load_asset", lambda *_: asset)
    monkeypatch.setattr(review, "ply_header", lambda _: SimpleNamespace(vertex_first=True,
                                                                      encoding="binary_little_endian"))
    monkeypatch.setattr(review, "verify_sources", lambda _: None)
    monkeypatch.setattr(review, "fit_orbit", lambda *_: (0, 1))
    monkeypatch.setattr(review, "orbit_frames", lambda *_: list(range(review.VIDEO_FRAMES)))
    calls = []

    def capture(job, *_):
        calls.append(job["folder"])
        folder = job["folder"]
        (folder / "packet.png").touch()
        (folder / "overview.mp4").touch()
        (folder / "views").mkdir()
        for name in review.numbered_views(job["orbit"]):
            (folder / "views" / f"{name}.png").touch()
        return "test"

    monkeypatch.setattr(review, "capture", capture)
    with ThreadPoolExecutor(max_workers=2) as pool:
        results = []
        for name in ("one", "two"):
            folder = tmp_path / name
            folder.mkdir()
            results.append(pool.submit(review.render_asset, source, folder, None, "rev", tmp_path))
        assert sorted(task.result()["evidence"] for task in results) == ["fresh", "reused"]
    assert len(calls) == 1
