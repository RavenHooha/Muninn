# Storage, option A: ext4 as Muninn's system filesystem (design, 2026-12-22)

One of two designs written side by side. This one asks: if Muninn's own
system partition on the NVMe were **ext4, implemented by us in Rust inside
the kernel**, what would that look like, what would it cost, and where does
it fall short? The other design is a ground-up Muninn-native format. The
headings match so the two can be read row against row.

Design only. Nothing here has been built, and no disk was touched while
writing it.

**Licensing.** Linux's `fs/ext4` and `fs/jbd2` are GPL-2.0-only, and
e2fsprogs is mostly GPL-2/LGPL. Muninn is GPL-3.0. We can use them as a
source of *facts* (field offsets, flag values, the order things are
written in). We must not copy or closely paraphrase their code. Everything
below comes from the kernel.org on-disk format documentation
(`Documentation/filesystems/ext4/`), and the implementation has to be
written from that documentation too. The e2fsprogs *binaries* can be run
as separate programs (mke2fs, e2fsck, debugfs) for testing and repair.
That is aggregation, and it puts no obligation on our source.

---

## Summary (one paragraph verdict)

ext4 is a strong fit for the **Linux half and for speed**: extents,
htree directories, delayed allocation and JBD2 metadata journaling are
proven on billions of installs. It is also the **only option whose
output an independent, mature checker (e2fsck) and a second
implementation (the Linux kernel) can judge**, and that matters a great
deal for a filesystem written by one person and an AI. It is a
**mediocre fit for the Windows half**. Case-insensitivity exists
(`casefold`), but it is per-directory, it follows Unicode rules rather
than NTFS rules, and it must match Linux's Unicode 12.1 tables bit for
bit. Hidden/system attributes, alternate data streams and security
descriptors all have to go into xattrs by convention (Samba's and Wine's
conventions exist and are the ones to follow). Names are capped at 255
UTF-8 bytes, which is shorter than Windows allows. It is a **poor fit
for Muninn's capability model and for innovation**. The format has
nowhere to put a capability except an xattr that only Muninn honours,
and any new on-disk feature we invent either lives in xattrs or breaks
Linux compatibility. It also leaves real gaps we would carry forever:
**no data checksums, no snapshots, a fixed inode count, and no
transparent compression**. A read-write journaled implementation is
about 13–19k lines of Rust. Most of the work that actually decides
speed (page cache, NVMe queue depth, readahead) is needed under *any*
format. Verdict: **ext4 is the low-risk, high-interop choice and a
reasonable first system filesystem. It is not a home for anything new.
Choose it if "Linux can read and repair my disk" matters more than
capabilities, snapshots or data integrity in the format itself.**

---

## On-disk layout

### Where it lives

- A **GPT partition on the NVMe**, separate from the EFI System
  Partition. The ESP is never touched; it stays FAT32 and stays what the
  firmware reads. The USB stick stays FAT32 too: it is the boot medium,
  the log carrier and, under this design, the recovery medium.
- Partition type GUID: use a **Muninn-specific GUID** rather than Linux's
  generic `0FC63DAF-8483-4772-8E79-3D69D8477DE4`. Then "mount the system
  partition" can never mean "mount some Linux partition that happened to
  be there". Linux does not care about the type GUID when mounting by
  device, so interop is unaffected.
- `vfs::mount_all` today tries to mount FAT32 directly at the start of the
  NVMe (`Fat::mount` on the raw device). That has to become: parse GPT,
  then dispatch on partition type and superblock magic.

### Feature set (fixed at mkfs; the mount-time gate is below)

