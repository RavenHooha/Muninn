# Muninn

An operating system written from scratch in Rust.

Named for Muninn, one of the two ravens Odin sends out over the world at
dawn. Huginn is thought; Muninn is memory. They fly out, see everything,
and come back to tell him what they found. Memory is the harder of the
two and the one Odin was said to fear losing.

A kernel is the thing that remembers: what is mapped, what is running,
what each thread was doing when it was last interrupted. Nearly every bug
worth the name in this project has been it forgetting one of those.

## Why

Full control of the machine. Nothing running that we did not put there, and
nothing leaving it that we did not send. Every line readable.

Underneath that, one design rule: **whatever you are running gets the
machine, and everything else gets out of the way or does not exist.** Boot to
a console; the graphical shell is a program you start, not a layer always
sitting underneath you.

See [PLAN.md](PLAN.md) for the phases, the performance decisions that cannot
be walked back, and an honest account of what this will and will not be able
to do.

## State

**Phase 1.** It boots, owns the framebuffer, talks over serial, and can time
itself. Nothing else is implemented.

```
muninn: serial up
muninn

  framebuffer   1280x720  Bgr  3 bpp
  memory        10 regions, 251 MiB usable
  [     98340 cycles]  1000 framebuffer pixel writes

  phase 1 complete. nothing else is implemented yet.
```

## Building

Needs a nightly toolchain (`rust-toolchain.toml` pins it — the `bootloader`
crate compiles its own boot sector and that requires `-Z build-std`) and
QEMU on PATH or in Program Files.

```
cargo run -p xtask        # build everything, and the disk images
cargo run -p xtask run    # the above, then boot it in QEMU
python tools/console.py   # the same, driving the shell over the socket
git config core.hooksPath githooks   # once per clone: refuse commits that
                                     # do not compile
```

`cargo run -p xtask` builds all of it: the kernel, the four user programs,
the shim, and the images they travel in. It prints each step and ends with
a table of every artifact and its age, and it stops at the first failure
rather than leaving a stale image that still boots.

**`cargo build` at the root builds xtask and nothing else.** The kernel and
the user programs are excluded workspace members with their own targets, so
the root build succeeds whatever state they are in — which makes its exit
code worthless as evidence about a change to either, and that is not an
abstract objection: it is how a kernel that did not compile got committed,
and an evening then went into debugging a fault in a binary that did not
contain the change under test. Two guards came out of it. `tools/console.py`
refuses to boot any artifact older than its own sources, and the pre-commit
hook in `githooks/` refuses a commit that does not build or fails a test that
can run on the build machine. It runs `tools/check.py`, which remembers each
check by the hash of what goes into it and runs only those a change can have
touched; run it yourself at any time. The hook needs the
`git config` line above, because `core.hooksPath` is local configuration and
does not survive a clone.

Serial goes to the terminal you launched from. That is the debugger until
there is a better one.

## Layout

```
ARCHITECTURE.md  how it is put together, and where it is thin.

kernel/     the kernel. no_std, builds for x86_64-unknown-none.
xtask/      builds the kernel, wraps it in a bootable image, launches QEMU.
            runs on the host, which is why it is a separate crate.
PLAN.md     where this is going and what it costs.
```

## License

GPL-3.0. See [LICENSE](LICENSE).

Permissive licensing would let someone build something closed on top of
this; copyleft means whatever is built from it stays as open as it was
handed over. That is the whole point of putting it up.

Muninn stands on published work — the PE/COFF specification, the xHCI
specification, the 8254 datasheet from 1981, the x86-64 manuals, and the
Rust `bootloader` and `x86_64` crates. None of it would exist otherwise.
