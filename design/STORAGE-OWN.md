# A Muninn-native filesystem (design, 2026-12-22)

Working name **Mimir**, after the well Odin gave an eye to drink from.
This is the "design it from the ground up" half of a comparison; the other
half (implementing ext4 ourselves) is written independently. Design only:
nothing here has been built or run.

**Decision (Sean, 2026-12-22): Mimir is Muninn's system-partition format.**
The ext4 comparison is kept in STORAGE-EXT4.md for the record.

What the code has today, and what this design starts from:

- `vfs.rs` is name-based. A file opens by path, the whole file is read into
  a `Vec<u8>` at open time, and a lookup tries every mounted volume until one
  answers ("a question of luck rather than of path"). One global `MOUNTS`
  lock is held across every operation. Writes are whole-file `create`,
  `append` or truncate-to-zero. `stat` returns `Option<bool>`.
- `fat.rs` holds the `Blocks` trait (sync `read`/`write`/`read_many` by LBA)
  and MBR-only partition probing. There is no GPT parser.
- `nvme.rs` has one I/O queue of 64 slots used one command at a time,
  transfers capped at one 4 KiB page ("anything larger needs a PRP list"),
  everything bounced through one scratch page, and a sector `write` that
  reads a whole page and writes it back. It has no Flush command and no FUA,
  so **no filesystem on this driver can be crash-safe yet**, whichever one we
  pick.
- There are no users: `getuid` and the auxv return 0. Handles are numbers in
  a global table and carry no rights. The capability idea that exists is the
  lease (`lease.rs`, `DESIGN.md`): resources are *granted from outside the
  process*, and the process does not ask. `GUESTS.md` plans containers as
  "a namespace layer over the VFS and process tree". `PLAN.md` asks for a
  Merkle-verified read-only system partition, completion-based I/O, and
  Nix-style atomic, rollback-able system identity.
- `crypto.rs` has SHA-256, HMAC, HKDF, ChaCha20 and Poly1305, written for
  correctness rather than speed.

---

## Summary

Mimir is a copy-on-write filesystem built around **one checksummed B+tree
format**. That format is used twice: a small catalog tree of subvolumes, and
one filesystem tree per subvolume. Every object (file, directory, stream,
symlink) is a range of keys in that tree. A commit writes new nodes, flushes,
then writes a commit record into a ring, so the disk always holds a complete
old state or a complete new one. Parent pointers carry the child's checksum,
which makes the whole volume a Merkle tree. With a cryptographic hash and a
signed root, that gives the verified system partition PLAN.md asks for at no
extra cost. Directories have a single index keyed by the hash of the
**case-folded** name and keep exact names inside each entry. One index
therefore answers both a Linux case-sensitive lookup and a Windows
case-insensitive one. Per-file security is a shared policy record that
carries Muninn compartments and rights next to POSIX mode/uid/gid and an
opaque Windows security descriptor. Enforcement lives in the VFS, as rights
fixed into handles at open time.

Verdict: it fits Muninn's semantics and goals (Windows+Linux personalities,
capabilities, verified boot, containers, atomic system upgrades) better than
any existing format can. It costs more code than ext4 (about 25–30k lines
of Rust for the filesystem, fsck and host tools, plus about 6.5k lines of
block/VFS work that *either* design needs). It starts with zero maturity,
and no other OS can read it, so every recovery tool is ours to write. It is
the right choice only if the project accepts owning a filesystem the way it
already owns a GPU driver.

## On-disk layout

**Units.** 4 KiB blocks. 16 KiB tree nodes. All integers little-endian. The
partition is a GPT partition with a Muninn-specific type GUID. Mimir never
probes or mounts anything without that GUID and a valid anchor, which keeps
the same paranoia `Fat::mount_at` has.

**Fixed regions** (the only fixed locations on the disk):

| Offset | Size | What |
|---|---|---|
| 0 | 4 KiB | **Anchor**: magic, format version, feature bits (compat / ro-compat / incompat), volume UUID, block and node size, checksum algorithm, case-fold table version, the per-volume SipHash key for name hashing, partition length. Written at mkfs and resize only. |
| 4 KiB | 8 × 4 KiB | **Commit ring**, primary. |
| end − 36 KiB | 36 KiB | Backup anchor and a mirror commit ring. |

Everything else is allocatable space, divided into 1 GiB **allocation
groups**. The groups exist only for allocator locality and locking. They
have no on-disk headers.

**Commit record** (one ring slot): magic, txg (transaction-group number,
u64, strictly increasing), wall time, mount count, catalog-root block
pointer, space-log checkpoint pointer and log tail, next object id, used and
free block counters, and a checksum of the record. Slot = `txg mod 8`, and
each record is written to both rings.

**Block pointer** (64 bytes). Every tree link and every data extent uses it:

```
lba        u64   in 4 KiB units
lba_dup    u64   second copy for metadata (0 if none)
len        u32   in 4 KiB units
kind       u8    node level / data / log
flags      u8    dup, encrypted, compressed(reserved)
birth      u48   txg in which this block was written
check      [u8; 32]  crc32c in 4 bytes, or a 256-bit hash / AEAD tag
```

