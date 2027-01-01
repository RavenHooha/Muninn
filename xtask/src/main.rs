//! Builds the kernel, wraps it in a bootable disk image, and optionally
//! launches QEMU.
//!
//! The kernel is not a workspace member: it builds for x86_64-unknown-none
//! and this builds for the host, and one workspace cannot hold two default
//! targets without a fight. So this shells out to a second cargo.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{exit, Command, Stdio};

/// The commit the tree is on, marked when anything is uncommitted -
/// because then the commit alone does not say what is being built.
fn build_stamp(root: &Path) -> String {
    let at = |args: &[&str]| -> Option<String> {
        let out = Command::new("git").args(args).current_dir(root).output().ok()?;
        if !out.status.success() {
            return None;
        }
        Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    let commit = at(&["rev-parse", "--short", "HEAD"]).unwrap_or_else(|| "unknown".into());
    let dirty = at(&["status", "--porcelain"]).map(|s| !s.is_empty()).unwrap_or(false);
    if dirty {
        format!("{}+changes", commit)
    } else {
        commit
    }
}

fn main() {
    let run = std::env::args().any(|a| a == "run");
    let root = workspace_root();

    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    // Run *inside* kernel/ rather than pointing at its manifest from here.
    // Cargo finds .cargo/config.toml by walking up from the working
    // directory, not from the manifest, so building it from the workspace
    // root silently targets the host. --target is passed as well so the
    // right thing happens even if that file goes missing.
    // Which build this is, worked out here and handed to the kernel's
    // build script, which declares `rerun-if-env-changed` on it. That is
    // what makes the stamp reliable: the first version had the build
    // script find the commit itself and asked cargo to re-run it when
    // `.git/HEAD` changed, and cargo did not - committing on a branch
    // does not touch HEAD, it touches the branch's ref. The stamp's very
    // first outing was a kernel claiming to be the commit before the one
    // it was built from, which is precisely the failure it exists to
    // catch. An environment variable cargo compares by value has no such
    // hole.
    let stamp = build_stamp(&root);
    println!("  build         {}", stamp);

    let status = Command::new(&cargo)
        .current_dir(root.join("kernel"))
        .env_remove("CARGO_TARGET_DIR")
        .env("MUNINN_BUILD_STAMP", &stamp)
        .args(["build", "--release", "--target", "x86_64-unknown-none"])
        .status()
        .expect("failed to run cargo for the kernel");
    if !status.success() {
        exit(status.code().unwrap_or(1));
    }

    let kernel = root.join("kernel/target/x86_64-unknown-none/release/muninn-kernel");
    if !kernel.exists() {
        eprintln!("kernel binary not found at {}", kernel.display());
        exit(1);
    }

    build_programs(&root);

    let out = root.join("target");
    std::fs::create_dir_all(&out).ok();
    let bios = out.join("muninn-bios.img");
    let uefi = out.join("muninn-uefi.img");

    bootloader::BiosBoot::new(&kernel)
        .create_disk_image(&bios)
        .expect("could not build the BIOS image");
    bootloader::UefiBoot::new(&kernel)
        .create_disk_image(&uefi)
        .expect("could not build the UEFI image");

    println!("bios image: {}", bios.display());
    println!("uefi image: {}", uefi.display());
    report_artifacts(&root);

    if run {
        let qemu = find_qemu();
        println!("running:    {}", qemu.display());
        // Run on the real CPU where the host allows it. Under pure
        // emulation there is no cache being modelled, so every latency
        // number is fiction - the pointer-chase curve came out flat at
        // every working set size until this was turned on.
        let accel = if std::env::args().any(|a| a == "tcg") { "tcg" } else { "whpx" };
        println!("accel:      {}", accel);
        // The processor model. QEMU's default, qemu64, has no XSAVE and
        // no AVX, so the kernel's XSAVE path and every AVX check would
        // never run here - while the laptop has both, and a Windows game
        // uses both. So the host's own processor under WHPX (same speed:
        // it is the real CPU either way), and `max` under TCG, which
        // emulates AVX2. `cpu=qemu64` runs the fallback, where the
        // kernel saves with FXSAVE and CPUID says no OSXSAVE.
        let cpu = std::env::args()
            .find_map(|a| a.strip_prefix("cpu=").map(str::to_string))
            .unwrap_or_else(|| if accel == "whpx" { "host".into() } else { "max".into() });
        println!("cpu:        {}", cpu);
        // Kept, rather than scrolling past in a terminal. Hardware runs
        // leave no trace at all — no disk driver, no network — so the
        // emulated ones are the only history there is, and a run you
        // cannot diff against the last one is not a measurement.
        let logs = root.join("runs");
        std::fs::create_dir_all(&logs).ok();
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let path = logs.join(format!("{stamp}-{accel}.log"));
        let mut file = std::fs::File::create(&path).ok();

        // A disk of our own. The guest's default machine has a PIIX3 IDE
        // controller from 1996 and nothing else; the laptop has NVMe, so
        // the emulator gets NVMe too and one driver serves both.
        let disk = root.join("target/muninn-disk.img");
        if !disk.exists() {
            let f = std::fs::File::create(&disk).expect("could not create the disk image");
            f.set_len(64 * 1024 * 1024).expect("could not size the disk image");
        }
        let drive = format!("file={},if=none,id=nvm,format=raw", disk.display());
        let stick_img = disk.with_file_name("muninn-stick.img");
        if !stick_img.exists() {
            eprintln!("note: no {} - run tools/mkfat32.py to make one",
                      stick_img.display());
        }
        let stick = format!("file={},if=none,id=stick,format=raw", stick_img.display());
        // A second namespace on the same controller, when there is one to
        // give it: a GPT disk laid out like the laptop's, its Windows
        // partition the NTFS test volume (tools/mkntfsdisk.py). The first
        // namespace stays the bare FAT image every other check knows.
        let ntfs_img = disk.with_file_name("muninn-ntfs-disk.img");
        let ntfs = format!("file={},if=none,id=ntfs,format=raw", ntfs_img.display());
        let nvme_args: Vec<String> = if ntfs_img.exists() {
            vec![
                "-drive".into(), drive.clone(),
                "-drive".into(), ntfs.clone(),
                "-device".into(), "nvme,id=nvme0,serial=muninn0".into(),
                "-device".into(), "nvme-ns,drive=nvm,bus=nvme0,nsid=1".into(),
                "-device".into(), "nvme-ns,drive=ntfs,bus=nvme0,nsid=2".into(),
            ]
        } else {
            vec!["-drive".into(), drive.clone(), "-device".into(), "nvme,serial=muninn0,drive=nvm".into()]
        };

        // The emulator's monitor on a local port, when asked for with
        // MUNINN_MONITOR=<port>: `info registers -a` on a machine that has
        // stopped answering says where every core is, which is worth more
        // than any number of boots spent guessing (MISTAKES.md).
        let monitor_args: Vec<String> = match std::env::var("MUNINN_MONITOR") {
            Ok(port) if !port.is_empty() => {
                vec!["-monitor".into(), format!("tcp:127.0.0.1:{port},server,nowait")]
            }
            _ => Vec::new(),
        };

        // The HTTPS servers HTTPSTEST talks to, on the host's loopback,
        // which the guest reaches as 10.0.2.2. Stopped when the emulator
        // stops; they stop by themselves after an hour regardless.
        let mut servers = Command::new(python())
            .arg(root.join("tools/tlstest/serve.py"))
            .current_dir(&root)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok();
        // They say when they have their ports, which another worktree's
        // suite may have first. The emulator starts after that, or the
        // guest would meet the other's certificates.
        let mut listening = false;
        if let Some(said) = servers.as_mut().and_then(|s| s.stdout.take()) {
            for line in BufReader::new(said).lines().map_while(Result::ok) {
                if line == "listening" {
                    listening = true;
                    break;
                }
                println!("  {line}");
            }
        }
        if !listening {
            println!("note: the HTTPS test servers would not start - those checks will fail");
        }

        let mut child = Command::new(&qemu)
            .args(&monitor_args)
            .args(["-cpu", &cpu])
            .args([
                "-accel",
                accel,
                "-drive",
                &format!("format=raw,file={}", bios.display()),
                // Serial to this terminal. The whole debugging story.
                "-serial",
                "stdio",
                "-m",
                "4096M",
                // Four cores. Until there is more than one, a lease over
                // cores means nothing and work stealing has nobody to
                // steal from.
                "-smp",
                "4",
            ])
            .args(&nvme_args)
            .args([
                // A USB controller and a keyboard on it. The laptop this
                // is really for has no PS/2 controller behind its keys,
                // so xHCI is not a feature here - it is the only input
                // path, and it has to be testable without the laptop.
                "-device",
                "qemu-xhci,id=xhci",
                "-device",
                "usb-kbd,bus=xhci.0",
                // And a USB stick, because the machine this is for boots
                // from one and that is where results have to land.
                "-drive",
                &stick,
                "-device",
                "usb-storage,bus=xhci.0,drive=stick",
                // A network card that interrupts by a message, as the
                // laptop's does, and a network behind it with a way out.
                "-nic",
                "user,model=e1000e",
                // A sound chip, whose sound goes nowhere: this runs on a
                // PC somebody is using.
                "-device",
                "intel-hda",
                "-device",
                "hda-duplex,audiodev=snd0",
                "-audiodev",
                "none,id=snd0",
                // Triple faults print a register dump instead of silently
                // rebooting in a loop.
                "-no-reboot",
                "-d",
                "guest_errors",
            ])
            .stdout(Stdio::piped())
            .spawn()
            .expect("failed to launch qemu");
        keep_time(&child);

        if let Some(out) = child.stdout.take() {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                println!("{line}");
                if let Some(f) = file.as_mut() {
                    writeln!(f, "{line}").ok();
                }
            }
        }
        let status = child.wait().expect("qemu did not exit cleanly");
        if let Some(s) = servers.as_mut() {
            s.kill().ok();
            s.wait().ok();
        }
        println!("log:        {}", path.display());
        exit(status.code().unwrap_or(0));
    }
}

