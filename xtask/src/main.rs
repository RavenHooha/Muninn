//! Builds the kernel, wraps it in a bootable disk image, and optionally
//! launches QEMU.
//!
//! The kernel is not a workspace member: it builds for x86_64-unknown-none
//! and this builds for the host, and one workspace cannot hold two default
//! targets without a fight. So this shells out to a second cargo.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{exit, Command, Stdio};

fn main() {
    let run = std::env::args().any(|a| a == "run");
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask must live one level below the workspace root")
        .to_path_buf();

    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    // Run *inside* kernel/ rather than pointing at its manifest from here.
    // Cargo finds .cargo/config.toml by walking up from the working
    // directory, not from the manifest, so building it from the workspace
    // root silently targets the host. --target is passed as well so the
    // right thing happens even if that file goes missing.
    let status = Command::new(&cargo)
        .current_dir(root.join("kernel"))
        .env_remove("CARGO_TARGET_DIR")
        .args(["build", "--release", "--target", "x86_64-unknown-none"])
        .status()
        .expect("failed to run cargo for the kernel");
    if !status.success() {
        exit(status.code().unwrap_or(1));
    }

    let kernel = root.join("kernel/target/x86_64-unknown-none/release/heka-kernel");
    if !kernel.exists() {
        eprintln!("kernel binary not found at {}", kernel.display());
        exit(1);
    }

    let out = root.join("target");
    std::fs::create_dir_all(&out).ok();
    let bios = out.join("heka-bios.img");
    let uefi = out.join("heka-uefi.img");

    bootloader::BiosBoot::new(&kernel)
        .create_disk_image(&bios)
        .expect("could not build the BIOS image");
    bootloader::UefiBoot::new(&kernel)
        .create_disk_image(&uefi)
        .expect("could not build the UEFI image");

    println!("bios image: {}", bios.display());
    println!("uefi image: {}", uefi.display());

    if run {
        let qemu = find_qemu();
        println!("running:    {}", qemu.display());
        // Run on the real CPU where the host allows it. Under pure
        // emulation there is no cache being modelled, so every latency
        // number is fiction - the pointer-chase curve came out flat at
        // every working set size until this was turned on.
        let accel = if std::env::args().any(|a| a == "tcg") { "tcg" } else { "whpx" };
        println!("accel:      {}", accel);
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
        let disk = root.join("target/heka-disk.img");
        if !disk.exists() {
            let f = std::fs::File::create(&disk).expect("could not create the disk image");
            f.set_len(64 * 1024 * 1024).expect("could not size the disk image");
        }
        let drive = format!("file={},if=none,id=nvm,format=raw", disk.display());
        let stick_img = disk.with_file_name("heka-stick.img");
        if !stick_img.exists() {
            eprintln!("note: no {} - run tools/mkfat32.py to make one",
                      stick_img.display());
        }
        let stick = format!("file={},if=none,id=stick,format=raw", stick_img.display());

        let mut child = Command::new(&qemu)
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
                "-drive",
                &drive,
                "-device",
                "nvme,serial=heka0,drive=nvm",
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
                // Triple faults print a register dump instead of silently
                // rebooting in a loop.
                "-no-reboot",
                "-d",
                "guest_errors",
            ])
            .stdout(Stdio::piped())
            .spawn()
            .expect("failed to launch qemu");

        if let Some(out) = child.stdout.take() {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                println!("{line}");
                if let Some(f) = file.as_mut() {
                    writeln!(f, "{line}").ok();
                }
            }
        }
        let status = child.wait().expect("qemu did not exit cleanly");
        println!("log:        {}", path.display());
        exit(status.code().unwrap_or(0));
    }
}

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