**Tree nodes.** Header: magic, level, item count, owning tree id, txg,
volume-UUID fragment, own checksum. The checksum appears both in the header
and in the parent pointer. The parent copy is the one trusted. The header
copy lets a salvage scan recognise nodes with no parent. Leaves keep item
headers at the front and item bodies at the back. Internal nodes hold
(key, block pointer) pairs, about 200 per node, so four levels address
more than 10⁹ leaves.

**Key** = `(object: u64, kind: u8, offset: u64)`, sorted in that order. The
item kinds:

| kind | offset | body |
|---|---|---|
| `INODE` | 0 | type, mode, uid, gid, nlink, size, alloc size, btime/mtime/ctime/atime (i64 ns), Windows attribute bits, flags (casefold-strict dir, immutable, append-only, sealed), policy id, rdev |
| `PARENT` | hash(parent, name) | (parent id, name): one per hard link. It is the back-reference that makes path-from-handle and repair possible. |
| `DIRENT` | foldhash(name) | bucket of {exact name, child id, type} |
| `XATTR` | hash(name) | name + value (Linux xattrs, POSIX ACL blobs) |
| `STREAM` | hash(name) | named data stream → stream object id, or inline value if small |
| `EXTENT` | file offset | block pointer, or inline bytes for small files (≤ 2 KiB) |
| `CSUM` | file block index | array of per-4 KiB checksums for one extent run |
| `POLICY` | policy id | shared security record (see Permissions); lives under a reserved object id |
| `ORPHAN` | object id | object unlinked but still open; reclaimed at mount |

Object ids are never reused. That makes them stable inode numbers for Linux
and stable 64-bit FileIds for Windows, and no generation number is needed.

**Free space is not in the tree.** It lives in an append-only **space log**:
per txg, a list of (alloc or free, start, length), plus a periodic
checkpoint of the free-extent set. The idea comes from ZFS space maps, done
our own way. At mount, the in-memory free map is the checkpoint plus the
replayed log. The space log is *derived* data: fsck can always rebuild it by
walking the trees. Version 1 may skip the log and rebuild at mount, which
costs about 0.2–1 s for a few hundred GB of metadata on NVMe. The log is
added once mount time matters.

## Crash consistency

**Model: copy-on-write plus a commit ring.** No live block is ever
overwritten.

1. Operations modify nodes in memory. The first change to a node in a txg
   copies it. Dirty nodes get disk addresses only at commit, which is
   delayed allocation for metadata, so a commit writes its metadata as a
   few large sequential runs.
2. A txg closes every 5 s, at 512 MiB dirty, or on `fsync` /
   `FlushFileBuffers`. Closing freezes the dirty set; a change to a frozen
   node simply copies it again into txg+1, so writers are never blocked for
   the length of the I/O.
3. Commit order: write all new data blocks and nodes (both copies for
   metadata) → **NVMe Flush** → write the commit record to both rings with
   FUA (or write, then Flush).
4. A block freed in txg T is not reused before T+4. The last four committed
   roots therefore stay intact on disk, so mount can **rewind** to an older
   root if the newest one is damaged.

**What survives a power cut.** Metadata and data are always the complete
state of some committed txg, so writes are never torn. File data is
atomic per txg: a file has either its old contents or its new contents,
never a mix, because data is copy-on-write too. Rename-over-replace is
atomic. Nothing is replayed at mount: mount reads 16 ring slots, takes the
highest valid txg whose root node verifies, and falls back down the ring
if it does not.

**Checksums.** crc32c (hardware `crc32` instruction) is the default for
metadata and data. A per-subvolume option uses SHA-256 (with SHA-NI on this
Ryzen) for tamper evidence; sealed subvolumes always use it. Data checksums
are per 4 KiB block, in `CSUM` items keyed by file block, so a 4 KiB random
read verifies without reading a whole extent. The cost is 4 bytes per
4 KiB (0.1%), or 32 bytes (0.8%) with SHA-256. Checksums are verified on
every read. A mismatch on metadata is repaired from the DUP copy. A
mismatch on data returns EIO for that range and records which file it was.

**fsync cost.** An fsync commits the whole txg, typically tens of nodes
plus two flushes, which is roughly 1–3 ms on a consumer NVMe. Concurrent
fsyncs share one commit. A ZIL-style intent log for small fsyncs is a
deliberate later addition, built only if measurements ask for it.

**Prerequisites in the driver** (shared with ext4): Flush (opcode 0x00), the
FUA bit, reading the Volatile Write Cache field from identify, and
completion-driven writes. Today's `Shim::write` does a page read plus a
page write for each 512-byte sector. Crash safety is impossible on top of
that, because nothing orders writes against a flush.

## Directories and lookup (incl. case-insensitivity)

**One index, both semantics.** A directory's entries are `DIRENT` items
keyed `(dir, DIRENT, foldhash(name))`:

