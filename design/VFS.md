# The virtual filesystem (design, 2026-12-22)

Status: design only. Nothing here is built. Grounded in the tree as of
`ee36e16`: `kernel/src/vfs.rs` (499 lines), `fat.rs` (960), `nvme.rs`
(606), `msc.rs` (378), `syscall.rs` (2552), `userland/kernel32/src/*.rs`.
(`pager.rs` turned out to be the boot-log pager, not a memory pager;
there is no memory pager.) Companion documents being written in
parallel: `design/STORAGE-EXT4.md`, `design/STORAGE-OWN.md` for the
system-partition format. This document does not depend on which wins;
section 3's capability table has a column for each.

## 0. The short answer to "can't it just be one layer that talks to all formats?"

Yes, and that is exactly what this is. Every program, Windows or Linux,
talks to one layer; FAT32, exFAT, NTFS and the system format sit under
it as drivers, and no program can tell which one it is talking to
except by asking.

What one layer cannot do is give a format a property its on-disk
structure does not have. It can *add* metadata a format lacks (Linux
permissions on exFAT, in a hidden side file — section 6). It cannot add
crash safety to FAT or exFAT, because that comes from how the disk is
written (journal or copy-on-write), not from what is layered above it.
It cannot add hardlinks to FAT without producing what every other
OS's checker calls corruption. So the layer hides the *differences in
interface* completely and the *differences in guarantees* honestly:
it says which volume can lose a write if yanked, rather than pretending.
That is why the system-partition decision still matters even with a
perfect VFS on top.

---

## 1. What exists today, and what is wrong with it

### What it does

`vfs.rs` keeps a `Vec<Mount>` (each a `Fat` plus a `Disk` enum of
`Internal | Stick(usize)`) and a global `Vec<Option<Open>>`. Opening a
file walks every mount in order, reads the **whole file** into a
`Vec<u8>`, and hands back an index + 1. `read_handle`/`seek`/`size`
work on that copy. Writes go by *name*: `write`, `append`, `truncate`,
`mkdir`, `remove`, `rename` each search the volumes again. kernel32's
`CreateFileW` with `GENERIC_WRITE` does not open anything — it
remembers the name in a static table of 8 slots and every `WriteFile`
becomes `SYS_APPEND(name, bytes)`, which in `fat.rs` reads the whole
file, appends, and rewrites it with `create`.

It works for what it was built for — the boot's checks, BOOT.LOG on the
stick, busybox, a Rust program reading a file through
`std::fs::File` — and the comments in it are honest about every
shortcut. The problems below are what blocks the next stage (installed
programs, a Unity game, Linux binaries), not criticism of the stage it
served.

### Concrete problems

Correctness and compatibility:

1. **No namespace.** A name resolves to *the first volume that has it*
   (`read`, `open`, `stat`, `remove`, `rename`). Two volumes with
   `SETUP.EXE` are a coin toss decided by mount order. `remove` deletes
   from whichever volume matches first.
2. **Writes go to a different disk than reads come from.** `write`,
   `mkdir` and `create`-via-`append` prefer removable volumes. For boot
   logs that was the point; for a program writing `C:\Users\...\save.dat`
   it means the save lands on whatever stick is plugged in.
3. **Open = read whole file into the heap.** `open` calls `read(name)`
   → `Fat::read_file`, a `Vec::with_capacity(size)`. A 2 GB Unity
   `.resS` is a 2 GB kernel heap allocation per open, and per process
   that opens it. *(Fixed 2026-12-23: a handle keeps the FAT cluster
   runs or NTFS run list, and reads go through an 8 MiB block cache.
   The loader still reads a library whole.)*
4. **Writes are rewrite-the-world.** `append` is read-all + `create`,
   quadratic for a program writing a file in pieces. There is no
   write-at-offset, no `SetEndOfFile` to a nonzero length
   (ARCHITECTURE.md "where it is thin"), no `ftruncate`.
5. **Write handles are names in userland.** kernel32 keeps 8 names in
   a static (`WRITABLE`); a 9th open-for-write fails with
   `ERROR_NOT_ENOUGH_MEMORY`. A file renamed or deleted between open
   and write is silently re-created. A read+write handle cannot read.
6. **Handle numbers are global and unowned.** `OPEN` is one table for
   the whole machine, indexed by small integers, with no owner and —
   despite the doc comment on `Open` promising one — no generation.
   Any process can read, seek or close any other process's file by
   guessing 1, 2, 3.
7. **Names are 64 bytes, ASCII, 8.3.** `NAME_MAX = 64` in `syscall.rs`;
   `CreateFileW` refuses any UTF-16 unit ≥ 0x80 as "not found";
   `Fat::list` skips long-filename records and `create` only writes
   8.3. `C:\Program Files\Unity\...` cannot be expressed.
   *(FAT half fixed on branch wt-fat, 2026-12-22: `fat.rs` reads and
   writes VFAT long names - case-insensitive lookup on long and short
   names, `NAME~n.EXT` aliases per fatgen103, every piece deleted with
   the file - checked against dosfstools and mtools by
   `tools/fatcheck`. The 64-byte `NAME_MAX`, kernel32's refusal of
   non-ASCII and the 56-byte `SYS_ENTRY` name field remain.)*
8. **Metadata is invented.** `GetFileInformationByHandle` returns zero
   times, `FILE_ATTRIBUTE_NORMAL`, volume serial 0, file index 0.
   `GetVolumeInformation` says `MUNINN`/`FAT32` for every path;
   `GetDiskFreeSpaceEx` says 64 MiB; `GetLogicalDrives` says only `C:`;
   `LockFileEx` and `FlushFileBuffers` succeed without doing anything;
   `ReadDirectoryChangesW` and file-backed `CreateFileMapping` refuse.
9. **No current directory, no relative paths.** `GetFullPathNameW`
   copies its input; `FindFirstFile` treats `.` as the root.
10. **Linux side is thin.** `openat` ignores `dirfd`; every open failure
    is `EPERM`; there is no `stat`/`fstat`/`statx`/`getdents64`; `mmap`
    of a file is `ENOSYS`; `write` to a file descriptor is `EBADF`.
11. **Directory listing is O(n²).** `SYS_ENTRY(path, index)` re-walks
    and re-lists the directory for every entry.
12. **`Fat::release` stops after 4096 clusters.** Freeing a file larger
    than 4096 clusters (128 MiB at 32 KiB clusters) leaks the rest.
    Comment says bounded-for-safety; the bound should be the volume's
    cluster count. *(Fixed on wt-fat, 2026-12-22: bounded by the
    volume's cluster count, and freed a table sector at a time.)*
13. **GPT is not read.** `Fat::mount` tries sector 0, then MBR entries
    of type 0x0B/0x0C/0xEF. The laptop's NVMe is GPT (protective MBR
    type 0xEE), so on hardware the internal disk is never mounted —
    only in QEMU with a bare FAT image. Separately, **type 0xEF (an EFI
    system partition) is mounted read-write** and is a write target;
    on the boot stick that is deliberate, on any other disk it must
    not be. *(GPT read for the Windows NTFS partition, 2026-12-23:
    `gpt.rs`; a GPT namespace is write-fenced in the NVMe driver. FAT
    still does not look inside a GPT.)*
