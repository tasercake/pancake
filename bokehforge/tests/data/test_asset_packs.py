from hashlib import sha256
from io import StringIO
import json
from pathlib import Path

import pytest
from requests import Response

from bokehforge.data import _asset_packs, _asset_refinement, _photo_assets, download, generate
from bokehforge.data._synth_models import seed_type


def test_shipped_disc3d_uses_pinned_original_scan_bundles():
    archive = _asset_packs.load_packs()
    scans = [asset for asset in archive.records.values() if asset['id'].startswith('disc3d-')]
    assert scans
    for asset in scans:
        assert asset['format'] == 'obj'
        assert set(asset['files']) == {'asset', 'material', 'color'}
        assert all('sha256' in entry for entry in asset['files'].values())
        assert Path(asset['files']['asset']['path']).stem == Path(asset['files']['material']['path']).stem


CONTENT = b"locked texture or geometry"
CHECKSUM = sha256(CONTENT).hexdigest()


def _asset(name, kind, role):
    asset = {
        "id": name, "kind": kind, "roles": [role], "source": f"https://example.test/specimens/{name}",
        "license": "CC0-1.0", "credit": "Asset author", "lineage": f"test:{name}",
    }
    if kind == "recipe":
        return {**asset, "recipe": "test-form"}
    file_role = "asset" if kind in {"mesh", "environment"} else "color"
    relative = f"nested/{name}.bin"
    return {**asset, "files": {file_role: {
        "path": relative, "url": f"https://example.test/assets/{relative}", "size": len(CONTENT),
        "sha256": CHECKSUM,
    }}}


def _pack(path, assets):
    path.mkdir(parents=True, exist_ok=True)
    (path / "test.json").write_text(json.dumps({"version": 1, "assets": assets}), encoding="utf-8")
    return _asset_packs.load_packs(path)


class Client:
    def __init__(self, payload=CONTENT, etag=None):
        self.requests = []
        self.payload = payload
        self.etag = etag

    def __enter__(self):
        return self

    def __exit__(self, *_):
        return None

    def get(self, url, **_):
        self.requests.append(url)
        response = Response()
        response.status_code = 200
        response.headers = {"Content-Length": str(len(self.payload))}
        if self.etag:
            response.headers["ETag"] = self.etag
        response._content = self.payload
        response._content_consumed = True
        return response


def test_selection_independent_of_manifest_order_and_downscaled_files(tmp_path):
    plant = _asset("plant", "mesh", "field-plant")
    first = _asset("first", "surface", "meadow-ground")
    second = _asset("second", "surface", "meadow-ground")
    first["variants"] = {"2k": {"color": {
        **first["files"]["color"], "path": "2k.jpg", "url": "https://example.test/2k.jpg",
    }}}
    records = [first, second, plant]
    packs = _pack(tmp_path / "first", records)
    reordered = _pack(tmp_path / "second", list(reversed(records)))
    for seed in range(20):
        low = packs.select("field-macro", seed, 128)
        high = packs.select("field-macro", seed)
        assert high == reordered.select("field-macro", seed)
        assert low["ingredients"] == high["ingredients"]
        if high["ingredients"]["meadow-ground"] == "first":
            assert low["identity"] != high["identity"]
            assert low["assets"]["first"]["files"]["color"]["path"] == "2k.jpg"
        else:
            assert low == high
        identity = high.pop("identity")
        serialized = json.dumps(high, sort_keys=True, separators=(",", ":"), allow_nan=False)
        assert identity == sha256(serialized.encode()).hexdigest()
    assert packs.select("interior", 0) == {}


def test_support_draws_have_disjoint_modes_and_stable_mounted_subjects(tmp_path):
    insect = _asset("insect", "mesh", "mounted-insect")
    bark = _asset("bark", "surface", "woodland-bark")
    studio = _asset("studio", "surface", "studio-surface")
    rock = _asset("rock", "surface", "rock-surface")
    full = _pack(tmp_path / "full", [bark, studio, rock, insect])
    unsupported = _pack(tmp_path / "unsupported", [insect])
    legacy = _pack(tmp_path / "legacy", [bark, studio])
    insect_modes, extreme_modes = set(), set()
    for seed in range(100):
        mounted = full.select("insects", seed)["ingredients"]
        assert mounted["mounted-insect"] == unsupported.select("insects", seed)["ingredients"]["mounted-insect"]
        insect_modes.add(tuple(role for role in mounted if role != "mounted-insect"))
        extreme_modes.add(tuple(full.select("extreme-macro", seed)["ingredients"]))
    assert insect_modes == {(), ("woodland-bark",), ("studio-surface",)}
    assert extreme_modes == {("rock-surface",), ("studio-surface",)}
    assert legacy.select("insects", 10) == {}


