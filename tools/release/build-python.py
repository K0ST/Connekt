#!/usr/bin/env python3
"""Package the Python Hub SDK with the same executables as the Headless Hub release."""

import argparse
from pathlib import Path
import sys

from npm_packages import TARGETS, archive_binary

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "clients/python"))
from _build import package  # noqa: E402


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out", type=Path)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--headless", type=Path, help="One locally built Headless Hub")
    source.add_argument("--archives", type=Path, help="Directory with all four Headless Hub archives")
    args = parser.parse_args()
    if args.headless:
        print(package(args.out, args.headless.read_bytes()))
        return
    for target in TARGETS:
        binary = "connekt-hub-headless" + (".exe" if target == "win32-x64" else "")
        print(package(args.out, archive_binary(args.archives, target, binary), target))


if __name__ == "__main__":
    main()
