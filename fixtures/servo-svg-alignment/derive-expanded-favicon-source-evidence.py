#!/usr/bin/env python3
"""Replay the expanded favicon formats against the reviewed v4 sources."""

import argparse
from importlib.util import module_from_spec, spec_from_file_location
import json
from pathlib import Path
import subprocess
import sys


FIXTURE = Path(__file__).resolve().parent
V4_SOURCE_EVIDENCE_SHA256 = "c81aa1e0dcb4df4326a9479cacfe74f7e9574527695dfaf4ef21d42728d12674"
PATCH_SHA256 = "315a77ee6509e2dca54e5cc63d0eee1d43bfaf8d04c13f1cad4c8cc7db962d19"
REPLAYED = {
    "servo-0.8.0",
    "servo-net-0.8.0",

    "servo-constellation-0.8.0",
    "servo-constellation-traits-0.8.0",
    "servo-script-0.8.0",
}

SPEC = spec_from_file_location("scoped_favicon_sources", FIXTURE / "derive-scoped-favicon-source-evidence.py")
SCOPED_FAVICON = module_from_spec(SPEC)
SPEC.loader.exec_module(SCOPED_FAVICON)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--v4-stage", type=Path, required=True)
    parser.add_argument("--candidate", type=Path)
    parser.add_argument("--apply", action="store_true")
    args = parser.parse_args()
    if args.apply and args.candidate is None:
        parser.error("--apply requires --candidate")
    try:
        evidence = SCOPED_FAVICON.replay_overlay(
            args.v4_stage, V4_SOURCE_EVIDENCE_SHA256, FIXTURE / "expanded-favicon.patch",
            PATCH_SHA256, REPLAYED, candidate=args.candidate, apply=args.apply,
        )
    except (OSError, ValueError, KeyError, TypeError, subprocess.CalledProcessError) as error:
        print(f"Expanded favicon source evidence failed: {error}", file=sys.stderr)
        return 1
    print(json.dumps(evidence, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    sys.exit(main())
