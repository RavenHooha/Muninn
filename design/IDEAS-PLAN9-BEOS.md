# What to take from Plan 9 and BeOS (research, 2026-12-22)

Status: research and design only. Nothing here is built, and nothing in
it changes a decision already recorded in `VFS.md`, `STORAGE-OWN.md`,
`GUESTS.md`, `DESIGN.md` or `ARCHITECTURE.md`. It proposes additions and
names the places where those documents have a gap. Ideas only: Plan 9
(now MIT) and Haiku (MIT) were read for design, and no code is taken.

Sean asked for security first. So each idea below comes with its own
security analysis, and the analysis decides whether it is recommended.
Security is not a section at the end.

---

## The short answer

**From Plan 9, take the namespace discipline. Leave out the protocol
and the "write text to a ctl file" style.** Muninn's VFS already chose
per-process views and rights on handles (VFS.md 7.2–7.3). Plan 9 and
its descendants (Linux mount namespaces, runc, QEMU's 9P server,
Fuchsia) show exactly where that kind of design leaks: `..` racing a
rename, handles inherited across the boundary, alternative names that
skip the namespace (`#` devices, `/proc/pid/root`, `\\?\Volume{…}`),
device nodes on disk, and privileged programs that run inside a
namespace an attacker built. Closing those holes costs about 1–1.5k
lines in VFS milestone M10. It is the most valuable thing in this
document, because containers (GUESTS.md tier 1) and game confinement
depend on it.

**From BeOS, take the idea that indexes live inside the filesystem's
own transaction, and only if a Muninn-native program ever needs
queries.** BFS kept attribute indexes in the same journal transaction
as the files, after Be's first attempt, a database beside the
filesystem, could not be kept in sync. Mimir's copy-on-write txg gives
the same consistency for free. But BFS queries are volume-global, and
Haiku's code still has no permission check on query results (see 4.5).
In a capability system an unscoped query is a hole: it leaks names and
attribute values of files the caller cannot open. So a Muninn query has
to be scoped to a directory handle, with every result filtered as if it
had been walked to. Live queries have to be evaluated at the querier's
expense, never the writer's. No Windows or Linux program will ever use
any of this. The Unity game gains nothing from it. It is for native
tools only, and none exist yet.

---

## 1. Plan 9 from Bell Labs: what it did

### 1.1 The mechanisms

- **Per-process name spaces.** The Plan 9 paper ("The Use of Name Spaces
  in Plan 9", Pike, Presotto, Thompson, Trickey, Winterbottom) builds the
  system on "a per-process name space and a simple message-oriented file
  system protocol". There is "no global name space". Each process sees a
  tree assembled from mounts and binds, and conventions make the trees
  look alike.
- **`bind` and `mount`.** `mount` attaches a file server's tree at a
  directory. `bind` makes an existing file or directory appear at a
  second place. Both can make a **union directory**, which is searched in
  order (`MBEFORE`/`MAFTER`, plus `MCREATE` to say which member receives
  creates). Binding `/386/bin` and `$home/bin` onto `/bin` replaces
  `PATH`.
- **`rfork` flags** decide what a child shares (fork(2)): `RFNAMEG` copies
  the name space and `RFCNAMEG` starts a clean one; `RFFDG`/`RFCFDG` copy
  or clear the descriptor table; `RFENVG`/`RFCENVG` do the same for the
  environment. **`RFNOMNT`**: "subsequent mounts into the new name space
  and dereferencing of pathnames starting with # are disallowed". `#c`,
  `#p`, `#I` and so on are the kernel devices' own names, which reach a
  driver without going through the namespace. RFNOMNT was Plan 9's
  sandbox switch.
- **Everything is a file.** `/dev/cons`, `/dev/time` and `/dev/user` are
  synthetic. `/proc/n/{mem,ctl,status,note}` replace ptrace. `/net/tcp`
  is a `clone` file plus per-connection directories, and you dial by
  writing the text `connect 1.2.3.4!80` to a `ctl` file. The window
  system (8½, later rio) is a **file server**: each window gets its own
  `/dev/cons` and `/dev/mouse` in its own namespace. That is why rio can
  run inside a rio window, and why a remote program draws on your screen
  by importing your `/dev`.
- **9P.** Twelve-ish request types (version, auth, attach, walk, open,
  create, read, write, clunk, remove, stat, wstat, flush) on **fids**, which
  the client chooses, and **qids**, which are the server's file identities
  (intro(5)). Every kernel device and every user-space server speaks it.
  `import` and `cpu` export or rebuild a namespace across the network.
- **Authentication: factotum.** "Security in Plan 9" (Cox, Grosse, Pike,
  Presotto, Quinlan). Factotum is a per-user agent, itself a file server
  at `/mnt/factotum`, that holds every key and runs every authentication
  protocol. Programs carry no crypto. "Factotum will never let a secret
  value escape its address space". It marks itself `private` (no `/proc`
  access to its memory, even by the same user) and `noswap`. A
  `confirm` attribute makes the user approve each use of a key. 9P
  authentication runs over an **auth fid**: `fauth` returns a file that
  client and server read and write to run the protocol (usually through
  factotum), and the finished afid is presented to `attach`. There is no
  root: the "host owner" owns the machine's devices, and network servers
  run as `none`.

### 1.2 Its descendants and echoes

