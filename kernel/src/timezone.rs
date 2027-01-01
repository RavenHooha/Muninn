//! The battery-backed clock made UTC, by the laptop's own Windows time zone.
//!
//! Windows keeps the hardware clock in local time unless the SYSTEM hive's
//! `RealTimeIsUniversal` says otherwise, and Muninn read it as UTC: on the
//! laptop, in December, five hours behind (2026-12-24). Every certificate
//! check that crypt32 makes against the date was off by those five hours.
//!
//! What zone the machine is in comes from its Windows installation, read
//! only, through the NTFS reader:
//!
//! - SYSTEM: `Select\Current` names the control set; its
//!   `Control\TimeZoneInformation` holds the zone's key name
//!   (`TimeZoneKeyName`), whether daylight time was turned off
//!   (`DynamicDaylightTimeDisabled`) and `RealTimeIsUniversal`.
//! - SOFTWARE: `Microsoft\Windows NT\CurrentVersion\Time Zones\<name>`
//!   holds the zone's rule as Windows' documented REG_TZI_FORMAT (`TZI`:
//!   three biases and two SYSTEMTIME rules), and under `Dynamic DST` the
//!   rule for particular years where it changed. That table is what
//!   Windows itself uses; `TimeZoneInformation`'s own `StandardStart` and
//!   `DaylightStart` were not read, because on the laptop their bytes do
//!   not decode as the SYSTEMTIME the documentation describes, and a
//!   guessed layout is not something a clock should rest on.
//!
//! Without a Windows volume, without the hives, or without the zone in
//! them, the clock is left as it was and the log says why.

#[path = "../../userland/crypt32/src/hive.rs"]
#[allow(dead_code)]
mod hive;

use crate::tzrule::{bias_at_local, Rule, Zone};
use alloc::string::String;
use alloc::vec::Vec;
use hive::{Hive, Source};

/// A hive file on the Windows volume, read through the file layer.
struct File {
    handle: u64,
    size: u64,
}

impl File {
    fn open(path: &str) -> Option<File> {
        let handle = crate::vfs::open(path)?;
        let size = crate::vfs::size(handle).unwrap_or(0);
        Some(File { handle, size })
    }
}

impl Drop for File {
    fn drop(&mut self) {
        crate::vfs::close(self.handle);
    }
}

impl Source for File {
    fn size(&self) -> u64 {
        self.size
    }
    fn read_at(&mut self, offset: u64, into: &mut [u8]) -> bool {
        let mut got = 0usize;
        while got < into.len() {
            match crate::vfs::read_at(self.handle, offset + got as u64, &mut into[got..]) {
                Some(0) | None => return false,
                Some(n) => got += n,
            }
        }
        true
    }
}

fn dword(v: Option<(u32, Vec<u8>)>) -> Option<u32> {
    let (_, d) = v?;
    Some(u32::from_le_bytes(d.get(0..4)?.try_into().ok()?))
}

fn text(v: Option<(u32, Vec<u8>)>) -> Option<String> {
    let (_, d) = v?;
    let units: Vec<u16> = d.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&u| u != 0).collect();
    String::from_utf16(&units).ok()
}

/// A REG_TZI_FORMAT: Bias, StandardBias, DaylightBias, StandardDate,
/// DaylightDate - 44 bytes.
fn tzi(d: &[u8], disabled: bool) -> Option<Zone> {
    if d.len() < 44 {
        return None;
    }
    let i = |k: usize| i32::from_le_bytes([d[k], d[k + 1], d[k + 2], d[k + 3]]);
    Some(Zone {
        bias: i(0),
        standard_bias: i(4),
        daylight_bias: i(8),
        standard: Rule::from_bytes(&d[12..28])?,
        daylight: Rule::from_bytes(&d[28..44])?,
        daylight_disabled: disabled,
    })
}

/// The zone programs are told when they ask what the local time is: the
/// rule, the zone's key name as Windows programs know it ("Eastern
/// Standard Time"), and what its two halves are called.
struct Kept {
    zone: Zone,
    key: String,
    standard: String,
    daylight: String,
}

static KEPT: crate::lock::Mutex<Option<Kept>> = crate::lock::Mutex::new(None);

/// Sets the zone programs are told, from Muninn's own setting. Nothing
/// calls it yet: until Muninn has a zone setting of its own, programs
/// are told universal time, on every machine.
#[allow(dead_code)]
pub fn keep(zone: Zone, key: &str, standard: &str, daylight: &str) {
    *crate::thread::hold(&KEPT) = Some(Kept {
        zone, key: String::from(key), standard: String::from(standard), daylight: String::from(daylight),
    });
}