14. **Durability is unstated.** No volume-dirty bit, no flush command
    to the device, no ordering promise; `create` orders chain → data →
    dirent, which is good, but a yank between the two FAT copies or
    before FSInfo is undetectable afterwards. Hardware logs show the
    "files can be changed" check failing intermittently in the past
    ("append could not create", "a directory would not grow past its
    first cluster"; recent hardware runs pass) — a symptom of the
    whole-file-rewrite path having many steps that can fail.

Speed:

15. **NVMe reads one sector per command, eight times over.** The NVMe
    `Shim` has no `read_many`, so the trait default issues one `read`
    per 512-byte sector, and each `read` transfers a full 4 KiB page
    (`per_page` blocks) and copies out 512 bytes: 8× read
    amplification, one synchronous round trip per sector. A
    sub-sector `write` is read-page/patch/write-page.
16. **One outstanding command, machine-wide.** One I/O queue of 64
    slots, `submit` waits for each completion, one 4 KiB scratch page,
    and `with_blocks` holds the `DISK` lock for the whole closure — a
    whole-file read. The `MOUNTS` lock is held around every file
    operation. Every disk operation in the system is serialised.
17. **No cache of any kind** beyond the one FAT sector `read_file` keeps
    between clusters. Every `open` re-walks the path from the root
    reading directory clusters; every `stat` does too.
18. **`read` is capped at 64 KiB per call** and copies from the heap
    copy; there is no zero-copy or mapping path.

Security:

19. No permission model at all: every process may read, write, delete
    anything on every volume. `AT_UID` is 0.
20. Name-based write handles are a TOCTOU by construction (5).
21. Global handles (6).

---

## 2. Shape of the new layer

```
 Windows program                         Linux program
 kernel32/ntdll (userland): Win32 path   libc → Linux syscalls
 rules, DOS device names, cwd per drive
        │  NT-style calls                        │ openat/statx/…
        ▼                                        ▼
 ┌──────────── personality front-ends (kernel) ──────────────┐
 │  nt.rs: NtCreateFile-ish, NTSTATUS   linux_fs.rs: errno   │
 └───────────────────────────┬───────────────────────────────┘
                             ▼
 ┌──────────────────────── VFS core ─────────────────────────┐
 │ per-process namespace + handle table + rights              │
 │ path walk · dentry cache · vnode cache · share/lock state  │
 │ page cache · readahead · writeback · mmap · notifications  │
 │ async request engine (one completion object for IOCP and   │
 │ io_uring)                                                  │
 └───────────────────────────┬───────────────────────────────┘
          ┌──────────────────┼──────────────────────┐
          ▼                  ▼                      ▼
   emulation layer     (passthrough)          (passthrough)
   (sidecar metadata,
    streams-in-xattr)
          ▼                  ▼                      ▼
     fat32 / exfat        ntfs (ro)         system format (ext4 | own)
          └──────────────────┼──────────────────────┘
                             ▼
     block layer: request queue, partitions (GPT/MBR), bounds,
     buffer cache for metadata
          ┌──────────────────┴──────────┐
          ▼                             ▼
     nvme (N queues, PRP lists,     msc (BOT, 64 KiB/cmd;
     MSI-X completion)              UAS later)
```

Decisions that the rest of the document depends on:

- **Kernel-resident, drivers compiled in.** PLAN.md's "no runtime module
  loading" stands. Format parsers are the attack surface for hostile
  media; section 7 covers containing them without moving them out.
- **One internal semantic model, two front-ends.** The core is
  vnode/dentry based (Linux/POSIX shape) because that model is a
  superset: POSIX unlink-while-open and rename-over-open are the hard
  ones, and NT's own recent behaviour (`FILE_DISPOSITION_POSIX_SEMANTICS`,
  `FILE_RENAME_POSIX_SEMANTICS`, default for `DeleteFileW` on NTFS since
  Windows 10 1809) moved toward them. NT-only concepts — share access,
  delete-pending, mandatory byte-range locks, alternate data streams,
  attributes — are first-class *state in the core*, not hacks in the
  front-end, so a Windows program's share mode constrains a Linux
  program's open of the same file and vice versa.
- **Win32 path rules stay in userland**, exactly where Windows keeps
  them (`RtlDosPathNameToNtPathName` lives in ntdll). kernel32 handles
  per-drive current directories, `.`/`..` collapse, trailing dot/space
  stripping, `\\?\` and `\\.\`, and DOS device names (`CON`, `NUL`,
  `COM1`…). The kernel receives an absolute NT-shaped path or a path
  relative to a directory handle. Security does not depend on that
  userland code being right (section 7): the kernel walks components
  itself and never lets `..` leave the process's root.
- **Names are bytes internally, WTF-8 for names that came from UTF-16**,
  so Windows names with unpaired surrogates round-trip and Linux names
  that are not UTF-8 are preserved. Each driver converts to its
  on-disk encoding (FAT LFN/exFAT/NTFS: UTF-16; ext4: bytes) and
  refuses what it cannot store, with a specific error.

---

## 3. The driver interface

Three traits. Rust sketches are shapes, not final signatures.

### 3.1 Block layer (replaces `fat::Blocks`)

```rust
trait BlockDevice: Send + Sync {
    fn geometry(&self) -> Geometry;          // block size, count, max transfer (MDTS), queue depth, removable, rotational=false
    fn submit(&self, req: BlockRequest);     // read/write/flush/discard, scatter list of physical frames, completion
}
struct BlockRequest { op: Op, lba: u64, blocks: u32, frames: SgList, done: Completion, flags: Fua|Sync }
```

- **Asynchronous at the bottom.** Synchronous use is `submit` + wait on
  the completion (the thread sleeps; NVMe already has the arm/check/
  sleep ordering in `submit`). Everything faster is built on not
  waiting.
- **Physical frames in, no bounce copies.** Page-cache pages are
  handed to the controller directly via PRP lists (NVMe) or the
  64 KiB data buffer (MSC, which needs a copy; BOT allows nothing
  better).
- **Partitions are block devices** with a base and a length, and every
  request is bounds-checked at the partition before the controller
  sees it. A driver bug can at worst damage its own partition. GPT and
  MBR are both parsed. Partitions carry a *role*: `EfiSystem`,
  `MicrosoftReserved`, `WindowsRecovery`, `BasicData`, `Linux`,
  `Muninn`, `Unknown`. ESP and recovery partitions on internal disks
  are **never mounted writable**; by default not mounted at all (the
  boot stick's ESP is the one exception, by explicit identity: the
  volume the kernel booted from).
- `fat::Blocks` survives as an adapter (`BlockDevice` → sync
  sector-at-a-time) for the duration of the migration only.

### 3.2 Filesystem driver

```rust
trait FsType { fn name(&self) -> &str; fn probe(&self, dev: &Partition) -> Option<Confidence>;
               fn mount(&self, dev: Arc<Partition>, opts: MountOpts) -> Result<Arc<dyn Volume>, VfsError>; }