/// Windows 11 gives a program whose window is covered, and that is silent,
/// timers of 15.6 ms however fine it asked for them. The emulator is both
/// when somebody works in front of it, and the guest's sound chip then
/// ticks when Windows lets it. This says to keep to what it asked for; it
/// is about the one process started here.
#[cfg(windows)]
fn keep_time(emulator: &std::process::Child) {
    use std::os::windows::io::AsRawHandle;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetProcessInformation(process: *mut core::ffi::c_void, class: i32, what: *const [u32; 3], size: u32) -> i32;
    }
    const POWER_THROTTLING: i32 = 4;
    const VERSION: u32 = 1;
    const IGNORE_TIMER_RESOLUTION: u32 = 4;
    // The version, what is decided here, and which of that is on: none.
    let state = [VERSION, IGNORE_TIMER_RESOLUTION, 0];
    if unsafe { SetProcessInformation(emulator.as_raw_handle(), POWER_THROTTLING, &state, 12) } == 0 {
        println!("note: the emulator's timers are Windows' to slow down - checks of time may fail");
    }
}

#[cfg(not(windows))]
fn keep_time(_: &std::process::Child) {}

fn find_qemu() -> PathBuf {
    let name = if cfg!(windows) { "qemu-system-x86_64.exe" } else { "qemu-system-x86_64" };
    if Command::new(name).arg("--version").output().is_ok() {
        return PathBuf::from(name);
    }
    for guess in [
        r"C:\Program Files\qemu\qemu-system-x86_64.exe",
        r"C:\Program Files (x86)\qemu\qemu-system-x86_64.exe",
    ] {
        if Path::new(guess).exists() {
            return PathBuf::from(guess);
        }
    }
    eprintln!("qemu-system-x86_64 not found on PATH or in Program Files");
    exit(1);
}

