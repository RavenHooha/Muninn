# exFAT - read/write driver (design, 2026-12-22)

Design only. No code exists yet. Written against the Microsoft exFAT
specification (Revision 1.00, the 2019 public release at
learn.microsoft.com/windows/win32/fileio/exfat-specification) - section
numbers below ("spec 3.1.13") refer to it. The VFS it plugs into is being
designed at the same time in `design/VFS.md`; the trait assumed here is
spelled out in "Assumed VFS contract" and should be reconciled with that
document once both exist.

## Why exFAT

FAT32 stops a file at 4 GiB - 1 and Windows will not format a volume over
32 GB as FAT32. The concrete job: an 11 GB Unity game install with files
up to ~2 GB is copied onto a stick and run from it, and the same stick
works in Windows, macOS and Linux. exFAT is the format every one of those
writes to removable media by default; it is FAT's design (a cluster heap,
a table of next-cluster links) with three changes that matter here:

1. A **bitmap** says which clusters are free, so the FAT is only consulted
   for files that are fragmented.
2. A file can be marked **NoFatChain**: one contiguous run, located by
   first cluster and length, with no table entries at all. A 2 GB file
   copied onto an empty stick is one run, and reading byte N of it is one
   multiplication.
3. Directory entries are **sets** of 32-byte records with a checksum,
   holding 64-bit sizes, UTF-16 names up to 255 units, and timestamps with
   a UTC offset.

It has no journal, no indexed directories and no permissions. Those are
the weaknesses the design has to cover.

---

## Format summary

### Volume layout (spec 2, Table 3)

| Sectors | What |
|---|---|
| 0 | Main Boot Sector |
| 1-8 | Main Extended Boot Sectors (each ends in `AA550000h`) |
| 9 | Main OEM Parameters (ten 48-byte GUID-tagged records) |
| 10 | Reserved |
| 11 | Main Boot Checksum (one u32 repeated across the sector) |
| 12-23 | Backup Boot Region, same shape |
| 24..FatOffset | alignment, undefined |
| FatOffset | FAT (one, or two on TexFAT) |
| ClusterHeapOffset | the cluster heap: bitmap, upcase table, root dir, files |

### Main Boot Sector (spec 3.1, Table 4) - every field we read, and its check

| Off | Size | Field | Mount-time check |
|---|---|---|---|
| 0 | 3 | JumpBoot | `EB 76 90` |
| 3 | 8 | FileSystemName | `"EXFAT   "` exactly |
| 11 | 53 | MustBeZero | all zero (this is what tells exFAT from NTFS, which shares MBR type 07h, and from FAT, whose BPB lives here) |
| 64 | 8 | PartitionOffset | informational; ignored |
| 72 | 8 | VolumeLength | >= 2^20 / sector size; <= partition length |
| 80 | 4 | FatOffset | >= 24; FatOffset + FatLength*NumberOfFats <= ClusterHeapOffset |
| 84 | 4 | FatLength | >= ceil((ClusterCount+2)*4 / BytesPerSector) |
| 88 | 4 | ClusterHeapOffset | heap + ClusterCount*SectorsPerCluster <= VolumeLength |
| 92 | 4 | ClusterCount | <= 2^32 - 11, and consistent with the above |
| 96 | 4 | FirstClusterOfRootDirectory | 2 ..= ClusterCount+1 |
| 100 | 4 | VolumeSerialNumber | reported as the volume id |
| 104 | 2 | FileSystemRevision | major must be 1; any minor (spec 8.2) |
| 106 | 2 | VolumeFlags | bit0 ActiveFat, bit1 VolumeDirty, bit2 MediaFailure, bit3 ClearToZero |
| 108 | 1 | BytesPerSectorShift | 9..=12; and must equal the device block size, or be a multiple of it |
| 109 | 1 | SectorsPerClusterShift | 0..=25 - BytesPerSectorShift (cluster <= 32 MiB) |
| 110 | 1 | NumberOfFats | 1, or 2 (TexFAT - see below) |
| 112 | 1 | PercentInUse | 0..=100 or FFh |
| 510 | 2 | BootSignature | `AA55h` |

All arithmetic in these checks is done in u64 with `checked_*`; a field
whose product overflows is a refusal, not a wrap.

### Boot checksum (spec 3.4, Figure 1)

A rotate-right-and-add u32 over the first 11 sectors of the region,
**skipping bytes 106, 107 and 112** (VolumeFlags and PercentInUse), so
that flipping the dirty bit or updating the fill percentage never needs
the checksum rewritten. Sector 11 holds the result repeated. The spec
says to verify before using any boot-region field. The same algorithm,
unskipped, checks the upcase table (spec 7.2.2); a u16 variant over an
entry set (skipping the SetChecksum field, bytes 2-3) checks each
directory entry set (spec 6.3.3); and a u16 variant over the up-cased
name's bytes is the NameHash (spec 7.6.4). One generic rotate-add
function with a skip predicate serves all four.

### FAT (spec 4.1)

u32 per cluster. Entry 0 is `F8FFFFFFh`-ish media, entry 1 is
`FFFFFFFFh`. For clusters 2..ClusterCount+1: a next-cluster number,
`FFFFFFF7h` bad, `FFFFFFFFh` end of chain. **The FAT is only meaningful
for chains whose owning entry has NoFatChain = 0.** For NoFatChain files
the FAT entries are undefined (Windows leaves whatever was there) and must
not be read. A chain must not point backwards to a cluster earlier in the
same chain (spec 4.1.3) - we enforce that with a visited bound, not by
trusting it.

### Critical root entries

The root directory is always a FAT chain. It contains, as primary entries:

