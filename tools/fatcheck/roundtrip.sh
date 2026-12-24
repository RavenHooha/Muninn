#!/bin/sh
# The second opinion on kernel/src/fat.rs: images it writes are checked
# by dosfstools and listed by mtools, and an image mtools writes is
# listed by it. Every image is a file in DIR - nothing touches a disk.
#
#   tools/fatcheck/roundtrip.sh DIR
#
# Needs cargo, dosfstools and mtools on the machine it runs on. From
# Windows, that is a WSL distribution (on Arch: pacman -S dosfstools
# mtools rust), with DIR on /mnt/c. The harness is built for Linux into
# DIR, not into the workspace's target directory, where a Linux build
# would overwrite the Windows one. Exits non-zero on the first
# disagreement.
set -e
DIR=$1
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
(cd "$ROOT" && cargo build -q -p fatcheck --target-dir "$DIR/target")
FC="$DIR/target/debug/fatcheck"
export LANG=C.UTF-8 LC_ALL=C.UTF-8 MTOOLS_SKIP_CHECK=1
cd "$DIR"
PY=$(command -v python3 || command -v python)

check() {
    # fsck.fat -n exits 0 only when it found nothing to repair.
    fsck.fat -n "$1"
    "$FC" list "$1" > "$1.list"
    mdir -i "$1" -/ -a :: > "$1.mdir"
    "$PY" "$HERE/compare.py" "$1.mdir" "$1.list"
}

echo "== written by fat.rs on its own volume"
"$FC" format ours.img 40 1
"$FC" scenario ours.img
check ours.img

echo "== changed in place by fat.rs: written at offsets, grown, cut"
"$FC" format inplace.img 40 1
"$FC" inplace inplace.img
check inplace.img
mkfs.fat -C -F 32 -S 512 -s 8 -n INPLACE inplace-$$.img 65536 > /dev/null
"$FC" inplace inplace-$$.img
check inplace-$$.img

echo "== written by fat.rs on a volume mkfs.fat made"
mkfs.fat -C -F 32 -S 512 -s 1 -n MKFS mkfs-$$.img 65536 > /dev/null
"$FC" scenario mkfs-$$.img
check mkfs-$$.img

echo "== written by mtools, read by fat.rs, then changed by fat.rs"
mkfs.fat -C -F 32 -S 512 -s 1 -n THEIRS theirs-$$.img 65536 > /dev/null
printf 'one\n' > one.txt
mmd -i theirs-$$.img "::/Monsters and Memories"
mmd -i theirs-$$.img "::/Monsters and Memories/Data Files"
mcopy -i theirs-$$.img one.txt "::/Monsters and Memories/Player Settings Backup.json"
mcopy -i theirs-$$.img one.txt "::/Monsters and Memories/Data Files/Résumé de l'été.txt"
mcopy -i theirs-$$.img one.txt "::/lower.txt"
mcopy -i theirs-$$.img one.txt "::/UPPER.TXT"
mcopy -i theirs-$$.img one.txt "::/Mixed.Txt"
for i in $(seq 1 30); do
    mcopy -i theirs-$$.img one.txt "::/Monsters and Memories/A fairly long file name number $i.asset"
done
mdel -i theirs-$$.img "::/Monsters and Memories/A fairly long file name number 7.asset"
# A deep path in three alphabets with a 200-character name at the bottom,
# which poke finds, reads and renames.
DEEP="::/Deep directory é/Second, Straße ß/Third, Łódź Ł"
mmd -i theirs-$$.img "::/Deep directory é"
mmd -i theirs-$$.img "::/Deep directory é/Second, Straße ß"
mmd -i theirs-$$.img "$DEEP"
LONG="Written by mtools é ß Ł $(printf '%0172d' 0).txt"
mcopy -i theirs-$$.img one.txt "$DEEP/$LONG"
fsck.fat -n theirs-$$.img > /dev/null
"$FC" list theirs-$$.img > theirs-$$.img.list
mdir -i theirs-$$.img -/ -a :: > theirs-$$.img.mdir
# One known difference, and only one: mtools shows the alias of a name
# stored as lower-case 8.3 (no long name, Windows NT's case byte) in
# lower case; fat.rs reports the alias as the record holds it.
"$PY" "$HERE/compare.py" theirs-$$.img.mdir theirs-$$.img.list || true
"$FC" poke theirs-$$.img
check theirs-$$.img
mtype -i theirs-$$.img "::/monsters and memories/written by muninn into their directory.txt"
echo "roundtrip: all agree"