- `fold(name)` = Unicode simple + common case folding (CaseFolding.txt, C+S),
  applied per code point. There is **no** normalization (NFC/NFD), matching
  NTFS and ext4-casefold behaviour. Invalid UTF-8 bytes fold to themselves.
  Windows names arrive as UTF-16 and are stored as WTF-8, so unpaired
  surrogates round-trip.
- `foldhash` = SipHash-1-3 of the folded bytes, keyed with the per-volume
  key from the anchor. Names chosen by an attacker cannot force collision
  chains.
- Each item is a bucket of `{exact name bytes, child id, type}`. Collisions
  share the bucket.

**Lookup:**

- *Linux / native (case-sensitive)*: hash the folded name, find the bucket,
  compare exact bytes.
- *Windows (case-insensitive, case-preserving)*: same bucket, compare folded
  bytes. If one entry matches, return it. If an exact-case match exists,
  prefer it. If several entries match only by fold (possible only in a
  non-strict directory that a Linux program populated), the lookup fails
  as ambiguous (decided 2026-12-22, agreed with design/VFS.md: guessing is
  how a save overwrites the wrong file).
- *Create*: in a directory flagged **casefold-strict** (inherited by
  children; set by default on everything under a Windows prefix, such as an
  installed game), a name that fold-collides with an existing one fails
  with EEXIST for any program, so a Windows app tree can never hold
  `Data.assets` and `data.assets` together. In ordinary directories, Linux
  programs may create fold-duplicates. Windows programs never create them:
  their create opens the existing file, which is NT semantics.
- The fold-table version is recorded in the anchor and never changes under a
  mounted volume. A newer Unicode table means an offline re-index with
  `mimir fsck --refold`.

Size and order: a directory is just keys in the tree, so 100k entries cost
O(log n) per lookup with no separate htree format. `readdir` returns entries
in hash order, and the cookie is (hash, bucket position) packed into 62
bits, which stays stable across inserts. Windows `FindFirstFile` order on
Mimir is therefore not alphabetical. NTFS's is, and some programs may notice
(see Risks).

**Name limits:** at most 255 UTF-16 code units *and* at most 1024 UTF-8
bytes per component. NUL and `/` are forbidden on disk. Windows-reserved
characters (`<>:"|?*`, trailing dot or space) are legal on disk. The Win32
layer shows them to Windows programs as private-use code points, the way
Cygwin and WSL do.

**Dentry cache** in the VFS: positive and **negative** entries, keyed by
exact name for Linux processes and by folded name for Windows processes.
Windows programs probe many paths that don't exist, so negative entries
matter.

Symlinks: an `INODE` of type symlink with the target in an inline `EXTENT`.
Hard links: nlink plus one `PARENT` item per link.

## Permissions and capabilities

The model splits into two layers, because Muninn's capability idea is about
*who may reach what*, while POSIX and NT bits are about *what a program
expects to see*.

**1. Capabilities live in the VFS and in handles, not in path checks.**
A process has no ambient authority over `/`. It holds directory
capabilities (its root and cwd, plus any others it was granted), and every
lookup is relative to one of them. `..` and symlinks cannot climb above the
capability (openat2 `RESOLVE_IN_ROOT` semantics). Each handle carries a
**rights mask** fixed at open time; every later operation is a mask test.
This is the lease principle applied to storage: the launcher *grants* a
game read/write on its install and save directories and read-only on system
libraries, and the game never asks. A container from `GUESTS.md` is exactly
a set of directory capabilities whose root is a subvolume.

**2. Per-file stored policy.** The inode holds POSIX `mode, uid, gid` and a
`policy_id`. Policy id 0 means "no policy, plain POSIX". Otherwise it points
to a shared `POLICY` record, deduplicated by content hash the way NTFS
shares security descriptors through `$Secure`:

```
Policy {
  owner:   Compartment (u128)            // the compartment the file belongs to
  grants:  [(Principal, Rights)]         // explicit extra grants
  inherit: rule for new children (dirs)
  nt_sd:   Option<blob>                  // Windows SD, stored for round-trip
  posix_acl: Option<blob>                // system.posix_acl_* for round-trip
}
Principal = Compartment(u128) | Program(sha256 of image or package id)
          | Uid(u32) | Gid(u32) | Sid(bytes) | Anyone
Rights    = READ WRITE APPEND EXEC MAP_EXEC LIST CREATE DELETE_CHILD
            DELETE RENAME SET_ATTR SET_POLICY READ_POLICY SNAPSHOT
```

**The access check at open:**
`rights = parent_capability.rights ∩ policy_rights(process compartment,
program identity) ∩ posix_dac(uid, if the process has one)`.
The Windows SD is **stored, not enforced**. Wine makes the same choice, and
on a single-user machine an enforced NT ACL buys little and costs a great
deal. POSIX ACLs are also stored and not enforced in version 1.