| Type byte | Entry | Count | We need |
|---|---|---|---|
| `81h` | Allocation Bitmap (spec 7.1) | = NumberOfFats | FirstCluster, DataLength >= ceil(ClusterCount/8); BitmapFlags bit0 picks first/second |
| `82h` | Up-case Table (spec 7.2) | 1 | TableChecksum, FirstCluster, DataLength |
| `83h` | Volume Label (spec 7.3) | 0-1 | CharacterCount <= 11, UTF-16 label |
| `A0h` | Volume GUID (spec 7.5) | 0-1 | benign; preserved |
| `85h` | File (spec 7.4) | any | the files |

An unrecognised **critical primary** entry in the root makes the volume
invalid (spec 8.2 rule 1) - refuse to mount, say why.

### Entry type byte (spec 6.2, Table 15)

Bits 0-4 TypeCode, bit 5 TypeImportance (0 critical / 1 benign), bit 6
TypeCategory (0 primary / 1 secondary), bit 7 InUse. `00h` is end of
directory (everything after is also end), `01h-7Fh` a deleted/unused slot,
`80h` invalid.

### A file's entry set (spec 7.4, 7.6, 7.7)

```
File (85h)            SecondaryCount (2..=18 for us), SetChecksum,
                      FileAttributes (RO, Hidden, System, Directory, Archive),
                      Create/Modified/Accessed Timestamp (u32 each),
                      Create/Modified 10msIncrement (0..199),
                      Create/Modified/Accessed UtcOffset
Stream Extension (C0h) GeneralSecondaryFlags (bit0 AllocationPossible=1,
                      bit1 NoFatChain), NameLength (1..255), NameHash,
                      ValidDataLength (u64), FirstCluster, DataLength (u64)
File Name (C1h) x ceil(NameLength/15)
                      30 bytes of UTF-16 each
[Vendor Extension E0h / Vendor Allocation E1h / unknown benign secondaries]
```

Invariants we check per set before trusting any of it:

- SetChecksum matches over (SecondaryCount+1)*32 bytes.
- Entry 1 is a Stream Extension; entries 2..2+ceil(NameLength/15) are
  File Name entries; nothing critical we don't know follows (an unknown
  **critical secondary** makes the set "unrecognised": listable, deletable,
  never opened or modified - spec 8.2 rule 3).
- NameHash equals the hash we compute from the up-cased name. Mismatch is
  corruption (the name or the hash is wrong), not a lookup miss.
- Name contains none of the invalid characters (Table 35: U+0000-001F,
  `" * / : < > ? \ |`) and is not `.`/`..`.
- ValidDataLength <= DataLength; for directories VDL == DataLength and
  DataLength <= 256 MiB (spec 7.6.5, 9.5) and a multiple of cluster size.
- FirstCluster == 0 iff DataLength == 0; otherwise in 2..=ClusterCount+1.
- NoFatChain => ceil(DataLength / cluster) clusters starting at
  FirstCluster all lie inside the heap.

### Timestamps (spec 7.4.8-7.4.10)

`u32`: bits 0-4 DoubleSeconds (0-29), 5-10 Minute, 11-15 Hour, 16-20 Day,
21-24 Month, 25-31 Year since 1980 (to 2107). A 10msIncrement byte
(0..199) adds 0-1990 ms - it carries the odd second as well as
centiseconds. UtcOffset byte: bits 0-6 a signed count of 15-minute steps
(-64..63, i.e. UTC-16:00..UTC+15:45), bit 7 OffsetValid.

- **Reading:** OffsetValid=1 -> local time minus offset = UTC, exact.
  OffsetValid=0 -> the spec says treat it as "the current local time
  zone"; we use the system's configured zone (UTC until Muninn has one).
  Out-of-range fields (month 13, day 31 in February) are clamped for
  display and counted, never trusted for arithmetic that could panic.
- **Writing:** we know UTC (the RTC). If a system time zone is configured
  and is a multiple of 15 minutes, write local time and its offset with
  OffsetValid=1; otherwise write UTC with offset `00h` and OffsetValid=1
  (spec 7.4.10.1 case 2). Either way Windows, macOS and Linux all display
  the right instant. Never write OffsetValid=0.
- **Access time** is **not** updated on read (the spec says "should"); it
  is set on create and on modification, the two "shall" cases. Updating
  it on every read means a metadata write to flash for every file opened,
  which is the cost Windows also declines to pay on removable media by
  default.

### TexFAT and NumberOfFats = 2

TexFAT (spec 1.5) is the Windows CE transactional variant: two FATs, two
bitmaps, ActiveFat switching between them, plus padding/security entries
we don't have the spec for. Desktop Windows does not create it. Policy:
NumberOfFats = 2 mounts **read-only**, reading the FAT and bitmap that
ActiveFat names. TexFAT Padding entries (benign primary, type code 1) are
never moved (spec 7.10), which read-only guarantees.

### Flags

- **VolumeDirty** - see Crash behaviour.
- **ClearToZero** (bit 3) - cleared before our first modification of
  anything, as spec 3.1.13.4 requires.
- **MediaFailure** - if set at mount, mount read-write but report it to
  the user ("this stick has reported failed writes before"); we set it
  ourselves when the device fails a write.
- **PercentInUse** - rewritten at clean unmount (excluded from the
  checksum, so it is a one-sector write of sector 0) or set to FFh while
  mounted dirty.

---

## Assumed VFS contract

The current `vfs.rs` reads a whole file into memory at `open`. That is
fatal here: a 2 GB asset file is not going into RAM to read 4 KB of it,
and an 11 GB copy is not one `create(name, &data)` call. The exFAT driver
therefore assumes the new VFS gives drivers an inode-ish interface with
ranged I/O. Plausible shape (names to be reconciled with `design/VFS.md`):