/// The machine's zone written out as Windows' DYNAMIC_TIME_ZONE_INFORMATION
/// (432 bytes) at `to` in the asking program: the bias, each half's name,
/// rule and bias, the key name, and whether daylight time is turned off.
/// 1 when there is one, 0 when none has been set and nothing is written:
/// the program keeps universal time.
pub fn tell(to: u64) -> u64 {
    let mut out = [0u8; 432];
    {
        let kept = crate::thread::hold(&KEPT);
        let Some(k) = kept.as_ref() else { return 0 };
        let name = |out: &mut [u8], at: usize, room: usize, s: &str| {
            for (i, c) in s.encode_utf16().take(room - 1).enumerate() {
                out[at + 2 * i..at + 2 * i + 2].copy_from_slice(&c.to_le_bytes());
            }
        };
        let rule = |out: &mut [u8], at: usize, r: &crate::tzrule::Rule| {
            for (i, w) in [r.year, r.month, r.day_of_week, r.day, r.hour, r.minute].iter().enumerate() {
                out[at + 2 * i..at + 2 * i + 2].copy_from_slice(&w.to_le_bytes());
            }
        };
        out[0..4].copy_from_slice(&k.zone.bias.to_le_bytes());
        name(&mut out, 4, 32, &k.standard);
        rule(&mut out, 68, &k.zone.standard);
        out[84..88].copy_from_slice(&k.zone.standard_bias.to_le_bytes());
        name(&mut out, 88, 32, &k.daylight);
        rule(&mut out, 152, &k.zone.daylight);
        out[168..172].copy_from_slice(&k.zone.daylight_bias.to_le_bytes());
        name(&mut out, 172, 128, &k.key);
        out[428] = k.zone.daylight_disabled as u8;
    }
    if crate::vm::copy_to_user(to, &out) { 1 } else { 0 }
}

/// What the zone settings say: the zone, with a word on where its rule
/// came from, and whether the hardware clock is universal time already.
fn settings(windows: &str, year: i64) -> Result<(Kept, String, bool), String> {
    let system = File::open(&alloc::format!("{}\\System32\\config\\SYSTEM", windows))
        .ok_or_else(|| String::from("no SYSTEM hive on the Windows volume"))?;
    let mut system = Hive::open(system).map_err(|e| alloc::format!("SYSTEM hive not read: {}", e))?;
    let select = system.path("Select").ok_or("SYSTEM has no Select key")?;
    let current = dword(system.value(select, "Current")).ok_or("SYSTEM\\Select has no Current")?;
    let base = alloc::format!("ControlSet{:03}\\Control\\TimeZoneInformation", current);
    let tz = system.path(&base).ok_or_else(|| alloc::format!("SYSTEM has no {}", base))?;
    let universal = dword(system.value(tz, "RealTimeIsUniversal")) == Some(1);
    let name = text(system.value(tz, "TimeZoneKeyName")).ok_or("no TimeZoneKeyName")?;
    let disabled = dword(system.value(tz, "DynamicDaylightTimeDisabled")) == Some(1);
    drop(system);

    let software = File::open(&alloc::format!("{}\\System32\\config\\SOFTWARE", windows))
        .ok_or_else(|| String::from("no SOFTWARE hive on the Windows volume"))?;
    let mut software = Hive::open(software).map_err(|e| alloc::format!("SOFTWARE hive not read: {}", e))?;
    let zone_key = alloc::format!("Microsoft\\Windows NT\\CurrentVersion\\Time Zones\\{}", name);
    let key = software.path(&zone_key).ok_or_else(|| alloc::format!("no zone \"{}\" in SOFTWARE", name))?;
    // The rule for this year, if the zone's rule changed over the years;
    // else the zone's standing rule.
    let dynamic = software
        .path(&alloc::format!("{}\\Dynamic DST", zone_key))
        .and_then(|d| software.value(d, &alloc::format!("{}", year)));
    let (which, data) = match dynamic {
        Some((_, d)) => ("Dynamic DST for this year", d),
        None => ("TZI", software.value(key, "TZI").ok_or("the zone has no TZI")?.1),
    };
    let zone = tzi(&data, disabled).ok_or("the zone's TZI is short")?;
    // What the two halves are called, in plain words beside the names
    // Windows looks up in its own resources.
    let standard = text(software.value(key, "Std")).unwrap_or_else(|| name.clone());
    let daylight = text(software.value(key, "Dlt")).unwrap_or_else(|| name.clone());
    let from = alloc::format!("\"{}\" ({})", name, which);
    Ok((Kept { zone, key: name, standard, daylight }, from, universal))
}

/// Corrects the boot clock to UTC if the Windows volume says it keeps
/// local time. Called once, after the volumes are mounted.
pub fn settle() {
    let Some(local) = crate::clock::at_boot_raw() else {
        crate::serial_println!("  clock: none read at boot - no zone to apply");
        return;
    };
    let windows = "\\Windows";
    let year = crate::clock::year_of(local as i64);
    match settings(windows, year) {
        // The zone read here puts the hardware clock right and is told to
        // nobody: what programs are told is Muninn's own setting (`keep`),
        // and a machine's Windows is not where Muninn's settings come
        // from. Reading it at all is to go the same way - the time from
        // the network, the zone from Muninn's own setting - and until it
        // has, this is what keeps the laptop's clock from being five
        // hours out.
        Ok((_, from, true)) => {
            crate::serial_println!("  clock: read as UTC - RealTimeIsUniversal is set; the zone is {}", from);
        }
        Ok((kept, from, false)) => {
            let bias = bias_at_local(&kept.zone, local as i64);
            crate::clock::shift(bias as i64 * 60);
            crate::serial_println!(
                "  clock: the hardware clock keeps local time - zone {}, {} minutes to UTC; now {} UTC",
                from, bias, crate::clock::text(crate::clock::now().unwrap_or(0)));
        }
        Err(why) => crate::serial_println!("  clock: read as UTC - {}", why),
    }
}
