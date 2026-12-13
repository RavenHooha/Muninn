"""Pulls the verdict back out of the last sectors of a disk image."""
import io, sys
PATH = sys.argv[1] if len(sys.argv) > 1 else "target/heka-disk.img"
SECTOR = 512
d = io.open(PATH, "rb")
d.seek(-8 * SECTOR, io.SEEK_END)
raw = d.read(8 * SECTOR).split(b"\0", 1)[0]
sys.stdout.write(raw.decode("utf-8", "replace") or "(nothing saved there)\n")
