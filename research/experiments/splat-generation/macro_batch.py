"""Generate the fixed macro cases once through Stackroom's installed worker."""

import argparse
import json
from pathlib import Path
import subprocess
import sys

from bokehforge.review.splat_models.prompt import export_asset, prompt_request
from bokehforge.review.splat_models.runtime import ModelRuntime
from bokehforge.review.splats import SETUP, WORKER


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--store", required=True, type=Path, help="Stackroom splat store with runtime.json or models/")
    parser.add_argument("output", type=Path, help="New batch directory")
    args = parser.parse_args()
    cases = json.loads(Path(__file__).with_name("macro-cases.json").read_text())
    runtime = ModelRuntime(args.store.expanduser().resolve())
    output = args.output.resolve()
    output.mkdir(parents=True)
    if runtime.needs_setup():
        command = [sys.executable, str(SETUP), str(runtime.archive)]
        if not runtime.managed:
            command += ["--python", str(runtime.python)]
        subprocess.run(command, env=runtime.environment(), check=True)
    for number, case in enumerate(cases, 1):
        folder = output / f"{number:02}"
        folder.mkdir()
        job = prompt_request({"prompt": case["prompt"]})
        job.update(seed=case["seed"], model_paths=runtime.job_settings())
        request = folder / "request.json"
        request.write_text(json.dumps({"job": job}))
        with (folder / "worker.log").open("w") as log:
            subprocess.run([runtime.python, WORKER, request], cwd=folder, env=runtime.environment(),
                           stdout=log, stderr=subprocess.STDOUT, check=True)
        export_asset(folder, job)
        request.unlink()
        print(folder / "source.ply", flush=True)


if __name__ == "__main__":
    main()