/// Builds every program that ends up on a disk, and the disk images that
/// carry them.
///
/// This exists because of a mistake worth describing. `cargo build` at the
/// workspace root builds xtask and nothing else - the kernel and the four
/// user programs are all excluded members with their own targets. So the
/// root build always succeeds, says nothing about the kernel, and looks
/// exactly like a build that checked something. Twice I read its exit code
/// as evidence about kernel code I had just changed; once that shipped a
/// commit that did not compile.
///
/// The same shape, one layer down: the kernel was built by xtask, the user
/// programs by three python tools run by hand, and two of the four crates
/// by a bare `cargo build` in their own directory with nothing to prompt
/// it. Any subset of that could be run, each part would succeed, and the
/// disk image would be assembled out of whatever happened to be on disk -
/// `mkfat32.py` treats a missing program as "not an error", which is right
/// for a missing one and silent about a stale one.
///
/// So: one command builds all of it, and anything that fails stops the
/// build rather than leaving a usable-looking image behind.
fn build_programs(root: &Path) {
    // Order is the dependency order. The shim defines the table the
    // Windows binaries import through, so it goes first; the disk images
    // are assembled from the artifacts, so they go last.
    step(
        "kernel32 shim",
        Command::new(python()).arg(root.join("tools/mkshim.py")).current_dir(root),
    );
    // The test certificates and root-store hive, before the programs:
    // HTTPSTEST carries the certificates, and the disk image the hive.
    step(
        "test certificates",
        Command::new(python()).arg(root.join("tools/tlstest/mkpki.py")).current_dir(root),
    );
    step(
        "hello program",
        Command::new(python()).arg(root.join("tools/mkprog.py")).current_dir(root),
    );
    // These two have no post-processing step to hide behind, which is
    // exactly why they were the ones nothing was building.
    for (label, dir) in [
        ("winhello.exe", "userland/win"),
        ("realwin.exe", "userland/realwin"),
        ("linuxhello", "userland/linux"),
        ("linuxnet", "userland/linuxnet"),
        ("muslhello", "userland/muslhello"),
        ("muninn.dll", "userland/testdll"),
        ("msvcrt.dll", "userland/msvcrt"),
        ("advapi32.dll", "userland/advapi32"),
        ("user32.dll", "userland/user32"),
        ("gdi32.dll", "userland/gdi32"),
        ("ws2_32.dll", "userland/ws2_32"),
        ("imm32.dll", "userland/imm32"),
        ("comctl32.dll", "userland/comctl32"),
        ("winspool.dll", "userland/winspool"),
        ("ole32.dll", "userland/ole32"),
        ("shell32.dll", "userland/shell32"),
        ("comdlg32.dll", "userland/comdlg32"),
        ("setupapi.dll", "userland/setupapi"),
        ("version.dll", "userland/version"),
        ("winmm.dll", "userland/winmm"),
        ("hid.dll", "userland/hid"),
        ("uiautomationcore.dll", "userland/uiautomationcore"),
        ("oleaut32.dll", "userland/oleaut32"),
        ("crypt32.dll", "userland/crypt32"),
        ("opengl32.dll", "userland/opengl32"),
        ("winhttp.dll", "userland/winhttp"),
        ("iphlpapi.dll", "userland/iphlpapi"),
        ("dwmapi.dll", "userland/dwmapi"),
        ("uxtheme.dll", "userland/uxtheme"),
        ("dwrite.dll", "userland/dwrite"),
        ("shlwapi.dll", "userland/shlwapi"),
        ("bcrypt.dll", "userland/bcrypt"),
        ("bcryptprimitives.dll", "userland/bcryptprimitives"),
        ("userenv.dll", "userland/userenv"),
        ("powrprof.dll", "userland/powrprof"),
        ("propsys.dll", "userland/propsys"),
        ("oleacc.dll", "userland/oleacc"),
        ("dxcore.dll", "userland/dxcore"),
        ("mmdevapi.dll", "userland/mmdevapi"),
        ("avrt.dll", "userland/avrt"),
        ("rpcrt4.dll", "userland/rpcrt4"),
        ("wsock32.dll", "userland/wsock32"),
        ("wtsapi32.dll", "userland/wtsapi32"),
        ("cfgmgr32.dll", "userland/cfgmgr32"),
        ("urlmon.dll", "userland/urlmon"),
        ("dhcpcsvc.dll", "userland/dhcpcsvc"),
        ("tbs.dll", "userland/tbs"),
        ("wevtapi.dll", "userland/wevtapi"),
        ("wintrust.dll", "userland/wintrust"),
        ("netapi32.dll", "userland/netapi32"),
        ("ncrypt.dll", "userland/ncrypt"),
        ("winusb.dll", "userland/winusb"),
        ("pdh.dll", "userland/pdh"),
        ("bthprops.dll", "userland/bthprops"),
        ("shcore.dll", "userland/shcore"),
        ("secur32.dll", "userland/secur32"),
        ("combase.dll", "userland/combase"),
        ("dbghelp.dll", "userland/dbghelp"),
        ("psapi.dll", "userland/psapi"),
        ("xinput1_4.dll", "userland/xinput1_4"),
        ("xinput1_3.dll", "userland/xinput1_3"),
        ("xinput9_1_0.dll", "userland/xinput9_1_0"),

        ("dlluser.exe", "userland/dlluser"),
        ("threads.exe", "userland/threads"),
        ("tlsdll.dll", "userland/tlsdll"),
        ("forwards.dll", "userland/forwards"),
        ("tlstest.exe", "userland/tlstest"),
        ("launcher.exe", "userland/launcher"),
        ("args.exe", "userland/args"),
        ("beep.exe", "userland/beep"),
        ("playtest.exe", "userland/playtest"),
        ("heaptest.exe", "userland/heaptest"),
        ("finddir.exe", "userland/finddir"),
        ("shared.exe", "userland/shared"),
        ("pipetest.exe", "userland/pipetest"),
        ("gspipe.exe", "userland/gspipe"),
        ("modern.exe", "userland/modern"),
        ("windowtest.exe", "userland/windowtest"),
        ("glasstest.exe", "userland/glasstest"),
        ("inputtest.exe", "userland/inputtest"),
        ("gditest.exe", "userland/gditest"),
        ("dlgtest.exe", "userland/dlgtest"),
        ("picker.exe", "userland/picker"),
        ("pickertest.exe", "userland/pickertest"),
        ("fileoptest.exe", "userland/fileoptest"),
        ("gputest.exe", "userland/gputest"),
        ("gpusafe.exe", "userland/gpusafe"),
        ("gputri.exe", "userland/gputri"),
        ("gpuspin.exe", "userland/gpuspin"),
        ("winevulkan.dll", "userland/vulkan"),
        ("vulkan_1.dll", "userland/vulkan1"),
        ("vktri.exe", "userland/vktri"),
        ("vkquad.exe", "userland/vkquad"),
        ("vkspin.exe", "userland/vkspin"),
        ("vkheap.exe", "userland/vkheap"),
        ("vklit.exe", "userland/vklit"),
        ("vkdepth.exe", "userland/vkdepth"),
        ("vkcompute.exe", "userland/vkcompute"),
        ("vktex.exe", "userland/vktex"),
        ("vktexel.exe", "userland/vktexel"),
        ("vksync.exe", "userland/vksync"),
        ("vklayer.exe", "userland/vklayer"),
        ("vkblend.exe", "userland/vkblend"),
        ("vkpress.exe", "userland/vkpress"),
        ("vkmsaa.exe", "userland/vkmsaa"),
        ("vkatlas.exe", "userland/vkatlas"),
        ("nettest.exe", "userland/nettest"),
        ("httpstest.exe", "userland/httpstest"),
        ("regtest.exe", "userland/regtest"),
        ("faulter.exe", "userland/faulter"),
        ("imptest.exe", "userland/imptest"),
        ("dlltest.exe", "userland/dlltest"),
        ("dwtest.exe", "userland/dwtest"),
        ("socktest.exe", "userland/socktest"),
        ("netspeed.exe", "userland/netspeed"),
        ("sysbench.exe", "userland/sysbench"),
        ("pathtest.exe", "userland/pathtest"),
        ("apitest.exe", "userland/apitest"),
        ("filetest.exe", "userland/filetest"),
        ("winread.exe", "userland/winread"),
        ("memtest.exe", "userland/memtest"),
        ("crttest.exe", "userland/crttest"),
        ("synctest.exe", "userland/synctest"),
        ("hangtest.exe", "userland/hangtest"),
        ("ctxtest.exe", "userland/ctxtest"),
        ("avxtest.exe", "userland/avxtest"),
    ] {
        // "cargo" off PATH rather than $CARGO: the latter is the real
        // binary, which rejects `+nightly` because toolchain selection is
        // the rustup proxy's job. The python tools next to this one have
        // always called it that way.
        step(
            label,
            Command::new("cargo")
                .current_dir(root.join(dir))
                .env_remove("CARGO_TARGET_DIR")
                .args(["+nightly", "build", "--release"]),
        );
    }
    // The one program the Microsoft compiler builds rather than cargo,
    // because `__try`/`__except` is a C extension Rust has no equivalent
    // of - see userland/trytest.
    step(
        "trytest.exe",
        Command::new("sh").arg(root.join("userland/trytest/build.sh")).current_dir(root),
    );
    // DXVK's Direct3D 11 DLLs, fetched once and checked against a pinned
    // hash (tools/dxvk/fetch.py), and the Direct3D program that uses them.
    step(
        "DXVK",
        Command::new(python()).arg(root.join("tools/dxvk/fetch.py")).current_dir(root),
    );
    step(
        "d3dtest.exe",
        Command::new("sh").arg(root.join("userland/d3dtest/build.sh")).current_dir(root),
    );
    step(
        "throwtest.exe",
        Command::new("sh").arg(root.join("userland/throwtest/build.sh")).current_dir(root),
    );
    step(
        "stltest.exe",
        Command::new("sh").arg(root.join("userland/stltest/build.sh")).current_dir(root),
    );
    step(
        "ehtest.exe",
        Command::new("sh").arg(root.join("userland/ehtest/build.sh")).current_dir(root),
    );
    // Rebuilt only where MinGW-w64 GCC is found; otherwise the committed
    // binaries in userland/gcctest/out stand.
    step(
        "gcctest.exe",
        Command::new("sh").arg(root.join("userland/gcctest/build.sh")).current_dir(root),
    );
    // The fonts the stick carries, fetched once and checked like DXVK.
    step(
        "fonts",
        Command::new(python()).arg(root.join("tools/fonts/fetch.py")).current_dir(root),
    );
    // The version resource a program looks for in a system library's file,
    // which the Rust build has no step for.
    step(
        "library versions",
        Command::new(python()).arg(root.join("tools/stamp.py")).current_dir(root),
    );
    step(
        "disk image",
        Command::new(python()).arg(root.join("tools/mkfat32.py")).current_dir(root),
    );
    step(
        "stick image",
        Command::new(python())
            .arg(root.join("tools/mkstick.py"))
            .current_dir(root),
    );
    // Optional: without WSL there is no NTFS test volume, and the script
    // says so and succeeds - the NTFS checks are then absent.
    step(
        "ntfs test disk",
        Command::new(python()).arg(root.join("tools/mkntfsdisk.py")).current_dir(root),
    );
}

