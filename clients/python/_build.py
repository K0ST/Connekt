"""Build a platform wheel with the Hub executable, using only Python 3.9+."""

from __future__ import annotations

import base64
import hashlib
import pathlib
import re
import struct
import zipfile

PY_DIR = pathlib.Path(__file__).resolve().parent
ROOT = PY_DIR.parents[1]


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
        "name": get_str("name"),
        "version": get_str("version"),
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


def _platform(binary: bytes) -> tuple[str, str]:
    """Read the architecture and minimum OS version from the packaged executable."""
    if binary.startswith(b"\xcf\xfa\xed\xfe"):
        # 64-bit Mach-O. Rust may use either of the macOS deployment target commands.
        cpu = struct.unpack_from("<I", binary, 4)[0]
        key, arch = {0x100000C: ("darwin-arm64", "arm64"),
                     0x1000007: ("darwin-x64", "x86_64")}[cpu]
        offset = 32
        for _ in range(struct.unpack_from("<I", binary, 16)[0]):
            cmd, size = struct.unpack_from("<II", binary, offset)
            if cmd in (0x24, 0x32):  # LC_VERSION_MIN_MACOSX or LC_BUILD_VERSION
                if cmd == 0x32 and struct.unpack_from("<I", binary, offset + 8)[0] != 1:
                    raise ValueError("Expected a macOS executable")
                version = struct.unpack_from("<I", binary, offset + (8 if cmd == 0x24 else 12))[0]
                major, minor = version >> 16, (version >> 8) & 255
                # pip uses major-only compatibility tags starting with macOS 11.
                if major >= 11 and minor:
                    major, minor = major + 1, 0
                return key, f"macosx_{major}_{minor}_{arch}"
            if size < 8:
                break
            offset += size
    if binary.startswith(b"\x7fELF\x02\x01") and binary[18:20] == b"\x3e\x00":
        # A build on a newer Linux runner must never advertise an older glibc.
        versions = re.findall(rb"GLIBC_2\.(\d+)", binary)
        if versions:
            return "linux-x64", f"manylinux_2_{max(map(int, versions))}_x86_64"
    if binary.startswith(b"MZ"):
        pe = struct.unpack_from("<I", binary, 0x3C)[0]
        if binary[pe:pe + 6] == b"PE\x00\x00\x64\x86":
            return "win32-x64", "win_amd64"
    raise ValueError("Expected a macOS, glibc Linux x64 or Windows x64 Headless Hub")


def package(out: pathlib.Path, binary: bytes, expected_target: str = "") -> str:
    target, platform = _platform(binary)
    if expected_target and target != expected_target:
        raise ValueError(f"Expected {expected_target} Hub, found {target}")
    meta = parse_pyproject(PY_DIR / "pyproject.toml")
    version = (ROOT / "VERSION").read_text().strip()
    if meta["name"] != "connekt-hub" or meta["version"] != version:
        raise ValueError(f"Expected connekt-hub {version} in pyproject.toml")
    dist = f"connekt_hub-{version}"
    dist_info = f"{dist}.dist-info"
    tag = f"py3-none-{platform}"
    filename = f"{dist}-{tag}.whl"
    executable = "connekt-hub-headless" + (".exe" if target == "win32-x64" else "")
    readme = (PY_DIR / "README.md").read_text(encoding="utf-8")
    out.mkdir(parents=True, exist_ok=True)
    records = []
    with zipfile.ZipFile(out / filename, "w") as zf:
        def add(path: str, data: bytes, mode: int = 0o644) -> None:
            info = zipfile.ZipInfo(path, date_time=(2026, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            info.create_system = 3
            info.external_attr = (0o100000 | mode) << 16
            zf.writestr(info, data)
            digest = base64.urlsafe_b64encode(hashlib.sha256(data).digest()).rstrip(b"=").decode("ascii")
            records.append(f"{path},sha256={digest},{len(data)}")

        for path in sorted((PY_DIR / "connekt_hub").glob("*.py")):
            add(path.relative_to(PY_DIR).as_posix(), path.read_bytes())
        add(f"connekt_hub/bin/{executable}", binary, mode=0o755)
        add(f"{dist_info}/METADATA", render_metadata(meta, readme).encode())
        add(f"{dist_info}/WHEEL", (
            "Wheel-Version: 1.0\n"
            "Generator: connekt-hub\n"
            "Root-Is-Purelib: false\n"
            f"Tag: {tag}\n"
        ).encode())
        for notice in ("LICENSE", "THIRD_PARTY_NOTICES.md"):
            add(f"{dist_info}/{notice}", (ROOT / notice).read_bytes())
        record = f"{dist_info}/RECORD"
        add(record, ("\n".join(records) + f"\n{record},,\n").encode())
    return filename


def build_wheel(wheel_directory, config_settings=None, metadata_directory=None):
    """Support local pip builds without producing an unusable universal wheel."""
    headless = (config_settings or {}).get("headless")
    if not headless:
        raise ValueError("Source builds need --config-settings=headless=/path/to/connekt-hub-headless")
    return package(pathlib.Path(wheel_directory), pathlib.Path(headless).read_bytes())