**Defaults** keep it invisible: one compartment ("home") owns everything,
and inheritance gives new files their parent's policy, so a user who never
thinks about compartments sees ordinary behaviour. Changing a policy affects
new opens only; handles already granted keep their rights, which is normal
capability semantics. Explicit revocation is a later feature (a per-vnode
epoch bump).

The kernel prerequisites are not storage work. They are processes having a
compartment and (optionally) a uid, handles gaining a rights field, and
per-process root/cwd. None of these exist today.

## Windows semantics mapping

| Windows | Mimir |
|---|---|
| Case-insensitive, case-preserving names | fold-hash index (above); casefold-strict dirs for Windows trees |
| `READONLY HIDDEN SYSTEM ARCHIVE TEMPORARY NOT_CONTENT_INDEXED OFFLINE` | stored bits in `INODE`. READONLY is enforced by the VFS against write-opens from every personality; Linux `stat` mode is not rewritten. |
| `DIRECTORY REPARSE_POINT SPARSE_FILE ENCRYPTED` | derived from type, symlink, holes and flags, never stored |
| Creation time; 100 ns timestamps | btime in ns, so NT precision is preserved; ChangeTime = ctime |
| Last-access time | not updated by default (lazy, written only when set explicitly) |
| FileId / volume serial / FILE_ID_128 | object id / UUID-derived serial / (UUID, id) |
| Alternate data streams `file:name:$DATA` | `STREAM` items → stream object with its own extents. Values under 1 KiB (e.g. `Zone.Identifier`) are inline. Stream enumeration is supported. |
| Security descriptors | `nt_sd` in the shared policy record. Get/Set round-trips; synthesized from mode when absent. |
| Symlinks and junctions (reparse) | symlink objects with an NT flags xattr (file/dir target, relative, junction). Other reparse tags are stored opaque for round-trip only. |
| Hard links | native |
| Sparse files, `SetFileValidData`, `FILE_ALLOCATION_INFO` | holes are missing extents. Allocation size is tracked; preallocation is reserved space (COW means an overwrite still moves). |
| Delete-on-close, delete while open, POSIX-semantics delete | `ORPHAN` items. Sharing modes, delete pending and byte-range locks are VFS state, not on-disk state. |
| `GetFinalPathNameByHandle` | walk `PARENT` items up to the root |
| `GetVolumeInformation` | reports case-preserved, Unicode, named streams, hard links, sparse and object ids. The FS name string is configurable ("Mimir", or "NTFS" for programs that check; see Risks). |
| 8.3 short names | **left out.** `GetShortPathName` returns the long name. |
| EFS, NTFS compression, transactional NTFS, USN journal, object-id index, quotas per SID | left out |
| `ReadDirectoryChangesW` / inotify | VFS event layer, nothing on disk |

## Large files and allocation

- **Extents**: an `EXTENT` item maps `[file offset, +len)` to a block
  pointer. Each item is capped at 128 MiB, which keeps `CSUM` runs and
  partial copy-on-write bounded. A 2 GB asset is about 16 extent items
  when contiguous. Holes are simply absent.
- **Partial overwrite** splits an extent record. Because frees are by
  *range* rather than by whole extent (birth-time accounting, no reference
  counts), the overwritten sub-range is freed exactly. Btrfs's "bookend
  extent" waste does not arise.
- **Delayed allocation**: data blocks are chosen at commit, when the dirty
  size of each file is known. A file written sequentially, such as an 11 GB
  game install copied in, gets one best-fit run per file, from a
  free-extent map in memory indexed by offset and by size. New files are
  placed near their directory's group; new directories are spread across
  groups (an Orlov-style rule).
- **Metadata** is allocated from a band at the start of each group, so tree
  walks and fsck read near-sequentially and data runs stay unbroken.
- **Weak spot**: random overwrites inside large files (databases, VM
  images) fragment under copy-on-write. Version 1 has no in-place overwrite
  mode. A `mimir defrag <file>` rewrite exists; automatic defrag does not,
  because of the "no background anything" principle.
- **ENOSPC**: copy-on-write needs space to delete. A reserve of
  max(256 MiB, 1%) is usable only by deletes and commits, and every
  operation reserves its worst-case metadata before it starts. `statfs`
  "available" excludes the reserve, so df never promises space that writes
  cannot use.
- Limits: file size 2⁶³; volume size 2⁶⁴ blocks in the format, partition
  size in practice.

## Caching and read performance

The target workload is a Unity game through DXVK: an 11 GB install, files
up to about 2 GB, large `.assets`/`.resS`/`.bundle` reads, mostly
sequential with some seeks, plus Mono/IL2CPP DLL loads. The access pattern
is *expected*. It must be traced on Muninn before anything is tuned to it.

**The filesystem is not the bottleneck; the I/O path is** (shared with
ext4). Today a read is one ≤ 4 KiB command at a time through a bounce page,
which means a 2 GB file is read whole into the heap at open. Needed:

1. **Block layer with completion rings** (the io_uring model from PLAN.md):
   scatter-gather requests, many outstanding, and Flush/FUA as ordering
   primitives.