```rust
pub trait FileSystem: Send + Sync {
    fn caps(&self) -> Caps;                 // READ_ONLY, CASE_INSENSITIVE,
                                            // CASE_PRESERVING, NO_PERMISSIONS,
                                            // NO_HARDLINKS, NO_SYMLINKS,
                                            // MAX_FILE_SIZE, MAX_NAME=255,
                                            // PREALLOCATE, NAMED_STREAMS (no)
    fn root(&self) -> NodeId;
    fn lookup(&self, dir: NodeId, name: &str) -> Result<NodeId>;
    fn readdir(&self, dir: NodeId, cookie: u64, out: &mut dyn DirSink) -> Result<u64>;
    fn stat(&self, node: NodeId) -> Result<Stat>;
    fn read(&self, node: NodeId, off: u64, buf: &mut [u8]) -> Result<usize>;
    fn write(&self, node: NodeId, off: u64, buf: &[u8]) -> Result<usize>;
    fn truncate(&self, node: NodeId, len: u64) -> Result<()>;
    fn preallocate(&self, node: NodeId, len: u64) -> Result<()>;   // fallocate hint
    fn create(&self, dir: NodeId, name: &str, kind: Kind) -> Result<NodeId>;
    fn unlink(&self, dir: NodeId, name: &str) -> Result<()>;
    fn rename(&self, from_dir: NodeId, from: &str, to_dir: NodeId, to: &str) -> Result<()>;
    fn set_times(&self, node: NodeId, t: Times) -> Result<()>;
    fn set_attrs(&self, node: NodeId, a: DosAttrs) -> Result<()>;
    fn sync(&self, node: Option<NodeId>) -> Result<()>;
    fn unmount(&self) -> Result<()>;        // clean: flush, clear VolumeDirty
}
```

Assumptions, each a question for the VFS design:

1. **NodeId** is a driver-chosen u64. For exFAT, which has no inode
   numbers, it is `(directory first cluster, byte offset of the File
   entry within that directory)` packed, with an in-memory table mapping
   it to an open-node record. A rename that moves the set gives the node a
   new location; the open-node table is updated in place so open handles
   survive (exFAT has no hard links, so one location per node).
2. A **block layer** below the driver: `Blocks` as in `fat.rs`, extended
   with `read_many`/`write_many` that actually issue multi-block commands
   on both NVMe (PRP lists) and USB (more than the current 64 KiB data
   page per command), plus `flush()` (SCSI SYNCHRONIZE CACHE(10) `35h`,
   NVMe Flush). Today's `nvme::Shim::read` copies one block per call and
   `msc` has no cache-flush command; both need fixing for this driver to be
   fast or safe, independent of exFAT.
3. A **partition layer** that hands the driver a sub-range of a disk: MBR
   type `07h` (shared with NTFS - the MustBeZero check disambiguates) and
   GPT Basic Data `EBD0A0A2-B9E5-4433-87C0-68B6B72699C7` (spec 10.2).
   `fat.rs` parses MBR only today; GPT is needed for sticks formatted by
   macOS or by Windows on large media.
4. The VFS owns name parsing (`/` and `\`), the dentry cache, handle
   tables and locking; the driver gets one name component at a time and a
   per-mount lock (or finer, see Caching).
5. Errors are an enum (`NotFound`, `Exists`, `NotEmpty`, `NoSpace`,
   `ReadOnly`, `Corrupt(&'static str)`, `Io`, `NameInvalid`,
   `TooBig`), not `Option`. Today's `Option`/`bool` returns lose the reason,
   and "nothing the user has to repair by hand" needs the reason to reach
   the screen.

---

## Data structures

```rust
struct ExFat {
    dev: BlockRange,             // partition-relative block access
    geo: Geometry,               // shifts, offsets, counts - validated once
    flags: Mutex<VolumeState>,   // dirty-at-mount, dirty-now, read_only, reason
    upcase: Box<[u16; 65536]>,   // expanded, 128 KiB; BMP only
    bitmap: Mutex<Bitmap>,       // whole bitmap in RAM + free-extent index
    fat: FatCache,               // sector cache over the FAT, write-through
    dirs: Mutex<DirCache>,       // per-directory name index (see Caching)
    nodes: Mutex<NodeTable>,     // open nodes: location, set copy, extents
    meta: BlockCache,            // small LRU of directory/FAT sectors
}

struct Geometry {
    sector_shift: u8, cluster_shift: u8,      // cluster = 1 << (s+c)
    fat_offset: u64, fat_len: u64, heap: u64, cluster_count: u32,
    root: u32, active_fat: u8, serial: u32,
}

/// One file's entry set, parsed and validated, plus where it lives.
struct EntrySet {
    dir: u32,                 // directory's first cluster
    at: u64,                  // byte offset of the File entry in the dir stream
    raw: [[u8; 32]; 19],      // up to 1 + 18 secondaries we understand
    count: u8,
    attrs: u16, times: [Stamp; 3],
    no_fat_chain: bool, first: u32, valid: u64, len: u64,
    name: String,             // UTF-8 for the VFS; UTF-16 kept for writes
    name16: Vec<u16>,
}

/// A file's clusters as runs - one run for NoFatChain, few for most chains.
struct Extents(Vec<Run>);     // Run { file_cluster: u32, disk_cluster: u32, len: u32 }

struct Bitmap {
    bits: Vec<u64>,                        // ClusterCount bits
    free_by_start: BTreeMap<u32, u32>,     // start -> len, every free run
    free_by_len: BTreeSet<(u32, u32)>,     // (len, start), for best fit
    reserved: Vec<Run>,                    // in-memory reservations, not on disk yet
    dirty_words: BitSet,                   // which bitmap sectors need writing
}
```

Memory: a 256 GB stick with 128 KiB clusters is 2 M clusters = 256 KiB of
bitmap; a 2 TB disk at 128 KiB is 2 MiB. The extent index is proportional
to fragmentation, typically a few hundred runs. Fine at any size Muninn
will see; capped (see Security) for hostile images.

---

## Algorithms

### Mount

1. Partition layer yields a range. Read sector 0. If bytes 3..11 are
   `"-FVE-FS-"` this is **BitLocker To Go**: refuse with "This drive is
   BitLocker-encrypted. Unlock it on Windows, or copy the files off
   there." Not "unrecognised".
2. Check every Main Boot Sector field in the table above.
3. Read sectors 0..12, verify the boot checksum against sector 11 and the
   extended-boot-sector signatures. If the main region fails, read and
   verify 12..24 (the backup). Backup good, main bad -> mount **read-only**
   from the backup and report "boot sector damaged, mounted read-only;
   Repair available" (repair = copy backup over main, an explicit action
   in milestone 6 - see Priorities/Ease of use for why this one is not
   automatic). Both bad -> refuse.