| Descendant | What it took | How it went |
|---|---|---|
| **Inferno** (Bell Labs, then Vita Nuova) | 9P renamed Styx, per-process namespaces, `pctl(NEWNS\|NODEVS)` (NODEVS is the RFNOMNT idea) | Elegant and a commercial non-event. The ideas outlived the product. |
| **Linux mount namespaces** (`CLONE_NEWNS`, 2002) | per-process views | Became the base of every container runtime. It took ten years and **mount propagation** (shared/slave/private peer groups) to make it usable. Mounting needs `CAP_SYS_ADMIN`, because Linux has setuid binaries: binding a fake `/etc/shadow` and then running `su` is the classic attack. |
| **Linux user namespaces** | unprivileged namespaces | Made namespace code reachable by unprivileged users, and a stream of kernel bugs followed (CVE-2022-0185, a heap overflow in filesystem-context parsing reachable through them). Distributions now restrict them. |
| **Linux new mount API** (5.2: `open_tree`, `move_mount`, `fsopen`) | — | Mounting by **file descriptor**, not by path, to remove path races. |
| **`openat2`** (5.6) | — | `RESOLVE_BENEATH` and `RESOLVE_IN_ROOT`. The man page says `EAGAIN` means the kernel "could not ensure that a '..' component didn't escape (due to a race condition or potential attack)". |
| **FUSE** | user-space file servers | Very successful. It also showed the hostile-server problems: mounts are visible only to the mounting user by default (`allow_other` off), because a server can stall or lie to anyone who walks into it. FUSE is also a well-known exploit primitive for *pausing the kernel mid-operation* to widen a race window. |
| **QEMU virtfs (9P)** | 9P as a VM–host file share | A run of guest-to-host escapes: `..` traversal (CVE-2016-7116), link following (CVE-2016-9602), opening host device nodes created in the share (CVE-2023-2861). The fixes moved the server from path strings to `*at()` calls relative to directory handles. |
| **gVisor** | 9P between the sandbox and its gofer | **Replaced by LISAFS** (default since Aug 2022). 9P "proved to be chatty", with one RPC per path component. LISAFS walks many components per call and improved App Engine cold start by more than 25%. |
| **WSL** | 9P server for `\\wsl$` and for WSL 2's `/mnt/c` | It works, and it is the famous slow part of WSL 2. Microsoft added virtiofs as an option. |
| **9front** | Plan 9 continued | Replaced DES-based `p9sk1` with `dp9ik`. Added **`chdev`** (2022), which removes a process group's access to kernel drivers. Access "may only be removed", it survives `RFCNAMEG`, and binds that already exist stay. That is RFNOMNT made finer, and an admission that RFNOMNT was too coarse. |
| **Fuchsia** | per-component namespaces, no global root, directory handles with rights | The closest modern heir, and the closest to Muninn's VFS.md. Fuchsia's "Dot Dot Considered Harmful": filesystem servers do not implement `..`, because otherwise "the handle will be 'upgraded' to access the parent directory". **Starnix** runs Linux binaries on top of that model, a precedent for a personality layer on a capability core. |

### 1.3 What worked and what didn't, in practice

Worked:

- **Per-process namespaces as the isolation unit.** Every container system
  on Earth is this idea, reached by a longer road.
- **Directory handles as capabilities.** `openat`, `O_PATH`, Capsicum,
  Fuchsia and `openat2` all converge on it. Paths are a convenience on
  top; the handle is the authority.
- **Synthetic read-only introspection files.** `/proc` (strictly
  from 8th Edition, refined in Plan 9) and Linux's `/sys` are useful
  every day. `cat` is a universal client.
- **Keeping secrets in one agent.** ssh-agent, gpg-agent, the Linux
  kernel keyring and Windows LSASS/DPAPI all do this. Factotum did it
  first and most cleanly.

Didn't:

- **9P as a performance protocol.** One RPC per component, small
  messages, and every operation a round trip. gVisor left it; WSL 2 is
  slow because of it; virtiofs (FUSE over virtio, with DAX) replaced
  virtio-9p in most VM stacks.
- **Text control files as the API.** `echo connect … > ctl` is lovely at
  a shell and poor as an ABI: string parsing in the kernel, error
  reporting through write return codes, no types. BSD sockets won
  networking; nobody adopted `/net`.
- **Window system as a file server.** Beautiful, and it influenced
  nothing that shipped widely. X and then Wayland won. draw(3) also
  shows a security gap: as far as the man page says, any client can
  attach to an image published by name (`n` message) and read its pixels
  (`r`). It describes no access control on named images.
- **RFNOMNT as the whole sandbox.** All or nothing; 9front had to add
  `chdev`. Linux's experience says the same thing louder: a namespace
  is a sandbox only once every *other* route to an object is closed.
- **Union directories, writable.** Where a create goes, what `readdir`
  returns with duplicates, and what `rename` across members does are all
  awkward. Linux tried union mounts for a decade and shipped overlayfs,
  with copy-up, instead.

---

## 2. BeOS / Haiku BFS: what it did

### 2.1 The mechanisms

(Primary source: Dominic Giampaolo, *Practical File System Design with
the Be File System*, 1999, chapter 5 and §10.6; the BeBook's BQuery
overview; Haiku's current source.)

- **Why BFS exists.** BeOS's first design kept file metadata (e.g.
  "header fields from an email message") in "a separate database that
  existed independently of the underlying hierarchical file system".
  The POSIX layer "kept exposing numerous difficulties in keeping the
  database and file system in sync". BFS was built in 1996–97 so that
  the database features (records, queries and **live queries**, all
  "mandatory") lived *inside* the filesystem. Journaling was chosen
  partly because "the file system needed to support sophisticated
  indexing data structures", and recovering those without a journal was
  hopeless.
- **Attributes** are named, *typed* values on any file. Small ones live in
  the inode's **small data area**, so reading them costs no extra I/O.
  Larger ones live in a hidden attribute directory.
- **Indexes** are B+trees, one per attribute *name*, per volume, created
  with a type: string (≤ 255 bytes), int32, int64, float or double. Three
  are built in: `name`, `size` and `last_modified`. When a program writes
  an attribute whose name has an index, BFS updates the index in the same
  transaction.
- **Queries**: `(MAIL:from == "*joe*") && (size > 1000)`. "Every query must
  include at least one indexed attribute"; the engine iterates the
  cheapest index and checks the rest of the expression on each
  candidate. Queries are **per volume**.
- **Live queries.** The query stays open, and the filesystem sends
  `B_ENTRY_CREATED`/`B_ENTRY_REMOVED` (as `B_QUERY_UPDATE` messages) when
  files enter or leave the result set. "The file system tags all indices
  it encounters when parsing the query… Each time the file system
  modifies the index, it also traverses the list of live queries
  interested in modifications to the index and, for each, checks if the
  new file matches the query" (Giampaolo §5).
- **How the system used it.** The mail daemon stored each message as a
  file and wrote `MAIL:from`, `MAIL:subject`, `MAIL:status` and so on,
  having created indexes for them on first run. The "inbox" was a live
  query for `MAIL:status == New`. People (contacts) were files with
  `META:` attributes. Tracker (the file manager) showed attributes as
  columns and saved queries as files that become live when opened. There
  was no mail database and no contacts database; the filesystem was the
  database.

