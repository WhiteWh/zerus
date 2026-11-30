#!/usr/bin/env python3
"""Pack packaging/windows/remote-kit into zerus-remote-kit-windows.zip.

The fork release attaches the zip beside the Windows build
(packaging/windows/remote-kit/README.md). Entries use forward slashes and a
fixed timestamp, so the same sources give the same bytes.
"""
import argparse
import pathlib
import sys
import zipfile

ROOT = pathlib.Path(__file__).resolve().parent.parent
KIT = ROOT / "packaging" / "windows" / "remote-kit"
TOP = "zerus-remote-kit-windows/"
REQUIRED = (
    "README.md",
    "1-managing-pc/MAKE-PACKAGE.cmd",
    "1-managing-pc/make-package.ps1",
    "1-managing-pc/CONNECT.cmd",
    "1-managing-pc/connect.ps1",
    "1-managing-pc/README.md",
    "2-managed-pc/INSTALL.cmd",
    "2-managed-pc/installer.ps1",
    "2-managed-pc/broker.ps1",
    "2-managed-pc/README.md",
)


def files(kit: pathlib.Path) -> list[str]:
    found = sorted(p.relative_to(kit).as_posix() for p in kit.rglob("*") if p.is_file())
    missing = [name for name in REQUIRED if name not in found]
    if missing:
        raise SystemExit(f"remote kit is missing {', '.join(missing)}")
    extra = [name for name in found if name not in REQUIRED]
    if extra:
        raise SystemExit(f"remote kit has unexpected files: {', '.join(extra)}")
    return found


def pack(kit: pathlib.Path, out: pathlib.Path) -> None:
    out.parent.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as archive:
        for name in files(kit):
            info = zipfile.ZipInfo(TOP + name, date_time=(2026, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = 0o644 << 16
            archive.writestr(info, (kit / name).read_bytes())


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", default="artifacts/zerus-remote-kit-windows.zip")
    args = parser.parse_args()
    pack(KIT, pathlib.Path(args.out))
    print(args.out)
    return 0


if __name__ == "__main__":
    sys.exit(main())