trait Volume: Send + Sync {
    fn caps(&self) -> Caps;                              // static per format + per-volume (ro, case table)
    fn root(&self) -> NodeId;
    fn statfs(&self) -> FsStat;                          // real free space, serial, label, max name
    fn lookup(&self, dir: NodeId, name: &Name) -> Result<Lookup, VfsError>;   // node + attrs, or NotFound
    fn getattr(&self, n: NodeId) -> Result<Attr, VfsError>;
    fn readdir(&self, dir: NodeId, cookie: u64, sink: &mut dyn DirSink) -> Result<(), VfsError>;
    fn map(&self, n: NodeId, off: u64, len: u64, why: MapIntent) -> Result<Extent, VfsError>;
    fn read_folio(&self, n: NodeId, off: u64, into: &mut Folio) -> Result<(), VfsError>; // only for Extent::DriverOnly
    // optional — default returns VfsError::NotSupported(op):
    fn create(..), mkdir(..), unlink(..), rmdir(..),
       rename(.., flags: NoReplace|Exchange), link(..), symlink(..), readlink(..),
       setattr(.., SetAttr { size, times, mode, owner, dos_attrs }),
       xattr_get/set/list/remove(..), stream_open(..),       // NTFS ADS
       allocate(.., range) /* fallocate, and the write path's block allocation */,
       write_end(.., range, new_size)  /* commit size/metadata after data written */,
       fsync(n, data_only), sync_volume(), freeze(), mark_clean()
}
enum Extent { Hole{len}, Mapped{lba, len}, Unwritten{lba, len}, Inline{bytes}, DriverOnly{len} }
```

The important choice is **`map`** (Linux's iomap idea): file data
never passes through the driver. The driver says "bytes 0..8 MiB of
this file are at LBA x..y" and the page cache issues the I/O itself,
as large as the device allows. FAT answers from its cluster chain
(cached as an extent list per open vnode, so walking the chain is paid
once per file, not per read); exFAT answers `NoFatChain` files in one
extent; ext4 from its extent tree; NTFS from runlists. Only things that
are not plain block ranges — NTFS compressed or resident data — come
back `DriverOnly`, and the core calls `read_folio`.

Metadata I/O inside drivers (FAT table, directory clusters, ext4
bitmaps, MFT records) goes through a **buffer cache** on the partition
(`bread(lba) -> BufRef`, `mark_dirty`), which is the same page cache
keyed by a per-partition pseudo-vnode. A driver never owns a scratch
page and never holds a device lock across a call.

`NodeId` is driver-defined (`u64`). FAT and exFAT have no inode
numbers, so the driver keeps a table from a VFS-stable id to the
current `(dir cluster, entry index)` locator and updates it on rename;
the id is stable for the life of the mount, which is also all Windows
promises for FAT's file index.

### 3.3 Capability flags

`Caps` is a bitset plus a few numbers. The core consults it before
calling an optional op and before deciding whether emulation (section
6) steps in. Proposed values:

| | FAT32 | exFAT | NTFS (v1) | ext4 | Muninn-native |
|---|---|---|---|---|---|
| writable | yes | yes | **no** (ro first) | yes | yes |
| case-sensitive lookup | no | no | no (per-dir flag exists) | yes; per-dir `casefold` | per-dir flag |
| case-preserving | yes (LFN) | yes | yes | yes | yes |
| name max / encoding | 255 UTF-16 | 255 UTF-16 | 255 UTF-16 | 255 bytes | TBD |
| unix mode/uid/gid | emulated | emulated | emulated (WSL EA format, ro) | native | native |
| symlinks | emulated | emulated | reparse points (read) | native | native |
| hardlinks | **no** | **no** | yes (read) | yes | yes |
| xattrs | emulated | emulated | EAs (read) | native | native |
| alternate data streams | no | no | yes (read) | via xattr | via xattr / native |
| DOS attributes | native | native | native | xattr `user.DOSATTRIB` | native |
| time resolution | 2 s mtime, 10 ms ctime, date atime | 10 ms + UTC offset | 100 ns | 1 ns | TBD |
| max file size | 4 GiB − 1 | 16 EiB | 16 EiB | 16 TiB | TBD |
| sparse files | no | no | yes | yes | TBD |
| crash safety | **none** | **none** (one FAT copy) | journal (we don't write) | journal | TBD (CoW?) |
| atomic rename-over | no | no | — | yes | yes |
| security descriptors | no | no | yes (read, not enforced) | xattr `security.NTACL` if wanted | TBD |
| per-volume upcase table | no (OEM) | yes | yes (`$UpCase`) | casefold = Unicode | TBD |

The core also exposes this to programs: `GetVolumeInformation`'s flags
(`FILE_CASE_SENSITIVE_SEARCH`, `FILE_PERSISTENT_ACLS`,
`FILE_NAMED_STREAMS`, `FILE_SUPPORTS_HARD_LINKS`, …) and real file
system name are derived from it, as are Linux `statfs`/`pathconf`
answers. A program checking for streams before writing
`Zone.Identifier` gets the truth.

---

## 4. Path model

### 4.1 One tree inside, drive letters as a per-process view

Internally there is one mount tree, per namespace (section 7.3):

```
/                    system partition (ext4 or native)
/home/<user>         user data
/win                 the Windows tree:  Windows\, Program Files\, ProgramData\, Users\
/win/Users/<user>    = /home/<user>  (same directory, bound, not copied)
/media/<label>       every other volume, auto-mounted
/dev, /proc          synthetic
```

Windows drive letters are a per-namespace table `letter → mount-tree
path`, the same thing NT does with `\??\C:` symbolic links and Wine
does with `dosdevices/`:

- `C:` → `/win`. A Windows program sees `C:\Windows`, `C:\Program
  Files`, `C:\Users\sean\Documents`; a Linux program sees the same
  Documents at `/home/sean/Documents`. One copy of the user's files.
- Every other volume gets the next free letter from `D:`, **remembered
  by volume identity** (GPT partition GUID, else volume serial + label)
  in the registry, so a given stick is `E:` every time.
- The internal Windows NTFS partition, when mounted, gets a letter too
  (e.g. `W:`) and `/media/Windows`.
- `\\?\`, `\\.\PhysicalDriveN` (refused unless the process holds the raw
  disk right), `\Device\HarddiskVolumeN` (for `QueryDosDevice` and
  `GetFinalPathNameByHandle(VOLUME_NAME_NT)`), `\\?\Volume{GUID}\`
  (`FindFirstVolume` stops being a refusal) are all just names for
  mount points.
- UNC (`\\server\share`) is out of scope until there is a network
  filesystem; refused with `ERROR_BAD_NETPATH`.

Why not make `C:` the root `/`: case-insensitivity would then have to
cover `/etc`, `/usr`, `/home` too, and Linux trees with `Makefile` and
`makefile` exist in the wild. Keeping the Windows tree a subtree lets
it be case-insensitive while Linux directories stay exact.

### 4.2 Case

Case behaviour is **per directory**, not per process and not per
volume — the model Windows 10 adopted for WSL
(`FILE_CS_FLAG_CASE_SENSITIVE_DIR`) and ext4 has as the `casefold`
inode flag:

- **Casefold directories** (all of `/win`, and every directory on FAT,
  exFAT, NTFS): lookups are case-insensitive for *both* personalities,
  names are stored as given. Creating `foo` when `Foo` exists is a
  collision (`EEXIST`, or "opened the existing one" under `OPEN_ALWAYS`).
  **The fold function belongs to the volume, not the VFS**
  (`Volume::fold(name) -> Key`): exFAT and NTFS fold with their own
  on-disk upcase tables, FAT with a compiled-in copy of Windows'
  table, ext4 casefold directories with ext4's own rule (NFD + full
  casefold, Unicode 12.1 — it must match Linux bit-for-bit or the
  on-disk hashes disagree; see `STORAGE-EXT4.md`), the native format
  with whatever it specifies. The VFS uses the volume's function for
  its dentry-cache keys, so the cache and the disk can never disagree
  about which names are the same name. The consequence is that "same
  name" differs slightly between volumes (`straße`/`STRASSE` are one
  name on ext4 casefold and two on NTFS); copies that collide fail with
  a clear error rather than overwrite.
- **Case-sensitive directories** (the Linux tree): Linux lookups are
  exact. A Windows program looking up a name gets the exact match if
  there is one, else the single case-insensitive match, else — when
  `Foo` and `foo` both exist and neither matches exactly — **not found
  for opens, already-exists for creates**, recorded in the tally. Wine
  picks the first; picking a file the program did not mean is the "my
  save overwrote the wrong file" surprise and is worse than a refusal.
- The dentry cache keys casefold directories by the folded name and
  others by the exact bytes, so both are one hash probe.

### 4.3 Names one side cannot have

- In casefold directories and on FAT/exFAT/NTFS, the VFS refuses names
  Windows cannot open — reserved device names (`CON`, `PRN`, `AUX`,
  `NUL`, `COM0-9`, `LPT0-9`, with or without extension, plus the
  superscript-digit forms), trailing dot or space, `<>:"|?*`, control
  characters — for *every* personality (`EINVAL` to Linux,
  `ERROR_INVALID_NAME` to Windows). Those directories are the ones
  Windows programs and other machines read; a Linux tool creating
  `aux.c` there would create a file Windows cannot touch.
- In Linux directories anything goes. A Windows program listing one sees
  the illegal characters mapped into the private-use range U+F000–F0FF,
  the convention Cygwin and WSL1 share, and the mapping reverses on the
  way back in, so it can open what it listed.
- Names too long for the target format, or unrepresentable in its
  encoding, fail with `ENAMETOOLONG`/`EILSEQ` and
  `ERROR_FILENAME_EXCED_RANGE`/`ERROR_INVALID_NAME`.
- 8.3 short names: FAT has them and they are reported. Other formats do
  not generate them (NTFS with 8dot3 disabled behaves the same);
  `GetShortPathName` returns the long name.

---

## 5. Handles, open state, sharing, locks

### 5.1 Objects

```
Process ── HandleTable ── Handle { file: Arc<OpenFile>, rights: Rights, inherit, gen }
OpenFile  { node: Arc<Vnode>, dentry: Arc<Dentry>, pos: AtomicU64, flags (append, direct,
            sequential/random hint, delete_on_close, synchronous/overlapped, nonblock),
            access: Access, share: Share, readahead: RaState, lock_owner }
Vnode     { mount, id, attrs (cached), size, page cache, extent cache, share_state,
            locks, mappings, watchers, open_count, nlink, orphaned }
Dentry    { parent, name, key, vnode | Negative, children (for subtree watch bits), gen }
```