4. Read the root directory chain (bounded, see Security), find the bitmap,
   upcase and label entries; refuse on unknown critical primaries.
5. Load the upcase table: decompress (an `FFFFh, n` pair means "the next n
   code points map to themselves", spec 7.2.5) into the 64 Ki array
   (initialised to identity), verify TableChecksum over the **on-disk**
   bytes, and verify the 128 mandatory ASCII mappings. Bad checksum ->
   read-only (lookups might be wrong, so writes might create duplicates).
6. Load the bitmap into RAM; build the free-extent index (one pass).
7. VolumeDirty, MediaFailure, NumberOfFats, ClearToZero -> decide
   read-only/read-write (see Crash behaviour).
8. Register with the VFS with `Caps`.

### Lookup (`lookup(dir, name)`)

1. Up-case `name` (UTF-8 -> UTF-16 -> table), reject invalid names
   early, compute NameHash.
2. Ask the directory's name index (Caching). Hit -> candidate offsets
   with that hash; for each, read the set (usually in the block cache),
   compare up-cased names in full (the spec requires the full compare:
   the hash proves a mismatch, never a match). Miss with a complete index
   -> `NotFound` without touching the disk.
3. Index not built -> scan the directory once, building it as a side
   effect, then answer.

### Directory scan

Iterate 32-byte slots over the directory's clusters (chain or contiguous).
State machine: expect primary; for a File entry read SecondaryCount more
slots (which may cross a cluster boundary - the iterator handles that),
validate the set, yield it. Unused slots (`01h-7Fh`) are recorded as free
runs for later creation. `00h` ends the scan. A set that fails validation
is yielded as `Corrupt` to the check machinery and skipped for listing,
and the volume is flagged (read-only until a check runs) - one bad set
must not hide its neighbours.

### Read

`read(node, off, buf)`:

- Clamp to DataLength. Bytes in `[ValidDataLength, DataLength)` read as
  zeros without touching the disk (spec 7.6.5 requires zeros).
- NoFatChain: `lba = heap + (first - 2 + off / cluster) << cluster_shift
  + (off % cluster) / sector`. One arithmetic step; then the largest
  device command(s) that cover the request, issued **directly into the
  caller's buffer** when sector-aligned (bypassing the metadata cache -
  file data is not cached by the driver; the VFS page cache, if any, does
  that).
- FAT chain: build `Extents` once per open node by walking the chain and
  coalescing consecutive clusters (one FAT sector read covers 128 entries
  at 512 B sectors); binary-search the run for `off`. A 2 GB file written
  by Windows onto a fragmented stick might be 50 runs; the walk is paid
  once per open, not per read.

### Allocation (the 11 GB copy)

Goals: every big file is one contiguous run with NoFatChain (fast to read
anywhere, nothing in the FAT to corrupt), the stick's flash sees long
sequential writes, and nothing is written to the bitmap on disk until the
data it covers is on disk.

1. **Know the size.** The copier calls `preallocate(node, len)` (the VFS
   maps `fallocate`/`SetEndOfFile`/`FILE_ALLOCATION_INFO` to it; the
   built-in copy command always does). With a size: **best fit** - the
   smallest free run >= needed clusters (`free_by_len` range query). This
   keeps large holes for large files. No free run large enough -> fall to
   step 3.
2. **Unknown size** (a program streaming out data): reserve from the
   **largest** free run, starting at its beginning, and grow in place as
   writes arrive. Reservations live only in RAM; another file allocating
   meanwhile takes from elsewhere.
3. **No run large enough** (fragmented stick): the file becomes a FAT
   chain. Take the largest runs first (fewest fragments), write FAT
   entries linking them, clear NoFatChain in the stream entry. Conversion
   of an existing NoFatChain file that has to grow past its neighbour does
   the same: write chain entries for the existing run first, then the new
   run, then flip the flag in the entry set (ordering in Crash behaviour).
4. **Small files** (Unity installs have thousands of small `.meta`,
   `.json` and `.dll` files): next-fit from a rolling cursor in the
   region after the last small allocation, so a directory's small files
   land together and big runs are not chipped.
5. **Directories** are FAT chains with NoFatChain where possible too;
   growth appends a cluster, zeroes it (a fresh directory cluster must
   read as `00h` end markers) and extends DataLength = VDL.
6. **Release on truncate/unlink**: entries first, then FAT, then bitmap
   (spec 8.1 delete order); freed runs merge back into the index.