### 2.2 What worked and what didn't

Worked:

- **The app as a view over files.** Mail and contacts needed no storage
  engine of their own, any tool could read them, and backup was `cp`.
  Haiku still works this way in 2026.
- **One transaction for data and index.** BFS indexes never disagreed with
  the files, which is the OFS problem solved by construction.
- **Live queries instead of polling.** A new mail shows up in an open
  query window with no daemon polling.

Didn't, or cost more than it looked:

- **Write tax.** Every create, delete and rename updates the `name`
  index; size and last-modified updates were deferred to close because
  doing them per write had "quite significant" cost. Early BFS indexed
  creation time too. Dropping it gave "roughly a 20% speed boost in a
  file create and delete benchmark". More than ~10,000 duplicate keys
  made size-index updates "lag noticeably".
- **No retroactive indexing.** An index "will not reindex all the files
  that have the attribute"; Giampaolo calls it a "deficiency… there was
  no time in the development schedule to address it". Haiku ships a
  `reindex` tool as the workaround.
- **Attributes don't travel.** Copy a mail to FAT, a zip made by a
  non-Haiku tool, git or the web, and the attributes, which *are* the
  mail's headers in this model, are gone. The model works only inside
  one filesystem family.
- **Global attribute names.** `MAIL:status` means whatever any program
  writes. Nothing records who wrote an attribute.
- **No access control on queries.** BeOS was single-user. In Haiku's
  current `QueryParser.h` (last changed March 2026), the result loop
  still says, verbatim:
  `// TODO: check user permissions here - but which one?!`.
  Live-update notifications carry the device, parent directory id, name
  and node id of matching files, with no check on the receiver either.
  `kMaxEquations = 32` is the only parser bound in sight.
- **The idea didn't spread, in this form.** WinFS (a relational store under
  NTFS) was cancelled in 2006. Spotlight, Windows Search, Baloo and
  Tracker3 all went the other way: a background **indexer** beside the
  filesystem, which is the OFS design BFS abandoned. The indexer's
  content-parsing plugins became an attack surface:
  **Sploitlight** (CVE-2025-31199) used a Spotlight importer to read
  files TCC was protecting.

---

## 3. Muninn as it stands, and where the gaps are

What the existing designs already chose, and which these ideas must fit:

- **Monolithic kernel, drivers compiled in** (ARCHITECTURE.md, VFS.md 2).
  Plan 9's "every server is a 9P process" is the microkernel shape that
  ARCHITECTURE.md rejected on cost. So 9P can appear only at the edges:
  user-mode servers and VM shares.
- **Rights on handles, paths resolved from directory handles, rights only
  ever narrowed** (VFS.md 7.2; STORAGE-OWN.md "Permissions and
  capabilities"). This is the Fuchsia/Capsicum model, and it is the right
  base for everything below.
- **Namespaces = `{mount tree, drive-letter table}`, shared by default,
  cloneable** (VFS.md 7.3). Containers are directory capabilities rooted
  at Mimir subvolumes (STORAGE-OWN.md; GUESTS.md tier 1).
- **`..` bounded by the root dentry's identity; symlinks resolved relative
  to the process root, max 40, confined to their volume on removable
  media; lookup and open are one operation** (VFS.md 7.4).
- **Mimir policy records grant rights to `Program(sha256 of image)`**
  (STORAGE-OWN.md). This matters below: identity-based grants are what an
  attacker-built namespace attacks.
- **"No daemon, no indexer, no background anything"** (ARCHITECTURE.md,
  PLAN.md). This rules out the Spotlight shape outright and leaves only
  the BFS shape: index maintenance in the writer's transaction.
- **Change notifications** with overflow, and "watched below" bits so an
  unwatched tree pays one bit test (VFS.md 10). Live queries should be
  built on these.

Gaps found while mapping Plan 9's failure cases onto VFS.md (each closed
by a proposal in section 4):