fn python() -> String {
    std::env::var("PYTHON").unwrap_or_else(|_| "python".into())
}

/// Runs one build step, or stops the build. No step is allowed to fail
/// quietly - that is the whole point of the function.
fn step(label: &str, cmd: &mut Command) {
    println!("building:   {label}");
    match cmd.status() {
        Ok(s) if s.success() => {}
        Ok(s) => {
            eprintln!("\n{label} failed (exit {})", s.code().unwrap_or(-1));
            eprintln!("the images were not rebuilt - nothing downstream of this is current");
            exit(s.code().unwrap_or(1));
        }
        Err(e) => {
            eprintln!("\ncould not run the step for {label}: {e}");
            exit(1);
        }
    }
}

/// Prints every artifact a boot depends on and how old it is.
///
/// A build that prints "finished" tells you a command returned zero. This
/// tells you what is actually on disk to boot, which is the question that
/// was being answered wrongly.
fn report_artifacts(root: &Path) {
    let now = std::time::SystemTime::now();
    let items: Vec<(&str, PathBuf)> = vec![
        ("kernel", root.join("kernel/target/x86_64-unknown-none/release/muninn-kernel")),
        ("HELLO.HK", root.join("target/HELLO.HK")),
        ("KERNEL32.SHM", root.join("target/KERNEL32.SHM")),
        ("WINHELLO.EXE", root.join("userland/win/target/x86_64-pc-windows-msvc/release/winhello.exe")),
        ("REALWIN.EXE", root.join("userland/realwin/target/release/realwin.exe")),
        ("LINUX.ELF", root.join("userland/linux/target/x86_64-unknown-none/release/linuxhello")),
        ("LINUXNET.ELF", root.join("userland/linuxnet/target/x86_64-unknown-none/release/linuxnet")),
        ("MUSL.ELF", root.join("userland/muslhello/target/x86_64-unknown-linux-musl/release/muslhello")),
        ("MUNINN.DLL", root.join("userland/testdll/target/x86_64-pc-windows-msvc/release/muninn.dll")),
        ("MSVCRT.DLL", root.join("userland/msvcrt/target/x86_64-pc-windows-msvc/release/msvcrt.dll")),
        ("ADVAPI32.DLL", root.join("userland/advapi32/target/x86_64-pc-windows-msvc/release/advapi32.dll")),
        ("USER32.DLL", root.join("userland/user32/target/x86_64-pc-windows-msvc/release/user32.dll")),
        ("GDI32.DLL", root.join("userland/gdi32/target/x86_64-pc-windows-msvc/release/gdi32.dll")),
        ("WS2_32.DLL", root.join("userland/ws2_32/target/x86_64-pc-windows-msvc/release/ws2_32.dll")),
        ("IMM32.DLL", root.join("userland/imm32/target/x86_64-pc-windows-msvc/release/imm32.dll")),
        ("COMCTL32.DLL", root.join("userland/comctl32/target/x86_64-pc-windows-msvc/release/comctl32.dll")),
        ("WINSPOOL.DRV", root.join("userland/winspool/target/x86_64-pc-windows-msvc/release/winspool.dll")),
        ("OLE32.DLL", root.join("userland/ole32/target/x86_64-pc-windows-msvc/release/ole32.dll")),
        ("SHELL32.DLL", root.join("userland/shell32/target/x86_64-pc-windows-msvc/release/shell32.dll")),
        ("COMDLG32.DLL", root.join("userland/comdlg32/target/x86_64-pc-windows-msvc/release/comdlg32.dll")),
        ("SETUPAPI.DLL", root.join("userland/setupapi/target/x86_64-pc-windows-msvc/release/setupapi.dll")),
        ("VERSION.DLL", root.join("userland/version/target/x86_64-pc-windows-msvc/release/version.dll")),
        ("WINMM.DLL", root.join("userland/winmm/target/x86_64-pc-windows-msvc/release/winmm.dll")),
        ("HID.DLL", root.join("userland/hid/target/x86_64-pc-windows-msvc/release/hid.dll")),
        ("UIAUTOMATIONCORE.DLL", root.join("userland/uiautomationcore/target/x86_64-pc-windows-msvc/release/uiautomationcore.dll")),
        ("OLEAUT32.DLL", root.join("userland/oleaut32/target/x86_64-pc-windows-msvc/release/oleaut32.dll")),
        ("CRYPT32.DLL", root.join("userland/crypt32/target/x86_64-pc-windows-msvc/release/crypt32.dll")),
        ("OPENGL32.DLL", root.join("userland/opengl32/target/x86_64-pc-windows-msvc/release/opengl32.dll")),
        ("WINHTTP.DLL", root.join("userland/winhttp/target/x86_64-pc-windows-msvc/release/winhttp.dll")),
        ("IPHLPAPI.DLL", root.join("userland/iphlpapi/target/x86_64-pc-windows-msvc/release/iphlpapi.dll")),
        ("DWMAPI.DLL", root.join("userland/dwmapi/target/x86_64-pc-windows-msvc/release/dwmapi.dll")),
        ("UXTHEME.DLL", root.join("userland/uxtheme/target/x86_64-pc-windows-msvc/release/uxtheme.dll")),
        ("DWRITE.DLL", root.join("userland/dwrite/target/x86_64-pc-windows-msvc/release/dwrite.dll")),
        ("SHLWAPI.DLL", root.join("userland/shlwapi/target/x86_64-pc-windows-msvc/release/shlwapi.dll")),
        ("BCRYPT.DLL", root.join("userland/bcrypt/target/x86_64-pc-windows-msvc/release/bcrypt.dll")),
        ("BCRYPTPRIMITIVES.DLL", root.join("userland/bcryptprimitives/target/x86_64-pc-windows-msvc/release/bcryptprimitives.dll")),
        ("USERENV.DLL", root.join("userland/userenv/target/x86_64-pc-windows-msvc/release/userenv.dll")),
        ("POWRPROF.DLL", root.join("userland/powrprof/target/x86_64-pc-windows-msvc/release/powrprof.dll")),
        ("PROPSYS.DLL", root.join("userland/propsys/target/x86_64-pc-windows-msvc/release/propsys.dll")),
        ("OLEACC.DLL", root.join("userland/oleacc/target/x86_64-pc-windows-msvc/release/oleacc.dll")),
        ("DXCORE.DLL", root.join("userland/dxcore/target/x86_64-pc-windows-msvc/release/dxcore.dll")),
        ("MMDEVAPI.DLL", root.join("userland/mmdevapi/target/x86_64-pc-windows-msvc/release/mmdevapi.dll")),
        ("AVRT.DLL", root.join("userland/avrt/target/x86_64-pc-windows-msvc/release/avrt.dll")),
        ("RPCRT4.DLL", root.join("userland/rpcrt4/target/x86_64-pc-windows-msvc/release/rpcrt4.dll")),
        ("WSOCK32.DLL", root.join("userland/wsock32/target/x86_64-pc-windows-msvc/release/wsock32.dll")),
        ("WTSAPI32.DLL", root.join("userland/wtsapi32/target/x86_64-pc-windows-msvc/release/wtsapi32.dll")),
        ("CFGMGR32.DLL", root.join("userland/cfgmgr32/target/x86_64-pc-windows-msvc/release/cfgmgr32.dll")),
        ("URLMON.DLL", root.join("userland/urlmon/target/x86_64-pc-windows-msvc/release/urlmon.dll")),
        ("DHCPCSVC.DLL", root.join("userland/dhcpcsvc/target/x86_64-pc-windows-msvc/release/dhcpcsvc.dll")),
        ("TBS.DLL", root.join("userland/tbs/target/x86_64-pc-windows-msvc/release/tbs.dll")),
        ("WEVTAPI.DLL", root.join("userland/wevtapi/target/x86_64-pc-windows-msvc/release/wevtapi.dll")),
        ("WINTRUST.DLL", root.join("userland/wintrust/target/x86_64-pc-windows-msvc/release/wintrust.dll")),
        ("NETAPI32.DLL", root.join("userland/netapi32/target/x86_64-pc-windows-msvc/release/netapi32.dll")),
        ("NCRYPT.DLL", root.join("userland/ncrypt/target/x86_64-pc-windows-msvc/release/ncrypt.dll")),
        ("WINUSB.DLL", root.join("userland/winusb/target/x86_64-pc-windows-msvc/release/winusb.dll")),
        ("PDH.DLL", root.join("userland/pdh/target/x86_64-pc-windows-msvc/release/pdh.dll")),
        ("BTHPROPS.CPL", root.join("userland/bthprops/target/x86_64-pc-windows-msvc/release/bthprops.dll")),
        ("SHCORE.DLL", root.join("userland/shcore/target/x86_64-pc-windows-msvc/release/shcore.dll")),
        ("SECUR32.DLL", root.join("userland/secur32/target/x86_64-pc-windows-msvc/release/secur32.dll")),
        ("COMBASE.DLL", root.join("userland/combase/target/x86_64-pc-windows-msvc/release/combase.dll")),
        ("DBGHELP.DLL", root.join("userland/dbghelp/target/x86_64-pc-windows-msvc/release/dbghelp.dll")),
        ("PSAPI.DLL", root.join("userland/psapi/target/x86_64-pc-windows-msvc/release/psapi.dll")),
        ("XINPUT1_4.DLL", root.join("userland/xinput1_4/target/x86_64-pc-windows-msvc/release/xinput1_4.dll")),
        ("XINPUT1_3.DLL", root.join("userland/xinput1_3/target/x86_64-pc-windows-msvc/release/xinput1_3.dll")),
        ("XINPUT9_1_0.DLL", root.join("userland/xinput9_1_0/target/x86_64-pc-windows-msvc/release/xinput9_1_0.dll")),

        ("CRTTEST.EXE", root.join("userland/crttest/target/x86_64-pc-windows-msvc/release/crttest.exe")),
        ("DLLUSER.EXE", root.join("userland/dlluser/target/x86_64-pc-windows-msvc/release/dlluser.exe")),
        ("THREADS.EXE", root.join("userland/threads/target/x86_64-pc-windows-msvc/release/threads.exe")),
        ("FORWARDS.DLL", root.join("userland/forwards/target/x86_64-pc-windows-msvc/release/forwards.dll")),
        ("TLSDLL.DLL", root.join("userland/tlsdll/target/x86_64-pc-windows-msvc/release/tlsdll.dll")),
        ("TLSLATE.DLL", root.join("userland/tlsdll/target/x86_64-pc-windows-msvc/release/tlsdll.dll")),
        ("TLSTEST.EXE", root.join("userland/tlstest/target/x86_64-pc-windows-msvc/release/tlstest.exe")),
        ("LAUNCHER.EXE", root.join("userland/launcher/target/x86_64-pc-windows-msvc/release/launcher.exe")),
        ("ARGS.EXE", root.join("userland/args/target/x86_64-pc-windows-msvc/release/args.exe")),
        ("BEEP.EXE", root.join("userland/beep/target/x86_64-pc-windows-msvc/release/beep.exe")),
        ("PLAYTEST.EXE", root.join("userland/playtest/target/x86_64-pc-windows-msvc/release/playtest.exe")),
        ("HEAPTEST.EXE", root.join("userland/heaptest/target/x86_64-pc-windows-msvc/release/heaptest.exe")),
        ("FINDDIR.EXE", root.join("userland/finddir/target/x86_64-pc-windows-msvc/release/finddir.exe")),
        ("SHARED.EXE", root.join("userland/shared/target/x86_64-pc-windows-msvc/release/shared.exe")),
        ("PIPETEST.EXE", root.join("userland/pipetest/target/x86_64-pc-windows-msvc/release/pipetest.exe")),
        ("GSPIPE.EXE", root.join("userland/gspipe/target/x86_64-pc-windows-msvc/release/gspipe.exe")),
        ("MODERN.EXE", root.join("userland/modern/target/x86_64-pc-windows-msvc/release/modern.exe")),
        ("SYNCTEST.EXE", root.join("userland/synctest/target/x86_64-pc-windows-msvc/release/synctest.exe")),
        ("HANGTEST.EXE", root.join("userland/hangtest/target/x86_64-pc-windows-msvc/release/hangtest.exe")),
        ("CTXTEST.EXE", root.join("userland/ctxtest/target/x86_64-pc-windows-msvc/release/ctxtest.exe")),
        ("AVXTEST.EXE", root.join("userland/avxtest/target/x86_64-pc-windows-msvc/release/avxtest.exe")),
        ("WINDOWT.EXE", root.join("userland/windowtest/target/x86_64-pc-windows-msvc/release/windowtest.exe")),
        ("GLASST.EXE", root.join("userland/glasstest/target/x86_64-pc-windows-msvc/release/glasstest.exe")),
        ("INPUTT.EXE", root.join("userland/inputtest/target/x86_64-pc-windows-msvc/release/inputtest.exe")),
        ("GDITEST.EXE", root.join("userland/gditest/target/x86_64-pc-windows-msvc/release/gditest.exe")),
        ("DLGTEST.EXE", root.join("userland/dlgtest/target/x86_64-pc-windows-msvc/release/dlgtest.exe")),
        ("PICKER.EXE", root.join("userland/picker/target/x86_64-pc-windows-msvc/release/picker.exe")),
        ("PICKT.EXE", root.join("userland/pickertest/target/x86_64-pc-windows-msvc/release/pickertest.exe")),
        ("FILEOPT.EXE", root.join("userland/fileoptest/target/x86_64-pc-windows-msvc/release/fileoptest.exe")),
        ("GPUTEST.EXE", root.join("userland/gputest/target/x86_64-pc-windows-msvc/release/gputest.exe")),
        ("GPUSAFE.EXE", root.join("userland/gpusafe/target/x86_64-pc-windows-msvc/release/gpusafe.exe")),
        ("GPUTRI.EXE", root.join("userland/gputri/target/x86_64-pc-windows-msvc/release/gputri.exe")),
        ("GPUSPIN.EXE", root.join("userland/gpuspin/target/x86_64-pc-windows-msvc/release/gpuspin.exe")),
        ("WINEVULKAN.DLL", root.join("userland/vulkan/target/x86_64-pc-windows-msvc/release/winevulkan.dll")),
        ("VULKAN-1.DLL", root.join("userland/vulkan1/target/x86_64-pc-windows-msvc/release/vulkan_1.dll")),
        ("VKTRI.EXE", root.join("userland/vktri/target/x86_64-pc-windows-msvc/release/vktri.exe")),
        ("VKQUAD.EXE", root.join("userland/vkquad/target/x86_64-pc-windows-msvc/release/vkquad.exe")),
        ("VKSPIN.EXE", root.join("userland/vkspin/target/x86_64-pc-windows-msvc/release/vkspin.exe")),
        ("VKHEAP.EXE", root.join("userland/vkheap/target/x86_64-pc-windows-msvc/release/vkheap.exe")),
        ("VKLIT.EXE", root.join("userland/vklit/target/x86_64-pc-windows-msvc/release/vklit.exe")),
        ("VKDEPTH.EXE", root.join("userland/vkdepth/target/x86_64-pc-windows-msvc/release/vkdepth.exe")),
        ("VKCOMPUT.EXE", root.join("userland/vkcompute/target/x86_64-pc-windows-msvc/release/vkcompute.exe")),
        ("VKTEX.EXE", root.join("userland/vktex/target/x86_64-pc-windows-msvc/release/vktex.exe")),
        ("VKTEXEL.EXE", root.join("userland/vktexel/target/x86_64-pc-windows-msvc/release/vktexel.exe")),
        ("VKSYNC.EXE", root.join("userland/vksync/target/x86_64-pc-windows-msvc/release/vksync.exe")),
        ("NETTEST.EXE", root.join("userland/nettest/target/x86_64-pc-windows-msvc/release/nettest.exe")),
        ("HTTPSTEST.EXE", root.join("userland/httpstest/target/x86_64-pc-windows-msvc/release/httpstest.exe")),
        ("REGTEST.EXE", root.join("userland/regtest/target/x86_64-pc-windows-msvc/release/regtest.exe")),
        ("FAULTER.EXE", root.join("userland/faulter/target/x86_64-pc-windows-msvc/release/faulter.exe")),
        ("IMPTEST.EXE", root.join("userland/imptest/target/x86_64-pc-windows-msvc/release/imptest.exe")),
        ("DLLTEST.EXE", root.join("userland/dlltest/target/x86_64-pc-windows-msvc/release/dlltest.exe")),
        ("DWTEST.EXE", root.join("userland/dwtest/target/x86_64-pc-windows-msvc/release/dwtest.exe")),
        ("SOCKTEST.EXE", root.join("userland/socktest/target/x86_64-pc-windows-msvc/release/socktest.exe")),
        ("NETSPEED.EXE", root.join("userland/netspeed/target/x86_64-pc-windows-msvc/release/netspeed.exe")),
        ("SYSBENCH.EXE", root.join("userland/sysbench/target/x86_64-pc-windows-msvc/release/sysbench.exe")),
        ("PATHTEST.EXE", root.join("userland/pathtest/target/x86_64-pc-windows-msvc/release/pathtest.exe")),
        ("APITEST.EXE", root.join("userland/apitest/target/x86_64-pc-windows-msvc/release/apitest.exe")),
        ("FILETEST.EXE", root.join("userland/filetest/target/x86_64-pc-windows-msvc/release/filetest.exe")),
        ("WINREAD.EXE", root.join("userland/winread/target/x86_64-pc-windows-msvc/release/winread.exe")),
        ("MEMTEST.EXE", root.join("userland/memtest/target/x86_64-pc-windows-msvc/release/memtest.exe")),
        ("TRYTEST.EXE", root.join("userland/trytest/out/trytest.exe")),
        ("THROWTST.EXE", root.join("userland/throwtest/out/throwtest.exe")),
        ("THROW4.EXE", root.join("userland/throwtest/out/throw4test.exe")),
        ("STLTEST.EXE", root.join("userland/stltest/out/stltest.exe")),
        ("EHTEST.EXE", root.join("userland/ehtest/out/ehtest.exe")),
        ("EHDLL.DLL", root.join("userland/ehtest/out/ehdll.dll")),
        ("GCCTEST.EXE", root.join("userland/gcctest/out/gcctest.exe")),
        ("GCCTHROW.DLL", root.join("userland/gcctest/out/gccthrow.dll")),
        ("D3DTEST.EXE", root.join("userland/d3dtest/out/d3dtest.exe")),
        ("D3D11.DLL", root.join("target/downloaded/d3d11.dll")),
        ("DXGI.DLL", root.join("target/downloaded/dxgi.dll")),
        ("muninn-disk.img", root.join("target/muninn-disk.img")),
        ("muninn-stick.img", root.join("target/muninn-stick.img")),
    ];
    println!("artifacts:");
    let mut missing = false;
    for (label, path) in items {
        match path.metadata().and_then(|m| m.modified()) {
            Ok(when) => {
                let age = now.duration_since(when).map(|d| d.as_secs()).unwrap_or(0);
                let how = if age < 120 {
                    "just now".to_string()
                } else if age < 7200 {
                    format!("{} min old", age / 60)
                } else {
                    format!("{} hours old", age / 3600)
                };
                println!("  {label:<16} {how}");
            }
            Err(_) => {
                println!("  {label:<16} MISSING");
                missing = true;
            }
        }
    }
    if missing {
        eprintln!("at least one artifact is missing - a boot will not match the sources");
        exit(1);
    }
}

/// Where the repository is, found now rather than remembered from when
/// this was compiled.
///
/// `env!("CARGO_MANIFEST_DIR")` is baked in at build time, and that is
/// a trap: rename the checkout and the binary still points at the old
/// path, while cargo sees no changed source and does not rebuild. The
/// failure is "The directory name is invalid" from somewhere that
/// looks nothing like a path problem, and `cargo clean` fixes it in a
/// way that teaches nobody anything.
///
/// So: walk up from wherever this is running until a directory holds
/// both `kernel/Cargo.toml` and `xtask/Cargo.toml`. That is this
/// workspace and nothing else is. The compiled-in path stays as the
/// last resort, for a binary invoked from somewhere unrelated.
fn workspace_root() -> PathBuf {
    let here = std::env::current_dir().unwrap_or_default();
    let mut at = here.as_path();
    loop {
        if at.join("kernel/Cargo.toml").is_file() && at.join("xtask/Cargo.toml").is_file() {
            return at.to_path_buf();
        }
        match at.parent() {
            Some(up) => at = up,
            None => break,
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask must live one level below the workspace root")
        .to_path_buf()
}