- **Per-process handle tables** replace the global `OPEN`. One process
  is one personality, so allocation follows it: Windows handles are
  multiples of 4 (some programs check), Linux descriptors are lowest
  free. Each slot carries a generation; a handle value is
  `(index, gen)`-encoded so a stale value fails instead of naming a new
  file. Pipes, sockets, the console and audio become ordinary objects in
  the same table, ending the `PIPE_MARK`/`AUDIO_MARK`/`WRITE_HANDLE_MARK`
  number ranges.
- Duplicating (`DuplicateHandle`, `dup`, inheritance) shares the
  `OpenFile` — and so the position — exactly as both systems require.
- The process's root and current directory are handles. Per-drive
  current directories (`=C:` environment variables) stay in kernel32.

### 5.2 Share modes

Per-vnode `share_state`: counts of open handles by access (read, write,
delete) and by what they refuse to share. `IoCheckShareAccess`'s rule,
run under the vnode lock at open:

- the new open's access must be allowed by every existing open's share
  mode, and every existing open's access must be allowed by the new
  open's share mode;
- otherwise `STATUS_SHARING_VIOLATION` → `ERROR_SHARING_VIOLATION` (32).

Linux opens enter the table as access per their `O_` flags and share
`READ|WRITE|DELETE` — they never restrict others (WSL1 and Wine do the
same). A Linux open refused by a Windows program's exclusive open gets
`EACCES`. Attribute-only opens (access 0 / `FILE_READ_ATTRIBUTES`) do not
participate, as on Windows.

### 5.3 Delete, rename, and orphans

- **Linux `unlink`, Windows POSIX-semantics delete:** the name goes
  now; the vnode stays alive while any handle or mapping holds it.
- **Windows legacy delete** (`DeleteFile` on a file opened without
  POSIX semantics requested, or `FILE_FLAG_DELETE_ON_CLOSE`): the dentry
  is marked **delete-pending** — still listed, new opens fail
  `STATUS_DELETE_PENDING` (`ERROR_ACCESS_DENIED`), removed on last close.
  Default for `DeleteFileW`: POSIX semantics, matching current Windows
  on NTFS; programs that set `FileDispositionInformation` explicitly get
  exactly what they set.
- **Deleting a file someone has open without `FILE_SHARE_DELETE`:**
  sharing violation (5.2), for Linux unlink too when the holder is a
  Windows program that denied delete. This is the main place the two
  personalities' rules collide, and Windows' rule wins because the
  Windows program asked for a guarantee and the Linux one did not.
- **Rename over an open file:** allowed under POSIX semantics (Linux
  always, Windows with `FILE_RENAME_POSIX_SEMANTICS` /
  `MOVEFILE_REPLACE_EXISTING` when the target was opened with share
  delete); the displaced vnode becomes an orphan.
- **Running executables:** writing to an image that is mapped as code
  fails (`ETXTBSY` / `ERROR_SHARING_VIOLATION`); deleting or renaming it
  follows the rules above.
- **Orphans need a home on disk** when the format has no inodes
  separate from names (FAT, exFAT): the entry is moved to a hidden
  `/.muninn/orphans/` directory on that volume and freed on last close;
  leftovers from a crash are freed at the next mount. ext4 has a native
  orphan list. `O_TMPFILE` and `FILE_ATTRIBUTE_TEMPORARY |
  DELETE_ON_CLOSE` use the same machinery.

### 5.4 Byte-range locks

One lock manager per vnode, ranges with owner and kind:

| API | owner | kind | enforcement |
|---|---|---|---|
| `LockFileEx` | (handle, process) | shared/exclusive | **mandatory**: other handles' `ReadFile`/`WriteFile` in the range fail `ERROR_LOCK_VIOLATION` |
| `fcntl(F_SETLK)` | process | read/write | advisory, POSIX quirks (released on any close by the process) |
| `F_OFD_SETLK`, `flock` | `OpenFile` | read/write, whole-file for flock | advisory |

Windows locks are mandatory against *every* personality's I/O on the
file, because the Windows program relies on it. The read/write fast
path checks one atomic "any mandatory locks" count before touching the
lock list, so files nobody locks pay nothing. Waiting locks
(`LOCKFILE_FAIL_IMMEDIATELY` unset, `F_SETLKW`) sleep on the vnode with
deadlock detection for the POSIX case. Oplocks/leases: not in scope.

---

## 6. Caching

### 6.1 Page cache

- Per-vnode index (radix tree / xarray shape) of folios: 4 KiB to
  start; large folios (64 KiB–2 MiB) for big sequential files once the
  frame allocator's huge-page support is wired to it (ARCHITECTURE.md:
  "huge-page support exists from the start").
- Folio state: uptodate, dirty, writeback, locked; waiters sleep on it.
- `read()` copies from cache folios (no intermediate `Vec`); the
  64 KiB per-call limit goes away — the limit becomes the user buffer.
- Eviction: two lists (active/inactive) with a shrinker the frame
  allocator calls under pressure. Clean pages go first; dirty ones are
  written back before reuse. A lease (DESIGN.md) may reserve cache
  capacity for the leased task — the game being played keeps its
  working set while a background copy streams.
- The metadata buffer cache is the same machinery keyed by the
  partition.

### 6.2 Lookup caches

- **Dentry cache**: hash of `(parent, key)` → dentry, including
  **negative** entries. Negative entries matter more here than on
  Linux: the PE loader probes the program directory, the system
  directory and `PATH` for every DLL a program imports, and most probes
  miss.
- **Vnode cache** keyed by `(mount, NodeId)`, with attributes; the
  dentry holds the vnode.
- Invalidation is local because all changes go through the VFS.
  Changes made by another OS while a removable volume was elsewhere are
  seen on remount, when caches start empty.
- Locking: sharded spinlocks to start (one core runs user code today);
  lock-free (RCU-style) lookup when SMP userland arrives. Lock order,
  fixed: mount → parent dentry → child dentry → vnode → folio.

### 6.3 Readahead (the game-loading path)

Per-`OpenFile` state in the Linux on-demand style: on a sequential miss,
read the missing range plus a window; mark a page inside the window as
the trigger to fetch the next window asynchronously before the program
gets there. Window starts at 128 KiB, doubles per sequential hit, caps
at **2 MiB on NVMe** and **512 KiB on USB**. Random access collapses it
to the request size.

- Hints: `FILE_FLAG_SEQUENTIAL_SCAN` and `POSIX_FADV_SEQUENTIAL` start
  at the cap; `FILE_FLAG_RANDOM_ACCESS` / `POSIX_FADV_RANDOM` disable
  it; `POSIX_FADV_WILLNEED` / `PrefetchVirtualMemory` / `madvise
  (WILLNEED)` queue the range.
- One readahead window becomes as few device commands as the extent
  map and the device's maximum transfer allow — split at MDTS, issued
  together, completing in any order. This is where the `map` interface
  pays for itself.
- Unity's loader reads large `.assets`/`.resS` files in big chunks from
  worker threads, often several files at once; with readahead plus
  several outstanding commands per file, the NVMe queue stays busy
  instead of seeing one 512-byte request at a time.

### 6.4 Writeback

- Writes land in cache folios marked dirty; `write_end` tells the driver
  the new size. A per-volume writeback thread flushes dirty folios
  older than ~5 s or when dirty memory passes a threshold, clustering
  adjacent pages into large writes, data before the metadata that
  points at it (size/dirent/FAT chain), metadata through the buffer
  cache in the order the driver specifies.
- `fsync`/`fdatasync`/`FlushFileBuffers` write the file's data and
  metadata **and issue a device cache flush** (NVMe FLUSH, SCSI
  SYNCHRONIZE CACHE). Today `FlushFileBuffers` returns success and does
  nothing; afterward, success means the data survives power loss as far
  as the device promises.
- `FILE_FLAG_WRITE_THROUGH` / `O_SYNC` / `O_DSYNC`: write then flush per
  call.
- **Removable media use the quick-removal policy** (Windows' default
  since 1809): dirty data written within ~1 s and at every close, FAT
  updates in place immediately, so pulling the stick without ejecting
  rarely loses anything that was already closed.
- **Volume-dirty bit**: FAT's `FAT[1]` clean bit and exFAT's
  `VolumeDirty` flag set when the first write happens and cleared on
  clean unmount, so Windows (and our own mount) knows to check a stick
  that was pulled mid-write.
