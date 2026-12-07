#!/usr/bin/env python3
"""Create the streaming SlotBound Android asset pack (no external packages)."""
import argparse
import struct
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
MAGIC = b"SBPK1\0\0\0"


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--version", required=True)
    args = parser.parse_args()
    version = args.version.encode("ascii")[:40].ljust(40, b" ")
    files = []
    for source_root, archive_root in ((ROOT / "game", "game"), (ROOT / "engine" / "lua", "lua")):
        for path in sorted(p for p in source_root.rglob("*") if p.is_file()):
            rel = (Path(archive_root) / path.relative_to(source_root)).as_posix()
            encoded = rel.encode("utf-8")
            if len(encoded) > 4096:
                raise SystemExit(f"Path too long: {rel}")
            files.append((encoded, path))
    args.output.parent.mkdir(parents=True, exist_ok=True)
    total = 0
    with args.output.open("wb") as out:
        out.write(MAGIC)
        out.write(version)
        for name, path in files:
            size = path.stat().st_size
            # Match unpack_embedded_game(): path length, path bytes, then file size.
            out.write(struct.pack("<I", len(name)))
            out.write(name)
            out.write(struct.pack("<Q", size))
            with path.open("rb") as src:
                while chunk := src.read(1024 * 1024):
                    out.write(chunk)
                    total += len(chunk)
        out.write(struct.pack("<I", 0))
    print(f"Packaged {len(files)} files ({total:,} payload bytes) -> {args.output}")


if __name__ == "__main__":
    main()