1. `..` is bounded only by the *process root*. That leaves three holes. A
   directory handle granted as a narrower capability (a game's save
   directory) can be climbed out of up to that root. A rename that moves
   a directory out from under the root while a walk is in it is not
   detected; that is the race `openat2` returns `EAGAIN` for. The
   alternative names in VFS.md 4.1 (`\\?\Volume{GUID}\`,
   `\Device\HarddiskVolumeN`, `\\.\PhysicalDriveN`) are described as
   "just names for mount points", without saying they must resolve only
   to mounts *in this namespace*.
2. Nothing says what happens to **inherited handles** when a process is
   spawned into a narrower namespace. That is the runc "Leaky Vessels"
   escape (CVE-2024-21626): a leaked handle to a host directory, reached
   through `/proc/self/fd/N` as a working directory.
3. **Device nodes on disk.** Mimir stores `rdev`; VFS.md 7.5 forbids device
   nodes on removable media only. QEMU's CVE-2023-2861 is a device node
   created inside a share and then opened.
4. **Who may bind or mount, and the effect on identity-based grants**, is
   unspecified.
5. `/proc/<pid>/root`, `/proc/<pid>/fd/*` and their reopening rules
   (magic links) are not specified.

---

## 4. Proposals

Line counts are rough, in the same style as VFS.md section 13. "Where"
says which milestone or section each would go into.

### 4.1 N1: Namespace hardening (Plan 9's lessons, mostly from its descendants' CVEs)

**What.** Seven rules, all enforced in the VFS core's single path walk
(VFS.md 7.1):

1. **Confining handles.** A directory handle carries a `BENEATH` bit.
   Handles the launcher grants (install directory, save directory, a
   container root) have it set. A walk that starts from a `BENEATH`
   handle cannot go above that handle: `..` there behaves as at the
   root, and absolute symlinks resolve against it. Handles a process
   opens itself inherit the bit from the handle they were walked from.
   Ordinary programs, whose root and cwd are their namespace's root,
   see POSIX behaviour unchanged. This is Fuchsia's rule, made
   compatible with Linux programs that do need `openat(dirfd, "../x")`.
2. **`..` race detection.** Keep a global rename sequence counter, like
   Linux's `rename_lock` seqcount. A walk that crossed `..` while
   confined rechecks that the result is still beneath its bound (follow
   parent pointers to the bound dentry). If not, or if renames happened
   meanwhile, it retries once and then fails (`EAGAIN` / `EXDEV`;
   `STATUS_ACCESS_DENIED` to Windows). A Windows program never sends `..`
   to the kernel (kernel32 collapses it lexically, VFS.md 2), so this cost
   lands only on Linux programs and malicious direct syscalls.
3. **No routes around the namespace.** Every alternative name resolves
   inside the caller's namespace or not at all:
   `\\?\Volume{GUID}\` and `\Device\HarddiskVolumeN` only for volumes
   mounted in it; `\\.\PhysicalDriveN` only with the raw-disk right
   (already in VFS.md); `/proc` shows only processes in the caller's
   container; `/proc/<pid>/root` and `/proc/<pid>/cwd` only for the
   caller's own process. This is Plan 9's `#` lesson and 9front's
   `chdev`, expressed as "there is no `#`".
4. **Magic links never upgrade.** Reopening through `/proc/self/fd/N` gives
   at most the rights of handle N. It never resolves to anything outside
   the caller's root, and it is refused outright from a namespace marked
   sealed (rule 6).
5. **On-disk device nodes are inert, everywhere.** Mimir keeps `rdev` for
   round-trip (tar of a rootfs, container images), but opening one is
   `ENXIO`/`EACCES` on every volume. Devices are reachable only through
   the synthetic `/dev` the namespace was built with. This is
   stricter than Linux's per-mount `nodev`, and costs nothing: nothing
   on a single-user desktop needs a disk-backed device node.
6. **Spawning into a namespace clears the handle table.** `CreateProcess`
   into a container, or a Linux `clone` with a new namespace, passes
   *only* an explicit handle list. Windows already has this
   (`PROC_THREAD_ATTRIBUTE_HANDLE_LIST`); Plan 9 has `RFCFDG`. The new
   process's root and cwd must lie inside the new namespace (the runc
   fix). `bInheritHandles=TRUE` and non-`CLOEXEC` descriptors still work
   *within* a namespace.
7. **No new rights, and sealed namespaces.**
   - Any process that has changed its namespace (bind, mount, unmount)
     gets a sticky `NO_NEW_RIGHTS` flag, as does everything it starts.
     A process carrying it can never gain rights at `exec`: Mimir's
     `Program(sha256)` grants and launcher grants do not apply to it. This
     is Linux's `no_new_privs`. Without it, an attacker binds a planted
     DLL over `C:\Windows\System32\…`, or a config file over the real one,
     then starts a program that the policy trusts by identity, and that
     program runs the attacker's code with its rights. Plan 9 had no
     setuid, so it never needed this. Muninn has identity-based grants,
     which are setuid in all but name.
   - A namespace can be **sealed** (Plan 9's `RFNOMNT`): no further binds
     or mounts inside it. The launcher seals every container and every
     confined game.

**Security analysis.** This proposal *is* the security analysis of
namespaces; each rule closes a named, real escape:

| Escape route | Real case | Rule |
|---|---|---|
| `..` out of a granted directory | Fuchsia's stated reason for removing `..` | 1 |
| `..` racing a rename | `openat2` `EAGAIN`; classic chroot escape | 2 |
| `..` / path strings in a share server | QEMU CVE-2016-7116 | 1, 2 (the server walks with the VFS, not with strings) |
| symlink in a writable area followed by a more privileged walker | QEMU CVE-2016-9602; Docker `cp` symlink-exchange race (CVE-2018-15664) | existing VFS.md 7.4, plus a rule that the launcher and system tools walk container-writable trees with `BENEATH` + no symlinks |
| device node created inside the confined area | QEMU CVE-2023-2861 | 5 |
| inherited handle to the outside | runc CVE-2024-21626 | 6 |
| alternative names that skip the namespace | Plan 9 `#`, 9front `chdev`, `/proc/pid/root` | 3, 4 |
| attacker-built namespace + identity-trusted program | Linux setuid + mount namespaces (why mount needs `CAP_SYS_ADMIN`) | 7 |
| bind by path racing a rename | why Linux added `open_tree`/`move_mount` | N2: bind takes handles |

What remains open after N1, stated plainly:

- **Hard links.** `link` must require a handle to the source that already
  carries every right the new name would expose (plus a `LINK` right).
  Otherwise a confined process can publish a file it can write into a
  directory others trust. Small, but it needs to be written into the
  rights table.
- **Kernel bugs in the walk** are the remaining escape. Linux user
  namespaces show that every reachable kernel path becomes attack
  surface once namespaces are unprivileged. Mitigation: one walk
  (already the design), and the host-testable core (VFS.md 12.1) gets a
  property test. Random trees, random renames on a second thread, random
  walks from `BENEATH` handles: no result may ever lie outside the
  bound.
- **Timing and existence oracles.** A walk that fails with `NotFound`
  against one that fails with `Denied` tells a confined process whether
  a name exists outside its reach. Rule: outside the bound, everything is
  `NotFound`. `Denied` is returned only for objects the caller can see.

**Cost.** About 900–1,300 lines: confining bit and walk rules ~250;
rename seqcount, recheck and retry ~150; namespace-scoped alternative
names ~150; magic-link rules ~100; inert device nodes ~30; spawn handle
lists in both personalities ~200; `NO_NEW_RIGHTS` and sealing ~100; the
race property test ~300. **Where:** VFS M10, which budgets ~900 lines
for "security policy". This roughly doubles M10. **Complexity:** medium.
Every rule is local to the walk or to spawn, and nothing changes on
disk.

### 4.2 N2: Namespaces as cheap, immutable values; bind by handle

**What.**

- A namespace is an immutable, reference-counted mount table (a
  persistent map: a change copies the path to the changed node). Cloning
  is O(1); a change makes a new version for that process family only.
  Plan 9's `RFNAMEG`, at Plan 9's cost, not Linux's.
- **`bind(src_handle, dst_dir_handle, flags)`** takes handles, never paths.
  The bound tree carries **at most the rights of `src_handle`**: binding a
  read-only handle makes a read-only mount. So a bind can narrow and can
  never widen, the attenuation rule of VFS.md 7.2 applied to mounts.
  Plan 9 binds did not carry rights; this is the one change to Plan 9's
  bind.
- **No mount propagation.** Linux's shared/slave peer groups exist mostly
  for one case: a stick plugged in after a container started. Muninn
  makes that one rule instead: the automounter publishes new volumes
  into the **user** namespace only. A container or confined game sees a
  removable volume only if the launcher binds it in.
- **No writable unions.** A union is allowed only as a read-only bind
  (`MBEFORE`/`MAFTER`) made by the launcher when it composes a container
  root, for example a Nix-style store layered under a container's own
  `/usr`. Processes cannot create union binds.

**Security analysis.** Binding by handle removes check-then-bind races.
The rights cap removes "bind a read-only thing somewhere writable". No
propagation removes a known source of surprise: Linux's propagation
rules are a common reason a container sees a mount it should not. Bind
in general is still a confused-deputy risk for any program that trusts
paths, which is why N1 rule 7 (`NO_NEW_RIGHTS` after any bind) is
required, not optional. Union lookup order is where DLL-planting lives
(an earlier member shadows a system file). Only the launcher can make
unions, so a program cannot shadow its own system directory.

**Cost.** ~500–800 lines (persistent mount table ~300, bind/unbind by
handle with rights ~200, automount publishing rule ~100, read-only union
lookup ~200). **Where:** M10, plus GUESTS.md tier 1. **Complexity:**
low to medium. The persistent map is the only new data structure.

### 4.3 N3: Read-only synthetic introspection files (Plan 9's `/dev` and `/proc`, the read half)

**What.** A small synthetic-filesystem framework in the VFS (a `Volume`
whose nodes are generated) exposing what Muninn already counts:
`/sys/muninn/tally` (the TALLY.md counters), `/sys/muninn/leases` (what
`muninn leases` prints), `/sys/muninn/volumes` (caps, durability and
emulation per volume: VFS.md 8.4's `VolumeInfo`), plus the usual Linux
`/proc/self/*` that Linux programs need anyway. A Windows program reads
none of it; a shell, a script or Claude mining the tally can `cat` it.
This is GUI.md's "legible desktop" principle at the file level.

**What it leaves out on purpose: writable `ctl` files.** Control stays
typed syscalls on handles.

**Security analysis.**

- *Reading* introspection files leaks system state. Rule: synthetic
  nodes are subject to the same namespace as everything else. A
  container's `/sys/muninn` is built for it and shows its own leases and
  counters, or nothing. Linux's `/proc` and `/sys` have been a steady
  source of cross-container information leaks precisely because they
  were global.
- *Writing* is where "everything is a file" is dangerous, which is why it
  is excluded:
  - **Parsers in ring 0.** Every `ctl` file is a text parser in the
    kernel, and Muninn's kernel is monolithic.
  - **Confused deputy.** Any program that can be made to "write this data
    to this path" becomes a tool against the control plane. The Linux
    case is Mempodipper (CVE-2012-0056): a setuid program's error
    message was written into `/proc/pid/mem`. The fix was Muninn's own
    rule, authority fixed at *open* from the opener's credentials, never
    at write.
  - **Ambient authority.** Mode bits on a ctl file are the authority,
    when Muninn's authority is meant to be the handle.
- If a writable control file is ever wanted (a debugging knob), it
  requires a `CONTROL` right that **no path open ever grants**. It comes
  only from an explicit grant, in the handle, fixed at open. Its grammar
  is fixed and fuzzed alongside the format parsers (VFS.md 12.4).

**Cost.** ~400–700 lines (framework ~250, tally/leases/volumes ~150, the
Linux `/proc/self` minimum ~200, more as programs demand). **Where:** VFS
M3 for `/proc/self` (Linux programs need it anyway); the Muninn entries
any time after. **Complexity:** low.

### 4.4 N4: A network capability per namespace (Plan 9's bindable `/net`, without the files)

**What.** In Plan 9, a process whose namespace had a different `/net`
used a different network, or none. Muninn keeps sockets as syscalls,
since both personalities need them, but a namespace carries an optional
**network handle**: none, full, or (later) a filtered stack. `socket()` and
Winsock's `WSASocket` in a namespace with no network handle fail with
`EACCES` / `WSAEACCES`. A single-player game confined by the launcher gets
none unless the user grants it.

**Security analysis.** This is pure removal of authority, so the risk
is low. The real risk is compatibility: launchers, anti-cheat or crash
reporters that phone home will fail, and some games treat "network
error" badly. The tally counts refusals, so the default can be judged
from evidence. Loopback needs care: deny it too, or allow it per
namespace, so a confined program cannot reach a local service that has
more authority (the confused-deputy route around the cut).

**Cost.** ~150–300 lines. **Where:** with GUESTS.md tier 1. **Complexity:**
low.

### 4.5 N5: User-mode file servers (Plan 9 file servers / FUSE): guidance for the existing escape hatch

VFS.md 7.5 already keeps "a user-mode driver host for removable-media
formats (FUSE-shaped)" as the escape hatch. HUGINN.md asks whether
extensions should see "a filesystem-like tree". Plan 9's lessons decide
the protocol and the safety rules, not whether to build it.

**What.**

- **Protocol: not 9P.** Use a node-based message protocol shaped like the
  `Volume` trait: multi-component `lookup`, batched `readdir`, an
  `extents`/read path, attributes returned with lookups. That is the
  gVisor LISAFS lesson. Fids, the client-chosen handle names, are worth
  copying, because they make the server stateless about paths.
- **Visible only in the mounter's namespace,** never in a parent's
  (FUSE's `allow_other` default). The launcher, system tools and other
  privileged walkers never traverse a user-served mount unless they were
  built to.
- **The kernel never holds a VFS lock across a request to a server.**
  Otherwise a server that stops answering stalls everyone, and a server
  that answers slowly is a race-widening tool (FUSE's role in exploits).
- **Every wait is interruptible, with a deadline.** The `flush` idea from
  9P: a cancelled request is withdrawn, and a server that misses
  deadlines is disconnected and the mount turns to `Gone`.
- **Distrust every answer.** Bound reply sizes (9P's `msize`). Directory
  trees can contain cycles, so walks are bounded and identity is
  `(mount, node)`, with no server-supplied "is ancestor" ever believed.
  Sizes and extents get checked against what was read. Same discipline as
  VFS.md 7.5's parser rules.

**Security analysis.** A hostile server can do four things: lie, stall,
flood, and race. Each rule above answers one. It cannot escape the
namespace, because the mount sits inside the mounter's view, and
`..` at a mount's root is handled by the VFS, not by the server. It can
deceive the program that mounted it, which is the program's own
choice. Authentication between client and server is moot locally (both
are on this machine; the kernel knows who started the server), so 9P's
`auth` machinery is not needed.

**Cost.** ~2,000–3,000 lines (kernel proxy `Volume` ~1,000, protocol and
validation ~700, a userland library ~800, tests). **Where:** not
scheduled. Build it with its first real consumer: hostile-media
isolation if format fuzzing turns up too much, or Huginn's extension
surface. **Complexity:** medium to high. Most of the difficulty is the
liveness rules.

### 4.6 N6: File sharing with tier-2 guests: virtiofs, served through the VFS

**What.** When the hypervisor chapter (GUESTS.md tier 2) wants to share
a directory with a guest, use **virtiofs** (FUSE messages over virtio),
not virtio-9p. Linux guests have both; Windows guests have a virtiofs
driver (virtio-win, WinFsp-based) and no 9P client; and virtiofs
replaced 9P in the VM world for speed. The server is Muninn's: it holds
one `BENEATH` directory handle and does every operation through the
VFS, with no path strings of its own.

**Security analysis.** The guest is fully hostile, since an entire OS
controls it. QEMU's 9P CVE list is the list of things that will be
tried: `..`, symlinks, device nodes, races between walk and create. With
N1 in place they all fail for free, because the server has no authority
beyond its handle. That is the strongest argument for doing N1 first.
Remaining risk: protocol parsing (fuzz it) and resource exhaustion
(per-guest limits on open nodes and outstanding requests).

**Cost.** ~3,000–5,000 lines with the virtio-fs device. **Where:** the
hypervisor chapter, after the game milestone. **Complexity:** medium.

### 4.7 N7: A factotum-style key agent (recorded, not proposed now)

The principle is right and worth recording: secrets (Wi-Fi keys,
Huginn's TLS client keys, the disk key that PLAN.md seals to the TPM)
live in one place, are *used* through it and never handed out, and can
require confirmation per use. Factotum's `private` and `noswap`
correspond to Muninn's process memory protections. But it is a daemon,
and "every daemon has to justify itself"; today there are no secrets
to hold. Revisit when the second secret-holding feature arrives. About
1.5–3k lines depending on protocols. Use modern primitives, not
p9sk1's DES; 9front's `dp9ik` exists because of that.

### 4.8 B1: Typed attributes in Mimir

**What.** Mimir's `XATTR` item gains a 4-byte type tag (untyped/bytes,
utf-8 string, i64, f64, time, plus room for more). A Muninn-native
attribute API reads and writes typed values. The Linux xattr view and
the NT EA view see untyped bytes, and writes from them set "untyped".
This is BFS's typing, which is what makes ordered indexes possible.

**Security analysis.** Attributes are file data. Reading one needs
`READ_ATTR` (already in the rights list as read-attrs), writing needs
`SET_ATTR`; nothing new. One namespace rule is worth taking from Linux
(`user.`, `trusted.`, `security.`) and adding to: a
**`app.<program-id>.`** prefix that only that program identity can
write. Muninn-native programs that will rely on an attribute's
provenance put it there. That answers BFS's spoofing problem
(anyone can write `MAIL:status`). It follows the same identity rules as
Mimir policy, so N1 rule 7 applies: a process with `NO_NEW_RIGHTS` does
not count as that program.

**Cost.** ~200–400 lines. **Where:** Mimir M5 (Windows semantics and
capabilities), as a ro-compat feature bit. **Complexity:** low.

### 4.9 B2: Opt-in attribute indexes in Mimir, inside the txg

**What.**

- **Per subvolume, opt-in, none by default.** Not even `name`, `size` or
  `last_modified`: BFS's own numbers show the write tax, and the Unity
  game gains nothing from them. "Whatever you are running gets the
  machine" says the default is zero.
- **Creating an index is a user decision,** gated by an `INDEX` right on the
  subvolume. An index taxes every writer of that attribute, so a
  random program must not be able to impose it.
- **Updated in the same txg as the attribute write.** No background work,
  so it fits ARCHITECTURE.md's rule. Copy-on-write makes the index and
  the attribute atomic together, the consistency that BFS needed a
  journal for.
- **Key layout within Mimir's fixed key** `(object u64, kind u8, offset
  u64)`. Mimir has one B+tree format with fixed-size keys, and an index
  needs ordered variable-length values. The fit: an index is its own
  tree (a catalog entry), keyed `(index id, IDX, order-preserving 8-byte
  prefix of the value)`. The item body is a bucket of `{full value,
  object id}`, the same bucket trick DIRENT uses for hash collisions.
  Numbers and times encode into the 8 bytes exactly (sign-flipped
  integers, IEEE total-order floats), so their range queries are exact.
  Strings get exact order on the first 8 bytes, and longer prefixes are
  filtered in the bucket. The object id in the bucket makes every entry
  unique, so BFS's duplicate-key degradation does not arise.
- **Retroactive build.** Creating an index on an existing attribute name
  scans the subvolume once, in the foreground, charged to the user's
  command, resumable across txgs. This fixes BFS's admitted deficiency.
- **Derived data.** fsck checks index ↔ attribute agreement and can drop
  and rebuild any index, as it rebuilds the space log.
- Values ≤ 255 bytes are indexed (BFS's limit, reasonable); longer
  values are not indexed and the API says so.

**Security analysis.**

- *Index bloat as denial of service.* Anyone with `SET_ATTR` on files in
  the subvolume adds entries. Index entries are charged to the subvolume's
  space accounting (STORAGE-OWN.md M8), so a confined program fills only
  its own quota. Key size is capped.
- *Write amplification as denial of service.* Bounded by "indexes are
  opt-in and created by the user".
- *Hostile on-disk indexes* (a Mimir volume from elsewhere). Index trees
  are parsed with the same validation as every node, and a corrupt index
  is dropped and rebuilt, never trusted to name objects without
  checking that the object really carries that value.

**Cost.** ~2,000–3,000 lines (index trees and encode ~800, maintenance
hooks in attribute writes ~400, retroactive build ~300, fsck and rebuild
~500, model tests ~800). **Where:** after Mimir M7 (repair), and only when
a consumer exists. **Reserve now:** the catalog entry kind for index
trees and a ro-compat feature bit, so adding indexes later is not an
incompat format change. A few lines in the M1 format spec.
**Complexity:** medium.

### 4.10 B3: Scoped queries

**What.** `query(dir_handle, predicate) → cursor`. Results are objects
reachable from `dir_handle`, and each result is returned only if a walk
from `dir_handle` to it would have succeeded with `LIST`/traverse rights,
and the result itself grants `READ_ATTR`. Results carry the name *under a
reachable parent*. Mimir's `PARENT` back-references make the
reachability check a walk up the tree. A per-query memo of directory
verdicts makes the cost O(results + distinct directories), not
O(results × depth). The index used is the one of the subvolume
`dir_handle` lies in; a query never crosses into another subvolume's
index.

Predicate language: BFS's (comparisons, `&&`, `||`, `!`, prefix and
suffix `*`), no regular expressions, at most 32 terms (Haiku's bound),
at most 4 KiB of text, parsed into a bounded tree, at least one indexed
term or the query is refused (BFS's rule, which stops "query" from
becoming "scan everything").

**Security analysis.** This is the part BeOS and Haiku never did.

| Leak or attack | Unscoped (BFS/Haiku) | With B3 |
|---|---|---|
| names of files the caller cannot reach | returned | filtered |
| attribute values of unreadable files (binary search with `MAIL:from > "m"`) | revealed by membership | filtered: a non-returned object reveals nothing through the result set |
| another subvolume's (another container's) files | visible: indexes are volume-wide | impossible: the caller's subvolume index only |
| spoofed entries (a hostile program writes `MAIL:status=New` on its own file) | appear in the mail client's inbox query | appear only if written inside the scope the mail client queries, i.e. its own mailbox directory, which others cannot write; plus B1's `app.` prefix |
| timing: how long the filter worked reveals how many hidden matches exist | n/a | **remains.** Mitigation: per-subvolume indexes put the important boundary (container ↔ user) outside the oracle; within one subvolume, accept and document it, the same class as VFS's walk timing |
| CPU denial of service (pathological predicates) | `kMaxEquations` only | term and length caps, indexed term required, cursor work charged to the caller in fixed-size batches |

**Cost.** ~1,200–1,800 lines (parser and planner ~600, scoped filter with
memo ~300, cursor and syscall ~300, tests ~500). **Where:** with B2.
**Complexity:** medium. The filter is the subtle part and gets the same
property test as N1: no result may be unreachable from the scope.

### 4.11 B4: Live queries, paid for by the querier

**What.** A live query is a scoped query (B3) plus a subscription to the
VFS change-notification layer (VFS.md 10), not a list hung off the
index as BFS did it. The writer's path does O(1) work: the index update
(which B2 already does) sets a "queried" bit test on the index, and when
set, appends a fixed-size event (index id, object id, old/new 8-byte
key) to a bounded per-index ring. Evaluating the predicate, the scope
filter and the reachability check all happen **in the querier's
context**, charged to its time. Ring overflow delivers "rescan", the
same as `ERROR_NOTIFY_ENUM_DIR` and `IN_Q_OVERFLOW`. Events go out
through the async completion machinery (VFS.md 9), so a native program
can wait for them on the same completion object as its I/O.

Caps: per process (e.g. 16 live queries) and per subvolume.

**Security analysis.**

- **Denial of service on writers.** BFS's design evaluates every live
  query in the writer's transaction. 10,000 live queries on a busy index
  would then tax every write on the machine, the exact contention
  DESIGN.md's governing principle forbids. Moving evaluation to the
  querier makes a query storm the querier's own problem, and the caps
  bound memory.
- **Leaks at notification time.** The scope check runs per event, at
  delivery, against current rights, never cached from subscription time.
  A file *moved* out of scope is delivered as **removed**, never as moved
  with its new parent and name. Haiku's `LiveUpdateRenameMove` sends the
  new location, which leaks where it went.
- **Covert channel.** A writer can toggle an attribute to signal a
  live-query holder. On a single-user desktop that is below the noise of
  the many other channels (timing, the page cache); noted, not
  mitigated.
- **Stale identity.** Object ids are never reused in Mimir, so an event
  can never name a different file than the one that changed. Haiku had
  to add explicit deletion handling for reused node ids.

**Cost.** ~800–1,200 lines on top of B3 and VFS M4's notifications.
**Where:** only after B3 has a user that wants liveness. **Complexity:**
medium to high. BFS's author: "there were many subtle locking issues";
the ring design removes most of them by keeping evaluation out of the
writer's locks.

---

## 5. What not to take, and why

| Idea | Why not |
|---|---|
| 9P as the internal VFS protocol / "every service is a file server process" | It is the microkernel shape that ARCHITECTURE.md rejected on IPC cost. 9P is chatty (gVisor left it, WSL 2 is slow because of it), has no message integrity, and was never fast. |
| 9P as Muninn's user-server or VM-share protocol | N5 uses a node-based protocol shaped like `Volume`; N6 uses virtiofs, which Windows guests can speak. |
| `ctl` files as the control API (`echo connect … > /net/tcp/clone`) | Text parsers in ring 0, confused-deputy writes (Mempodipper), authority from mode bits instead of handles. Control stays typed syscalls on handles. |
| `/net` as files replacing sockets | Both personalities need BSD sockets and Winsock; nothing gains. The one good part, a namespace without a network, is N4. |
| rio / a window system as a file server | GUI.md chose the Wayland contract. draw(3) also shows the risk: named images with no stated access control. Taken instead: each client reaches only its own surfaces, which the window design already has. |
| Writable union directories; unions as `PATH` | Create/rename/readdir semantics are a decade-long Linux story; lookup order is how DLL planting works. Read-only, launcher-only unions are allowed (N2). |
| `p9sk1` and Plan 9's auth protocols | DES-era; 9front replaced them. If a key agent is ever built (N7), use current primitives. |
| Unprivileged mounting with setuid-like grants still in force | Linux's whole `CAP_SYS_ADMIN` history. Allowed only together with N1 rule 7. |
| BFS's default `name`/`size`/`last_modified` indexes | A write tax on every file for a feature the main workload never uses. Opt-in only (B2). |
| Unscoped, volume-global queries | Leak names and values; let anyone spoof results (B3's table). Haiku still has the TODO. |
| Live-query evaluation in the writer's transaction | Lets one process tax every writer (B4). |
| An indexer, content importers, or plugins that parse file contents to make attributes | Violates "no indexer". Sploitlight shows importers become a way around access control. In BFS, programs write their own attributes; keep it that way. |
| A database beside the filesystem (BeOS OFS, WinFS) | The lesson BFS was built on: two stores drift apart. If indexing at all, inside the txg. |
| Attributes as the only copy of important data | They vanish on FAT/exFAT sticks (VFS.md 8.1 emulates xattrs in `.MUNINN.META`, but indexes will not exist there), in zips made elsewhere, in git. Muninn moves files across FAT sticks all the time. A native app that keeps its data in attributes must also be able to export it as file contents. |

---

## 6. Recommendation, in order

1. **Now, zero code: write N1's seven rules into VFS.md section 7** (7.4
   traversal, 7.3 views, plus a short "spawning across namespaces"
   paragraph), and add `LINK` to the rights list. These are design gaps,
   and closing them in the document is free. They also decide the
   handle-table and spawn interfaces that M1/M3 build, which are
   expensive to change later.
2. **Now, a few lines: reserve the index-tree catalog kind and a ro-compat
   bit in Mimir's M1 format,** and the attribute type tag's place in
   `XATTR` (B1/B2). The format freezes when real data lands on it;
   reserving costs nothing and building can wait indefinitely.
3. **VFS M10: N1 + N2** (~1.4–2.1k lines together). This is what makes
   GUESTS.md tier 1 and launcher confinement real rather than nominal.
   N1's race property test goes into the host-testable core at the same
   time.
4. **VFS M3: the `/proc/self` part of N3,** because Linux programs need it
   regardless, built on the synthetic-volume framework. Add the
   read-only `/sys/muninn` entries whenever the tally and leases want a
   `cat` surface.
5. **With containers: N4,** the network handle per namespace.
6. **Mimir M5: B1,** typed attributes and the `app.` prefix.
7. **Only when a Muninn-native program needs it: B2 + B3** (indexes,
   scoped static queries). Candidates are a bookmark keeper (HUGINN.md),
   saved shell searches, or a future mail or notes tool. None exists
   today. Do not build them speculatively; DESIGN.md's "interface early,
   implementation late" rule applies, and step 2 has already secured the
   interface.
8. **After B3 has a user: B4,** live queries.
9. **With its first consumer: N5,** user-mode file servers (hostile-media
   isolation, or Huginn's extension surface).
10. **Hypervisor chapter: N6,** virtiofs shares.
11. **When a second secret-holding feature exists: N7,** the key agent.

Steps 1–5 serve goals already on the plan (containers, confined games,
Linux compatibility) and cost ~2–3k lines in total. Steps 6–11 are
features for a native ecosystem that does not exist yet; they are
recorded so they can be done right if it does. The honest summary is
that **Plan 9's lessons are urgent and mostly negative** (what not to let
leak), while **BeOS's ideas are attractive and not urgent**.

---

## Sources

Plan 9 and descendants:

- Pike, Presotto, Thompson, Trickey, Winterbottom, "The Use of Name Spaces
  in Plan 9": <https://9p.io/sys/doc/names.html>
- Cox, Grosse, Pike, Presotto, Quinlan, "Security in Plan 9" (factotum,
  secstore, 9P auth): <https://9p.io/sys/doc/auth.html>
- fork(2) / `rfork` flags incl. `RFNOMNT`:
  <https://9p.io/magic/man2html/2/fork>
- intro(5), 9P: <https://9p.io/magic/man2html/5/intro>
- draw(3): <https://9p.io/magic/man2html/3/draw>
- 9front `chdev(1)`:
  <https://git.9front.org/plan9front/9front/0f94e460bf18ff925adf8d7c5ec36eff0bf06302/sys/man/1/chdev/f.html>
- Fuchsia, "Dot Dot Considered Harmful":
  <https://fuchsia.dev/docs/concepts/filesystems/dotdot>; Fuchsia
  namespaces:
  <https://fuchsia.googlesource.com/fuchsia/+/HEAD/docs/concepts/process/namespaces.md>
- `openat2(2)`: <https://man7.org/linux/man-pages/man2/openat2.2.html>
- runc CVE-2024-21626 (Leaky Vessels):
  <https://nvd.nist.gov/vuln/detail/CVE-2024-21626>
- QEMU 9pfs: CVE-2016-7116
  <https://access.redhat.com/security/cve/cve-2016-7116>, CVE-2016-9602
  <https://bugzilla.redhat.com/show_bug.cgi?id=CVE-2016-9602>,
  CVE-2023-2861 <https://access.redhat.com/security/cve/CVE-2023-2861>
- gVisor LISAFS: <https://pkg.go.dev/gvisor.dev/gvisor/pkg/lisafs>,
  <https://gvisor.dev/docs/user_guide/filesystem/>
- WSL 2 and 9P (community sources; treat as indicative):
  <https://github.com/Microsoft/WSL/issues/2999>
- Cited from general knowledge, not re-fetched for this document:
  CVE-2022-0185, CVE-2012-0056 (Mempodipper), CVE-2018-15664, Linux's
  new mount API (5.2), Inferno's `pctl(NODEVS)`, 9front's `dp9ik`,
  Starnix, WinFS's cancellation.

BeOS / Haiku:

- Dominic Giampaolo, *Practical File System Design with the Be File
  System* (1999), chapter 5 and §10.6:
  <https://archive.org/details/practical-file-system-design> (Haiku also
  hosts it: <https://www.haiku-os.org/docs/develop/file_systems/befs/resources.html>)
- BeBook, BQuery overview:
  <https://www.haiku-os.org/legacy-docs/BeBook/BQuery_Overview.html>
- Haiku `headers/private/file_systems/QueryParser.h` (permission TODO,
  `kMaxEquations`, live-update notifications), read at its March 2026
  revision via the GitHub mirror `haiku/haiku`.
- Sploitlight, CVE-2025-31199:
  <https://www.microsoft.com/en-us/security/blog/2025/07/28/sploitlight-analyzing-a-spotlight-based-macos-tcc-vulnerability>