- `ENOSPC`/`ERROR_DISK_FULL` must surface at `write()` time, not at
  writeback: the write path reserves blocks (`allocate`) when a page is
  first dirtied, as ext4's delayed allocation does with reservations.

### 6.5 mmap coherence

- **One cache.** A file mapping maps the page-cache folios themselves,
  so `read`/`write` and every mapping of a file see the same bytes
  without synchronisation. `MAP_PRIVATE` and `PAGE_WRITECOPY` map them
  read-only and copy on write fault.
- Windows sections: `CreateFileMapping(file)` → a section object over
  the vnode; `MapViewOfFile` maps a range of it (offsets supported, the
  current "a view starts at the beginning" refusal goes away).
  `SEC_IMAGE`: the PE loader maps DLLs and executables **from the page
  cache** instead of `vfs::read` into a fresh copy, so `msvcrt.dll` used
  by ten processes is one copy in memory, and loading a 100 MB Unity
  player DLL touches only the pages it runs.
- Dirty mapped pages are found at writeback through the PTE dirty bit,
  via a per-folio reverse map.
- Truncation vs mappings: Linux unmaps beyond EOF and a later touch is
  `SIGBUS`; Windows refuses to truncate a file with a mapped section
  (`ERROR_USER_MAPPED_FILE`). The core enforces the rule of the
  personality that holds the mapping.
- **Prerequisite, not in this layer:** demand paging. Today every user
  page is mapped up front (stack "mapped in full rather than grown on
  demand", `virtual_alloc` maps at commit) and the page-fault handler
  only reports. File mappings need a per-process region list and a
  fault handler that fills from the cache. This is the largest
  dependency outside the VFS and the milestone plan puts it on its own
  line.
- `O_DIRECT` / `FILE_FLAG_NO_BUFFERING`: DMA straight to pinned user
  pages, alignment enforced, cached copies of the range written back
  and dropped first so the two paths stay coherent.

---

## 7. Permissions and the security boundary

### 7.1 Where checks live

Every check is in the VFS core, after the personality front-end has
translated the call and before the driver is called. Drivers never see
a request that has not been checked, and front-ends never touch
vnodes except through the core. There is exactly one path walk (in the
kernel), so there is one place to get traversal right.

### 7.2 The model: rights on handles, policy on namespaces

- **Handles carry rights**: read, write, append-only, create-child,
  delete, delete-child, list, traverse, read-attrs, write-attrs,
  execute, map-executable, change-notify. A handle can be duplicated
  with fewer rights, never more (capability attenuation, as in
  Capsicum and Fuchsia). Windows' access masks (`GENERIC_READ`,
  `FILE_READ_DATA`, `DELETE`, …) and Linux `O_RDONLY`/`O_PATH` map onto
  these.
- **Every path is resolved relative to a directory handle the process
  holds** — its root, its current directory, or an explicit `dirfd`.
  A process can reach exactly what its handles can reach. That is the
  security property, and it is cheap because the walk already starts
  from a dentry.
- **Policy decides what root a process gets**: a namespace (7.3) plus
  grants. Defaults: a program the user launches gets the user's view
  (`/` with `/home/<user>` writable, system directories read-only); an
  installed game can be confined to its install directory, its
  `AppData`, and read-only system DLLs. Granting is a user/launcher
  decision; this layer only enforces.
- **Unix mode bits and owners** are honoured for Linux compatibility
  (a non-executable file does not `execve`; `0600` files are not
  readable by another uid) but this is a single-user machine and mode
  bits are not the boundary — namespaces and handle rights are.
- **Windows ACLs are not enforced.** `GetFileSecurity` returns a
  synthesised descriptor (owner = user, full control), which is what
  installers check. NTFS ACLs read from the Windows drive are reported,
  not enforced — enforcing someone else's SIDs means nothing here.

### 7.3 Per-process views

