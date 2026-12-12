"""Offline regression checks for the Synth per-asset review protocol."""

from fractions import Fraction
import json
from pathlib import Path
import shutil
from tempfile import TemporaryDirectory

import numpy as np
from PIL import Image
import pytest
from scipy.spatial.transform import Rotation

import review


def points(**changes):
    return {**dict.fromkeys(("faithfulness", *review.REALISM), 100), **changes}


@pytest.mark.parametrize("up, axis", [("z", 2), ("y", 1)])
def test_spherical_evidence(up, axis):
    orbit = review.orbit_frames(np.zeros(3), 1, {"up": up, "mesh": False})
    frames = review.numbered_views(orbit)
    assert len(orbit) == 379
    assert list(frames) == [f"{i:03d}" for i in range(1, 65)]
    assert all(orbit[i * 6] is f for i, f in enumerate(frames.values()))
    positions = np.array([f["position"] for f in orbit])
    directions = positions / np.linalg.norm(positions, axis=1, keepdims=True)
    assert np.all(np.diff(directions[:, axis]) < 0)
    assert directions[[0, -1], axis] == pytest.approx([1, -1])
    rotations = Rotation.from_quat([f["quaternion"] for f in orbit])
    assert np.allclose(rotations.apply([0, 0, 1]), directions)
    assert np.max((rotations[1:] * rotations[:-1].inv()).magnitude()) < np.radians(5)
    native = directions[[(int(i) - 1) * 6 for i in review.NATIVE_VIEWS]]
    assert np.max((native @ native.T)[np.triu_indices(3, 1)]) < np.cos(np.radians(117))


def test_single_ply_and_full_prompt():
    text = "One subject. " * 100
    assert review.parse_args(["a.ply", "--prompt", text]) == (Path("a.ply"), text)
    assert review.parse_args(["--prompt", text, "a.ply"]) == (Path("a.ply"), text)


@pytest.mark.parametrize("args", [
    ["a.ply"],
    ["--prompt", "Missing PLY"],
    ["a.ply", "--prompt", " "],
    ["a.ply", "--prompt", "One", "--prompt", "Two"],
    ["a.ply", "b.ply", "--prompt", "One"],
    ["a.ply", "--prompt", "One", "b.ply", "--prompt", "Two"],
])
def test_invalid_review_arguments_fail_before_render(args):
    with pytest.raises(SystemExit) as exc:
        review.parse_args(args)
    assert exc.value.code == 2


def test_faithfulness_and_weakest_realism_are_separate():
    assert review.technical_score(points(faithfulness=0)) == 75
    assert review.technical_score(points(geometry=50)) == 70
    assert review.technical_score(points(material=50, faithfulness=20)) == 50
    for invalid in [points(faithfulness=None), points(material=78), points(geometry=False), {}]:
        with pytest.raises(ValueError):
            review.technical_score(invalid)


@pytest.mark.parametrize("technical, probability, rank, expected", [
    (10, 100, 1, 0), (50, 100, 1, 0), (100, 10, 1, 0),
    (80, 40, 1, 4), (80, 40, 2, 2), (80, 40, Fraction(3, 2), Fraction(8, 3)),
    (90, 70, 1, Fraction(32, 3)), (100, 100, 1, 20),
])
def test_quality_dependent_penalty(technical, probability, rank, expected):
    assert review.blind_deduction(technical, probability, rank) == expected


def test_eligibility():
    assert review.grade_ceiling(points(), False) == 94
    assert review.grade_ceiling(points(), True) == 100
    assert review.grade_ceiling(points(faithfulness=98), True) == 99
    assert review.grade_ceiling(points(faithfulness=0), True) == 50
    assert review.grade_ceiling(points(faithfulness=0, geometry=10), True) == 20
    assert review.grade_ceiling(points(microstructure=85), True) == 89


@pytest.fixture
def trial(monkeypatch, tmp_path):
    monkeypatch.setattr(review, "blind_root", lambda: tmp_path / "private")
    folder = tmp_path / "001"
    folder.mkdir()
    sheet = folder / "packet.png"
    private = review.trial_dir("a" * 64)
    private.mkdir(parents=True)
    key = dict(zip(review.LINEUP_IDS, [None, *range(9)], strict=True))
    (private / "key.json").write_text(json.dumps(key))
    manifest = [{"code": "001", "candidate": private.name, "lineup": None, "prompt": "A leaf"}]
    (tmp_path / "manifest.json").write_text(json.dumps(manifest))
    return sheet, private