def test_render_substitute_preserves_the_catalog_draw(tmp_path):
    incomplete = _asset("incomplete", "mesh", "mounted-insect")
    complete = _asset("complete", "mesh", "mounted-insect")
    original = _pack(tmp_path / "original", [incomplete, complete])
    refined = _pack(tmp_path / "refined", [{**incomplete, "render_substitute": "complete"}, complete])
    for seed in range(20):
        source = original.select("insects", seed)["ingredients"]["mounted-insect"]
        selection = refined.select("insects", seed)
        assert selection["ingredients"]["mounted-insect"] == "complete"
        if source == "incomplete":
            assert selection["substitutions"]["mounted-insect"] == {"source": "incomplete", "rendered": "complete"}
            assert "incomplete" not in selection["assets"]
        else:
            assert "substitutions" not in selection


def test_hdris_follow_the_habitat_and_close_surfaces_keep_native_detail(tmp_path):
    insect = _asset("insect", "mesh", "mounted-insect")
    board = _asset("board", "surface", "studio-surface")
    bark = _asset("bark", "surface", "woodland-bark")
    environments = [_asset(f"{habitat}-sky", "environment", f"{habitat}-hdri")
                    for habitat in ("studio", "meadow", "woodland")]
    pin = board["files"]["color"]
    board["variants"] = {variant: {"color": {**pin, "path": f"board-{variant}.jpg"}} for variant in ("2k", "8k")}
    packs = _pack(tmp_path, [insect, board, bark, *environments])
    for seed in range(80):
        selection = packs.select("insects", seed, 640)
        roles = selection["ingredients"]
        habitat = ("woodland" if "woodland-bark" in roles else
                   "studio" if "studio-surface" in roles else "meadow")
        assert [role for role in roles if role.endswith("-hdri")] == [f"{habitat}-hdri"]
        assert roles[f"{habitat}-hdri"] == f"{habitat}-sky"
    low = packs.select("extreme-macro", 42, 640)
    high = packs.select("extreme-macro", 42, 3840)
    assert low["ingredients"] == high["ingredients"] == {"studio-surface": "board", "studio-hdri": "studio-sky"}
    assert low["assets"]["board"]["files"]["color"] == pin
    assert high["assets"]["board"]["files"]["color"]["path"] == "board-8k.jpg"
    assert low["identity"] != high["identity"]


def test_photographic_feather_prepares_only_its_pinned_capture(monkeypatch, tmp_path):
    packs = _asset_packs.load_packs()
    source = "commons-dove-feather"
    scenario, seed = "feathers", 271879
    selection = packs.select(scenario, seed, 3840, macro_source=source)
    preview = packs.select(scenario, seed, 1200, macro_source=source)
    assert selection["identity"] != preview["identity"]
    assert selection["assets"][source]["preparation"]["texture_edge"] == 3840

    def unexpected_catalog(_):
        pytest.fail("Photographic feathers should prepare without legacy catalogs")

    def prepare(_cache, records, _client):
        assert records == selection["assets"]
        return records

    monkeypatch.setattr(_photo_assets, "_catalogs", unexpected_catalog)
    monkeypatch.setattr(_photo_assets, "prepare_pack_assets", prepare)
    scenes = {"study-feather": {"scenario": scenario, "seed": seed, "asset_pack": selection}}
    styles, assets = _photo_assets.prepare_assets(tmp_path, scenes, 3840, StringIO())
    assert styles["study-feather"]["ingredients"] == {"photographic-scene": source}
    assert set(assets) == {source}


