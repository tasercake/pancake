"""Command-line entry point for BokehForge."""

import argparse
import sys

from .data._synth import SYNTH_NAME


def main(argv=None):
    parser = argparse.ArgumentParser(prog="bokehforge", description="A measurement-first workbench for focus stacking.")
    groups = parser.add_subparsers(dest="group", required=True, title="Commands", metavar="COMMAND")
    data = groups.add_parser("data", help="Download evaluation datasets")
    actions = data.add_subparsers(dest="action", required=True, title="Data commands", metavar="COMMAND")
    actions.add_parser("download", add_help=False, help="Download verified originals")
    synth = groups.add_parser("synth", help=f"Render focus stacks with {SYNTH_NAME}")
    synth_actions = synth.add_subparsers(dest="action", required=True, title="Synth commands", metavar="COMMAND")
    synth_actions.add_parser("generate", add_help=False, help="Render seeded focus sweeps and all-in-focus references")
    synth_actions.add_parser("migrate", add_help=False, help="Move previously generated stacks to the Synth dataset")
    groups.add_parser("bench", add_help=False, help="Score a stacker against RGB ground truth")
    groups.add_parser("review", add_help=False, help="Open Stackroom to browse and rate focus stacks")
    groups.add_parser("heatmaps", add_help=False, help="Generate and compare dataset heatmaps")
    args, remaining = parser.parse_known_args(argv)
    if args.group == "bench":
        from .bench import main as command
    elif args.group == "review":
        from .review.server import main as command
    elif args.group == "heatmaps":
        from .heatmaps import main as command
    elif args.group == "synth" and args.action == "generate":
        from .data.generate import main as command
    elif args.group == "synth":
        from .data._migrate_synth import main as command
    else:
        from .data.download import main as command

    try:
        return command(remaining)
    except (OSError, RuntimeError, ValueError) as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 2