def test_random_view_persists_across_rubric_changes_and_cache_loss(trial, monkeypatch, tmp_path):
    sheet, private = trial
    pool = tmp_path / "photos"
    pool.mkdir()
    for i in range(9):
        Image.new("RGB", (8, 8), (i, 0, 0)).save(pool / f"{i:03d}.png")
    monkeypatch.setattr(review, "ensure_pool", lambda: pool)
    monkeypatch.setattr(review, "LINEUP_SIDE", 8)
    seen = []

    def normalize(path):
        seen.append(path.name)
        return Image.new("RGB", (8, 8), "white")

    def choose(self, first, last):
        assert (first, last) == (1, 64)
        assert not seen
        return 64

    monkeypatch.setattr(review, "normalize_lineup_image", normalize)
    monkeypatch.setattr(review.SystemRandom, "randint", choose)
    for rubric, cache in [("synth-asset-realism-v14", "one"), (review.RUBRIC, "one"), (review.RUBRIC, "two")]:
        monkeypatch.setattr(review, "RUBRIC", rubric)
        lineup = review.prepare_lineup(private.name, sheet.parent, tmp_path / cache)
        try:
            review.check_lineup(lineup)
            assert len({p.stat().st_size for p in lineup.iterdir()}) == 1
            assert not (private / "attempt.json").exists()
        finally:
            shutil.rmtree(lineup)
    assert seen == ["064.png", "064.png"]


def test_legacy_ranking_survives_without_redraw(trial, monkeypatch, tmp_path):
    sheet, private = trial
    ranking = [[label, pct] for label, pct in zip(review.LINEUP_IDS, [40, 40, 20] + [0] * 7, strict=True)]
    (private / "ranking.json").write_text(json.dumps(ranking))
    monkeypatch.setattr(review, "ensure_pool", lambda: tmp_path)
    assert review.prepare_lineup(private.name, sheet.parent, tmp_path / "cache") is None
    assert review.reserve_blind_trial(sheet) == ranking
    result = review.final_grade(sheet, points(), ["Tiny seam"], full_inspection=True)
    assert result["rank"] == 1.5
    assert result["deduction"] == pytest.approx(40 / 9)
    assert result["final"] == 96
    assert result["defects"] == ["Tiny seam"]
    assert review.final_grade(sheet, points())["final"] == 94
    assert review.final_grade(sheet, points(faithfulness=0))["final"] == 50
    assert not (private / "view.json").exists()


def test_missing_prompt_does_not_consume_trial(trial):
    sheet, private = trial
    path = sheet.parents[1] / "manifest.json"
    records = json.loads(path.read_text())
    records[0]["prompt"] = None
    path.write_text(json.dumps(records))
    with pytest.raises(ValueError, match="prompt"):
        review.reserve_blind_trial(sheet)
    assert not (private / "attempt.json").exists()


def test_one_attempt_with_fresh_lineup(trial):
    sheet, private = trial
    with TemporaryDirectory(prefix="images-", dir="/tmp") as directory:
        lineup = Path(directory)
        for label in review.LINEUP_IDS:
            (lineup / f"{label}.png").touch()
        path = sheet.parents[1] / "manifest.json"
        records = json.loads(path.read_text())
        records[0]["lineup"] = directory
        path.write_text(json.dumps(records))
        assert review.reserve_blind_trial(sheet) is None
        reply = json.dumps([[label, 10] for label in review.LINEUP_IDS])
        review.save_blind_ranking(sheet, reply)
        assert review.reserve_blind_trial(sheet) == json.loads(reply)
        with pytest.raises(ValueError, match="open trial"):
            review.save_blind_ranking(sheet, reply)
        assert review.final_grade(sheet, points(), full_inspection=True)["final"] == 100
        assert review.final_grade(sheet, points(faithfulness=98), full_inspection=True)["final"] == 99
        assert json.loads((private / "attempt.json").read_text())["state"] == "closed"