def test_shipped_pack_ingredients_are_reachable_by_seed():
    packs = _asset_packs.load_packs()
    assert len(packs.records) > 300
    reached = {role: set() for role in packs.roles}
    for seed in range(40_000):
        scenario = seed_type(seed)
        if scenario in _asset_packs.SCENE_ROLES:
            selected = packs.select(scenario, seed, 320)
            for role, name in selected.get("ingredients", {}).items():
                substitution = selected.get("substitutions", {}).get(role)
                reached[role].add(substitution["source"] if substitution else name)
            automatic = packs.select(scenario, seed, 320, macro_source="auto")
            capture = automatic.get("ingredients", {}).get("photographic-scene")
            if capture:
                (role,) = packs.records[capture]["roles"]
                reached[role].add(capture)
    for name in packs.roles["captured-fly"]:
        chosen = packs.select("extreme-macro", 560, 320, macro_source=name)
        reached["captured-fly"].add(chosen["ingredients"]["captured-fly"])
    for name in packs.roles["photographic-plant"]:
        if not packs.records[name].get("automatic", True):
            chosen = packs.select("field-macro", 107, macro_source=name)
            reached["photographic-plant"].add(chosen["ingredients"]["photographic-scene"])
    missing = {role: sorted(set(names) - reached[role]) for role, names in packs.roles.items() if set(names) - reached[role]}
    assert not missing


@pytest.mark.parametrize("invalid", ["duplicate", "unsafe", "unpinned"])
def test_manifest_rejects_ambiguous_file_locks(tmp_path, invalid):
    asset = _asset("first", "mesh", "field-plant")
    records = [asset]
    pin = asset["files"]["asset"]
    if invalid == "duplicate":
        records.append(asset)
    elif invalid == "unsafe":
        pin["path"] = "../outside.glb"
    else:
        del pin["sha256"]
    with pytest.raises(ValueError, match={"duplicate": "duplicate asset", "unsafe": "unsafe file path",
                                        "unpinned": "immutable publisher revision"}[invalid]):
        _pack(tmp_path, records)


def test_checksumless_revision_records_and_enforces_first_resolved_hash(tmp_path, monkeypatch):
    monkeypatch.setattr(download.time, "sleep", lambda _: None)
    asset = _asset("first", "mesh", "field-plant")
    asset["revision"] = "accession/v3"
    pin = asset["files"]["asset"]
    pin["etag"] = '"specimen-v3"'
    del pin["sha256"]
    pack = _pack(tmp_path / "pack", [asset]).select("field-macro", 1)
    client = Client(etag='"different-revision"')
    with pytest.raises(RuntimeError, match="Publisher ETag changed"):
        _asset_packs.prepare_pack_assets(tmp_path / "cache", pack["assets"], lambda: client)
    client.etag = pin["etag"]
    assets = _asset_packs.prepare_pack_assets(tmp_path / "cache", pack["assets"], lambda: client)
    assert assets["first"]["file_sha256"] == {"asset": CHECKSUM}
    assert "sha256" not in pack["assets"]["first"]["files"]["asset"]

    bad = Client(payload=b"x" * len(CONTENT), etag=pin["etag"])
    with pytest.raises(RuntimeError, match="Checksum mismatch"):
        _asset_packs.prepare_pack_assets(tmp_path / "new-cache", pack["assets"], lambda: bad, expected=assets)
    assert bad.requests == [pin["url"]]


def test_prepared_cache_checks_derived_files_without_rerunning_good_prep(tmp_path, monkeypatch):
    asset = _asset("prepared-meadow", "surface", "meadow-ground")
    asset["preparation"] = {"fixture": True}
    calls = []

    def refine(_record, resolved, destination):
        calls.append(resolved["color"])
        result = destination / "derived.png"
        result.write_bytes(b"derived")
        return {**resolved, "color": str(result)}

    monkeypatch.setattr(_asset_refinement, "refine_asset", refine)
    client = Client()
    cache = tmp_path / "cache"
    prepared = _asset_packs.prepare_pack_assets(cache, {asset["id"]: asset}, lambda: client)
    assert prepared == _asset_packs.prepare_pack_assets(cache, {asset["id"]: asset}, lambda: client)
    result = Path(prepared[asset["id"]]["color"])
    assert len(calls) == 1 and result.read_bytes() == b"derived"
    result.write_bytes(b"changed")
    assert prepared == _asset_packs.prepare_pack_assets(cache, {asset["id"]: asset}, lambda: client, expected=prepared)
    assert len(calls) == 2 and result.read_bytes() == b"derived"
    assert len(client.requests) == 1