2. **NVMe**: PRP lists up to the controller's MDTS, I/O queues per core,
   queue depth 32–64, DMA straight into page-cache frames (no bounce), and
   per-request completion wake-ups.
3. **Unified page cache** keyed by (volume, object, stream, page index).
   File reads, `mmap`/`MapViewOfFile` (today's views cannot even start at an
   offset) and executable mapping all share it. Eviction uses a CLOCK-Pro or
   2Q style policy. Pages of the *focused* process are protected
   ("focus is a kernel concept").
4. **Readahead**: per-handle sequential detection with a window that grows
   from 128 KiB to 4 MiB. Hints: `FILE_FLAG_SEQUENTIAL_SCAN` or
   `POSIX_FADV_SEQUENTIAL` read aggressively; `FILE_FLAG_RANDOM_ACCESS`
   turns readahead off. Large random reads (≥ 64 KiB) go to the disk as
   issued.
5. **Mimir-specific parts**: an extent map cached per open file (one tree
   lookup per 128 MiB, not per read); a node cache with internal nodes
   pinned; checksum verification on completion. crc32c runs at roughly
   8–20 GB/s per core, well above the disk. SHA-256 with SHA-NI runs at
   about 1.5–2 GB/s per core, which is why it is opt-in for data.

**Snapshots and clones** cost one catalog entry at creation, thanks to
birth-time accounting (each block pointer has `birth`; a freed block whose
birth is older than the newest snapshot goes onto the head's *deadlist*
instead of the free map; deleting a snapshot merges and frees deadlist
ranges). The idea is ZFS's, read from public design talks; no code is
copied. A writable clone is a new subvolume rooted at a snapshot. These come
in a later milestone, but the format carries `birth` from day one.

## VFS integration

The VFS stays the "intermediate layer that talks to all formats": FAT32,
exFAT, Mimir, and later read-only ext4 or NTFS for interop all sit behind
one trait. Mimir is the native format because no existing format has
Windows *and* Linux *and* capability semantics together. Concrete changes
to `vfs.rs`:

