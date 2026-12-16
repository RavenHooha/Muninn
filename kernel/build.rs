//! Stamps the kernel with which build it is.
//!
//! This exists because of a wasted hardware boot. The emulator had been
//! running the new code all day; the USB stick still had the kernel from
//! the night before, because building the image and putting it on the
//! stick are two commands and only the first had been run. The boot came
//! back with every check passing and no sign of anything wrong - the new
//! work simply was not in it, which had to be noticed by reading the log
//! and missing lines that should have been there.
//!
//! A boot that tests the wrong kernel and says nothing is the most
//! expensive kind of mistake in this project, because each one costs a
//! reboot and a walk back to the desk. So the kernel now says which
//! commit it was built from and whether the tree was clean, and
//! `tools/collect.py` compares that against the tree as it stands when
//! the log is collected. A stale boot announces itself.

use std::process::Command;

fn main() {
    // The build runner works out the stamp and hands it over, and cargo
    // compares the value - so a different commit always rebuilds this.
    //
    // The first version did not do that. It found the commit here and
    // asked cargo to re-run when `.git/HEAD` changed, which sounds right
    // and is not: committing on a branch does not touch HEAD, it touches
    // the branch's ref underneath it. The stamp's first outing was a
    // kernel claiming the commit before the one it was built from -
    // exactly the failure the stamp exists to catch, in the stamp.
    println!("cargo:rerun-if-env-changed=MUNINN_BUILD_STAMP");

    if let Ok(given) = std::env::var("MUNINN_BUILD_STAMP") {
        if !given.is_empty() {
            println!("cargo:rustc-env=MUNINN_BUILD={}", given);
            return;
        }
    }

    // Nobody handed one over - a plain `cargo build` in kernel/ rather
    // than a build through xtask. Work it out, and accept that a later
    // commit may not re-run this.
    let commit = Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir("..")
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .unwrap_or_else(|| String::from("unknown"));

    // Anything uncommitted means the commit alone does not identify what
    // is running, and saying so is better than implying otherwise.
    let dirty = Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir("..")
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| !out.stdout.is_empty())
        .unwrap_or(false);

    let stamp = if dirty {
        format!("{}+changes", commit)
    } else {
        commit
    };
    println!("cargo:rustc-env=MUNINN_BUILD={}", stamp);
}
