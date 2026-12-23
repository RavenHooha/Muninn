# NTFS - reader first, writer later (design, 2026-12-22)

**Status (2026-12-23):** milestones 1-5 are built - `kernel/src/ntfs.rs`
(mount, MFT with fixups and $ATTRIBUTE_LIST, $I30 lookup and listing,
plain/sparse/resident reads, links, reparse points, dirty and
hibernation detection) with `kernel/src/gpt.rs` and the read-only NVMe
handle under it; `tools/ntfscheck` checks it against ntfs-3g. Milestone
6's decompressors (LZNT1, WOF) and 7 (BitLocker) are not: such files are
refused by name. The laptop's C: was checked and is not encrypted.
The rest of this document is the design as written.

Design only. No code exists yet. The job: read the laptop's Windows
partition from Muninn - list it, open files, read them byte-exact - with
**no possibility of writing to it**. A write path is discussed at the end,
as what it would take and why it is not milestone work.

Sources. NTFS has no public specification. Facts here come from:
the Linux-NTFS project's documentation (flatcap.github.io/linux-ntfs,
"NTFS Documentation" by Richard Russon and Yuval Fledel); Microsoft's
public docs (MS-XCA for LZNT1 and XPRESS, MS-FSCC for reparse tags and
reparse data buffers, the WOF API docs, file-system behaviour pages);
and, **for facts only**, the GPL ntfs-3g and Linux `ntfs3` sources -
field meanings and behaviours they confirm, never their structure or
wording. Anything below marked *(verify)* is from memory or a single
secondary source and must be checked against a Windows-written image
before code depends on it.

