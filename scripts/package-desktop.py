#!/usr/bin/env python3
"""Build the desktop companion with reproducible metadata and launcher modes."""

import sys
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo


def package(output):
    root = Path(__file__).resolve().parents[1]
    files = {
        "MihoTerm.command": "packaging/MihoTerm.command",
        "MihoTerm.cmd": "packaging/MihoTerm.cmd",
        "mihoterm-share": "packaging/mihoterm-share",
        "README.md": "docs/network.md",
        "LICENSE": "LICENSE",
    }
    with ZipFile(output, "w") as archive:
        for name, source in files.items():
            data = (root / source).read_bytes().replace(b"\r\n", b"\n")
            if name.endswith(".cmd"):
                data = data.replace(b"\n", b"\r\n")
            entry = ZipInfo("MihoTerm-Desktop/" + name)
            entry.create_system = 3
            mode = 0o755 if name in ("MihoTerm.command", "mihoterm-share") else 0o644
            entry.external_attr = (0o100000 | mode) << 16
            archive.writestr(entry, data, compress_type=ZIP_DEFLATED)


if __name__ == "__main__":
    package(Path(sys.argv[1]))
