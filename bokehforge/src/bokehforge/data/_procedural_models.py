"""Seeded subjects and prepared ingredient provenance, shared with Blender."""

from pathlib import Path
from random import Random

REVISION = 2
SCENE_TYPES = (
    "detail-macro", "electronics", "extreme-macro", "feathers", "field-macro", "fungi",
    "insects", "interior", "jewelry", "landscape", "microscopy-reflected",
    "microscopy-transmitted", "studio-product", "tabletop", "textiles", "workshop",
)
NATURE_TYPES = frozenset({
    "extreme-macro", "field-macro", "fungi", "insects", "microscopy-reflected", "microscopy-transmitted",
})

POLLEN = "https://catalogue.ceh.ac.uk/datastore/eidchub/da7799f6-9aaf-4eb7-900b-a6aa7e16a597/"
POLLEN_SOURCE = "https://catalogue.ceh.ac.uk/documents/da7799f6-9aaf-4eb7-900b-a6aa7e16a597"
NEUROMECHFLY = (
    "https://raw.githubusercontent.com/NeLy-EPFL/NeuroMechFly/"
    "6fdc6212bcf5b71fcd47bca119876c92092c2cd6/data/design/meshes/stl/"
)
OBJAVERSE = (
    "https://huggingface.co/datasets/allenai/objaverse/resolve/"
    "556637099bf4fa79ea7b239d0d9c328b8a2e9ac8/glbs/"
)


def seed_type(seed):
    return Random(f"BokehForge scene type {REVISION} {seed}").choice(SCENE_TYPES)


def pollen_specimen(seed):
    return Random(f"BokehForge pollen geometry {seed}").choice(("pollen-guava", "pollen-fig", "pollen-piptadenia"))


def source(url, size, sha256, page, license_name, credit, units_m=None):
    record = {"url": url, "path": Path(url).name, "size": size, "sha256": sha256,
              "source": page, "license": license_name, "credit": credit}
    if units_m is not None:
        record["units_m"] = units_m
    return record


def pollen(filename, size, sha256):
    return source(POLLEN + filename, size, sha256, POLLEN_SOURCE, "OGL-UK-3.0",
                  "Contains data supplied by UK Centre for Ecology & Hydrology. "
                  "Wilson, O. (2026), Microscopy-derived images and three-dimensional surface scans of spores "
                  "and pollen grains from 23 plant taxa, NERC EDS Environmental Information Data Centre. "
                  "https://doi.org/10.5285/da7799f6-9aaf-4eb7-900b-a6aa7e16a597", 4e-7)


SPECIMENS = {
    "pollen-guava": pollen("campomanesia_guaviroba_1.stl", 4017184,
                          "530ea90e08c1edf1ba0789d92005a5132ae17e980f0d62d65182e401be40cec7"),
    "pollen-fig": pollen("cf_ficus_indet.stl", 5544584,
                        "e83240e5a4e8dca505c73bd68de5f720fea930fd1caf77381a7aac04f5de65dc"),
    "pollen-piptadenia": pollen("piptadenia_adiantoides.stl", 3464584,
                               "0c172435d888c5050569fc7f3cac5f40bdbba0c097e8f4979a5cae1da3a641b0"),
    "housefly": source(OBJAVERSE + "000-058/157900941156422fbd9dcdfc38a3be19.glb",
                       4497752, "285900b41ce8b4eabb474cc049e7a3871932262e7f61c47f509911ba351ff6b9",
                       "https://sketchfab.com/models/157900941156422fbd9dcdfc38a3be19",
                       "CC0-1.0", "DiNArDa / DISC3D", .001),
    "grasshopper": source(OBJAVERSE + "000-010/c6477f41cdea42e89acd2b9352562c42.glb",
                          3361220, "df60df2f5941c4af9b53daa5a0fbdb8a0b5fc33dce9480a7aeb23f1f0c2cd322",
                          "https://sketchfab.com/models/c6477f41cdea42e89acd2b9352562c42",
                          "CC0-1.0", "DiNArDa / DISC3D", .001),
    "bark": {
        **source("https://ambientcg.com/get?file=Bark015_2K-JPG.zip",
                 33896591, "37f7938bf76550b60dd4751a993678db6ea155f5cf42303c813bf02271f0c5cb",
                 "https://ambientcg.com/a/Bark015", "CC0-1.0", "Bark 015 from ambientCG"),
        "path": "Bark015_2K-JPG.zip",
        "maps": {role: f"Bark015_2K-JPG_{name}.jpg" for role, name in
                 (("color", "Color"), ("height", "Displacement"), ("roughness", "Roughness"))},
    },
    **{name: source(NEUROMECHFLY + filename, size, digest,
                    "https://github.com/NeLy-EPFL/NeuroMechFly", "Apache-2.0", "NeuroMechFly, EPFL", 1)
       for name, filename, size, digest in (
           ("fly-head", "Head.stl", 4117984, "12f88b69abcc639820a2b81ef7fc203b4135003b21ce9063bb9ee76bf898b2de"),
           ("fly-left-eye", "LEye.stl", 1133584, "a520fe06608cae65c3e67e64a86efd11eb26c9ef3cbc19c880a5e12f37d7f430"),
           ("fly-right-eye", "REye.stl", 2616284, "a09cab13b1dd3a7a275e24f2a2231e890e4ebe52df7556028225ea48cadc9630"),
           ("fly-left-antenna", "LAntenna.stl", 87334, "57d00b56fc3ff0d0204b09a045e407f30fbe85fee10d0728c65b1130942d7e42"),
           ("fly-right-antenna", "RAntenna.stl", 87334, "9238f5af4bff6d42bece3d8d48fdca0ccd84fe7ee16453d6f7ce6cac439cf600"),
           ("fly-thorax", "Thorax.stl", 281534, "aa0d665e7bf52dd2737c3ac415e55675c4827a586e4690493f10ec55adb206cf"),
       )},
}


def extreme_subject(seed):
    return Random(f"BokehForge extreme macro subject {seed}").choice(("fly-head", "wing-scales"))


def reflected_subject(seed):
    return Random(f"BokehForge reflected subject {seed}").choice(("pollen", "wing-scales"))


def specimen_names(scenario, seed):
    if scenario == "fungi":
        return ("bark",)
    if scenario == "microscopy-reflected" and reflected_subject(seed) == "pollen":
        return (pollen_specimen(seed),)
    if scenario == "insects":
        return (Random(f"BokehForge mounted specimen {seed}").choice(("housefly", "grasshopper")),)
    if scenario == "extreme-macro" and extreme_subject(seed) == "fly-head":
        return tuple(name for name in SPECIMENS if name.startswith("fly-"))
    return ()