The VFS it plugs into is designed concurrently in `design/VFS.md`; the
assumed contract is the one in `design/EXFAT.md` ("Assumed VFS
contract"), with `Caps::READ_ONLY | CASE_INSENSITIVE | CASE_PRESERVING |
HARDLINKS | SYMLINKS | NAMED_STREAMS | PERMISSIONS_FOREIGN`.

---

## The first thing to find out: is the Windows partition encrypted?

Windows 11 Home turns on **Device Encryption** (BitLocker, XTS-AES-128)
automatically on many new installs when the user signs in with a
Microsoft account and the hardware has a TPM and Modern Standby - which
describes most current ASUS laptops. If the laptop's C: is encrypted, an
NTFS reader alone reads nothing: the partition's sector 0 says
`-FVE-FS-`, not `NTFS`.

Sean can check from Windows without touching anything: Settings ->
Privacy & security -> Device encryption, or `manage-bde -status C:` in
an admin prompt. This decides whether milestone 7 (BitLocker unlock with
the recovery key) is optional or the critical path. The design below
detects it and refuses cleanly either way.

---

## Format summary

Everything on an NTFS volume, including its own metadata, is a file. A
file is a record in the **Master File Table** ($MFT); a record is a list
of typed **attributes**; an attribute's value is either **resident**
(stored inside the record) or **non-resident** (stored in clusters
described by a run list). Directories are B+ trees of file names stored
in index attributes.

### Partition and boot sector

The internal NVMe is GPT. The Windows partition is a Basic Data partition
(`EBD0A0A2-B9E5-4433-87C0-68B6B72699C7`) - the same type GUID as any
FAT/exFAT data partition, so the type does not identify NTFS; the boot
sector does. The Microsoft Reserved (`E3C9E316-...`), Recovery
(`DE94BBA4-...`) and EFI System (`C12A7328-...`) partitions are never
probed by this driver. (The ESP is FAT and belongs to the boot path; this
driver never opens it.)

Boot sector (sector 0 of the partition):

| Off | Size | Field | Check |
|---|---|---|---|
| 0x03 | 8 | OEM id | `"NTFS    "`; `"-FVE-FS-"` means BitLocker -> refuse |
| 0x0B | 2 | bytes per sector | 512, 1024, 2048 or 4096; must match device or be a multiple |
| 0x0D | 1 | sectors per cluster | power of two; values > 0x80 mean 2^(256-v) (large clusters, Win10+) |
| 0x28 | 8 | total sectors | <= partition length |
| 0x30 | 8 | $MFT first cluster (LCN) | < total clusters |
| 0x38 | 8 | $MFTMirr LCN | < total clusters |
| 0x40 | 1 (signed) | clusters per MFT record | positive: clusters; negative n: 2^-n bytes (0xF6 = 1024) |
| 0x44 | 1 (signed) | clusters per index record | same encoding (usually 4096 bytes) |
| 0x48 | 8 | volume serial | reported as the volume id |
| 0x1FE | 2 | signature | `55 AA` |

MFT record size: 1024 bytes almost always; **4096** on volumes formatted
on 4K-native disks - support both, derived from the field, never assumed.
Cluster size: 4 KiB typical; up to 2 MiB allowed.

### MFT records and fixups

Record header (`FILE`):

| Off | Size | Field |
|---|---|---|
| 0x00 | 4 | magic `FILE` (`BAAD` = known-bad: treat as corrupt) |
| 0x04 | 2 | offset of update sequence array (USA) |
| 0x06 | 2 | USA size in u16s (= 1 + record size / 512) |
| 0x08 | 8 | $LogFile sequence number |
| 0x10 | 2 | sequence number (reuse count) |
| 0x12 | 2 | hard link count |
| 0x14 | 2 | offset of first attribute |
| 0x16 | 2 | flags: 0x01 in use, 0x02 directory, 0x04 in $Extend, 0x08 view index |
| 0x18 | 4 | bytes used |
| 0x1C | 4 | bytes allocated (= record size) |
| 0x20 | 8 | base record reference (0 in a base record) |
| 0x28 | 2 | next attribute id |
| 0x2C | 4 | this record's number (XP+; cross-check) |

**Fixup (update sequence).** Every 512-byte stride of a multi-sector
structure (MFT record, INDX record, $LogFile page) has its last two bytes
replaced, on write, by the update sequence number (USA[0]); the real
bytes are kept in USA[1..]. To read: for each stride i, check the last two
bytes equal USA[0], then put USA[i+1] back. **A mismatch means the record
was torn by a partial write** - the record is corrupt, not to be parsed.
Fixups are applied to a private copy, and the USA offset/size are
bounds-checked against the record before use.

A **file reference** is 64 bits: low 48 the record number, high 16 the
sequence number. A reference whose sequence doesn't match the record's
current sequence number points at a deleted-and-reused record - stale,
treat as not found.

### Attributes

Common header: type (u32), total length (u32), non-resident (u8), name
length in u16s (u8), name offset (u16), flags (u16: 0x0001 compressed,
0x4000 encrypted, 0x8000 sparse), attribute id (u16).

- **Resident**: value length (u32) at 0x10, value offset (u16) at 0x14.
- **Non-resident**: start VCN 0x10, last VCN 0x18, run list offset 0x20,
  compression unit (log2 clusters, u16) 0x22, allocated size 0x28, data
  size 0x30, initialized size 0x38, and - when compressed or sparse -
  compressed size 0x40. Always locate the run list by its offset field,
  never by assuming the header length.

Types we parse:

| Type | Name | Used for |
|---|---|---|
| 0x10 | $STANDARD_INFORMATION | the four timestamps Windows shows, DOS attribute flags, security id |
| 0x20 | $ATTRIBUTE_LIST | which extension records hold the rest of a big file's attributes |
| 0x30 | $FILE_NAME | names (one per link and namespace), parent reference |
| 0x60 | $VOLUME_NAME | label |
| 0x70 | $VOLUME_INFORMATION | NTFS version (3.1), flags incl. 0x0001 dirty |
| 0x80 | $DATA | file contents; unnamed = the file, named = alternate streams |
| 0x90 | $INDEX_ROOT | directory B+ tree root (`$I30`) |
| 0xA0 | $INDEX_ALLOCATION | directory B+ tree nodes (INDX records) |
| 0xB0 | $BITMAP | which INDX records are in use (and MFT records, for $MFT) |
| 0xC0 | $REPARSE_POINT | symlinks, junctions, WOF, cloud files |

Ignored but preserved in `stat` where meaningful: $OBJECT_ID (0x40),
$SECURITY_DESCRIPTOR (0x50, legacy), $EA_INFORMATION/$EA (0xD0/0xE0 -
WSL metadata lives here), $LOGGED_UTILITY_STREAM (0x100, EFS). The end
of the attribute list is type `0xFFFFFFFF`.

`$STANDARD_INFORMATION`: created 0x00, modified 0x08, MFT-changed 0x10,
accessed 0x18 (all FILETIME: 100 ns ticks since 1601-01-01 UTC), DOS
flags 0x20; in NTFS 3.x also owner id 0x30, security id 0x34, quota
0x38, USN 0x40.

`$FILE_NAME`: parent reference 0x00, four FILETIMEs 0x08-0x27, allocated
size 0x28, data size 0x30, flags 0x38, reparse tag/EA size 0x3C, name
length in u16s 0x40, namespace 0x41 (0 POSIX, 1 Win32, 2 DOS, 3
Win32+DOS), name 0x42.

### Run lists (mapping pairs)

A sequence of: header byte (low nibble = bytes of length, high nibble =
bytes of LCN offset), length (unsigned), LCN offset (**signed**, relative
to the previous run's LCN). High nibble 0 = a sparse run (no clusters).
Header `00` ends the list. Each attribute extent covers VCNs [start VCN,
last VCN]; a large attribute may be split across several extents in
different records (via $ATTRIBUTE_LIST), each with its own run list.
Decode checks: length > 0; nibble sizes <= 8; running LCN stays in
[0, total clusters); total clusters decoded = last VCN - start VCN + 1.

### $ATTRIBUTE_LIST

When a file's attributes don't fit in one record (many hard links,
heavily fragmented $DATA, the $MFT itself on a big volume), the base
record holds an $ATTRIBUTE_LIST naming, per attribute extent: type,
name, start VCN, the record (file reference) that holds it, attribute
id. Reading a file = read base record; if it has an attribute list,
gather each listed attribute from its record (checking that each
extension record's base reference points back to our base record).

### Directories: $I30 index

`$INDEX_ROOT` value: indexed attribute type (0x30), collation rule (1 =
file name), bytes per index record, clusters per index record, then an
**index node header** (offset to first entry, total size, allocated
size - offsets relative to the header itself; flags 0x01 = has
children) and entries. `$INDEX_ALLOCATION` holds `INDX` records (fixups
apply; header: magic, USA, LSN, own VCN at 0x10, node header at 0x18).
`$BITMAP` (named `$I30`) says which INDX records are live.

Index entry: file reference (8), entry length (2), key length (2), flags
(4: 0x01 has sub-node, 0x02 last entry in node), key (a $FILE_NAME
value), and if 0x01 the sub-node VCN in the entry's last 8 bytes. The
last entry in every node has no key and exists to carry the right-most
child pointer.

Collation for $I30: names compared after mapping each u16 through
**$UpCase** (record 10: 65,536 u16s, the volume's own table - use it,
not a built-in one), then, if equal, by raw u16 (so POSIX-namespace names
differing only by case have a defined order).

### Compression and sparse files

- **Sparse**: sparse runs read as zeros; bytes past initialized size read
  as zeros.
- **NTFS compression** (attribute flag 0x0001, compression unit usually
  2^4 = 16 clusters, only with clusters <= 4 KiB): each unit is stored
  either uncompressed (16 real clusters), compressed (N < 16 real
  clusters followed by a sparse run padding to 16), or all-zero (one
  sparse run of 16). A compressed unit is a sequence of **LZNT1** chunks
  (MS-XCA 2.5): 16-bit header (low 12 bits = chunk bytes - 3, bits 12-14
  = 3, bit 15 = compressed), each chunk decoding to <= 4096 bytes; inside,
  a flag byte governs the next 8 tokens (literal byte or 16-bit
  back-reference); the back-reference's split between displacement and
  length bits depends on the position within the current 4 KiB of
  output (displacement gets more bits the further in we are; minimum
  match 3). Decoding is self-contained per unit, so random reads
  decompress only the unit they touch.
- **WOF / CompactOS** (reparse tag `IO_REPARSE_TAG_WOF`, 0x80000017
  *(verify)*): Windows' "Compact OS" and `compact /exe:` store a file's
  contents in a named stream `WofCompressedData`, with the unnamed $DATA
  empty/sparse at the logical size. The stream is a chunk-offset table
  (u32 entries, u64 if the file is >= 4 GiB) followed by chunks
  compressed with **XPRESS-Huffman** (4K, 8K or 16K chunks; MS-XCA 2.1-
  2.2) or **LZX** (32K chunks; documented in Microsoft's LZX DELTA spec,
  MS-PATCH). The reparse data says which algorithm. OEM laptop images
  very often ship CompactOS'd: without WOF, much of `C:\Windows\System32`
  reads as zeros. For a hybrid OS that wants Windows' own DLLs, WOF is
  not optional.

### Reparse points

$REPARSE_POINT value: tag (u32), data length (u16), reserved (u16), data.
Tags we interpret (MS-FSCC 2.1.2.1):

| Tag | What | Muninn behaviour |
|---|---|---|
| 0xA000000C SYMLINK | substitute + print name, flags (1 = relative) | a symlink; absolute targets `\??\C:\...` mapped to the same volume's path, else shown dangling |
| 0xA0000003 MOUNT_POINT | junction (or volume mount point `\??\Volume{GUID}`) | junction to same-volume path -> symlink; volume GUID target -> dangling |
| 0x80000017 WOF | compressed system file | transparently decompressed |
| 0x9000xxxA family (CLOUD, CLOUD_1..F) | OneDrive Files-On-Demand | if the data is local, read it; if dehydrated (sparse/empty $DATA), report "online-only", size as Windows shows it, reads return an error - never zeros pretending to be content |
| 0x8000001B APPEXECLINK | Store app alias in WindowsApps | listed as a special file, not followed |
| 0xA000001D LX_SYMLINK | WSL symlink (UTF-8 target) | a symlink |
| 0x80000023 AF_UNIX, LX_FIFO/CHR/BLK | WSL special files | listed, not opened |
| 0x80000013 DEDUP | Windows Server dedup | refuse to read content, say why |
| other | | listed with the tag in `stat`, reads return the raw $DATA if any |

Symlink traversal is done by the VFS, not the driver: the driver returns
`Kind::Symlink(target)`, the VFS resolves with its loop limit.

### System files (records 0-15) and well-known names

0 $MFT, 1 $MFTMirr, 2 $LogFile, 3 $Volume, 4 $AttrDef, 5 `.` (root), 6
$Bitmap, 7 $Boot, 8 $BadClus, 9 $Secure, 10 $UpCase, 11 $Extend
($ObjId, $Quota, $Reparse, $UsnJrnl, $RmMetadata live under it).

---

## Data structures

```rust
struct Ntfs {
    dev: BlockRange,               // partition-relative, READ-ONLY handle
    geo: Geometry,                 // sector, cluster, record, index sizes
    mft: Runs,                     // $MFT's own $DATA runs (bootstrap)
    upcase: Box<[u16; 65536]>,     // from record 10
    state: VolumeState,            // clean / dirty / hibernated / why
    records: Mutex<RecordCache>,   // LRU: record number -> fixed-up bytes
    nodes: Mutex<NodeTable>,       // open files: parsed attribute set + runs
    dirs: Mutex<DirCache>,         // per-directory name index (optional)
    units: Mutex<UnitCache>,       // decompressed LZNT1/WOF chunks
}

/// A record's attributes, gathered across extension records.
struct FileView {
    rec: u64, seq: u16, flags: u16, links: u16,
    si: Option<StdInfo>,
    names: SmallVec<[FileName; 2]>,         // every $FILE_NAME (links, DOS)
    streams: SmallVec<[Stream; 1]>,         // unnamed + named $DATA
    index: Option<IndexAttrs>,              // $I30 root/alloc/bitmap
    reparse: Option<Reparse>,
}
struct Stream {
    name: Option<String>,
    resident: Option<Vec<u8>>,
    runs: Runs,                             // merged across extents, sorted by VCN
    size: u64, init: u64, alloc: u64,
    compressed: Option<u8>, sparse: bool, encrypted: bool,
}
struct Runs(Vec<Run>);                      // Run { vcn, lcn: Option<u64>, len }
```

`NodeId` = the MFT file reference (record + sequence), which is stable
across renames and the same for every hard link - NTFS's own inode
number, unlike exFAT.

---

## Algorithms

### Mount (read-only, always)

1. Partition layer gives a range. Read sector 0.
   `-FVE-FS-` -> **BitLocker**: refuse, message "Windows drive is
   BitLocker-encrypted (Device Encryption). Muninn can't read it without
   the recovery key." (milestone 7 adds the unlock.) Not `NTFS    ` ->
   not ours.
2. Validate the boot sector (table above), checked u64 arithmetic.
3. **Bootstrap the MFT**: read record 0 at `mft_lcn * cluster`, fix up,
   parse its $DATA run list. If record 0 has an $ATTRIBUTE_LIST, the
   extension records it names are inside the MFT's first run (Windows
   keeps them there); read them by offset within that run, then build the
   full $MFT run list. Cross-check records 0-3 against $MFTMirr; if the
   primary is torn and the mirror isn't, read 0-3 from the mirror.
4. Read $Volume (3): version (accept 3.0, 3.1), dirty flag, label.
5. Read $UpCase (10): exactly 128 KiB, else refuse.
6. **Is Windows mid-session?** (next section) - sets `state`.
7. Register with the VFS read-only. The block handle the driver gets has
   **no write method**: read-only is a type, not a flag the driver could
   forget.

### Hibernation / Fast Startup / dirty detection

Windows' Fast Startup ("shut down" on Windows 8+) is a hibernation of the
kernel session: filesystem metadata cached in RAM is in hiberfil.sys, not
on disk, and Windows will resume assuming the disk is exactly as it left
it. Three signals, all read-only:

1. **$LogFile restart area** (record 2): two restart pages at offsets 0
   and one page in (page size from the restart header, usually 4096).
   Magic `RSTR` (or `CHKD`), fixups apply. Take the one with the higher
   current LSN. The volume is **clean** iff the restart area's flags
   include "volume is clean" (0x0002) *or* the client-in-use list is empty
   (0xFFFF) *(verify both against ntfs-3g's check and real images,
   including LFS 2.0 logs from Windows 8.1+)*. Not clean = Windows was
   hibernated, Fast-Started, or crashed.
2. **hiberfil.sys** in the root: first 4 bytes `hibr`/`HIBR` (and
   `RSTR`) mean a hibernation image is live *(verify)*; `wake` or zeros
   mean resumed/discarded. ntfs-3g's history shows this alone is
   unreliable (Fast Startup images, other volumes) - it is a second
   signal, not the decision.
3. **$Volume dirty flag** (0x0001): Windows will chkdsk on next boot.

Policy: the reader **always mounts read-only and never writes**, so
Windows' resume is never endangered by us. What the signals change is
what the user is told and how much we trust what we read:

- clean: normal.
- not clean / hibernated: mount read-only, banner "Windows wasn't fully
  shut down (Fast Startup or hibernation). Files shown may be out of
  date. For a current view, shut down Windows with Shift+Shut down, or
  turn off Fast Startup." Reads proceed; the parser already treats every
  record as untrusted, so stale-but-inconsistent metadata produces
  `Corrupt` errors on the affected files, not a crash.
- dirty: same, with "Windows will check this drive on next start."

We never replay or reset $LogFile, never touch hiberfil.sys. (ntfs-3g's
`remove_hiberfile` option is exactly the thing not to copy.)

### Reading a record

`record(n)`: VCN = n * record_size / cluster_size; map through $MFT runs
to an LCN; read; fix up; validate header (magic, used <= allocated <=
record size, first attribute offset in range, record number matches n,
in-use flag); walk attributes with every length checked (attribute length
>= header size, 8-aligned, inside used bytes, no zero-length loop; name
and value offsets inside the attribute). Cache the fixed-up bytes.

### Lookup (`lookup(dir, name)`)

B+ tree descent in `$I30`:

1. Up-case the UTF-16 key with the volume's $UpCase.
2. In the current node, walk entries in order; compare key to entry name
   (collation above). Equal (case-insensitively) -> candidate. Key less
   than entry -> if the entry has a sub-node, descend into that VCN's
   INDX record; else not found. Reached the last entry -> descend into
   its sub-node if any.
3. Several names can match case-insensitively (POSIX namespace, WSL
   case-sensitive directories): collect all equal entries in that region
   and prefer an exact-case match; with no exact match and several
   candidates, `lookup` is ambiguous - return the first in collation
   order, the one Windows' case-insensitive open would return *(verify on
   a case-sensitive directory image)*.
4. Skip DOS-namespace-only entries (namespace 2) for listing, but accept
   them for lookup (`PROGRA~1` resolves, as on Windows).
5. Check the entry's file reference sequence against the record's
   sequence before returning it.

Every INDX read is bounded: VCN inside the $INDEX_ALLOCATION, record
present in the $BITMAP, own-VCN field equal to the VCN we asked for,
depth <= 32 (a valid tree on any real volume is shallow; a cycle in a
hostile image is caught by the depth cap and a visited set).

### Readdir

In-order traversal of the B+ tree with an explicit stack. Cookie = the
last name returned (so a readdir resumes correctly even after the cache
drops the tree position). Filtering, to match Explorer (Compatibility):
skip DOS-only names; in the root, skip records < 16 and `$Extend`; keep
Hidden/System files but mark them so the UI can hide them as Explorer
does by default.

### Stat - sizes and times from the record, not the index

The index entry's $FILE_NAME copy holds sizes and times that Windows
updates lazily; they are often stale. `stat` reads the file's own record:
size = unnamed $DATA data size (for WOF files that is the logical size),
times = $STANDARD_INFORMATION (what Explorer shows; $FILE_NAME times are
the forensics copy and not shown). `readdir` may return the index copy for
speed, flagged "approximate", with `stat` authoritative; the VFS decides
whether `ls -l` pays for exact sizes.

### Read

`read(node, stream, off, buf)`:

- Clamp to data size; bytes in `[initialized size, data size)` are zero.
- Resident: copy from the value.
- Non-resident, plain: binary-search the run for the VCN; sparse -> zeros;
  else read from LCN, merging consecutive runs into large device commands
  directly into the caller's buffer.
- Compressed: compute the compression unit containing `off`; if the unit's
  runs are 16 real clusters, read directly; if all-sparse, zeros; else read
  the N real clusters and LZNT1-decode into the unit cache (64 KiB per unit),
  copy out.
- WOF: chunk index = off / chunk_size; read the two chunk-table entries
  bounding it (from the named stream), read the compressed chunk, decode
  (XPRESS-Huffman or LZX), cache, copy out. A chunk whose stored size equals
  the chunk size is stored uncompressed *(verify)*.
- Encrypted (EFS, flag 0x4000): refuse reads with "file is encrypted with
  Windows EFS".

### Named streams

Exposed by the VFS as `file:stream` (Windows syntax) and listed by an
xattr-like `streams(node)` call. `Zone.Identifier` (the downloaded-from-
internet mark) is the common one; the reader shows it so tools can honour
it.

---

## Caching

- **Record cache**: LRU of fixed-up MFT records keyed by record number,
  default 4,096 records (4 MiB at 1 KiB records). Directory traversal and
  stat hit the same records repeatedly.
- **Index node cache**: LRU of fixed-up INDX records keyed by (dir, VCN),
  default 2 MiB. Upper levels of big directories (System32: ~15-20k
  entries) stay resident.
- **Run caches**: per open stream, the merged run list (from all
  extents) - built once per open.
- **Unit cache**: decompressed LZNT1 units / WOF chunks, LRU, default
  8 MiB - sequential reads of a compressed file decode each unit once.
- **$UpCase**: resident.
- **Dentry cache**: the VFS's, above the driver. A second per-directory
  hash index (like exFAT's) is unnecessary: the B+ tree is already
  O(log n) and its nodes are cached.
- **No write-back anything**: there are no writes.

Because Windows owns this volume, caches are valid only for one Muninn
boot's view; the reader does not try to notice Windows changing the disk
(it can't be running at the same time - unless Muninn later runs Windows
as a guest on the same disk, which must forbid this mount).

---

## Crash and corruption handling (reader)

- Read-only by type: no corruption we can cause.
- Torn records (fixup mismatch), `BAAD` records, bad attribute lengths,
  run lists outside the volume, index cycles, sequence mismatches: the
  affected file/directory returns `Corrupt` with a reason, everything else
  keeps working. The volume is not unmounted for a bad record.
- $MFT records 0-3 torn: retry from $MFTMirr. Anything else in the $MFT
  bootstrap failing: refuse to mount with the reason.
- I/O errors: per-file `Io`; the NVMe driver's retries are below us.
- All corruption reports go into the tally (`design/TALLY.md`) with
  record numbers, so a pattern on the real disk shows up across boots.

---

## Priorities

### Speed

How:
- Directory lookups are B+ tree descents with cached upper levels:
  O(log n) record reads, typically zero I/O after warm-up.
- File reads map VCN -> LCN by binary search over a cached merged run
  list and go to the device in the largest contiguous commands, into the
  caller's buffer.
- Compression is per-unit/per-chunk: random access decodes at most 64 KiB
  (LZNT1) or 32 KiB (LZX) to return any byte; sequential reads decode each
  unit once via the unit cache.
- `readdir` can answer from the index without opening each record.

Where it falls short:
- NVMe access today is one block per call through one 4 KiB scratch page;
  until the NVMe path issues multi-block reads with PRP lists, every read
  is a per-sector round trip. That, not NTFS, will dominate.
- Exact sizes in a listing cost one record read per entry (Windows has
  the same cost; it caches harder).
- LZX decoding is CPU-heavy (Windows is slow at it too); WOF-compressed
  DLL loads will be noticeably slower than plain files until decoded
  chunks are cached.

### Ease of use

How:
- The Windows partition appears at boot as a read-only drive ("Windows
  (C:)"), with Windows' own label. No mount step.
- Fast Startup / hibernation / dirty states are detected automatically
  and explained in one sentence with the fix ("Shift+Shut down in
  Windows"), and the drive is still readable.
- BitLocker is recognised and named, with what it would take to read it.
- OneDrive online-only files show as such instead of silently reading as
  empty.
- Junctions in user profiles (`My Documents`, `Application Data`) and
  symlinks resolve as they do on Windows.

Where it falls short:
- Read-only. Nothing can be saved to the Windows drive from Muninn until
  the write path exists, and that is deliberately far off.
- If Windows was Fast-Started, the view may be stale, and we can only say
  so - the fix is in Windows.
- If Device Encryption is on, nothing is readable until milestone 7 and
  the user has to type a 48-digit recovery key.

### Security

How:
- **Read-only by construction**: the block handle passed to the NTFS
  driver has no write method. A parser bug cannot become a write to the
  Windows disk.
- **Every on-disk field bounds-checked** before use: boot sector
  geometry (checked u64 arithmetic), USA offset/size, every attribute
  length and offset inside the record's used bytes, run-list nibble sizes
  and running LCN inside the volume, index node offsets inside the INDX
  record, file references' record numbers below the MFT size, name
  lengths inside their attribute, reparse buffer offsets inside the data.
- **Bounded work**: attribute walk stops at used bytes and at 512
  attributes; attribute-list extensions <= 1,024 records; index depth <=
  32 with a visited set; run lists <= 1 M runs per stream; decompressor
  output never exceeds the unit/chunk size (LZNT1 back-references
  validated against output written so far - the classic overflow);
  symlink loops are the VFS's limit.
- **No panics on input**: same lint and arithmetic rules as exFAT; fixed-up
  copies are private, so nothing is validated in one buffer and used from
  another.
- **Fuzzing**: the core builds on the host (no_std + alloc, generic over a
  read-only `Blocks`). Targets: `mount`, `record_parse` (one record +
  fixup + attribute walk), `runlist_decode`, `index_walk`, `lznt1`,
  `xpress_huffman`, `lzx`, `reparse_parse`, `mount+walk-all+read-all`.
  Decompressors also fuzzed differentially against reference outputs from
  Windows-compressed files (Testing). Seeds: our generated images plus
  WSL `mkntfs` and Windows-written images.
- **Foreign permissions are not ignored silently**: NTFS ACLs are not
  enforced by Muninn (we don't have Windows' identity model), so the
  mount is visible only to Muninn's owner account (single-user machine
  today) and `Caps::PERMISSIONS_FOREIGN` tells the VFS that other users'
  profiles are readable to anyone who can see the mount. Exposing `C:\Users`
  to every Muninn process is a privacy decision for Sean, flagged here.
- **No execution from the Windows drive by default** without an explicit
  launch; nothing runs on mount.
- BitLocker: detected by signature and refused without guessing; we never
  attempt to read a partition with `-FVE-FS-` as plaintext.

Where it falls short:
- NTFS has no checksums on data or most metadata (only the fixups catch
  torn multi-sector writes), so internally consistent but wrong data is
  returned as truth.
- ACLs are not enforced (above).
- Three decompressors (LZNT1, XPRESS-Huffman, LZX) are a large parser
  surface; fuzzing reduces but doesn't eliminate the risk.

### Compatibility

Target: reads match what Windows itself shows - names, sizes,
timestamps, streams, links.

How:
- **Names**: Win32 (namespace 1 or 3) or POSIX (0) names listed, DOS-only
  (2) names hidden but resolvable; UTF-16 -> UTF-8 with unpaired
  surrogates mapped reversibly (WTF-8-style) so any name Windows can
  store round-trips through our path API.
- **Case**: case-insensitive with the volume's $UpCase, exact-case
  preferred; per-directory case-sensitivity (WSL's
  `setCaseSensitiveInfo`) honoured *(verify where the flag is stored)*.
- **Sizes**: from the unnamed $DATA of the file's own record, including
  through $ATTRIBUTE_LIST; WOF files report the logical size; "size on
  disk" from allocated/compressed size.
- **Timestamps**: $STANDARD_INFORMATION's created/modified/accessed/
  changed, FILETIME UTC, converted exactly (100 ns resolution kept in
  `stat`).
- **Attributes**: DOS flags (ReadOnly, Hidden, System, Archive,
  Compressed, Encrypted, Sparse, ReparsePoint, Offline, NotContentIndexed,
  Recall-on-open/data-access for cloud files) surfaced as Windows reports
  them.
- **Streams**: every named $DATA listed, readable as `file:name`.
- **Links**: hard links are multiple $FILE_NAMEs on one record - one
  NodeId, link count from the record; symlinks/junctions as above.
- **System files**: hidden from the root listing as Windows does.
- **Verification**: `tools/ntfs-compare` (milestone 6): on Windows, a
  PowerShell script (read-only: `Get-ChildItem -Force -Recurse`,
  `Get-Item -Stream *`, `fsutil hardlink list`, `Get-FileHash`) dumps a
  manifest of a test image's tree; Muninn's reader dumps the same
  manifest from the same image; diff must be empty. Run against test
  images first, then (read-only) against the real C: once Sean chooses
  to.

Where it falls short:
- Security descriptors, owners, quotas and the USN journal are not
  interpreted (only shown raw if asked).
- Windows-only views (Explorer's localized folder names from
  `desktop.ini`, library folders, "This PC") are shell features, not
  filesystem ones; not reproduced.
- Exotic features read as errors with a reason: EFS, dedup, Storage
  Spaces / dynamic disks, ReFS (a different filesystem entirely).

---

## A later write path - what it requires and why it's risky

Writing NTFS safely means being, for the duration of the mount, a
correct implementation of everything Windows assumes about the volume:

1. **$LogFile**: Windows journals metadata changes and on next mount
   replays the log. A writer must either write correct log records
   (an undocumented format, LFS 1.1/2.0) or do what ntfs-3g does - write
   without journaling and **reset the log** so Windows doesn't replay stale
   records, then rely on Windows' tolerance. A wrong reset corrupts the
   volume on Windows' next boot.
2. **Every cross-structure invariant by hand**: $Bitmap (clusters),
   $MFT's $BITMAP (records), $MFTMirr, index B+ tree insert/delete with
   node splits/merges and $I30 bitmap, $FILE_NAME copies in every parent
   index updated with size/time, $ATTRIBUTE_LIST creation when a record
   overflows, run-list re-encoding, sequence numbers on record reuse,
   $Secure for new files' security ids, $UsnJrnl entries (Windows'
   indexer, backup and OneDrive rely on the journal; skipping it makes
   them miss our changes), $ObjId/$Reparse indexes, compressed-file
   rewriting by unit, WOF files (writing must de-WOF them).
3. **Never with Windows' state elsewhere**: a write to a Fast-Started or
   hibernated volume is the classic way to destroy a Windows install -
   Windows resumes with in-memory metadata that no longer matches disk.
   The writer must refuse unless $LogFile is clean, no live hiberfil, and
   $Volume not dirty, every time.
4. **No spec**: the format is reverse-engineered; the only oracle is
   Windows' chkdsk. Every write feature needs a corpus of chkdsk-clean
   images.

A staged path, if ever: (a) overwrite in place - existing non-resident,
uncompressed, non-sparse, non-WOF file, no size change, update
$STANDARD_INFORMATION times only, log reset + dirty flag set so Windows
runs chkdsk; (b) size changes within existing allocation; (c) create/
delete/rename with index updates; (d) everything else. Each stage
gated by: a chkdsk-clean crash-replay suite like exFAT's, and a hard
refusal on non-clean volumes. Estimated 8-15k further lines and months
of testing. The recommendation: for files that need to move from Muninn to
Windows, use an exFAT stick or a shared exFAT partition; keep the Windows
partition read-only.

---

## Testing strategy

Nothing writes to a real disk. Reading the laptop's own C: is a final,
explicit step Sean chooses, through the read-only handle.

1. **Images from WSL** (files, no disks): `mkntfs -F -Q -s 512 -c 4096
   ntfs.img` (ntfs-3g's mkfs), populate through `ntfs-3g` FUSE mounted
   on a loop file - cheap, scriptable, but written by ntfs-3g, not
   Windows, so they test our reader against ntfs-3g's idea of NTFS.
2. **Images from Windows** (the ones that matter). Sean runs, by hand
   (an agent never does - diskpart can select real disks): `diskpart`
   -> `create vdisk file=C:\muninn-test\ntfs.vhdx maximum=1024
   type=expandable` -> `attach vdisk` -> `create partition primary` ->
   `format fs=ntfs quick label=TEST` -> `assign letter=T`, then a
   PowerShell script we write populates `T:` with the feature corpus:
   - deep and wide directories (a 20k-entry directory, to force a
     3-level index);
   - hard links (`New-Item -ItemType HardLink`), symlinks (file, dir,
     relative, absolute), junctions (`mklink /J`);
   - ADS (`Set-Content -Stream`), `Zone.Identifier`;
   - sparse (`fsutil sparse setflag` + `setrange`), NTFS-compressed
     (`compact /c`), WOF (`compact /c /exe:xpress4k|xpress8k|xpress16k|lzx`);
   - long names, Unicode names, names differing by case in a
     case-sensitive dir (`fsutil file setCaseSensitiveInfo`);
   - a heavily fragmented file (interleaved appends) to force
     $ATTRIBUTE_LIST;
   - files > 4 GiB (sparse, so the image stays small);
   - EFS file (`cipher /e`) to test refusal.
   Then `detach vdisk`. Convert to raw for our tests (we write a
   VHDX-to-raw reader in `tools/`; VHDX's format is a published
   Microsoft spec, MS-VHDX). Also capture the manifest with
   `tools/ntfs-compare` while attached.
3. **States**: images captured after `shutdown /s /hybrid` is not
   possible for a VHD; for the Fast Startup / dirty paths we
   synthesise $LogFile and $Volume states in copies of the clean image
   (our tool flips the restart-area flags and the $Volume dirty bit,
   fixups recomputed), plus a `hiberfil.sys` with each magic.
4. **BitLocker**: Windows 11 Home cannot encrypt a VHD with BitLocker
   To Go *(verify)*; a synthetic image with `-FVE-FS-` at offset 3 tests
   the refusal path. Real BitLocker images (for milestone 7) need a Pro
   machine or Sean's own drive's recovery key.
5. **Host unit tests**: fixup application and torn detection; run-list
   decode incl. negative offsets and sparse runs; LZNT1 against MS-XCA's
   worked example and Windows-compressed files; XPRESS-Huffman against
   MS-XCA examples; LZX against WOF files from step 2; $UpCase collation
   against Windows' ordering of the 20k-entry directory.
6. **Fuzzing** as in Security.
7. **Manifest diff** (Compatibility) on every image.
8. **On the laptop**: read-only mount of the real Windows partition;
   compare a manifest of `C:\Windows\System32` and a user folder with
   one Sean generates on Windows.

---

## Milestones

| # | Milestone | Lines |
|---|---|---|
| 0 | Prerequisites: GPT partition parsing, read-only `Blocks` handle type, NVMe multi-block reads, VFS ranged-I/O trait | (other designs) |
| 1 | Mount: boot sector, BitLocker detect, MFT bootstrap (incl. $ATTRIBUTE_LIST on $MFT), fixups, $Volume, $UpCase, $MFTMirr fallback | 700 |
| 2 | Records and attributes: attribute walk, resident/non-resident, run lists, $ATTRIBUTE_LIST gathering, $SI/$FN parsing | 800 |
| 3 | Directories: $I30 lookup and readdir, collation, namespaces, system-file hiding | 600 |
| 4 | Read: plain, sparse, initialized-size, named streams, stat | 400 |
| 5 | Dirty/Fast Startup/hibernation detection ($LogFile restart pages, hiberfil, $Volume), messages | 300 |
| 6 | Compression: LZNT1 (300), reparse points + symlinks/junctions/cloud (300), WOF with XPRESS-Huffman (450) and LZX (750) | 1,800 |
| 7 | BitLocker unlock with recovery password: FVE metadata, key stretch (SHA-256), AES-CCM unwrap of VMK/FVEK, AES-XTS sector decrypt (Muninn has no AES today) | 1,600 |
| - | VFS glue, caches | 500 |
| - | `tools/`: VHDX-to-raw, state synthesiser, `ntfs-compare` | 700 (Python/PowerShell) |
| - | Host tests, fuzz targets | 1,500 |

Reader total ~5,100 lines of Rust without BitLocker, ~6,700 with.
Milestones 1-5 read a typical data volume; 6 is needed to read Windows'
own system files on a CompactOS install; 7 only if C: is encrypted.

---

## Risks

1. **Device Encryption on the laptop** - everything above is useless
   against `-FVE-FS-` until milestone 7, which needs AES and a typed
   48-digit key (TPM unseal is not possible from a different OS by design).
   Check first.
2. **No spec.** Behaviours marked *(verify)* may be wrong; the Windows-
   made image corpus and manifest diff are the mitigation, and must
   exist before milestone 3 is called done.
3. **Fast Startup staleness**: read-only keeps Windows safe, but users
   may act on a stale view (copy an old version of a file). The banner
   is the only mitigation short of refusing.
4. **Decompressor bugs** - memory safety is Rust's, but wrong output is
   silent. Differential tests against Windows-produced files.
5. **Size of System32**: thousands of WOF'd files, LZX-heavy; loading
   Windows DLLs from C: may be slow enough to want a decoded-file cache
   on our own disk.
6. **Privacy**: other users' profiles readable by any Muninn process
   (Security). A policy decision, not a technical one.
7. **The write path** (section above) is a multi-month, high-risk project
   whose failure mode is a Windows install that won't boot. Recommended
   to stay out of scope.