| Feature | On? | Why |
|---|---|---|
| 4 KiB blocks | yes | page-sized; matches NVMe LBA 4K formats and the page cache |
| `has_journal` (internal, inode 8) | yes | crash safety ([Crash consistency](#crash-consistency)) |
| `extents`, `64bit`, `flex_bg` | yes | large files and big disks; flex_bg groups the bitmaps and inode tables of 16 groups together, so metadata reads are sequential |
| `sparse_super`, `large_file`, `huge_file`, `dir_nlink`, `extra_isize` | yes | modern defaults |
| `ext_attr` | yes | the carrier for every Windows and Muninn extension |
| `dir_index` (htree), `filetype` | yes | indexed directories; d_type in readdir |
| `metadata_csum` (crc32c) + `metadata_csum_seed` | yes | catches torn or corrupt metadata on every read |
| `casefold` (encoding UTF-8 12.1, non-strict) | yes | Windows lookups ([Directories and lookup](#directories-and-lookup-incl-case-insensitivity)) |
| `orphan_file` | yes | crash-safe unlink-while-open without the old linked-list orphan chain |
| `large_dir` | maybe | only if a directory exceeds about 10M entries; a 3-level htree is more code |
| `ea_inode` | yes, phase 2 | xattr values larger than one block (ADS, big security descriptors) |
| `encrypt` (fscrypt) | later | encryption at rest |
| `verity` (fs-verity) | later | tamper-evident system files |
| `project` quota | later | "this game uses 11.2 GB" accounting |
| `inline_data` | **no** | saves space on tiny files but doubles every read and write path |
| `bigalloc`, `meta_bg`, `mmp`, `journal_dev`, `fast_commit` | **no** (fast_commit maybe later) | complexity without a need here |

- **Inode size 512 bytes** (Linux defaults to 256). In-inode xattr space
  goes from about 92 bytes to about 350. That fits `user.DOSATTRIB`, a
  Muninn label and a small security descriptor without a second block
  read per file. Cost: inode tables double in size.
- **Inode ratio one per 64 KiB.** On a 1 TB partition that is about 16M
  inodes × 512 B ≈ 8 GiB of inode tables (0.8 %), with `lazy_itable_init`
  so mkfs does not zero them. The inode count is **fixed at mkfs**, a real
  ext4 limitation ([Risks and unknowns](#risks-and-unknowns)).
- **Reserved blocks 1 %**, not the default 5 %: this is a single-user
  machine, and 5 % of 1 TB is 50 GB silently withheld.

### Structures we parse and write (all little-endian except the journal)

- Superblock at byte 1024, backups in groups 0, 1 and powers of 3, 5
  and 7 (`sparse_super`).
- 64-byte group descriptors (`64bit`), each with a crc16 or crc32c-derived
  checksum.
- Per group: a block bitmap, an inode bitmap and an inode table, packed
  across flex groups. Flags `INODE_UNINIT`, `BLOCK_UNINIT` and
  `ITABLE_ZEROED` must be honoured on read and maintained on write.
- Inodes: a 128-byte base, `i_extra_isize`, then the in-inode xattr area.
  `i_block[60 bytes]` holds an extent header plus up to 4 extents, or a
  fast symlink target.
- Extent tree: 12-byte header (magic `0xF30A`, entries, max, depth,
  generation), 12-byte index or leaf entries, and a tail checksum in every
  tree block.
- Directories: `ext4_dir_entry_2` records (inode, rec_len, name_len,
  file_type, name), with a 12-byte checksum tail per leaf block. In
  casefolded directories each entry also carries an 8-byte (hash,
  minor_hash) suffix.
- Journal: JBD2, **big-endian**, magic `0xC03B3998`.

### Mount-time feature gate (the safety valve for format drift)

- Any `incompat` bit we don't implement → **refuse to mount**.
- Any `ro_compat` bit we don't implement → **mount read-only**.
- Unknown `compat` bits → ignore them; the format promises they are safe
  to ignore.

This is the format's own contract, and it is what keeps a disk touched
by a newer Linux from being corrupted by us. It also means someone
running `tune2fs -O <newfeature>` from Linux can make Muninn's root
unmountable. Mitigated under [Risks and unknowns](#risks-and-unknowns).

---

## Crash consistency

### What ext4 gives

JBD2 journaling of **metadata**, in `data=ordered` mode. Every metadata
change (bitmaps, group descriptors, inodes, extent blocks, directory
blocks, xattr blocks) is grouped into a transaction. The new versions of
those blocks are written to the journal first. A commit block seals the
transaction. Only after that are the blocks written to their home
locations ("checkpoint"). In ordered mode, data blocks a transaction
newly allocates are written *before* that transaction commits, so a crash
never exposes stale data from someone else's freed blocks. The journal
records are checksummed (`CSUM_V3`), so a torn transaction is detected
and discarded rather than replayed.

### What it does not give (be clear about this)

- **File contents are not atomic.** An overwrite in place that is cut
  off by power loss leaves a mix of old and new blocks. Only metadata is
  consistent.
- **No data checksums.** `metadata_csum` covers metadata only. A flipped
  bit in a game asset or a document is not detected.
- **The delayed-allocation "zero-length file" trap.** A program writes a
  new file, renames it over the old one and never fsyncs. A crash can
  then leave the new name pointing at an empty file. Linux mitigates this
  with a heuristic (`auto_da_alloc`): on rename-over or
  truncate-to-zero, start writeback of the data before the metadata
  commits. **We must implement the same heuristic.** Windows programs
  using `ReplaceFile`, `MoveFileEx(REPLACE_EXISTING)` or save-to-temp
  depend on it implicitly.

### Muninn's commit protocol (ours, written from the format)

1. A transaction collects the metadata buffers it dirtied. Each
   operation reserves "credits" (a bound on blocks it may touch) up
   front, so a commit can never run out of journal space mid-way.
2. Commit:
   - (a) write the ordered data blocks and wait for them;
   - (b) write descriptor blocks plus copies of the metadata (and revoke
     blocks for metadata freed in this transaction);
   - (c) **cache flush**;
   - (d) write the commit block with FUA, or write it and then flush.
   Async commit (which skips the flush in (c) and relies on the commit
   checksum) is a later optimisation, not the default.
3. Checkpoint: write metadata to its home location in the background,
   flush, then advance the journal superblock's `s_start`.
4. Mount after an unclean shutdown (`INCOMPAT_RECOVER` set):
   - scan the log for the last complete, checksum-valid transaction;
   - collect revoke records;
   - replay every logged block that is not revoked by a later
     transaction;
   - flush, then clear `RECOVER`;
   - finally process the orphan file (finish truncates and frees inodes
     that were unlinked while still open).

   The procedure is fixed by the format. Linux replays a journal we wrote,
   and we replay one Linux wrote. That two-way check is the most valuable
   test available ([Testing strategy](#testing-strategy)).
5. Per-file **data journaling** where it matters. The on-disk inode flag
   `EXT4_JOURNAL_DATA_FL` (0x4000) is honoured by Linux. Muninn sets it
   on the registry hive and small config files, so their *contents*
   become atomic too. The cost is writing that data twice, which is fine
   for small files.

### What the drivers lack today (needed by any format, not just ext4)

- `nvme.rs` has no **Flush command** (opcode `0x00`) and no **FUA**
  (CDW12 bit 30). It should read the Volatile Write Cache bit from
  Identify Controller. Without flush, no journaling filesystem is crash
  safe on a drive with a write cache, and every consumer NVMe has one.
- `msc.rs` has READ(10)/WRITE(10) only. It needs **SYNCHRONIZE CACHE(10)**
  (`0x35`). Many USB sticks ignore it or lie, so ext4 on a stick is less
  safe than ext4 on NVMe. That is one more reason the stick stays FAT32.

---

## Directories and lookup (incl. case-insensitivity)

### Lookup path

The path walker resolves one component at a time:

1. Check the dentry cache (positive and negative entries).
2. On a miss, if the directory has `INDEX_FL`:
   - hash the name (half-MD4 by default, seeded by `s_hash_seed`; TEA
     and legacy hashes must also be supported to read disks made
     elsewhere);
   - walk `dx_root`, then `dx_node` (at most 2 levels, 3 with
     `large_dir`), binary-searching the 8-byte `(hash, block)` entries;
   - scan the one leaf block linearly, following the collision bit to
     the next leaf when it is set.
3. Otherwise scan the linear directory blocks.

For a 100k-entry directory that is about 3 block reads cold and zero
warm.

**readdir** in an htree directory returns entries in hash order, with the
position cookie *being* the hash. Muninn's `getdents`/`FindNextFile` must
use hash-based cookies, which stay stable across inserts. Plain byte
offsets break when a leaf splits.

### Case-insensitivity: the `casefold` feature

- It is **per directory**: inode flag `EXT4_CASEFOLD_FL` (`0x40000000`).
  It can only be set on an **empty** directory and is inherited by new
  subdirectories. The superblock declares the encoding: `s_encoding` =
  UTF-8 12.1, and `s_encoding_flags` without strict mode, so invalid
  UTF-8 is stored as opaque bytes and compared exactly.
- In a casefolded directory, names are stored **as typed**
  (case-preserving). The htree hash is computed over the
  **NFD-normalised, full-casefolded** form, and each entry carries that
  hash.
- **Muninn layout:** the Windows tree (whatever the personality maps to
  `C:\`, e.g. `/win`) is created casefolded at install time, so every
  directory under it inherits the flag. Linux trees (`/usr`, `/home`,
  container roots) stay case-sensitive.
- **Windows program opening a path in a case-sensitive directory** (e.g.
  a game reading from `/home`): the VFS falls back to a case-insensitive
  linear scan of that directory. It costs O(entries) per component, and
  if two names differ only in case the result is ambiguous: pick the
  exact match if there is one, else the first match. That is what Wine
  does on every Linux filesystem today.
- **Cost of casefold:**
  - Unicode NFD and full-casefold tables. We generate them with a Python
    tool from the Unicode 12.1 UCD files (UCD licence, permissive): about
    100–200 KB of table data plus about 600–900 lines of code.
  - Every compare and every hash pays a normalisation pass. Cache the
    folded form in the dentry cache.
  - The tables must reproduce **Linux's exact behaviour**. A mismatch is
    not a "close enough" bug: our hashes would disagree with Linux's, so
    Linux (and e2fsck) would fail to find entries we created, and the
    reverse.
- **Mismatches with NTFS** that we accept:
  - ext4 normalises, NTFS does not: `é` precomposed and decomposed are
    the same name on ext4 and two names on NTFS.
  - ext4 full casefold maps `ß` to `ss`: `straße` = `STRASSE` on ext4,
    not on NTFS.
  - NTFS uses the volume's own `$UpCase` simple-uppercase table.
  - Games and installers essentially never depend on these cases. Name
    collisions on copy-in are possible and must surface as a clear
    error.

---

## Permissions and capabilities

### What Muninn has today

Nothing to persist. `vfs` handles are bare indices (the comment promises
a generation counter; the struct has none). Processes hold up to 32
descriptors (`process::MAX_DESCRIPTORS`). There is no uid, no mode, and
no rights mask on a handle. DESIGN.md's model is the *lease*: resources
are **granted, revocable, accounted, subdividable**, and grantable by a
third party without the process cooperating.

### How that model applies to files

Most of a capability system lives **in memory, not on disk**:

- **A handle is the capability.** `Open` gains a `rights` mask (read,
  write, append, execute, list, create, delete, set-attributes,
  set-security) and a generation. Every operation checks the handle's
  rights, never the path.
- **Directory handles confine.** A process receives directory handles
  (its root, its install dir, granted user folders). Every open is
  relative to one of them, `openat`-style, and `..` cannot escape the
  granted root. This is Capsicum/Fuchsia-style, and it gives the
  "containers" note in GUESTS.md its namespace for free.
- **Revocation.** A grant is an entry in a kernel table. Handles point
  through it, so revoking the grant kills all handles derived from it.
  The generation counter makes stale numbers fail.

What must **persist on disk** is small:

1. **Standing grants** ("app X may read `~/Documents`"). These belong in
   a policy store (a file, or the registry), not on each file.
2. **Object labels**: "system file, only the updater may write",
   "belongs to principal P", "quarantined download". On ext4 the only
   carrier is an **xattr**: `trusted.muninn` (name index 4, `trusted.`).
   - Linux shows it only to root and copies it only with privileged
     `cp --preserve=xattr`; e2fsck treats it as opaque, which is what we
     want.
   - Format: versioned compact binary of about 16–32 bytes (label id,
     flags, owner principal id). With 512-byte inodes it sits in-inode,
     so there is **no extra I/O**.
3. **uid/gid/mode** stay populated and truthful for Linux programs and
   for Linux mounting the disk. A principal↔uid table maps Muninn
   principals to uids.

### Native ext4 bits worth using

- `EXT4_IMMUTABLE_FL` (0x10): Linux honours it too. Use it for system
  files.
- `EXT4_APPEND_FL` (0x20): for logs and the tally ring.

### The honest limit

Labels and capability xattrs are enforced **only by Muninn**. Anyone who
boots Linux, or mounts the disk elsewhere, ignores them entirely, and
root on Linux ignores mode bits too. That is true of every on-disk ACL
scheme without encryption. Only fscrypt (or block-level encryption)
enforces anything against an offline reader. The format is neutral here,
neither help nor hindrance; the capability model is a VFS and kernel
design that ext4 merely *stores labels for*.

---

## Windows semantics mapping

| Windows feature | ext4 carrier | Compatible with | Cost |
|---|---|---|---|
| Case-insensitive, case-preserving names | `casefold` directories (above); fallback scan elsewhere | Linux ≥ 5.2, e2fsprogs ≥ 1.45 | Unicode tables; per-dir only; NTFS rule mismatches |
| `FILE_ATTRIBUTE_READONLY` | clear the write bits in `i_mode` (Wine's mapping) **and** record the bit in DOSATTRIB | Wine, Linux | none |
| `HIDDEN`, `SYSTEM`, `ARCHIVE`, `TEMPORARY` | xattr `user.DOSATTRIB`, written as the `0x%x` hex string Wine writes (Samba reads the same name; its newer binary v3/v4/v5 forms must also be *read*) | Wine, Samba | ~32 bytes in-inode; zero extra I/O with 512-byte inodes |
| Dot-files as hidden | synthesised by the Windows personality, as Wine does | n/a | none |
| `DIRECTORY`, `REPARSE_POINT`, `SPARSE_FILE`, `ENCRYPTED` | derived from inode type, symlink, extent holes and the fscrypt flag | n/a | none |
| Creation time | `i_crtime` + `i_crtime_extra` (needs `extra_isize` ≥ 24, always true here) | Linux exposes it via `statx` | free. Windows can *set* creation time (`SetFileTime`). Linux has no syscall for that, but the on-disk field is ours to write, and e2fsck doesn't care |
| Last write, last access, change time | `mtime`, `atime`, `ctime` with nanoseconds via `*_extra` | exact | 100 ns ticks since 1601 ↔ ns since 1970 converts without loss. Range is 1901–2446; Windows allows 1601+, so pre-1901 dates clamp (rare) |
| Last access updates | default `relatime`-like policy | n/a | Windows itself defaults to lazy atime; matches |
| File ID / `nFileIndex` | inode number + `i_generation` | n/a | free; stable across renames, which NTFS also guarantees |
| Volume serial | low 32 bits of the superblock UUID | n/a | free |
| Hardlinks (`CreateHardLink`) | native | exact | free |
| Symlinks and junctions | native symlink (fast symlinks under 60 bytes live in the inode). The personality translates `C:\…` ↔ `/win/…` targets; junctions are presented as directory symlinks | Linux | translation logic in the personality |
| Alternate data streams | xattr `user.DosStream.<name>:$DATA` (Samba `streams_xattr` convention). Values over ~4 KiB go to an `ea_inode` | Samba | Stream I/O is whole-value read-modify-write, not seekable. Practical cap is 64 KiB (Linux's VFS xattr limit; bigger is legal on disk but Linux tools can't read it). Covers `Zone.Identifier` and most real uses; large streams are refused with `ERROR_FILE_TOO_LARGE` |
| Security descriptors | **Phase 1:** synthesised from owner, mode and Muninn label (as Wine does; Wine persists none). **Phase 2:** when a program sets a non-default SD, store the raw self-relative SD in `trusted.muninn.sd`. Identical SD sets share one xattr block (ext4 supports refcounted shared xattr blocks) | Samba's `security.NTACL` is a different NDR blob; we read it if present, don't write it | 100–300 bytes per file that has one; sharing makes the common case one block |
| Share modes, byte-range locks, oplocks | **in memory**, in the open table; nothing on disk | n/a | a VFS feature, not a format one |
| 8.3 short names | not stored; generated on demand for `GetShortPathName` | n/a | almost nothing asks |
| Name length | **255 bytes of UTF-8**. Windows allows 255 UTF-16 units, so a 255-character CJK name (~765 bytes) **cannot be stored** → `ERROR_FILENAME_EXCED_RANGE` | n/a | unfixable without breaking the format |
| Unpaired UTF-16 surrogates in names | WTF-8 encode. Non-strict casefold stores invalid UTF-8 as opaque bytes, compared exactly | n/a | edge case |
| Names that are legal on Linux but not on Windows (`:*?"<>\|`, trailing dot or space, `CON`, `NUL`, …) | the Windows personality maps them to the Private Use Area on listing, as Wine does, and refuses to create them | n/a | personality logic |

---

## Large files and allocation

### Extents and file size

- An initialised extent maps up to 32,768 blocks (128 MiB); an
  uninitialised one up to 32,767.
- The inode holds 4 extents; beyond that the tree grows one level per
  block of 340 entries.
- A contiguous 2 GB file is 16 extents: depth 1, one leaf block. An
  11 GB game install made of a few thousand files is a few thousand
  small trees. Offset→LBA is O(depth) ≤ 2 block reads cold, zero warm
  (cached in an in-memory extent map per inode).
- Maximum file size at 4 KiB blocks with `huge_file`: 16 TiB.

### Allocator (our design, not a port)

- **Free-space index.** Per flex-group, in memory, built lazily from the
  block bitmaps on first use: a sorted map of free runs. Bitmaps stay
  the on-disk truth; the index is a cache that can always be dropped
  and rebuilt.
- **Goal-directed.** A new file's first allocation goes near its inode's
  group (spreading directories across flex groups). Later allocations
  extend from the end of the file's last extent.
- **Delayed allocation.** `write()` only reserves space: it decrements an
  in-memory free counter so `ENOSPC` is reported *at write time*, never
  lost at writeback. Blocks are chosen at writeback, when the whole
  dirty range is known. An installer streaming 2 GB gets 128 MiB
  extents back to back.
- **Preallocation.**
  - `fallocate` / `SetEndOfFile` + `SetFileValidData` create
    **uninitialised extents**, which read as zeros without writing
    zeros.
  - Converting them on write is a split of the extent, journaled.
- **Truncate and punch-hole**: free extents and shrink the tree. This
  closes ARCHITECTURE.md's "no truncation to a length other than zero"
  gap as a side effect.
- **Fragmentation.** ext4 ages reasonably but has no online
  auto-defrag. An offline or online "move extents" defragmenter is a
  later, optional tool.

---

## Caching and read performance

This section is mostly **format-independent**, and it is where the
speed actually comes from. What ext4 adds is that its metadata is
compact and its extents are large, so the cache stays small.

- **Today:** `vfs::open` reads the **whole file into a `Vec` at open**.
  The NVMe shim moves one 4 KiB page per command through one scratch
  page, with one command in flight on one I/O queue, synchronously.
  Neither survives a 2 GB file, and the second caps throughput far below
  what the drive can do.
- **Block layer** (prerequisite):
  - PRP lists (or SGL) so one command moves up to the drive's MDTS,
    typically 128 KiB–2 MiB;
  - multiple outstanding commands, then one queue pair per core;
  - interrupt completion;
  - Flush/FUA.
  Then the `Blocks` trait grows async submit/complete. This matches
  PLAN.md's "completion-based I/O, not blocking calls everywhere".
- **Page cache:**
  - Per inode, a map from file page index to physical frame, 4 KiB
    pages; huge-page backing for large sequential files later.
  - Frames come from `memory.rs`'s free list, with CLOCK eviction under
    pressure.
  - Dirty pages are tracked per inode for writeback and delayed
    allocation.
  - The same pages back **file-backed `mmap`**, which `syscall.rs`
    refuses today (`MMAP` returns `ENOSYS` without `MAP_ANONYMOUS`).
    PE images, Linux shared objects, and engines that map asset bundles
    need it.
- **Buffer cache** for metadata, keyed by block number. The journal pins
  blocks in it until checkpoint.
- **Readahead:**
  - Detect sequential access per open file and grow the window from
    128 KiB to 2–8 MiB.
  - Because extents are known, readahead is clipped to extent
    boundaries and issued as a few large commands.
  - Game asset loading is "open a big archive, then many medium reads
    at scattered offsets". With extent maps cached, each read is one
    NVMe command per contiguous span. Random 4K-per-command I/O is the
    thing to avoid, and the format avoids it.
- **Dentry and inode caches**, including negative entries. Casefolded
  directories key the cache on the folded name.
- **Fits the lease model:**
  - A lease's `memory` grant can pin a game's page-cache pages, so they
    are excluded from reclaim.
  - Readahead and writeback run on the requester's cores, not in a
    background daemon, which honours ARCHITECTURE.md's "no background
    anything".
  - The checkpoint thread is the one standing exception every
    journaling filesystem needs. It is idle unless there is dirty
    metadata.

---

## VFS integration

The VFS is already the "one layer that talks to every format": FAT32 now,
ext4 here, anything else later behind the same interface. Choosing ext4
for the system partition does not stop the VFS from mounting FAT, ISO9660
or a Muninn-native format beside it. What has to change in `vfs.rs`:

1. **Backends.** `Mount.fs: Fat` becomes `fs: Backend`, an enum
   `{ Fat(Fat), Ext4(Ext4) }`, keeping the file's own
   enum-over-trait-object reasoning. It becomes a trait once there are
   three or more backends.
2. **A real namespace.** Today every call searches all volumes in mount
   order and the first match wins. Replace that with **mount points**:
   ext4 at `/`, the stick at `/boot` or `/media/stick`, and the ESP not
   mounted at all. The removable-first write preference stays as a
   *policy for logs* (BOOT.LOG and VERDICT.TXT go to the stick), not as
   a property of every write.
3. **Inode-based handles.** `Open { volume, ino, generation, pos, rights,
   flags }`, with no `data: Vec<u8>`. Reads and writes go through the
   page cache.
4. **Rights on handles and `*at` operations** relative to a directory
   handle ([Permissions and capabilities](#permissions-and-capabilities)).
   Linux `openat(dirfd, …)` stops ignoring `dirfd`.
5. **`stat` returns a struct**, not `Option<bool>`: type, mode, uid, gid,
   size, blocks, nlink, ino, the four times, the DOS attributes and the
   Muninn label. `entry()` returns the same. kernel32's
   `GetFileAttributes*` and `FindFirstFile*`, which hardcode
   `FILE_ATTRIBUTE_NORMAL` today, start returning real data.
6. **New operations:**
   - `truncate(len)`, `fallocate`, `fsync`/`fdatasync` (→
     `FlushFileBuffers`)
   - `link`, `symlink`, `readlink` (`READLINK` returns `EINVAL` today)
   - `rename` with an atomic replace flag, across directories
   - `getxattr`, `setxattr`, `listxattr`, `removexattr`
   - `getdents` with opaque cookies
   - `statfs` (free space, free inodes)
7. **A case-insensitive lookup flag** per call. The Windows personality
   sets it, and it uses casefold when the directory has the flag or the
   fallback scan when it doesn't.
8. **Locking.** `vfs` holds the global `MOUNTS` lock across disk I/O
   today. Change that to per-volume and per-inode locks, so a game
   reading assets does not stall behind a log write. This is DESIGN.md's
   "remove the occasion for conflict".
9. **The `Blocks` trait moves out of `fat.rs`** into a block module, with
   flush, FUA, async submit and partition offsets.

---

## Repair, tooling and interop

- **Linux can mount and fsck it.** The chosen feature set is all
  mainline: `orphan_file` needs Linux ≥ 5.15 and e2fsprogs ≥ 1.47;
  casefold needs ≥ 5.2 / 1.45; the rest is old. Any Linux live USB can
  mount, read, back up and `e2fsck` Muninn's root. That is the strongest
  argument for ext4.
- **Windows host.** No native ext4 support. `wsl --status` on this
  machine reports WSL2 as the default, with two distros (`wsl -l -v`):
  `docker-desktop` and **`archlinux`** (both stopped). Whether
  e2fsprogs is installed in the Arch distro was not checked, because
  starting it was out of scope. If it is absent, `pacman -S e2fsprogs`
  provides `mke2fs`, `e2fsck`, `debugfs`, `dumpe2fs` and `tune2fs`. All
  of them work on **image files**, so testing never touches a real disk.
  WSL2's real Linux kernel can also loop-mount those images as root,
  which gives a second, independent implementation to compare against.
- **Repair on Muninn, without writing an fsck:**
  - At mount: verify the superblock and group-descriptor checksums,
    replay the journal and process orphans. That is roughly 1k lines
    and part of the core.
  - Full repair: run **e2fsck itself** as a Linux-personality program.
    It is a static musl binary, and Muninn already runs static Linux
    binaries such as busybox. The partition must be unmounted, so it
    runs from the **stick-booted maintenance mode**. That needs a
    block-device node (`/dev/nvme0n1pN`) and a handful of ioctls.
  - Writing our own full fsck is optional and comes late: about 4–6k
    lines.
- **Other OSes:**
  - macOS and Windows natively: no. Third-party drivers (Paragon, old
    `ext2fsd`) have spotty support for `metadata_csum`, `64bit`,
    casefold and `orphan_file`, so don't count on them.
  - WSL2's `wsl --mount` can attach a physical ext4 disk on a Windows
    host. It needs admin and is a deliberate act; nothing here does it.
- **Inspection:**
  - `debugfs -R 'stat <ino>'`, `dumpe2fs -h`, `e2fsck -fn` (read-only
    check) and `filefrag -v` (extent layout) answer "what did our
    driver actually write" without our own tools.
  - Cheap Rust reference: the **`ext4-view`** crate (Apache-2.0/MIT,
    `no_std` + `alloc`, read-only) is licence-compatible as a reference
    or a test oracle. Its write-capable fork `ext4plus` is alpha.

---

## Testing strategy

1. **The core builds as a `no_std` crate** with a `Blocks`
   implementation over a file, so `cargo test` on the Windows host
   exercises it against image files without booting.
2. **Golden images from Linux.**
   - Scripts in WSL run `mke2fs` with the exact feature set, then
     populate the image with `debugfs -w` or a loop mount:
     - deep trees;
     - a 100k-entry htree directory;
     - casefolded directories with tricky names (`ß`, combining marks,
       invalid UTF-8);
     - sparse files;
     - a 2 GB file;
     - xattrs in-inode, in a block and in an `ea_inode`;
     - fast and slow symlinks;
     - hardlinks;
     - Wine-written `user.DOSATTRIB`.
   - Our reader must produce byte-identical contents and metadata,
     checked by a manifest the script also emits.
3. **Write-then-judge.** After every write-path test, run `e2fsck -fn`
   on the image; zero complaints is the pass condition. Then loop-mount
   it in WSL and diff the contents against the expected manifest. This
   checks the *write* path against both independent implementations.
4. **Crash testing (the important one).**
   - Record every block write and every flush our driver issues, the way
     `dm-log-writes` and CrashMonkey work.
   - Replay prefixes cut at every flush boundary, and at random points
     with unflushed writes dropped or reordered within a flush epoch.
   - For each cut: our mount (journal replay) must succeed, `e2fsck -fn`
     must be clean, and fsynced data must be intact.
   - Cross-check by letting **Linux** replay the same cut image, and let
     our driver replay journals Linux wrote.
5. **Fuzzing.**
   - `cargo fuzz` in WSL on mount, walk and read of mutated images.
   - Two harnesses: one with checksums intact, which tests the
     rejection gate, and one that **recomputes checksums after
     mutation**. Otherwise the fuzzer never gets past crc32c.
   - Invariant: no panic, no unbounded allocation, no loop. Errors are
     values.
6. **In QEMU**: attach an ext4 image as a second NVMe namespace or a
   virtio disk, and script boots with `console.py`. The tally gets
   counters for `ext4.read`, `ext4.commit`, `ext4.replay` and
   `ext4.csum_fail`.
7. **On the laptop, last**: a dedicated GPT partition created from
   Linux, used read-only first, then read-write. Never the ESP, never
   the stick.
8. **Casefold conformance**: hash and compare every name in a generated
   corpus (all of Unicode 12.1's casefold and normalisation edge cases)
   with both our code and Linux (`chattr +F` directory, create, then
   `debugfs` dumps the stored hashes). Equality is required.

---

## Build plan (milestones in order, each with a rough Rust line-count estimate; read-only first is fine)

Line counts are kernel Rust, excluding tests and generated tables. For
scale, `fat.rs` is 914 lines and the kernel is about 80k.

| # | Milestone | Lines |
|---|---|---|
| M0 | **Block layer**: `Blocks` out of `fat.rs`; GPT parsing; NVMe Flush and FUA, PRP lists, several commands in flight; MSC SYNCHRONIZE CACHE; crc32c (SSE4.2 instruction plus table fallback). *Needed by any format.* | 700–1,000 |
| M1 | **Read-only ext4**: superblock and feature gate, group descriptors, inodes, extent tree, linear and htree directories (half-MD4, TEA, legacy hashes), symlinks, xattr read (in-inode and block), checksum verification, the defensive parse layer | 2,000–2,600 |
| M2 | **VFS rework**: mount points, inode handles with rights and generation, `stat` struct, `*at`, readdir cookies, per-volume locks; kernel32 and Linux syscall plumbing for the new calls | 1,200–1,800 |
| M3 | **Page cache + buffer cache + readahead + file-backed mmap** | 1,500–2,200 |
| M4 | **Write path, journal-less** (dev only, images only): block and inode allocators with free-run index, extent insert/split/merge, directory insert/delete with htree leaf split, truncate, unlink, rename, link, xattr write, checksum maintenance | 3,500–5,000 |
| M5 | **JBD2**: transactions and credits, commit, checkpoint, revoke, replay, orphan file; `auto_da_alloc`; fsync | 2,000–2,800 |
| M6 | **Delayed allocation + writeback + ENOSPC reservation + fallocate / unwritten extents** | 1,000–1,500 |
| M7 | **Casefold**: table generator (Python, host), NFD and casefold lookups, hashed dirents, fallback scan | 600–900 (+ generated tables) |
| M8 | **Windows mapping**: DOSATTRIB, crtime, ADS via xattr and `ea_inode`, SD storage and sharing, name validation and PUA mapping (kernel + kernel32) | 900–1,300 |
| M9 | **Capability labels**: `trusted.muninn`, grant table, rights enforcement on every VFS op | 600–1,000 |
| M10 | **Install flow**: our own `mkfs` (or ship `mke2fs` run by the Linux personality from the stick), maintenance mode with e2fsck, a block-device node | 800–1,500 |
| — | *Core total M0–M10* | **≈15–21k** (≈13–19k excluding M0, which any format needs) |
| Later | fscrypt (AES-256-XTS + CTS names, HKDF-SHA512, key sealed to TPM) | 1,500–2,500 |
| Later | fs-verity (SHA-256 Merkle tree, signed manifest) | 800–1,200 |
| Later | project quotas; fast_commit; online defrag | 800 / 1,500 / 1,000 |

Each milestone ends in something usable:

- **M1**: read Linux-made disks (an Arch partition, a game copied from
  Linux).
- **M3**: games load from ext4 at full speed, read-only.
- **M5**: Muninn's root can be read-write and crash safe.
- **M7–M8**: the Windows tree works properly.

---

## Risks and unknowns

- **Format drift and the feature gate.** Linux keeps adding features.
  If anyone enables an incompat feature from Linux (`tune2fs`), Muninn
  refuses to mount its own root. Mitigation: the maintenance mode on
  the stick names the exact feature bit that blocked the mount. Muninn's
  own docs say not to run `tune2fs -O` on the system partition. It is
  still a standing risk of sharing a format we don't control.
- **Exact-match obligations:**
  - Casefold Unicode tables (12.1, NFD + full casefold);
  - the half-MD4 and TEA hashes with their signed and unsigned
    variants;
  - crc32c seeding for each structure;
  - JBD2 tag formats.
  Each is a bit-exact contract with another implementation. A bug is
  silent corruption *as Linux sees it*. The upside is that it is
  testable to the bit ([Testing strategy](#testing-strategy)).
- **Clean-room discipline.** The implementation has to come from the
  docs, not from reading `fs/ext4/*.c` side by side. Where the docs are
  thin (journal replay corner cases, htree collision handling, the
  orphan file), the temptation to read the GPL-2 source for structure
  is real. Mitigation: read it for *facts* only, write down the facts,
  write the code from the notes.
- **No data checksums.** Bitrot in file contents is undetectable except
  for fs-verity files. Bolting data checksums on is not possible
  without a format fork.
- **No snapshots.** `RO_COMPAT_HAS_SNAPSHOT` is a dead out-of-tree
  feature. Rollback, "undo the update" and consistent backups must come
  from elsewhere: a block-level snapshot layer under the filesystem, or
  file-level backup.
- **Fixed inode count.** It is chosen at mkfs. Millions of tiny files
  (node_modules, mail) can fill the inodes while space remains: "disk
  full" with gigabytes free.
- **255-byte name limit**, which affects long non-Latin Windows names.
- **Delayed-allocation surprises**: the zero-length-after-crash class.
  Mitigated by `auto_da_alloc`, but it is a heuristic, not a guarantee.
- **Kernel-mode parsing of untrusted media.** A panic in ring 0 halts
  Muninn (ARCHITECTURE.md: "a fault from ring 0 still halts"). Every
  on-disk field is attacker-controlled on a USB stick. See
  [Security](#security).
- **Effort is front-loaded and sequential.** Nothing is writable until
  M4–M5. Muninn's root stays on FAT/stick until then.
- **Unknown:** whether the Arch WSL distro has e2fsprogs (not checked).
  Whether the laptop's NVMe has room for a new partition, or whether
  something else lives on it (not checked; nothing touched).

---

## Priorities

### Speed

**Serves it.**

- Extents make offset→LBA nearly free, and a 2 GB file is 16 extents.
- Htree gives O(log) directories.
- Delayed allocation plus goal allocation lays an 11 GB install out
  contiguously.
- flex_bg packs metadata together.
- The journal writes metadata twice but data once (ordered mode). For
  read-heavy game loading the journal costs nothing.

**Falls short.**

- Speed is dominated by work the format doesn't do: page cache,
  readahead, NVMe queue depth and transfer size. Today one 4 KiB
  command at a time caps everything regardless of format.
- Casefold adds a normalisation pass per lookup in the Windows tree
  (cached).
- fsync-heavy workloads pay full journal commits until fast_commit
  (deferred).

### Ease of use

**Serves it.**

- Journal replay and orphan cleanup are automatic at mount, so the user
  never runs fsck after a power cut.
- Errors are recorded in the superblock (`s_state`, `s_first_error_*`,
  `s_last_error_*`), so Muninn can say *what* broke and when.
- Real repair exists and is mature: e2fsck, run from stick-booted
  maintenance mode with one action ("Check and repair system disk").
- Any Linux live USB can rescue the files. That is the ultimate "I
  didn't lose my files" guarantee.
- Project quotas (later) give honest per-app and per-folder usage
  without walking trees.
- Sensible defaults chosen here: 1 % reserved, not 5 %; 512-byte
  inodes; casefold only where Windows lives.

**Falls short.**

- **No snapshots**: no "roll back the last update", no instant
  consistent backup.
- **No undelete**: freed extents are cleared. A recycle bin has to be a
  VFS or shell feature (move, don't unlink).
- **Fixed inode count** can cause "full" with space free.
- Free-space reporting has ext4's quirks: reserved blocks, and
  delayed-allocation reservations not yet on disk. `statfs` must present
  these plainly.
- A disk touched by a feature-enabling Linux tool may refuse to mount.

### Security

**Serves it.**

- **Integrity:** `metadata_csum` (crc32c) on every metadata structure
  and every journal block catches corruption and torn writes.
- **Tamper evidence:** fs-verity (in the format, Linux-compatible) gives
  per-file SHA-256 Merkle trees, verified on every read. Combined with a
  signed manifest of verity digests, this is a file-granular version of
  PLAN.md's "Merkle-tree root filesystem". It also fits the Nix-style
  content-addressed store note.
- **Encryption at rest:** fscrypt v2 policies per directory: AES-256-XTS
  contents, AES-256-CTS names, per-file keys via HKDF-SHA512. The master
  key is sealed to TPM PCRs, as PLAN.md's measured boot already intends.
  `crypto.rs` already has AES for TLS. Linux can read it with the key.
- **Capability-enforced access**: handle rights, confinement by
  directory handle and revocable grants in the VFS. Labels are stored in
  `trusted.muninn`, and `IMMUTABLE_FL` and `APPEND_FL` are also honoured
  by Linux.
- **Untrusted images (a malicious ext4 USB stick must not crash or
  compromise the kernel):**
  - a parse layer where every on-disk read is a bounds-checked accessor
    returning `Result`; no indexing, no `unwrap`, no `as usize` without
    a check;
  - hard caps: extent depth ≤ 5, htree depth ≤ 3, symlink hops ≤ 40,
    `rec_len` within the block and 4-aligned, `name_len` ≤ `rec_len` −
    8, extents within the filesystem and not overlapping metadata,
    inode numbers in range, xattr offsets inside their region;
  - no allocation sized from an unvalidated on-disk count;
  - cycle detection on directory and extent walks;
  - checksums verified first, but **never trusted as a security
    boundary**: crc32c is not cryptographic, and an attacker recomputes
    it;
  - policy: removable ext4 mounts **read-only, no-exec** until the user
    grants more;
  - the fuzzing described above, including the
    checksum-recomputing harness.
  - Longer term: parse untrusted removable media in a **user-mode
    filesystem process**, so a parser bug costs a process, not the
    machine.

**Falls short.**

- No data checksums: silent corruption of file contents outside
  fs-verity files.
- crc32c detects accidents, not attackers. Only fs-verity and a signed
  manifest detect tampering, and only for read-only files.
- fscrypt leaves metadata visible: file sizes, timestamps, directory
  structure, xattr existence. Full concealment needs block-level
  encryption underneath; LUKS2 keeps Linux interop.
- Capability labels are meaningless to any other OS that mounts the
  disk unencrypted.
- The ext4 parsing surface is large: many structures, legacy hash
  variants and two extent and xattr locations.

### Compatibility

**Serves it.**

- **Linux programs**: native, nothing emulated. Modes, uids, symlinks,
  hardlinks, sparse files, atomic rename, xattrs, `O_TMPFILE`, `statx`
  birth time, d_type.
- **Windows programs**: case-insensitive lookup in the Windows tree, all
  four timestamps including settable creation time, DOS attributes
  through Wine's and Samba's own xattr conventions, `Zone.Identifier`
  and small ADS, stable file IDs, hardlinks and symlinks.
- **Other OSes**: Linux reads, writes and repairs the disk natively. A
  Windows host can reach it through WSL2. Our xattr choices are the ones
  Samba and Wine already use, so a Muninn disk opened under Linux with
  Wine sees the same hidden and system bits.

**Falls short.**

- Names over 255 UTF-8 bytes.
- Casefold follows Unicode rules, not NTFS's (`ß`, normalisation).
- Directories outside the casefolded tree need a slow, ambiguous
  fallback scan.
- ADS capped at about 64 KiB and not seekable.
- SD fidelity is synthesised, not stored, until a program sets one.
- No native Windows or macOS access without third-party drivers.

---

## Scorecard (rate 1-5 on: crash safety, capability fit, Windows fit, Linux fit, speed, implementation size/effort (5 = smallest), maturity/proven-ness, tooling/interop, room to innovate — one line of justification each)

| Criterion | Score | Justification |
|---|---|---|
| Crash safety | **4** | JBD2 metadata journaling with checksummed commits is proven, and per-file data journaling exists for config and the registry. Contents are not atomic, there are no data checksums, and delayed allocation needs the `auto_da_alloc` heuristic |
| Capability fit | **2** | No native concept. Labels go in an xattr only Muninn honours; the real model lives in VFS handles and is format-neutral |
| Windows fit | **3** | Casefold, crtime and xattr conventions (Wine/Samba) cover most of it. NTFS-vs-Unicode case rules, the 255-byte names and the 64 KiB unseekable ADS cap are permanent seams |
| Linux fit | **5** | It *is* Linux's filesystem: every POSIX semantic is native |
| Speed | **4** | Extents, htree, delayed allocation and flex_bg are proven fast for large-file reads and installs. The ceiling is our page cache and NVMe queueing, not the format; there is a metadata double-write and casefold normalisation cost |
| Implementation size/effort (5 = smallest) | **2** | ≈13–19k lines for read-write journaled with casefold. Bit-exact obligations (hashes, Unicode tables, crc seeding, JBD2 tags) plus legacy variants we must at least read |
| Maturity/proven-ness | **4** | The format is among the most deployed on Earth and e2fsck can independently judge our output; our implementation of it would still be new code |
| Tooling/interop | **5** | mke2fs, e2fsck, debugfs and the Linux kernel itself as test oracles (WSL2 Arch on this host); any Linux machine can mount and repair the disk |
| Room to innovate | **1** | The format is someone else's contract. Anything new goes in xattrs or forks compatibility: no snapshots, data checksums, compression or capability-native objects without leaving ext4 |
| Ease of use | **3** | Automatic replay, mature repair and Linux rescue-ability. No snapshots or undelete, a fixed inode count, and reserved-space quirks |
| Security | **3** | metadata_csum, fscrypt and fs-verity are all in-format and Linux-compatible. No data checksums, crc is not tamper-proof, fscrypt leaks metadata, and the untrusted-media parsing surface is large |
