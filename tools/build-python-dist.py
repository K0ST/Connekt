#!/usr/bin/env python3
"""Builds standard PEP-427 pure-Python wheel (.whl) and sdist (.tar.gz) for `clients/python`.

Uses `python3 -m build` when available; otherwise builds standards-compliant `.whl` and
`.tar.gz` archives directly from `pyproject.toml` using only Python stdlib so local
packaging works 100% offline on Python 3.9+.
"""

from __future__ import annotations

import base64
import hashlib
import io
import pathlib
import re
import subprocess
import sys
import tarfile
import zipfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
PY_DIR = ROOT / "clients" / "python"


def parse_pyproject(path: pathlib.Path) -> dict[str, object]:
    text = path.read_text(encoding="utf-8")

    def get_str(key: str, default: str = "") -> str:
        m = re.search(rf'^{re.escape(key)}\s*=\s*"([^"]*)"', text, re.MULTILINE)
        return m.group(1) if m else default

    def get_list(key: str) -> list[str]:
        m = re.search(rf"^{re.escape(key)}\s*=\s*\[([\s\S]*?)\]", text, re.MULTILINE)
        if not m:
            return []
        return re.findall(r'"([^"]+)"', m.group(1))

    return {
        "name": get_str("name", "connekt"),
        "version": get_str("version", "0.1.0"),
        "description": get_str("description"),
        "requires_python": get_str("requires-python", ">=3.9"),
        "keywords": get_list("keywords"),
        "classifiers": get_list("classifiers"),
        "homepage": get_str("Homepage"),
        "repository": get_str("Repository"),
    }


def render_metadata(meta: dict[str, object], readme: str) -> str:
    lines = [
        "Metadata-Version: 2.1",
        f"Name: {meta['name']}",
        f"Version: {meta['version']}",
        f"Summary: {meta['description']}",
        "License: MIT",
        f"Requires-Python: {meta['requires_python']}",
    ]
    if meta["homepage"]:
        lines.append(f"Project-URL: Homepage, {meta['homepage']}")
    if meta["repository"]:
        lines.append(f"Project-URL: Repository, {meta['repository']}")
    if meta["keywords"]:
        lines.append("Keywords: " + ",".join(meta["keywords"]))  # type: ignore[arg-type]
    for clf in meta["classifiers"]:  # type: ignore[union-attr]
        lines.append(f"Classifier: {clf}")
    lines.append("Description-Content-Type: text/markdown")
    lines.append("")
    lines.append(readme)
    return "\n".join(lines)


def build_offline(out_dir: pathlib.Path) -> tuple[pathlib.Path, pathlib.Path]:
    meta = parse_pyproject(PY_DIR / "pyproject.toml")
    name = str(meta["name"])
    version = str(meta["version"])
    dist_name = name.replace("-", "_")
    readme = (PY_DIR / "README.md").read_text(encoding="utf-8")
    license_bytes = (PY_DIR / "LICENSE").read_bytes()
    metadata_bytes = render_metadata(meta, readme).encode("utf-8")

    pkg_files = sorted(
        p for p in (PY_DIR / "connekt").rglob("*.py") if "__pycache__" not in p.parts
    )
    if not pkg_files:
        raise RuntimeError("No Python package files found under clients/python/connekt")

    out_dir.mkdir(parents=True, exist_ok=True)

    # 1. Build standard PEP-427 pure-Python wheel
    whl_path = out_dir / f"{dist_name}-{version}-py3-none-any.whl"
    dist_info = f"{dist_name}-{version}.dist-info"
    wheel_meta = (
        "Wheel-Version: 1.0\n"
        "Generator: connekt-release-local\n"
        "Root-Is-Purelib: true\n"
        "Tag: py3-none-any\n"
    ).encode("utf-8")

    records: list[str] = []

    def add_whl_bytes(zf: zipfile.ZipFile, arcname: str, data: bytes) -> None:
        info = zipfile.ZipInfo(arcname, date_time=(2026, 1, 1, 0, 0, 0))
        info.compress_type = zipfile.ZIP_DEFLATED
        info.external_attr = 0o644 << 16
        zf.writestr(info, data)
        digest = base64.urlsafe_b64encode(hashlib.sha256(data).digest()).rstrip(b"=").decode("ascii")
        records.append(f"{arcname},sha256={digest},{len(data)}")

    with zipfile.ZipFile(whl_path, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        for f in pkg_files:
            rel = f.relative_to(PY_DIR).as_posix()
            add_whl_bytes(zf, rel, f.read_bytes())
        add_whl_bytes(zf, f"{dist_info}/METADATA", metadata_bytes)
        add_whl_bytes(zf, f"{dist_info}/WHEEL", wheel_meta)
        add_whl_bytes(zf, f"{dist_info}/LICENSE", license_bytes)
        add_whl_bytes(zf, f"{dist_info}/top_level.txt", b"connekt\n")
        record_arc = f"{dist_info}/RECORD"
        records.append(f"{record_arc},,")
        info = zipfile.ZipInfo(record_arc, date_time=(2026, 1, 1, 0, 0, 0))
        info.compress_type = zipfile.ZIP_DEFLATED
        info.external_attr = 0o644 << 16
        zf.writestr(info, ("\n".join(records) + "\n").encode("utf-8"))

    # 2. Build standard PEP-625 source distribution (.tar.gz)
    sdist_path = out_dir / f"{dist_name}-{version}.tar.gz"
    sdist_root = f"{dist_name}-{version}"

    def add_tar_bytes(tf: tarfile.TarFile, arcname: str, data: bytes) -> None:
        ti = tarfile.TarInfo(name=arcname)
        ti.size = len(data)
        ti.mtime = 1767225600
        ti.mode = 0o644
        tf.addfile(ti, io.BytesIO(data))

    with tarfile.open(sdist_path, "w:gz") as tf:
        add_tar_bytes(tf, f"{sdist_root}/PKG-INFO", metadata_bytes)
        for root_file in ("pyproject.toml", "README.md", "LICENSE"):
            add_tar_bytes(tf, f"{sdist_root}/{root_file}", (PY_DIR / root_file).read_bytes())
        for f in pkg_files:
            rel = f.relative_to(PY_DIR).as_posix()
            add_tar_bytes(tf, f"{sdist_root}/{rel}", f.read_bytes())

    return whl_path, sdist_path


def main() -> int:
    if len(sys.argv) != 2:
        print(f"Usage: {sys.argv[0]} <output_dir>", file=sys.stderr)
        return 2
    out_dir = pathlib.Path(sys.argv[1]).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)

    # Prefer `python3 -m build` when installed in CI/dev environments.
    has_build = (
        subprocess.run(
            [sys.executable, "-c", "import build"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        ).returncode
        == 0
    )
    if has_build:
        subprocess.run(
            [sys.executable, "-m", "build", "--outdir", str(out_dir), str(PY_DIR)],
            check=True,
        )
        return 0

    whl, sdist = build_offline(out_dir)
    print(f"Built {whl.name} ({whl.stat().st_size} bytes)")
    print(f"Built {sdist.name} ({sdist.stat().st_size} bytes)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