def test_generation_stages_selected_assets_and_publishes_portable_history(tmp_path, monkeypatch):
    insect = _asset("specimen", "mesh", "mounted-insect")
    two_supports = [_asset(name, "surface", "studio-surface") for name in ("chalk", "felt")]
    packs = _pack(tmp_path / "pack", [insect, *two_supports])
    seed = next(seed for seed in range(1000) if seed_type(seed) == "insects"
                and "studio-surface" in packs.select("insects", seed, 96)["ingredients"])
    selected = packs.select("insects", seed, 96)
    monkeypatch.setattr(generate, "load_packs", lambda: packs)
    client = Client()
    monkeypatch.setattr(_photo_assets, "_client", lambda: client)
    renders, subject_paths = [], []

    def render(_blender, _threads, request, _log, _out):
        payload = json.loads(request.read_text())
        (scene_id, spec), = payload["scenes"].items()
        renders.append(scene_id)
        assert spec["asset_pack_identity"] == payload["asset_pack"]["identity"]
        assert payload["styles"][scene_id] == {"specimens": [], "ingredients": selected["ingredients"]}
        assert payload["asset_pack"] == selected
        assert set(payload["assets"]) == set(selected["assets"])
        subject_path = Path(payload["assets"]["specimen"]["asset"])
        subject_paths.append(subject_path)
        assert subject_path.read_bytes() == CONTENT
        if len(renders) == 1:
            raise RuntimeError("interrupted render")
        frame = request.parent / "frames" / "reference.exr"
        frame.parent.mkdir()
        frame.write_bytes(b"frame")
        generate.save_json(request.parent / "rendered.json", {
            "scenes": {scene_id: spec}, "files": [{"scene_id": scene_id, "role": "reference", "path": frame.name}],
        })

    monkeypatch.setattr(generate, "_render", render)
    args = ["--root", str(tmp_path / "dataset"), "--seed", str(seed), "--width", "96"]
    with pytest.raises(RuntimeError, match="interrupted render"):
        generate.main(args)
    assert len(client.requests) == 2
    subject_paths[0].write_bytes(b"x" * len(CONTENT))
    assert generate.main(args) == 0
    assert renders[0] == renders[1] and len(client.requests) == 3
    raw = tmp_path / "dataset" / "raw" / "synth"
    before, = raw.glob("scene-*/generation-request.json")
    original = before.read_bytes()
    receipt = json.loads(original)
    assert receipt["asset_path_base"] == "asset-cache"
    assert str(tmp_path) not in original.decode()
    assert (tmp_path / "dataset" / ".bokehforge" / "photo-assets" / receipt["assets"]["specimen"]["asset"]).read_bytes() == CONTENT
    assert receipt["assets"]["specimen"]["file_sha256"]["asset"] == CHECKSUM

    packs = _pack(tmp_path / "revised-pack", [{**insect, "anchors": {"contact": [0, 0, 0]}}, *two_supports])
    selected = packs.select("insects", seed, 96)
    assert generate.main(args) == 0
    assert len(renders) == 3 and renders[2] != renders[1]
    assert len(client.requests) == 3
    assert before.read_bytes() == original
    current, = set(raw.glob("scene-*/generation-request.json")) - {before}

    other_root = tmp_path / "other-dataset"
    assert generate.main(["--root", str(other_root), *args[2:], "--asset-cache", str(tmp_path / "other-cache")]) == 0
    other, = (other_root / "raw" / "synth").glob("scene-*/generation-request.json")
    assert renders[-1] == renders[-2] and other.read_bytes() == current.read_bytes()


def test_recipe_ingredients_do_not_open_a_client(tmp_path):
    asset = _asset("gilled-fungus", "recipe", "fungus-form")
    pack = _pack(tmp_path / "pack", [asset]).select("fungi", 1)

    def open_client():
        pytest.fail("Tried to open a client for an authored recipe")

    assets = _asset_packs.prepare_pack_assets(tmp_path / "cache", pack["assets"], open_client)
    assert pack["ingredients"] == {"fungus-form": "gilled-fungus"}
    assert assets["gilled-fungus"]["recipe"] == "test-form"
