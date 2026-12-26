"""Write an externally verified database volume ID once, outside the runtime."""
import argparse
import os
from pathlib import Path
from uuid import UUID


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("volume_id", type=UUID)
    parser.add_argument("--verified-existing", action="store_true",
                        help="only after comparing the existing volume to the database")
    args = parser.parse_args()
    root = args.root
    if root != root.resolve(strict=True) or not root.is_dir() or root.stat().st_mode & 0o077:
        parser.error("expected a private directory at its canonical absolute path")
    marker = root / ".demeter-volume"
    value = str(args.volume_id) + "\n"
    if marker.is_symlink():
        parser.error("the volume marker must not be a symlink")
    if marker.exists():
        if not marker.is_file() or marker.read_text() != value:
            parser.error("existing marker does not match this database")
        return
    if not args.verified_existing and any(root.iterdir()):
        parser.error("verify all existing objects against the database first")
    os.umask(0o077)
    with marker.open("x", encoding="ascii") as file:
        file.write(value)
        file.flush()
        os.fsync(file.fileno())
    directory = os.open(root, os.O_DIRECTORY | os.O_RDONLY)
    try:
        os.fsync(directory)
    finally:
        os.close(directory)


if __name__ == "__main__":
    main()