A namespace is `{ mount tree, drive-letter table }`, shared by default,
cloneable per process (Linux `CLONE_NEWNS`; the containers of
`design/GUESTS.md` tier 1 and PLAN.md's parked "per-process views of
the one VFS namespace"). Bind mounts and read-only binds are how a
container gets "exactly its own libraries". This is the "keep the VFS
layerable" requirement PLAN.md recorded.

### 7.4 Traversal and races

- **`..` never leaves the process root** — checked by dentry identity,
  not by string — so a container's root is a real wall
  (`RESOLVE_IN_ROOT` semantics as default).
- **Symlinks** resolve relative to the process root, are limited to 40
  per walk (`ELOOP`), and `openat2`'s `RESOLVE_BENEATH`,
  `RESOLVE_NO_SYMLINKS`, `RESOLVE_NO_XDEV` are supported for programs
  that ask. Windows `FILE_FLAG_OPEN_REPARSE_POINT` opens the link
  itself.
- **Symlinks on removable media do not leave the volume** by default:
  a link on a stick pointing at `/home/sean/.ssh/id_ed25519` resolves to
  "not found". (Linux's `nosymfollow` is the blunter version.)
- **No check-then-use.** Lookup and open are one operation; the dentry
  found is the one opened, held by reference, never re-walked by name.
  Everything after open goes through the handle. kernel32's
  name-remembering write handles are exactly the pattern this removes.
  Rename and delete lock the parent dentries and re-verify that the
  child is still the child before acting.
- **User pointers are copied once.** Paths are copied into a kernel
  buffer (UTF-16 or bytes, up to 32 767 units, Windows' long-path limit)
  before parsing, so a second thread cannot change the path between
  validation and use. The existing "every page walked" pointer check
  stays.

### 7.5 Hostile media

A USB stick or a downloaded disk image is untrusted input to the most
complex parsers in the kernel.

- **Mount options for removable and unknown volumes**: no setuid/setgid
  (none exist yet; the bit is ignored, stated so it stays that way), no
  device nodes, symlinks confined (7.4), **executable only after the
  user says so** — the first run of a program from a removable volume
  goes through the launcher, which asks once per volume. Nothing ever
  runs automatically: no `autorun.inf`, no `desktop.ini`-driven icon
  loaders, no thumbnailers or indexers (ARCHITECTURE.md's "no daemon,
  no indexer" makes this the default anyway).
- **Parser discipline**: format drivers are safe Rust (no `unsafe`
  outside the block layer), every on-disk number is range-checked
  before it is used as an index, length or loop bound, and every walk
  of an on-disk structure is bounded by a quantity derived from the
  volume's geometry (not a magic constant — see problem 12). Errors
  become `VfsError::Corrupt { volume, what }`, never a panic.
- **Containment**: on the first `Corrupt` error the volume is switched
  to read-only, further errors are rate-limited, and the user is told
  which drive and what. A kernel panic from a malformed stick would be a
  denial-of-service bug; the parser discipline above is the defence,
  and fuzzing (section 12) is how it is checked.
- If that proves insufficient, the stronger option is a user-mode
  driver host for removable-media formats (FUSE-shaped: the same
  `Volume` trait behind an IPC proxy). Not first, because it costs speed
  and the compiled-in rule; kept as the escape hatch.
- The internal Windows NTFS partition is mounted **read-only**, and not
  at all if its hibernation/fast-startup flag (`hiberfil.sys` active /
  `$LogFile` not clean) says Windows did not shut down cleanly — reading
  a half-flushed volume returns stale data, and writing one is how a
  Windows install gets damaged.

---

## 8. Emulating what a format lacks

An optional layer (`Emulated<V: Volume>`, itself a `Volume`) that sits
between the core and drivers whose `Caps` lack something, so the core
sees one capability set. It is lazy: **nothing is written to a volume
until a program asks for something the format cannot store natively.**
A stick that only ever had files copied to it stays byte-for-byte what
any other machine expects.

### 8.1 Unix metadata on FAT/exFAT

- Default metadata, no side file: files `0644`, directories `0755`,
  owner = the user, times from the format. Executable bit derived from
  content for Linux (ELF magic or `#!` → `0755`), so a Linux binary on
  a stick can run (subject to 7.5).
- When a Linux program sets something that differs from the defaults
  (`chmod`, `chown`, `utimensat` with nanoseconds, `setxattr`,
  `symlink`), the layer writes a hidden per-directory side file
  `.MUNINN.META` (hidden + system attributes, so Explorer hides it),
  a small table keyed by name holding mode, uid, gid, ns times, a
  symlink flag, and xattrs. Per-directory rather than one volume
  database so a directory moved by another OS takes its metadata with
  it.
- Each record also stores the file's first cluster and size at the time
  of writing. If another OS has since changed the file, the record no
  longer matches and the defaults apply — wrong metadata is worse than
  default metadata.
- WSL1 DrvFs did the same job with NTFS extended attributes
  (`$LXUID`, `$LXGID`, `$LXMOD`, `$LXDEV`); when the NTFS driver is
  read-only those EAs are *read*, so a file WSL set to `0755` on the
  Windows drive shows as `0755` here.

### 8.2 Symlinks on FAT/exFAT

A small regular file containing the target plus the `symlink` flag in
the side file. On another OS it is a tiny text file naming the target —
readable and honest. Without the side file (a volume we have not
written metadata to) there are no symlinks.

### 8.3 Windows attributes and streams on Linux-native formats

- DOS attributes (hidden, system, archive, readonly) in the
  `user.DOSATTRIB` xattr, **in Samba's format**, so a disk shared with a
  Linux Samba server or Linux itself reads the same flags.
- Alternate data streams in xattrs `user.DosStream.<name>:$DATA`
  (Samba's `vfs_streams_xattr` convention), up to the xattr size limit
  (one block on ext4 without `ea_inode`; `STORAGE-EXT4.md` enables
  `ea_inode` in its phase 2, which lifts it; the native format has real
  stream objects and needs no emulation). Enough for `Zone.Identifier`
  and the small streams installers and browsers write; streams over the
  limit fail `ERROR_NOT_SUPPORTED`, and `FILE_NAMED_STREAMS` is reported
  so a program that checks first does not try.
- `FILE_ATTRIBUTE_READONLY` is **enforced by the VFS** for every
  personality (write-opens and deletes fail `ERROR_ACCESS_DENIED` /
  `EACCES`), wherever the bit is stored — Windows programs and
  installers rely on it, and it agrees with `STORAGE-OWN.md`. On ext4 it
  is also reflected as cleared write bits in `i_mode`, Wine's mapping.
- Creation time: ext4 has it (`crtime`); `statx` and
  `GetFileInformationByHandle` both report it.

### 8.4 What cannot be emulated, and how that is said

| Missing | On | Behaviour |
|---|---|---|
| crash safety | FAT32, exFAT | volume reports `Durability::None`; UI says "can lose recent changes if removed without ejecting"; quick-removal writeback (6.4) narrows the window; dirty bit set so the next mount knows |
| hardlinks | FAT32, exFAT | `link` → `EPERM` (as Linux vfat), `CreateHardLink` → `ERROR_NOT_SUPPORTED`; `nlink` always 1 |
| case sensitivity | FAT32, exFAT, NTFS | directories are casefold; `FILE_CASE_SENSITIVE_SEARCH` not reported; `pathconf(_PC_CASE_SENSITIVE)`-style answers say no |
| files ≥ 4 GiB | FAT32 | `EFBIG` / `ERROR_FILE_TOO_LARGE` at the write that crosses it, not later |
| atomic replace-by-rename | FAT32, exFAT | performed as two steps with an orphan in between; documented as non-atomic; `renameat2(RENAME_EXCHANGE)` → `EINVAL` |
| any write | NTFS v1 | `EROFS` / `ERROR_WRITE_PROTECT` |
| sub-2-second mtime | FAT32 | stored rounded; ns kept in the side file only when emulation is active |

The per-volume answer is one call (`VolumeInfo { caps, emulated,
durability, case }`) used by `GetVolumeInformation`, `statfs`, and the
GUI's drive view.

---

## 9. Async I/O

- **The core is asynchronous already** because the block layer is: a
  read is "find or create folios, submit what is missing, wait or not".
  Synchronous calls wait on the folio; asynchronous ones attach a
  completion.
- **One kernel completion object** serves both personalities:
  - Windows: `OVERLAPPED` reads/writes on handles opened
    `FILE_FLAG_OVERLAPPED` (offset from the structure, event or
    completion signalled), completion routines (`ReadFileEx`, run as an
    APC at the next alertable wait), **I/O completion ports**
    (`CreateIoCompletionPort`, `GetQueuedCompletionStatus(Ex)`), and
    `CancelIoEx`. `GetOverlappedResult` becomes real.
  - Linux: **io_uring** (submission/completion rings shared with the
    process) for reads, writes, `openat`, `statx`, `fsync`, cancel —
    modern Linux programs and runtimes use it and it maps onto the same
    completion object as IOCP. POSIX `aio_*` is a libc concern on top.
- Cached reads that hit complete inline (Windows returns success
  synchronously even on an overlapped handle, which programs handle;
  `FILE_SKIP_COMPLETION_PORT_ON_SUCCESS` respected).
- **NVMe** (a block-layer change, listed here because async is pointless
  without it): one I/O queue pair per core up to the controller's limit,
  depth up to its `MQES` (many controllers allow 1024), PRP lists for
  transfers beyond two pages, MSI-X vector per queue completing straight
  into the waiting request. **USB MSC** is one command at a time by
  protocol; UAS (the streams-capable protocol) is the later fix for
  that.

---

## 10. Change notifications

- Events are generated in the core at the operations that cause them:
  create, delete, rename (old + new), modify (coalesced: once per
  handle between writes and close, not per `write`), attribute change,
  security change, and last-access only if a watcher asked.
- Watchers attach to a dentry: `inotify` watches (one directory) and
  `ReadDirectoryChangesW` / `FindFirstChangeNotification` with or
  without `bWatchSubtree`. Subtree watches are found by walking from the
  changed dentry to the root, skipped entirely unless a "watched below"
  bit on the parent says someone is listening — so an unwatched tree
  pays one bit test per change.
- Overflow is reported as each system does: Windows completes with zero
  bytes (`ERROR_NOTIFY_ENUM_DIR`, "rescan"), Linux queues
  `IN_Q_OVERFLOW`.
- Honest limits: changes made by another machine to a removable disk
  are not seen until it is remounted. Network filesystems do not exist.
- Delivered through the async machinery (9), so a watch can complete on
  an IOCP.

---

## 11. The personality front-ends

### 11.1 Windows (kernel side ≈ the NT native calls kernel32 needs)

| Call | What it carries |
|---|---|
| create/open | path or (dir handle, relative path), desired access, share, disposition, create options (directory, non-directory, delete-on-close, sequential, random, write-through, no-buffering, open-reparse-point, overlapped), attributes; returns handle **and** the action taken (created / opened / overwritten / superseded) |
| read / write | handle, buffer, optional offset, optional completion |
| query info | basic (times, attributes), standard (alloc size, EOF, links, delete-pending, directory), internal (file id), stream list, name (for `GetFinalPathNameByHandle`), attribute-tag |
| set info | basic, EOF, allocation, disposition (legacy / POSIX / ignore-readonly), rename (replace / POSIX), link |
| query directory | batch of full-info records per call, with a restart flag and a mask; `*`/`?`/DOS wildcards matched in kernel32 |
| lock / unlock, flush, query/set volume info, notify-change, cancel | |

Dispositions, done exactly:

| | exists | does not exist | last error on success |
|---|---|---|---|
| `CREATE_NEW` | `ERROR_FILE_EXISTS` | create | 0 |
| `CREATE_ALWAYS` | truncate, merge attributes, **hidden/system mismatch → `ERROR_ACCESS_DENIED`** | create | `ERROR_ALREADY_EXISTS` if it existed |
| `OPEN_EXISTING` | open | `ERROR_FILE_NOT_FOUND` (`ERROR_PATH_NOT_FOUND` if a parent is missing) | 0 |
| `OPEN_ALWAYS` | open | create | `ERROR_ALREADY_EXISTS` if it existed |
| `TRUNCATE_EXISTING` | truncate (needs write access) | `ERROR_FILE_NOT_FOUND` | 0 |

Today `TRUNCATE_EXISTING` creates the file; that goes.

kernel32's file functions shrink to argument translation over these
calls. `FindFirstFile` becomes one syscall per batch instead of one per
entry. `GetFileInformationByHandle` reports real times, attributes, the
volume serial and the stable file id. `GetLogicalDrives`,
`GetDriveType`, `GetDiskFreeSpaceEx`, `GetVolumeInformation` read the
namespace and `statfs` instead of constants.

### 11.2 Linux

`openat` (real `dirfd`), `openat2`, `open`, `creat`, `close`, `read`,
`write`, `pread64`/`pwrite64`, `readv`/`writev` on files, `lseek` (with
`SEEK_DATA`/`SEEK_HOLE` where sparse), `newfstatat`/`fstat`/`statx`,
`getdents64` (stable `d_off` cookies: FAT/exFAT entry index, ext4 hash),
`mkdirat`, `unlinkat`, `renameat2`, `linkat`, `symlinkat`,
`readlinkat`, `fchmodat`, `fchownat`, `utimensat`, `ftruncate`,
`fallocate`, `fsync`/`fdatasync`/`syncfs`, `statfs`/`fstatfs`,
`fcntl` (locks, `F_GETFL/SETFL`, `F_DUPFD_CLOEXEC`), `flock`, `mmap`
of files, `madvise`, `fadvise64`, `getcwd`/`chdir`/`fchdir`,
`inotify_*`, `io_uring_*`, `get/set/list/removexattr` family. `O_`
flags honoured: `CREAT EXCL TRUNC APPEND DIRECTORY NOFOLLOW CLOEXEC
PATH TMPFILE DIRECT SYNC DSYNC NOATIME NONBLOCK LARGEFILE`.

### 11.3 One error type, two tables

`VfsError` (NotFound, ParentNotFound, Exists, NotDir, IsDir, NotEmpty,
CrossDevice, Denied, SharingViolation, LockViolation, DeletePending,
ReadOnly, NoSpace, TooBig, NameTooLong, InvalidName, Loop, Busy,
TextBusy, NotSupported(op), Corrupt{..}, Io{..}, Gone(removed media),
Ambiguous) with one mapping table to NTSTATUS/Win32 errors and one to
errno. Each error also carries a short reason the shell, the GUI and
BOOT.LOG can print ("E: (STICK) is full", "E: was removed").

---

## 12. Testing

1. **The core and drivers as a host-testable crate.** `no_std + alloc`,
   compiled for the host under `cargo test`, against a RAM block device.
   Path walk, case folding, share-mode matrix, lock rules, rename/orphan
   edge cases, disposition table — fast tests that do not need a boot.
2. **Round trip with the real tools.** Images made on the host by
   `mkfs.fat`, `mkfs.exfat`, `mkntfs`, `mke2fs` (and `tools/mkfat32.py`);
   Muninn writes to them in QEMU via `tools/console.py`; the host then
   runs `fsck.fat -n`, `fsck.exfat -n`, `ntfsfix -n`, `e2fsck -fn` and
   diffs the tree. Any checker complaint fails the run. NTFS images get
   files written by real Windows to check the reader.
3. **Crash consistency.** A recording block device logs every write;
   the test replays every prefix (and reorderings permitted between
   flushes) onto a copy and checks it mounts and fscks. CrashMonkey /
   dm-log-writes method. This is what makes the durability column in
   3.3 a measured claim instead of an assumed one.
4. **Fuzzing parsers.** `cargo-fuzz` on the host over mount + walk +
   read for each format, starting from the golden images. Success
   criterion: no panic, no out-of-bounds, no unbounded loop; `Corrupt`
   is the only acceptable outcome.
5. **Windows conformance, with Windows as the oracle.** Small Win32
   programs (in the style of `userland/finddir`, `regtest`) exercising
   dispositions, share violations, delete-pending, rename-over-open,
   case collisions, lock violations, `FindFirstFile` wildcards, error
   codes. Each is **run on real Windows first** to record the expected
   output, then on Muninn and diffed. The same binary is the spec.
6. **POSIX conformance.** `pjdfstest` (the POSIX filesystem test
   suite) and a filesystem subset of LTP under the Linux personality.
   xfstests' generic group later, once there is a writable native
   format.
7. **Performance, recorded in the tally.** Counters for cache hits and
   misses, readahead hits/waste, negative-dentry hits, device commands
   and bytes, queue depth seen. Benchmarks: sequential read of a 2 GB
   file (target: within 10% of the device's raw rate, read off NVMe
   with large commands), cold and warm `stat` of a 10 000-file tree, DLL
   probe storm, and the real one — Unity game load time against Windows
   on the same laptop.
8. **Safety of the test machine.** Write tests run only on QEMU images
   and on the stick. On the laptop's NVMe, tests are read-only until a
   Muninn partition exists, and the ESP and Windows partitions are
   never write targets (3.1's partition roles enforce this, and a check
   asserts it every boot).

---

## 13. Migration plan

Each milestone leaves the boot verdict green. The current `vfs::read`,
`write`, `list_dir`… functions survive as a thin compatibility module
over the new core until their callers (main.rs's boot checks,
`shell.rs`, `registry.rs`, the PE loader in `user.rs`) are moved, so
nothing is a flag day. Bare names like `"WINHELLO.EXE"` resolve
against an explicit **boot search path** (the boot volume's root),
replacing "first volume that has it" with a deliberate rule.

| # | Milestone | Contents | Rough lines |
|---|---|---|---|
| M0 | Block layer | `BlockDevice`, request/completion, NVMe `read_many`/PRP lists/multi-command, MSC as a device, GPT+MBR partitions with roles and bounds; `fat::Blocks` adapter. Fixes problems 13, 15, 16 | ~1 000 |
| M1 | Core skeleton + FAT on it | mount tree, `Volume` trait, dentry/vnode, per-process handle tables with generations, `VfsError`, boot search path; FAT driver ported: LFN read/write, timestamps, attributes, write-at-offset, truncate to any length, `release` bound fixed, volume-dirty bit. Fixes 1, 2, 4, 6, 7, 11, 12 | ~2 800 (core 1 300, FAT rework 1 200, compat 300) |
| M2 | Caches | page cache, buffer cache, dentry/negative cache, readahead, writeback thread, fsync with device flush; open no longer reads whole files. Fixes 3, 17, 18 | ~1 800 |
| M3 | Front-ends | NT-style file calls + kernel32 rewrite of the file API (`CreateFile`, `ReadFile`/`WriteFile`, info classes, `FindFirstFile`, volume functions, `GetFullPathName` with cwd); Linux file syscalls of 11.2 minus mmap/async. Fixes 5, 8, 9, 10 | ~2 600 kernel, ~1 500 kernel32 |
| M4 | Windows/POSIX semantics | share state, delete-pending + POSIX delete, orphans, rename-over-open, byte-range locks, change notifications | ~1 400 |
| M5 | Mappings | **depends on demand paging** (region lists + fault-fill, ~1 500 in the memory subsystem, not counted here); file mmap, sections, PE images from the page cache | ~1 000 |
| M6 | Async | completion object, overlapped I/O, APCs for completion routines, IOCP, io_uring subset; NVMe per-core queues + MSI-X | ~1 800 |
| M7 | exFAT + emulation | exFAT driver (upcase table, bitmap, `NoFatChain`, dirty flag); emulation layer and `.MUNINN.META`; namespace drive-letter persistence; hotplug mount + eject | ~3 200 |
| M8 | NTFS read-only | boot sector, MFT, attribute lists, runlists, resident data, LZNT1, `$UpCase`, index B+trees, reparse points, ADS, WSL EAs, hibernation check | ~4 000 |
| M9 | System partition | ext4 or native, per the STORAGE documents | (theirs) |
| M10 | Security policy | handle-rights attenuation everywhere, namespaces/bind mounts, removable-media exec gate, symlink confinement, launcher grants | ~900 |

Total for this layer, excluding the system format and demand paging:
roughly **22 000 lines**, about 1.5× the kernel as ARCHITECTURE.md
describes it. M0–M3 (~9 700) is what a Unity install needs to *start*;
M5 (DLLs mapped, not copied) and M6 (overlapped I/O) are what it needs
to load fast. Order is M0 → M1 → M2 → M3, then M4/M5/M6 in whichever
order the game's failures demand, then M7/M8.

---

## 14. Priorities

Sean's four, each with what serves it and where this design falls
short.

### Speed

Serves it: data never passes through drivers (extent `map`), so reads
are as large as the device allows; one unified page cache shared by
`read` and mappings; DLLs mapped once and shared across processes;
readahead sized per device with hints honoured; negative-dentry cache
for DLL probing; many outstanding NVMe commands across per-core queues;
writeback batching; fast paths that cost one atomic when nobody locks or
watches a file; no indexer, no scanner, nothing reading files behind the
user's back.

Falls short: USB mass storage stays one command at a time until UAS. FAT
lookups in a huge directory are linear scans on a cold cache (exFAT
too; the dentry cache only helps once warm). The page cache competes
with the game for RAM, and the RAM on this laptop is finite — leases
reserving cache help, but an 11 GB game will not be fully cached. The
whole layer is single-core-userland-shaped until SMP userland lands; the
lock design allows lock-free lookup later but does not have it now.
Demand paging is a prerequisite that is not this layer's to build.

### Ease of use

Serves it: drives appear on their own with a remembered letter and
their label as the name; one copy of the user's files visible to both
kinds of program; removable media default to quick-removal writeback so
pulling a stick rarely loses anything, with Eject (flush + clean
unmount + dirty bit cleared) for the rest; errors that say which drive
and why; no metadata litter on a stick unless a Linux program asked for
something only metadata can hold; no first-match-wins or
writes-go-to-another-disk surprises (problems 1 and 2 removed).

Falls short: hotplug needs USB to report attach/detach after boot,
which today's stack enumerates once at boot — an `xhci`/`usb` change
this layer depends on. FAT/exFAT can still lose data if yanked
mid-write; the design narrows the window and says so but cannot close
it. Case-ambiguous names in Linux directories are refused to Windows
programs rather than guessed, which is correct and occasionally
confusing. Running a program off a stick asks once.

### Security

Serves it: per-process handle tables with generations (problem 6
gone); every path resolved by the kernel from a handle the process
holds, `..` bounded by dentry identity, symlinks counted and confined;
lookup-and-open atomic, no name-based handles; paths copied in once;
rights that can only be narrowed; per-process namespaces for
confinement; partitions bounds-checked below the filesystem and ESP /
recovery / Windows partitions never writable; removable media gated for
execution, symlinks confined to the volume, nothing auto-run; parsers
in safe Rust with geometry-derived bounds, `Corrupt` instead of panic,
volume to read-only on first corruption, fuzzed on the host.

Falls short: format drivers still run in ring 0; a logic bug that
passes the bounds checks is a kernel bug (the user-mode driver host is
the documented escape hatch, not the plan). Unix permissions and
Windows ACLs are compatibility features, not a boundary — a program
launched with the user's full view can damage the user's files; the
protection is in what the launcher grants. Disk encryption is not
designed here (PLAN.md's TPM-sealed key is the place for it) and the
read-only NTFS mount does not stop a confined-but-granted program
reading the Windows drive.

### Compatibility

Serves it: the core models NT share access, delete-pending, POSIX
delete, rename-over-open, mandatory and advisory locks, streams and DOS
attributes as real state, so each personality gets its own system's
behaviour and the two constrain each other the way their programs
expect; exact `CreateFile` disposition table including the
`ERROR_ALREADY_EXISTS`-on-success cases; per-directory case sensitivity
with volume upcase tables so lookups agree with Windows on the same
disk; Windows-invalid names refused where Windows will read them and
PUA-mapped where it will not; real volume flags, file ids, times;
Samba/WSL on-disk conventions (`user.DOSATTRIB`, streams-in-xattr,
`$LX*` EAs, U+F000 mapping) so disks move between Muninn, Linux and
Windows without losing meaning; Windows itself as the test oracle.

Falls short: oplocks, transactional NTFS, object IDs, `$Extend` change
journal (`FSCTL_QUERY_USN_JOURNAL` — some backup and sync tools use it),
quotas, sparse/compressed writes, and enforcing ACLs are out of scope.
NTFS is read-only, so a Windows program cannot write to the Windows
drive. Large ADS on ext4 without `ea_inode` are refused. Linux programs see
mandatory locks they do not expect when a Windows program holds them
(the right call, but a Linux program will occasionally get an `EACCES`
it never sees on Linux). The long tail of Win32 info classes and
`DeviceIoControl` codes will be met the way kernel32 has always grown:
by running real programs and reading what they ask for.

---

## 15. Risks

- **Demand paging is outside this layer and gates M5.** Without it,
  mmap is copies and DLLs are per-process copies; a Unity player with
  dozens of DLLs pays for that in RAM and load time.
- **NTFS is large.** The read-only reader is ~4 000 lines before edge
  cases (attribute lists on fragmented files, compressed + sparse
  combinations). Reading the real Windows drive wrongly is harmless;
  any future write support is a separate, much larger risk and is not
  proposed.
- **Fast Startup.** Windows 10/11 leave NTFS hibernated by default;
  mounting it read-only still shows stale state. Refusing (and saying
  how to turn Fast Startup off) is the plan; the risk is users hitting
  it every time.
- **Writeback vs yanks.** Delayed writes are where data loss lives.
  Quick-removal on removable media, and honest durability labels, are
  the mitigations; crash-consistency testing (12.3) is what keeps them
  honest.
- **Case folding is Unicode.** Getting folding wrong means two names
  that Windows treats as one, or one it treats as two. Using the
  volume's own upcase table (exFAT, NTFS) and Windows' table elsewhere
  keeps it matching Windows rather than matching Unicode's newest
  rules.
- **Semantics collisions between personalities** (5.2, 5.3) will turn up
  cases neither system had to answer. Rule: a guarantee one program
  explicitly asked for (exclusive share, mandatory lock) beats a
  default the other assumed. Each collision gets a tally counter so
  real occurrences are visible.
- **Lock ordering and deadlocks.** One fixed order (6.2), asserted in
  debug builds. The current code's habit of holding a device lock
  across a whole file operation must not survive M0.
- **Scope.** 22 000 lines is large next to the existing kernel. The
  milestones are ordered so the Unity install becomes possible after
  M3 and fast after M5/M6; everything after that is driven by what real
  programs fail on, not by completeness.
- **Writing to the wrong disk.** The existing code's paranoia about
  mounting (five checks before FAT mounts) is the right instinct; M0
  extends it to partition roles and bounds so that no driver bug can
  reach the ESP, the Windows partition, or a GPT header.

---

## 16. Reconciliation with the sibling documents

`EXFAT.md`, `STORAGE-EXT4.md` and `STORAGE-OWN.md` were written in
parallel. They agree with this document on the large things — a
node-based driver trait, VFS-owned share modes/locks/delete-pending/
notifications, a unified page cache, per-directory case folding with
`/win` as the casefold Windows tree, `user.DOSATTRIB` for attributes,
GPT partitions, an error enum instead of `Option`. Where they differ:

1. **Data path.** `EXFAT.md` assumes the driver implements
   `read(node, off, buf)` / `write(...)`. This design routes file data
   through the page cache using `map` (extents), as `STORAGE-OWN.md`'s
   `map_extents` also does. Proposal: exFAT implements `map` (one
   extent for `NoFatChain` files, the chain coalesced into runs
   otherwise) plus `allocate`/`write_end`; its `read`/`write` remain as
   the `DriverOnly` fallback and for the first milestone before the page
   cache exists. Its `preallocate` is this document's `allocate`.
2. **Case-ambiguous Windows lookups in case-sensitive directories.**
   `STORAGE-EXT4.md` says exact match, else first match (Wine's rule).
   This document says exact match, else unique match, else refuse
   (4.2). Kept as written here: a guessed file is how a save overwrites
   the wrong thing, and the refusal is counted in the tally so real
   occurrences can change the decision. Both docs agree on the
   O(entries) fallback scan's cost.
3. **Where folding lives.** Resolved in 4.2: the volume supplies the
   fold function, because ext4's htree hashes and exFAT's/NTFS's upcase
   tables are on-disk facts the VFS cannot override.
4. **Mount point for removable volumes.** `STORAGE-OWN.md` uses
   `/mnt/<label>`, this document `/media/<label>`. Either; pick one at
   M1. (`/media` is what desktop Linux programs expect for automounted
   media.)
5. **Capability labels on disk.** `STORAGE-EXT4.md` stores them in a
   `trusted.muninn` xattr; `STORAGE-OWN.md` in a policy record. Either
   feeds 7.2's policy layer; the VFS reads them through
   `xattr_get`/`getattr` and does not care which.
6. **Boot-results path.** `STORAGE-OWN.md` keeps "writes prefer
   removable" only for BOOT.LOG/VERDICT.TXT and keeps `write_if_free`
   on the FAT stick. Agreed: that becomes an explicit
   `results_volume()` used by those two callers only, not a property of
   general writes.
