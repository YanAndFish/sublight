"""What script/sublight/release and script/sublight/check_release have in common."""

from __future__ import annotations

import os
from pathlib import Path

MACH_O_MAGICS = {
    bytes.fromhex(magic)
    for magic in ("feedface", "cefaedfe", "feedfacf", "cffaedfe", "cafebabe", "cafebabf")
}


def files_in(app):
    for folder, _, names in os.walk(app):
        for path in (Path(folder, name) for name in sorted(names)):
            if path.is_file() and not path.is_symlink():
                yield path


def is_mach_o(path):
    with path.open("rb") as file:
        return file.read(4) in MACH_O_MAGICS