Cluster size is the formatter's choice (Windows uses 128 KiB on 32 GB-256
TB). We do not format in milestone 1-6; a `mkfs` that follows Windows'
defaults is milestone 7.

### Write

- Data first. Full-cluster-aligned writes go straight from the caller's
  buffer to the device. Partial clusters do read-modify-write of only the
  affected sectors.
- Writes past ValidDataLength: the gap between old VDL and the write
  offset must read as zero, so the driver zero-fills it on disk (or, for a
  preallocated file being written sequentially, there is no gap).
- Metadata (bitmap bits, FAT entries, entry set with new DataLength/VDL/
  modified time) is updated at **checkpoints**, not per write: every
  64 MiB written, on `sync`, on close, and on a 5-second idle timer. See
  Crash behaviour for why this bounds the damage of a yank.

### Create / mkdir

1. Validate the name (Compatibility section has the extra rules), check
   for a duplicate via lookup (spec 7.7: no two names equal after
   up-casing).
2. Find `2 + ceil(len/15)` consecutive free slots. Prefer a run that does
   **not** cross a sector boundary (a set that fits one sector is written
   by one sector write, which a device either completes or doesn't). Else
   any run. Else grow the directory by a cluster.
3. Build the set, compute NameHash and SetChecksum, write it. The File
   entry is written last within the sector buffer so a reader never sees
   an InUse File entry followed by stale secondaries (within one sector
   write this is moot; across two sectors, secondaries' sector first).
4. mkdir also allocates and zeroes one cluster for the new directory.

### Unlink

Clear InUse on every entry of the set (type byte `&= 0x7F`) - one or two
sector writes, File entry first so that a torn write leaves orphaned
secondaries (harmless, skipped by readers) rather than a File entry with
missing secondaries. Then FAT entries (if chained), then bitmap. Refuse to
unlink a non-empty directory. Free the unknown benign secondaries'
allocations too (spec 8.2 rule 4).

### Rename

Same directory and the new set needs no more slots: rewrite the set in
place (new name entries, new hash, new checksum). Otherwise: create the new
set in the destination (pointing at the same clusters, same times), then
delete the old one. A crash in between leaves both names pointing at the
same clusters - a cross-link the check-on-mount recognises specifically
(two sets, identical FirstCluster/DataLength, one of them the rename
target) and resolves by keeping the newer location. Replace-existing
(`rename` over a file) unlinks the target first; exFAT has no atomic
replace, and the design does not pretend otherwise.

### Upcase / case-insensitive compare

Names compare equal iff their up-cased UTF-16 sequences are equal. The
table covers the BMP only; surrogate pairs compare as-is (Windows does the
same). No Unicode normalisation: `é` precomposed and `e`+combining accent
are different names, exactly as Windows treats them. A name written by a
Mac (NFD) stays NFD.

---

## Caching

### Directory name index (the cache the format doesn't have)

exFAT directories are unsorted arrays; a lookup in a 5,000-file Unity
`Managed/` directory is a linear scan of ~15,000 slots = ~470 KB per
miss. Running a game does thousands of lookups at startup, many of them
misses (probing search paths). So:

```rust
struct DirIndex {
    complete: bool,                         // whole directory scanned
    by_hash: HashMap<u16, SmallVec<[Slot; 1]>>,
    free_runs: Vec<(u64, u16)>,             // offset, slot count - for create
    end: u64,                               // offset of the first 00h entry
    bytes: usize,                           // for the global budget
}
struct Slot { at: u64, count: u8, name_hash32: u32 }
```

- Built by one scan on first lookup or readdir; `complete` lets a miss
  answer `NotFound` with no I/O.
- Key is exFAT's own NameHash (free - it is on disk); a second, 32-bit
  hash of the up-cased name (FNV-1a) is stored alongside so a 16-bit
  collision almost never costs a disk compare. The full compare still
  happens on every hit, from the block cache.
- We are the only writer while mounted, so the index is updated in place
  by create/unlink/rename - never rebuilt.
- Global budget (default 8 MiB, ~300k files), LRU by directory. Evicting
  a directory's index just means the next lookup scans it again.
- Negative results are complete-index misses, so no separate negative
  cache is needed; the VFS dentry cache sits above for hot paths.

### Others

- **Upcase**: 128 KiB, always resident.
- **Bitmap**: always resident, written back by dirty sector at checkpoints.
- **FAT**: sector cache (LRU, 64 sectors default), write-through at
  checkpoint; NoFatChain files never touch it.
- **Extents**: per open node; dropped on close.
- **Metadata block cache**: LRU of directory sectors (default 1 MiB) - a
  lookup hit then a set read is a cache hit.
- **File data**: not cached in the driver; large aligned I/O goes direct.

---

## Crash and corruption handling

exFAT has no journal. What can be done is to make every window in which
a yank leaves the volume inconsistent short, rare, and of a kind that a
check can repair without guessing.

### VolumeDirty discipline (spec 3.1.13.2, 8.1)

- Mounted with VolumeDirty = 0: set it to 1 (one write of sector 0;
  VolumeFlags is outside the checksum) **before the first metadata
  change**, not at mount - a stick that was only read is never dirtied.
  Clear it at clean unmount and after an idle period with nothing pending
  (default 2 s), after a device flush. A stick sitting idle in the port is
  clean, so a yank of an idle stick is harmless.
- Mounted with VolumeDirty = 1: someone (us, Windows, a Mac) was
  interrupted. Run the check below. Only a check that finds the volume
  consistent (or makes it so) may clear the bit (the spec says exactly
  this).

### Write ordering (spec 8.1, plus device flushes)

Allocation/creation: dirty=1 -> **data** -> flush -> FAT -> bitmap ->
flush -> entry set -> flush -> (idle) dirty=0.
Free/deletion: dirty=1 -> entry set -> flush -> FAT -> bitmap -> flush ->
(idle) dirty=0.

The flushes (SYNCHRONIZE CACHE / NVMe Flush) are what make "ordering"
mean anything on a device with a write cache; without them the stick may
reorder. Consequences of a yank at each point:

| Yanked after | State | What the check does |
|---|---|---|
| data, before FAT/bitmap | data in free clusters; invisible | nothing to do |
| bitmap, before entry | clusters marked used, owned by no one (leak) | clear the bits - safe |
| entry written | consistent | clear dirty |
| (delete) entry cleared, before bitmap | leak | clear the bits |

The dangerous inverse - an entry pointing at clusters the bitmap calls
free, so the next allocation overwrites a live file - never occurs if
the order is kept, and if found (a foreign driver's crash) the check
**sets** the bits rather than clearing the entry: marking more space used
never loses data.

### Checkpoints bound the loss for big copies

During an 11 GB copy the entry set is rewritten only at checkpoints
(every 64 MiB written, on sync/close/idle). On disk the file always has
DataLength = ValidDataLength = what has been written and flushed. A yank
mid-file leaves a **shorter, correct** file (not a full-size one with a
zeroed tail), plus up to 64 MiB of leaked reserved clusters the check
reclaims. The copier can tell a truncated file by its size and resume.
Windows itself preallocates DataLength and lets VDL lag, so a yanked
Windows copy shows full size; ours is more honest and costs nothing.

### Torn entry sets

A set split across two sectors can be torn: File entry from the new write,
Stream entry from the old. SetChecksum catches it. Mitigations: (1) place
sets within one sector whenever possible (always possible on 4 KiB
sectors; on 512-byte sectors a set of <= 16 entries fits if aligned - long
names may still straddle); (2) on update, write the sector holding the
secondaries first, then the File entry's sector, so the torn state is
"new secondaries, old checksum" - detected, and the check recomputes the
checksum **only** if the set is otherwise self-consistent (stream entry
sizes fit the allocation), else marks it lost and frees nothing.

### Check-on-mount (`check.rs`-style, in-kernel, bounded)

Always (cheap, every mount): boot checksums, geometry, upcase checksum,
bitmap entry present and sized, root readable.

When VolumeDirty = 1, or on demand: a full walk.

1. Iterative directory walk from the root (explicit stack, depth cap
   1,024), each directory's clusters read once.
2. For every set: validation above; collect `(first, len, chained)`.
3. Mark a **shadow bitmap** with every cluster each file, directory,
   bitmap and upcase table owns. A cluster marked twice is a cross-link.
   A chain that loops or runs past ClusterCount clusters is cut.
4. Compare shadow to on-disk bitmap.

Automatic repairs (no prompt - these cannot lose data):
- leaked clusters (on-disk 1, shadow 0) -> clear;
- unmarked owned clusters (on-disk 0, shadow 1) -> set;
- a set with a bad checksum whose contents are otherwise consistent ->
  rewrite the checksum (this is the torn-update case);
- the rename-crash duplicate (above) -> drop the older set;
- PercentInUse recomputed.

Everything else (true cross-links, loops, bad name hashes, sets pointing
outside the heap) -> mount **read-only**, the bad files listed by path,
message "this drive has errors; files can be copied off. Windows: right-
click the drive, Properties, Tools, Check". We do not delete or truncate
user files automatically.

Cost: a 64 GB stick with 20k files has ~2-5 MB of directory data; at
USB 3 speeds the walk is well under a second. A stick with 2 M files
(the format's maximum per directory) could take tens of seconds; the
check runs in the background with the volume read-only until it
finishes, rather than blocking the mount.

---

## Priorities

### Speed

How the design serves it:
- NoFatChain contiguous allocation for every file whose size is known or
  that fits a free run: reading any byte of a 2 GB asset is one multiply
  and one device command, no FAT walk.
- Best-fit for known sizes keeps big holes for big files; next-fit for
  small files keeps them together.
- Directory name index: lookups after the first are O(1) with no I/O,
  including misses, which dominate game start-up probing.
- Data I/O bypasses the driver's cache and goes in the largest commands
  the device takes, straight to/from the caller's buffer.
- Metadata batched at 64 MiB checkpoints: a 2 GB file costs ~32
  bitmap/entry updates, not thousands.
- No access-time writes on read.

Where it falls short:
- Throughput is capped by the block layer, not the filesystem: the USB
  path moves 64 KiB per bulk-only command and waits for each status;
  NVMe reads one block per call through one scratch page. A USB 3 stick
  that can do 300 MB/s will see a fraction of that until the MSC driver
  issues larger transfers (and, later, UAS with multiple commands in
  flight). This is the largest speed lever and it is outside this driver.
- exFAT directories are still linear on disk; the first touch of a huge
  directory is a full scan.
- The flushes that make crash ordering real cost latency on each
  checkpoint (tens of ms on cheap sticks).

### Ease of use

How:
- A stick appears on insert, labelled with its volume label, read-write
  unless there is a reason not to be. No mount command.
- Dirty sticks (yanked from anything) are checked and auto-repaired when
  the repairs cannot lose data, then mounted read-write; the user sees at
  most "Checked drive X: fixed 3 MB of lost space".
- Volumes we cannot safely write (TexFAT, damaged main boot sector,
  unknown corruption, newer minor revision with critical entries we don't
  know) still mount **read-only** so files can be copied off, with one
  sentence saying why.
- BitLocker To Go sticks are named as such, not "unknown format".
- Idle sticks are clean (dirty bit cleared after 2 s idle), so pulling a
  stick without "eject" is safe whenever no copy is running; the UI
  should still show "writing..." while a checkpoint is pending.
- Names that Windows cannot open are refused at create with a specific
  message, not created and left as traps.

Where it falls short:
- Damage that needs judgement (cross-links, broken entry sets) is left
  for Windows' chkdsk / `fsck.exfat`; we mount read-only and tell the
  user where to fix it. Repairing those without a journal means guessing
  which owner of a cluster is right, and a wrong guess destroys a file.
- Copying the backup boot region over a bad main one is a button, not
  automatic: a main region that fails its checksum may be a device that
  is failing, and writing to it may make things worse.
- A yank mid-copy loses up to the last 64 MiB of the file being written
  (it is shorter, not corrupt); the copy has to be resumed.

### Security

A stick is attacker-controlled input to the kernel. The device itself
may be hostile (a microcontroller pretending to be a stick can return
different bytes each time a sector is read).

How:
- **Every on-disk field is bounds-checked before use**: geometry with
  checked u64 arithmetic; cluster numbers range-checked on every
  dereference (a single `fn cluster_lba(c) -> Result<u64>` is the only
  path to a disk address); DataLength vs allocation; NameLength vs entry
  count; SecondaryCount <= 18 for sets we parse (larger sets with unknown
  benign entries are skipped by count, bounded by the directory length).
- **No panics on input**: no indexing with unchecked on-disk values, no
  `unwrap` on parse results; `#![deny(clippy::indexing_slicing)]` on the
  parser modules; arithmetic `checked_*`/`saturating_*`.
- **Bounded work and memory**: chain walks bounded by ClusterCount and a
  visited set; directory walks iterative with a depth cap; directories
  capped at 256 MiB (spec); directory index under a global budget;
  upcase decompression bounded to 64 Ki outputs; no allocation sized by
  an on-disk value without a cap.
- **No double fetch**: a structure is read once into kernel memory,
  validated, and used from that copy. Re-reading a sector after
  validating it (which a hostile device can answer differently) is a
  bug class we avoid by construction - validation returns a typed,
  owned value.
- **No auto-execution**: nothing on removable media runs on insert -
  no autorun.inf, no desktop.ini handlers, no thumbnail parsers in the
  kernel. Running the Unity game is an explicit user launch. The VFS
  should mark removable mounts so the loader can ask once per volume
  ("Run programs from KINGSTON?"); exFAT has no execute bit to consult.
- **No permissions on exFAT** is surfaced honestly: the volume is owned
  by the user who is logged in; the `Caps::NO_PERMISSIONS` flag lets the
  VFS refuse to put anything security-relevant (keys, system config) on
  it.
- **Fuzzing**: the driver core is written `no_std + alloc` and generic
  over `Blocks`, so it builds on the host against an in-memory image.
  `cargo fuzz` targets: `mount`, `mount+readdir-all`, `mount+lookup`,
  `mount+read-all`, `mount+check`, and `mount+write-ops` (a sequence of
  create/write/unlink/rename decoded from the fuzz input, followed by our
  own check asserting consistency). Seed corpus: images from
  `tools/mkexfat` and from `mkfs.exfat`/Windows (see Testing).
  A "flaky device" wrapper that returns different data on the second read
  of a sector proves the no-double-fetch property. Fuzzing runs in CI
  (short) and overnight (long); every crash input becomes a regression
  test.
- BitLocker To Go refused by signature, cleanly.

Where it falls short:
- exFAT has no checksums on file data and none on FAT or bitmap; a
  malicious stick can present internally consistent garbage that we
  will faithfully return. Integrity of *content* is out of scope.
- A malicious device can still waste time (slow responses, huge but
  legal directories); the 256 MiB directory cap and background checking
  bound it but do not eliminate it.
- No permissions: any Muninn process the user runs can read and write
  everything on the stick.

### Compatibility

The bar: anything we write must read back cleanly on Windows, macOS and
Linux, and pass Windows `chkdsk` with no findings.

How:
- Follow the spec's "shall"s exactly, and Windows' observed behaviour
  where the spec is silent:
  - unused File Name characters zeroed (spec 7.7.3);
  - new directories' clusters zeroed; directory DataLength = VDL =
    allocation size;
  - NameHash and SetChecksum computed from the exact bytes written;
  - FAT entries for NoFatChain files left untouched (Windows' choice);
    when a file is converted to a chain, every chain entry written;
  - the recommended upcase table is never rewritten (we never format
    until milestone 7, and then we write the spec's compressed table,
    checksum `E619D30Dh`);
  - unknown benign entries and Vendor Extension/Allocation entries are
    preserved on update and their clusters freed on delete (spec 8.2).
- Names: in addition to the spec's invalid characters, refuse names that
  Win32 cannot open even though exFAT can store them: trailing `.` or
  space, and the DOS device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1-9`,
  `LPT1-9`, with or without extension). Duplicate-after-upcase refused.
- Timestamps always written with OffsetValid = 1.
- Attributes: Archive set on create and modify (as Windows does),
  Directory consistent with the stream type.
- Volume label: preserved, never rewritten unless asked.

Verification matrix (milestone 5): every image our driver writes in the
test suite is checked by (a) `fsck.exfat -n` (exfatprogs, in WSL),
(b) the Linux kernel exfat driver mounting it read-only via a loop
device in WSL2 and listing/hashing every file, (c) Windows `chkdsk /scan`
read-only on the image attached as a VHD (Sean runs this step - see
Testing), (d) macOS `fsck_exfat -n` when a Mac is available.

Where it falls short:
- macOS cannot be tested routinely without a Mac; reliance is on spec
  conformance and the other three checkers.
- Unicode normalisation is not done; a name created on a Mac in NFD and
  looked up from Muninn in NFC will miss, the same as on Windows.
- TexFAT volumes are read-only.
- exFAT patents: Microsoft published the spec in 2019 and joined it to
  the OIN patent pool's Linux System Definition. Whether that covers a
  from-scratch GPL-3.0 non-Linux kernel is a legal question this design
  does not answer; flagged for Sean.

---

## Testing strategy

Rule: nothing in testing writes to a real disk or partition. All images
are files.

1. **Image generator we own: `tools/mkexfat.py`** (same style as
   `mkfat32.py`): writes a small exFAT image file with chosen geometry
   (512/4096-byte sectors, 4 KiB-32 MiB clusters), the spec's upcase table,
   a tree from a manifest, and options to produce specific oddities:
   NoFatChain and chained files, fragmented files, VDL < DataLength,
   long names (255), names needing upcase (Greek, Cyrillic), unknown benign
   secondaries, a Vendor Extension entry, a dirty flag, a damaged main boot
   region, TexFAT two-FAT layout, a `-FVE-FS-` header. Output optionally
   as a fixed **VHD** (raw image + 512-byte footer) so Windows can attach
   it without conversion.
2. **Reference images from real implementations** (generated in WSL, all
   on files): `truncate -s 1G a.img; mkfs.exfat a.img`, then populate via
   a loop mount in WSL2 (`sudo mount -o loop`) - the loop device is a
   file, not a disk. For Windows-written images: Sean (not an agent) runs
   `diskpart` -> `create vdisk file=... maximum=2048 type=expandable`,
   `attach vdisk`, `create partition primary`, `format fs=exfat quick`,
   copies a test tree with Explorer/robocopy, `detach vdisk`. This is
   described, not automated - diskpart can address real disks and one
   wrong `select` destroys data.
3. **Host unit and property tests** (the core builds on the host):
   checksums against spec values (upcase table checksum `E619D30Dh`),
   NameHash against Windows-written images, timestamp round-trips,
   allocator invariants under random op sequences (free runs never
   overlap, total = ClusterCount), model-based test: random
   create/write/truncate/rename/unlink sequences applied to the driver
   and to an in-memory model, then compare trees and run our check.
4. **Crash-consistency tests**: a `Blocks` wrapper that records the write
   sequence; replay every prefix of it (every possible yank point) onto a
   copy of the starting image, mount, run the check, and assert: mounts,
   check repairs automatically or reports only expected states, no file
   that was complete before the op is damaged. Also with reorderings
   between flushes, to prove the flushes are placed right.
5. **Fuzzing** as in Security.
6. **Cross-OS verification** as in Compatibility.
7. **On the laptop**: a dedicated test stick, reformatted exFAT by Sean on
   Windows, then the real job: copy the Unity build on from Muninn, check
   it in Windows (`chkdsk E: /scan`, compare hashes with the source,
   launch the game on Windows), then run it from Muninn.

---

## Milestones

Rough Rust line counts (non-test), following `fat.rs`'s density.

| # | Milestone | Lines |
|---|---|---|
| 0 | Prerequisites outside this driver: `Blocks::write_many`/`flush`, larger USB transfers, NVMe multi-block reads, GPT parsing, VFS ranged-I/O trait | (other designs) |
| 1 | Mount read-only: boot region + checksum + backup, geometry checks, upcase load, bitmap load, root parse, BitLocker detect | 600 |
| 2 | Read path: directory scan + set validation, lookup, readdir, stat, read (NoFatChain + chain extents), timestamps | 700 |
| 3 | Directory name index + metadata block cache | 350 |
| 4 | Write path: allocator (free-extent index, best/next fit, reservations, chain conversion), create/mkdir/write/truncate/unlink/rename, checkpoints, VolumeDirty discipline, write ordering with flushes | 1,400 |
| 5 | Check-on-mount + automatic safe repairs, read-only fallback with reasons | 600 |
| 6 | VFS glue, caps, messages, repair-from-backup action | 250 |
| 7 | mkfs (Windows-default geometry) | 300 |
| - | `tools/mkexfat.py` image generator | 600 (Python) |
| - | Host tests, model tests, crash-replay harness, fuzz targets | 1,500 |

Driver total ~4,200 lines of Rust. Milestones 1-3 give read access to any
stick (the Unity build copied on from Windows can be run from Muninn);
4-5 give the copy in the other direction.

---

## Risks

1. **Block-layer speed** (above): the filesystem cannot be faster than
   one 64 KiB command at a time. Biggest practical risk to "copy 11 GB".
2. **Cheap sticks lie about flushes** and may tear writes at granularity
   larger than a sector. The ordering design assumes SYNCHRONIZE CACHE is
   honoured; the crash tests can only simulate honest devices. Mitigation:
   checkpoints keep windows short; the check repairs leaks.
3. **Windows-specific behaviour not in the spec** (e.g. exact handling of
   ValidDataLength on directories, padding of the last name entry,
   whether chkdsk objects to FAT entries left in NoFatChain clusters).
   Mitigation: chkdsk on every write-path test image before milestone 4
   ships.
4. **Rename/replace is not atomic**: programs that save by "write temp,
   rename over" can, on a yank, end with both or the old file. Documented;
   the check resolves the both-exist case.
5. **Single in-kernel writer assumption**: if the stick is also exported
   (e.g. to a guest VM in `GUESTS.md`'s model) while mounted, the
   directory index and bitmap go stale. The VFS must give exclusive
   ownership of a mounted volume to one driver.
6. **Patent position** (Compatibility, last bullet).