| Today | Becomes |
|---|---|
| `Mount { disk: Disk, fs: Fat }`, `Disk` enum of two disks | `Mount { dev: BlockDev, fs: Arc<dyn Filesystem>, at: path }`. Block devices are partitions from a new GPT parser. |
| "First volume that has the name wins" | a mount table. `/` is the Mimir root subvolume, sticks mount at `/mnt/<label>`, and Windows drive letters are a Win32-layer map (`C:` → the Windows compartment's root). |
| `Open { name, data: Vec<u8>, at }`, whole file read at open | `Open { vnode: Arc<Vnode>, stream, at, rights, flags, share }`. Reads and writes go through the page cache. This change alone decides whether an 11 GB game can run. |
| `write(name, data)`, `append`, `truncate`-to-zero | `write_at` on a handle, `O_APPEND`, `set_len(any)` |
| `stat → Option<bool>` | `Attr` with both personalities (mode, uid, gid, nlink, 4 times, Windows attrs, file id, alloc size) |
| `entry(path, index)`, which re-lists the directory each call (O(n²)) | `readdir(dir_handle, cookie)` |
| global `MOUNTS` lock across whole operations | a read-mostly mount table; per-vnode locks; filesystems lock internally |
| path walking inside `fat.rs` | VFS path resolution: per-process root and cwd capabilities, symlinks, `RESOLVE_IN_ROOT`, a lookup mode taken from the process ABI (Win32 = case-insensitive with `\`; Linux = case-sensitive) |
| — | VFS state: share modes, byte-range locks, delete-pending, change notifications, dentry cache |
| "Writes prefer removable disks" | kept as an explicit policy for the results/verdict path only. `write_if_free` (dying-machine save) stays on the FAT stick, because a Mimir commit cannot safely run from a panic. |

The trait is node-based (`root`, `lookup(dir, name, fold)`, `getattr`,
`setattr`, `create`, `link`, `unlink`, `rename(flags: noreplace|exchange)`,
`readdir`, `symlink`/`readlink`, xattr and stream operations,
`map_extents(node, stream, range)` for the page cache, `fsync`, `statfs`).
The page cache issues block I/O itself, using extent runs it gets from the
filesystem. FAT32 implements the same trait; its 8.3 and long-name logic
stays inside it.

A background flusher thread commits txgs. It is kernel write-back, not a
daemon, and it sleeps unless something is dirty.

## Repair, tooling and interop

**The honest cost: nobody else's tools work.** e2fsprogs, chkdsk, testdisk,
data-recovery services and forensic suites know nothing about Mimir. Every
recovery path is code we write and test.

The design reduces how much repair is needed:

- **No fsck at boot.** Copy-on-write plus the ring means mount never needs
  repair after a power cut.
- **Metadata DUP**: every node is written twice, at different locations.
  A bad copy, detected by the checksum in its parent, is rewritten from the
  good one when read. This is self-healing.
- **Rewind**: the last four roots stay intact, so `mount --rewind` steps
  back to an older consistent state.
- **Redundant structure**: `DIRENT` ↔ `PARENT`, inode nlink and the space
  log are cross-checkable, and free space can always be rebuilt from the
  trees.

Tools, all built from **one `no_std + alloc` Rust crate** (the filesystem
itself, with a `Blocks`-style trait) that compiles into the kernel *and*
into host binaries for Windows and Linux:

| Tool | Purpose | Lines (rough) |
|---|---|---|
| `mimir mkfs` | format a partition or image | 300 |
| `mimir fsck` | check structure (key order, levels, bounds), cross-references, nlink, space accounting; `--repair` fixes from DUP, rebuilds the space log, re-links orphans to `/lost+found` using `PARENT` items | 3,000 |
| `mimir salvage` | scan the raw disk for nodes with a valid checksum and this volume's UUID, keep the newest generation per key range, and copy files out when both metadata copies are gone | 1,500 |
| `mimir scrub` | read and verify every block on demand (never scheduled; "no background anything") | 300 |
| `mimir dump / ls / cat / cp-in / cp-out` | debugging, and host-side import/export of images and partitions | 800 |
| FUSE (Linux) / WinFsp (Windows) driver | mount Mimir on another OS through the same crate | 1,000 |

Interop in practice: data exchange goes through a FAT32 or exFAT stick, or
through the host tool. The game gets in by copying from a FAT32 stick (each
file under 4 GiB, which is true for this game) on Muninn itself. Note that
Windows cannot read ext4 natively either, so the interop gap between the
two designs is smaller on the Windows side than on the Linux side.

## Testing strategy

1. **Host-first.** The filesystem crate is built and tested on Windows and
   Linux against a RAM or file block device before the kernel ever mounts
   it. `#![forbid(unsafe_code)]` applies in the crate.
2. **Model-based testing**: random operation sequences (create, write,
   truncate, rename, link, unlink, stream and xattr operations, case-folded
   lookups) run against Mimir and against an in-memory reference model,
   comparing every observable result. Failing cases are shrunk to minimal
   ones.
3. **Crash testing** in the CrashMonkey/ALICE style: record every block write
   and flush, then reconstruct disk states at each flush point and at random
   subsets and reorderings of the writes in flight, with torn 512 B / 4 KiB
   writes included. Each state must mount, pass fsck, and equal some
   committed model state. This is the real proof of the crash-safety claim
   and has to run in CI on every format change.
4. **Fuzzing**: cargo-fuzz on mount, fsck and the operation sequences, using
   mutated images (bit flips, valid-checksum lies, cycles, out-of-range LBAs,
   huge counts). The bar is no panic, no hang, bounded memory, and an EIO
   or a refused mount instead.
5. **Semantics differential**: replay the same Win32 operation traces on real
   NTFS (on Windows) and on Mimir through Muninn's kernel32, and the same
   POSIX traces on Linux ext4 and on Mimir, then diff the results. The
   existing test programs in `userland/` (finddir, crttest, regtest and
   others) become fixtures.
6. **In-kernel**: a RAM-disk Mimir checked at boot through `check.rs`; QEMU
   NVMe next; then a real partition on the laptop.
7. **Power-cut on hardware**: a write loop on the laptop, forced off by the
   power button. Results are checked with `mimir fsck` from the stick. This
   tests the consumer NVMe's flush honesty as much as our own code.
8. **Performance**: a cold-cache game load is the headline number, compared
   against the same game on Windows/NTFS on the same laptop; also fio-style
   sequential and random read/write, fsync latency, and mount time. The
   `bench.rs` and `check.rs` conventions apply: three outcomes, never a
   claimed number that was not measured.

## Build plan (milestones in order, each with a rough Rust line-count estimate)

**M0 — shared I/O and VFS foundation (needed by ext4 too). ~6.5k lines.**
GPT parser (250); async block layer with SG lists and Flush/FUA (800);
NVMe PRP lists, multiple queues, depth, Flush, FUA, no bounce (700); page
cache with readahead and mmap backing (1,500); VFS rewrite to the
vnode/handle/trait model with mount table, per-process root/cwd, rights in
handles, share modes and locks (2,800); FAT32 ported behind the trait
(450). *Exit: the existing FAT32 stick works through the new VFS, and a 2 GB
file streams without being loaded whole.*

**M1 — core tree on the host. ~5k lines plus ~1.5k of tests.**
Node and block-pointer formats with bounds-checked parsing (600); COW B+tree
insert, delete, split, merge and range iteration (2,300); txg and commit ring
with mount-time root selection (800); in-memory allocator rebuilt at mount
(700); crc32c (150); `mkfs` and host CLI over a file device (500).
*Exit: a model-based test of key/value operations passes; crash-test
harness v0 passes.*

**M2 — filesystem objects. ~4k lines plus ~1.5k of tests.**
Inodes, the fold-hash directory index, the generated case-fold table (about
1,500 of table data, 200 of code), extents and inline data, read, write,
truncate, holes, hard links, symlinks, special files, xattrs, orphans.
*Exit: a full POSIX model test passes on the host.*

**M3 — in the kernel, first workload. ~1k lines.**
Mount via the trait, flusher thread, fsync, mount read-only first, then
read-write. *Exit: the game is copied from the FAT32 stick onto a Mimir
partition on the NVMe and loads.*

**M4 — crash harness v1 and fsck (check-only). ~2k + 2k lines.**
*Exit: thousands of reconstructed crash states all mount and check clean.*

**M5 — Windows semantics and capabilities. ~2k lines.**
Streams, attributes, btime, SD and policy records, reparse/symlink flags,
the access check in the VFS, casefold-strict directories.

**M6 — robustness. ~1.5k lines.**
Persistent space-log checkpoints (fast mount), metadata DUP with
self-healing, rewind mount, ENOSPC reserve accounting.

**M7 — repair. ~2.5k lines.** `fsck --repair`, salvage, scrub.

**M8 — subvolumes and snapshots. ~3k lines.**
Catalog tree, birth-time deadlists, clones, per-subvolume space accounting
(referenced bytes only), sealed subvolumes (SHA-256 pointers plus a signed
root, the verified system partition), containers rooted on subvolumes.

**M9 — optional, driven by measurement. ~1.5k lines each.**
Encryption; FUSE/WinFsp host drivers; a ZIL-style intent log for fsync
latency; an in-place overwrite mode.

Totals: about 25–30k lines for the filesystem, its tests and its tools,
plus 6.5k of shared foundation. M0–M3 (enough to run the game from it) is
about 16–18k lines including the shared part.

## Risks and unknowns

- **Bugs in a young filesystem destroy data, and only our tools can help.**
  Btrfs spent years losing data after its format froze, and its repair tool
  is still distrusted. Mitigation: host-first development, a crash harness
  in CI, DUP and rewind, and keeping irreplaceable data elsewhere until M7
  plus months of use.
- **The format freezes once real data lives on it.** Feature bits plus
  ro-compat/incompat flags help, but early mistakes (block-pointer size,
  key layout) last forever, or until a migration tool exists.
- **ENOSPC under copy-on-write** is historically the hardest correctness
  problem for this class of filesystem (Btrfs again). The reservation
  scheme has to be right before anyone fills a disk.
- **Consumer NVMe flush honesty** is unknown for this laptop's drive. If it
  acknowledges a flush it has not done, no design survives a power cut.
- **Case-folding edge cases**: Turkish dotless i, ß, Unicode version drift,
  and NTFS's `$UpCase` *uppercase* comparison versus our *fold*. Rare
  names may compare differently from Windows.
- **Readdir order**: some Windows programs or installers may assume NTFS's
  sorted enumeration. Mitigation if it is seen: sort in the Win32
  `FindFirstFile` layer for directories under N entries.
- **"Is this NTFS?" checks** by some software. Reporting "NTFS" is a lie
  with consequences (such programs may then call FSCTLs we lack).
- **Write performance under random overwrite**, and fsync latency for
  fsync-heavy Linux software (SQLite, package managers), until an intent
  log exists.
- **Snapshot deadlists** are subtle. They are postponed to M8 but must be
  modelled in the M1 format (`birth`).
- **Encryption nonce design** (if XChaCha20-Poly1305 per block, with the
  nonce from object, block, birth txg and mount count) needs real review.
  `crypto.rs` is "written plainly rather than quickly" and would need a SIMD
  ChaCha to keep up with NVMe.
- **Effort competes with the GPU ladder.** M0 is unavoidable either way;
  M1–M8 is months of focused work.

## Priorities

### Speed
*Serves it:* reads of the game workload cost one cached extent lookup per
128 MiB plus a crc32c verify that runs faster than the disk. Delayed
allocation gives installed games contiguous files. Metadata is clustered
per group. The fold-hash directory index and negative dentry cache make
Windows-style path probing cheap. Commits write metadata sequentially.
Snapshots and clones are O(1).
*Falls short:* most of the speed is in M0 (NVMe depth, PRP, page cache),
which ext4 needs equally, so the filesystem choice moves the game-load
number little. Copy-on-write is worse than in-place filesystems for
random-overwrite workloads. fsync costs a whole commit until an intent log
exists. DUP doubles metadata writes. SHA-256 data checksums cap
throughput, so they stay opt-in.

### Ease of use
*Serves it:* no boot-time fsck and no manual mount fiddling; the volume
always mounts at a consistent state. Self-healing metadata and rewind mean a
bad shutdown does not become a "lost my files" event. `statfs` is honest
(the reserve is excluded, snapshot-held space is reported separately once
snapshots exist). Atomic system upgrades with one-step rollback come from
subvolumes and snapshots in M8. Defaults are single-compartment, so
capabilities stay invisible until wanted. Per-subvolume space accounting
gives a "this game uses 11 GB" figure for free.
*Falls short:* data has one copy, so a bad sector in a file is an EIO and
nothing more (snapshots share the same block); backups remain the user's
job. Plugging the disk into Windows or Linux shows nothing without our
host tool. Until M7, the repair story is "rewind or salvage", not a
polished tool. There is no automatic background scrub or defrag, by
principle.

### Security
*Serves it:* every block is checksummed and the volume is a Merkle tree.
Sealed subvolumes with SHA-256 and a signed root are the verified,
tamper-evident system partition from PLAN.md, with no separate dm-verity
layer. Access is capability-based (directory capabilities, rights frozen
into handles, no ambient `/`). The format reserves encryption fields
(per-subvolume key sealed to TPM PCRs, per-file keys via HKDF; primitives
already in `crypto.rs`), and names are indexed by a *keyed* hash, so
encrypted names still look up. For untrusted disks: the crate forbids
`unsafe`; every on-disk field is bounds-checked and every node structurally
validated (key order, item bounds, strictly decreasing level, so no
cycles); traversal is iterative and memory-capped; errors produce EIO or a
read-only volume, never a panic. Policies on foreign or removable volumes
grant nothing on this machine, and removable volumes mount without exec
rights by default. Mount, fsck and operations are fuzzed from M1.
*Falls short:* crc32c (the default) detects accidents, not attackers;
tamper evidence needs SHA-256 mode. Encryption is designed but not built
(M9) and unreviewed. Windows security descriptors and POSIX ACLs are
stored but not enforced. A young codebase is a fresh attack surface, no
matter how much it is fuzzed.

### Compatibility
*Serves it:* both personalities are native, not emulated on top of the
other. Linux gets case-sensitive names, hard links, symlinks, special
files, xattrs, mode/uid/gid, stable inode numbers, ns timestamps, holes and
rename flags. Windows gets case-insensitive lookup, attributes, btime, ADS,
SD round-trip, reparse symlinks and junctions, FileIds,
`GetFinalPathNameByHandle` via `PARENT`, and delete-while-open.
Casefold-strict directories prevent the classic case-duplicate breakage in
Windows app trees.
*Falls short:* no 8.3 names, no enforced NT ACLs, no USN journal, no TxF,
and `FindFirstFile` order differs from NTFS. With other OSes there is no
native interop at all; it takes FUSE, WinFsp or the CLI, all ours.

## Scorecard

| Criterion | Score | Justification |
|---|---|---|
| Crash safety | 4 | COW plus checksummed Merkle pointers plus the commit ring is the strongest model available (no replay, no torn state), but it is new code whose proof is our crash harness alone. |
| Capability fit | 5 | Policy records carry compartments, program identity and rights natively; subvolumes are container roots; designed for the VFS's rights-in-handles. |
| Windows fit | 4 | Case-insensitivity, attributes, btime, ADS, SDs and FileIds are first-class; 8.3 names, NT ACL enforcement and NTFS enumeration order are not. |
| Linux fit | 4 | Full POSIX object model; POSIX ACL enforcement, reflink and an fsync-optimised log are absent at first. |
| Speed | 4 | Reads for the game workload should match the hardware once M0 lands; COW random overwrites and whole-commit fsync are real weaknesses. |
| Implementation size/effort (5 = smallest) | 2 | About 25–30k lines beyond the shared 6.5k, including fsck and salvage that ext4 would get for free. |
| Maturity/proven-ness | 1 | Zero: unwritten. The ideas are proven (ZFS, Btrfs, APFS, Fxfs); this code is not. |
| Tooling/interop | 2 | One crate gives kernel and host tools (CLI, FUSE, WinFsp) cheaply, but no other OS or third-party tool reads it, ever. |
| Room to innovate | 5 | Format, Merkle sealing, capabilities, fold index, subvolume containers and focus-aware caching are all ours to shape. |
| Ease of use | 4 | No fsck at boot, self-healing metadata, rewind, honest df and planned snapshot rollback; single-copy data and no foreign-OS visibility hold it back. |
| Security | 4 | Merkle integrity, sealed volumes, capability enforcement and a fuzzed, unsafe-free parser; encryption is unbuilt and the default crc32c is not tamper-proof. |

---

Prior art consulted, for ideas only (no code read from GPL-2 or CDDL
sources): Fuchsia RFC-0136 (Fxfs, a Rust filesystem with a logical journal,
LSM trees and copy-on-write data, built by a small team to replace Minfs:
<https://fuchsia.dev/docs/contribute/governance/rfcs/0136_fxfs>); ZFS
(block-pointer checksums, birth-time snapshots, space maps); Btrfs (one
key-space B-tree, DUP metadata, back-references, ENOSPC history); APFS
(COW, case/normalization-insensitive hashed names, cheap clones); NTFS
(`$Secure` shared descriptors, `$UpCase`, ADS); ext4 casefold; bcachefs
(a reminder that a strong design is not a finished filesystem: removed from
mainline Linux in 6.18 and maintained out of tree since, still described as
not enterprise-stable in 2026); CrashMonkey/ALICE for crash-state testing.
