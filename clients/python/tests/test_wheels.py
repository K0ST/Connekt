"""Exercise the four release archive formats without cross-compiling a Hub."""

import io
from pathlib import Path
import struct
import subprocess
import sys
import tarfile
import tempfile
import unittest
import zipfile

import _build

ROOT = Path(__file__).resolve().parents[3]
VERSION = (ROOT / "VERSION").read_text().strip()


def mac(cpu, command):
    return struct.pack("<8I", 0xFEEDFACF, cpu, 0, 2, 1, len(command), 0, 0) + command


# Minimal headers only. Executables for integration tests come from the Rust build.
FIXTURES = {
    "aarch64-apple-darwin": (
        "macosx_11_0_arm64", mac(0x100000C, struct.pack("<4I", 0x32, 16, 1, 11 << 16)),
    ),
    "x86_64-apple-darwin": (
        "macosx_10_12_x86_64", mac(0x1000007, struct.pack("<4I", 0x24, 16, 0x0A0C00, 0)),
    ),
    "x86_64-unknown-linux-gnu": (
        "manylinux_2_39_x86_64", b"\x7fELF\x02\x01" + bytes(12) + b"\x3e\0GLIBC_2.9\0GLIBC_2.39\0",
    ),
    "x86_64-pc-windows-msvc": (
        "win_amd64", b"MZ" + bytes(58) + struct.pack("<I", 64) + b"PE\0\0\x64\x86",
    ),
}


class WheelTest(unittest.TestCase):
    def test_build_all_archives(self):
        with tempfile.TemporaryDirectory() as temp:
            base = Path(temp)
            out = base / "wheels"
            for triple, (tag, binary) in FIXTURES.items():
                stem = base / f"connekt-hub-headless-v{VERSION}-{triple}"
                if tag == "win_amd64":
                    with zipfile.ZipFile(f"{stem}.zip", "w") as zf:
                        zf.writestr("connekt-hub-headless.exe", binary)
                else:
                    with tarfile.open(f"{stem}.tar.gz", "w:gz") as tf:
                        entry = tarfile.TarInfo("./connekt-hub-headless")
                        entry.size = len(binary)
                        tf.addfile(entry, io.BytesIO(binary))

            subprocess.run([
                sys.executable, "-B", ROOT / "tools/release/build-python.py", out, "--archives", base,
            ], check=True, capture_output=True)
            self.assertEqual(len(list(out.iterdir())), 4)
            dist = f"connekt_hub-{VERSION}"
            for tag, binary in FIXTURES.values():
                with zipfile.ZipFile(out / f"{dist}-py3-none-{tag}.whl") as zf:
                    info = f"{dist}.dist-info"
                    executable = "connekt_hub/bin/connekt-hub-headless" + (".exe" if tag == "win_amd64" else "")
                    self.assertEqual(zf.read(executable), binary)
                    self.assertTrue((zf.getinfo(executable).external_attr >> 16) & 0o111)
                    self.assertIn(f"Tag: py3-none-{tag}", zf.read(f"{info}/WHEEL").decode())
                    self.assertIn(b"Name: connekt-hub\n", zf.read(f"{info}/METADATA"))
                    self.assertIn(f"{info}/THIRD_PARTY_NOTICES.md", zf.namelist())
                    self.assertIn(f"{info}/LICENSE", zf.namelist())
                    self.assertIn("connekt_hub/__init__.py", zf.namelist())
                    self.assertIn("connekt_hub/_files.py", zf.namelist())
                    self.assertIn(f"{executable},sha256=", zf.read(f"{info}/RECORD").decode())

    def test_incomplete_or_mislabeled_packages_fail(self):
        with tempfile.TemporaryDirectory() as temp:
            with self.assertRaisesRegex(ValueError, "headless"):
                _build.build_wheel(temp)
            with self.assertRaisesRegex(ValueError, "Headless Hub"):
                _build.package(Path(temp), b"broken")
            with self.assertRaisesRegex(ValueError, "Expected linux-x64"):
                _build.package(Path(temp), FIXTURES["aarch64-apple-darwin"][1], "linux-x64")
            self.assertEqual(list(Path(temp).iterdir()), [])
