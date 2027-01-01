//! The shared memory check (compile/shared_check.rs), run on the model of
//! the card: a thread about to read shared memory past the end writes
//! its record and then makes the access - which the model, like the
//! hardware, refuses - and the record is in memory afterwards, naming
//! the site, the address, the thread and the workgroup. With the check
//! off the code is the plain compile's, byte for byte; with it on,
//! shaders without shared memory are untouched and one with it computes
//! what it did before.

use shader::{
    compile_options, compile_specialized, read_shared_record, shared_limit, Kind, Options, SharedRecord,
    SHARED_CHECK_AT, SHARED_CHECK_BYTES, SHARED_RECORD_MAGIC, SHARED_RECORD_WORDS,
};
use std::collections::BTreeMap;
use std::path::Path;

mod card;
use card::{dispatch, le, words, Card};

static SHAREDCHECK: &[u8] = include_bytes!("glsl/sharedcheck.comp.spv");
static REDUCE: &[u8] = include_bytes!("../../vkcompute/shaders/reduce.comp.spv");

/// The driver's layout for these shaders: push constants at slot 0, set
/// 0 at slot 1 with each storage buffer's sixteen bytes at 16 * binding.
fn bind(set: u32, binding: u32, kind: Kind) -> Option<(u8, u16)> {
    match kind {
        Kind::Push => Some((0, 0)),
        Kind::Storage => Some(((1 + set) as u8, (16 * binding) as u16)),
        _ => None,
    }
}

const CHECKED: Options = Options {
    shared_check: true, bar_bit80: false, shared_plain: false, samples: 0, force_sample_shading: false, passes: 0, hold: false, registers: 0,
};
const BUF: u64 = 0x10_0000_0000;
/// The record buffer, as the driver allocates one per device.
const RECORD: u64 = 0x10_0000_4000;
/// The tag the driver writes beside the buffer's address: its dump number.
const TAG: u32 = 40;

/// Slot 0 as the driver fills it for a grid: the push constants, the
/// group counts at 256, and from `SHARED_CHECK_AT` the record buffer's
/// address and the tag.
fn slot0(push: &[u32], groups: [u32; 3]) -> Vec<u8> {
    let mut w = vec![0u32; (SHARED_CHECK_AT as u32 + SHARED_CHECK_BYTES) as usize / 4];
    w[..push.len()].copy_from_slice(push);
    w[64..67].copy_from_slice(&groups);
    let at = SHARED_CHECK_AT as usize / 4;
    w[at..at + 3].copy_from_slice(&[RECORD as u32, (RECORD >> 32) as u32, TAG]);
    le(&w)
}

fn record(card: &mut Card) -> [u32; SHARED_RECORD_WORDS] {
    core::array::from_fn(|k| card.read(RECORD + 4 * k as u64))
}

/// The opcode of instruction `i` (its low twelve bits).
fn opcode(code: &[u32], i: u32) -> u32 {
    code[4 * i as usize] & 0xfff
}

/// sharedcheck.comp over three workgroups of 16 x 4, each thread reading
/// `s[idx[g]]` where `s[i] = 3 i`: the card afterwards, and whether the
/// model refused an access (and with what message).
fn run_sharedcheck(idx: &[u32; 192]) -> (Card, Vec<u32>, Option<String>) {
    let c = compile_options(&words(SHAREDCHECK), &bind, &[], CHECKED).unwrap();
    let info = c.compute.unwrap();
    assert_eq!((info.local_size, info.shared_bytes), ([16, 4, 1], 256));
    let mut buf = idx.to_vec();
    buf.extend([0u32; 192]);
    let mut card = Card {
        cbs: BTreeMap::from([(0, slot0(&[], [3, 1, 1])), (1, le(&[BUF as u32, (BUF >> 32) as u32, 1536, 0]))]),
        memory: vec![(BUF, le(&buf)), (RECORD, vec![0; 64])],
    };
    // The model's shared memory is as long as the QMD makes it, the
    // check's limit: what the check calls past the end, the model refuses.
    let shared = shared_limit(info.shared_bytes);
    let fault = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        dispatch(&mut card, &c.code, info.local_size, [3, 1, 1], shared);
    }))
    .err()
    .map(|p| p.downcast_ref::<String>().cloned().unwrap_or_default());
    (card, c.code, fault)
}

/// The sites are the shader's two shared accesses in code order - the
/// store, then the load - each at the instruction the table says.
#[test]
fn each_site_is_the_instruction_the_table_names() {
    let c = compile_options(&words(SHAREDCHECK), &bind, &[], CHECKED).unwrap();
    assert_eq!(c.shared_sites.len(), 2);
    assert_eq!(opcode(&c.code, c.shared_sites[0]), 0x988, "site 0 is not the STS");
    assert_eq!(opcode(&c.code, c.shared_sites[1]), 0x984, "site 1 is not the LDS");
    // And the check is there: two guarded STGs and a guarded MEMBAR.SYS
    // before each access - and the shader's own store to `got`, guarded
    // by its bounds check, makes a fifth STG.
    let guarded = |op: u32| (0..c.code.len() as u32 / 4)
        .filter(|&i| opcode(&c.code, i) == op && (c.code[4 * i as usize] >> 12) & 7 != 7).count();
    assert_eq!((guarded(0x986), guarded(0x992)), (2 * 2 + 1, 2));
}

/// Thread 37 of workgroup 2 - x 5, y 2 - reads `s[1000]`: byte 4000 of
/// 256. Its record is in memory when the model refuses the read, the
/// workgroups before it computed what they always did, and they left
/// no record of their own.
#[test]
fn a_thread_past_the_end_leaves_its_record_before_the_fault() {
    let mut idx: [u32; 192] = core::array::from_fn(|g| (g as u32 * 7) % 64);
    idx[2 * 64 + 37] = 1000;
    let (mut card, _, fault) = run_sharedcheck(&idx);
    let fault = fault.expect("the model refused no access");
    assert!(fault.contains("shared memory at 0xfa0"), "refused something else: {fault}");
    let r = read_shared_record(&record(&mut card)).expect("no record");
    assert_eq!(r, SharedRecord {
        site: 1, address: 4000, size: 4, thread: 37, tag: TAG, group: Some([2, 0, 0]), limit: Some(256),
    });
    for g in 0..128u64 {
        assert_eq!(card.read(BUF + 768 + 4 * g), 3 * idx[g as usize], "got[{g}]");
    }
}

/// Every index in range: the grid runs to its end, every thread reads
/// what it should, and the record buffer is untouched.
#[test]
fn threads_in_range_leave_no_record() {
    let idx: [u32; 192] = core::array::from_fn(|g| (g as u32 * 7) % 64);
    let (mut card, _, fault) = run_sharedcheck(&idx);
    assert_eq!(fault, None);
    for g in 0..192u64 {
        assert_eq!(card.read(BUF + 768 + 4 * g), 3 * idx[g as usize], "got[{g}]");
    }
    assert_eq!(record(&mut card), [0; SHARED_RECORD_WORDS]);
}

/// The last word in range is not past it, and the first past it is: the
/// comparison is `address + size > limit`, not off by one either way.
#[test]
fn the_limit_is_exact() {
    let mut idx: [u32; 192] = core::array::from_fn(|g| (g as u32 * 7) % 64);
    idx[5] = 63;
    let (mut card, _, fault) = run_sharedcheck(&idx);
    assert_eq!((fault, record(&mut card)), (None, [0; SHARED_RECORD_WORDS]));
    idx[5] = 64;
    let (mut card, _, fault) = run_sharedcheck(&idx);
    assert!(fault.unwrap().contains("shared memory at 0x100"));
    let r = read_shared_record(&record(&mut card)).unwrap();
    assert_eq!((r.address, r.thread, r.group), (256, 5, Some([0, 0, 0])));
}

/// A record whose second half is another thread's says so: the key in
/// word 7 is words 1, 2 and 4 XORed, and a mismatch leaves the
/// workgroup and limit unknown rather than wrong.
#[test]
fn a_record_from_two_threads_is_not_read_as_one() {
    let mut w = [SHARED_RECORD_MAGIC | 3, 0x1234, (9 << 16) | 8, 7, (1 << 16) | 2, 4, 512, 0];
    w[7] = w[1] ^ w[2] ^ w[4];
    let r = read_shared_record(&w).unwrap();
    assert_eq!((r.site, r.address, r.size, r.thread, r.tag), (3, 0x1234, 8, 9, 7));
    assert_eq!((r.group, r.limit), (Some([2, 1, 4]), Some(512)));
    w[4] = 5; // another thread's workgroup
    let r = read_shared_record(&w).unwrap();
    assert_eq!((r.group, r.limit), (None, None));
    assert_eq!(read_shared_record(&[0; SHARED_RECORD_WORDS]), None);
}

/// VKCOMPUTE's reduction - shared memory in a loop under a branch, a
/// barrier a level - checked: the same answers as unchecked, and no
/// record.
#[test]
fn the_reduction_computes_the_same_checked() {
    const SRC: u64 = 0x10_0000_0000;
    const DST: u64 = 0x10_0000_1000;
    let c = compile_options(&words(REDUCE), &bind, &[], CHECKED).unwrap();
    let info = c.compute.unwrap();
    assert!(!c.shared_sites.is_empty());
    let set = le(&[SRC as u32, (SRC >> 32) as u32, 1024, 0, DST as u32, (DST >> 32) as u32, 64, 0]);
    let mut src = vec![0xdead_beefu32; 512];
    for (i, w) in src.iter_mut().enumerate().take(256) {
        *w = i as u32 + 1;
    }
    let mut dst = vec![0xdead_beefu32; 512];
    dst[..16].fill(0);
    let mut card = Card {
        cbs: BTreeMap::from([(0, slot0(&[3, 256], [4, 1, 1])), (1, set)]),
        memory: vec![(SRC, le(&src)), (DST, le(&dst)), (RECORD, vec![0; 64])],
    };
    dispatch(&mut card, &c.code, info.local_size, [4, 1, 1], shared_limit(info.shared_bytes));
    let got: Vec<u32> = (0..8).map(|k| card.read(DST + 4 * k)).collect();
    let sums: Vec<u32> = (0..4).map(|g| 3 * (64 * 64 * g + 2080)).collect();
    assert_eq!(got, [32896, 4, 256, 0, sums[0], sums[1], sums[2], sums[3]]);
    assert_eq!(record(&mut card), [0; SHARED_RECORD_WORDS]);
}

/// Any binding, as tests/corpus.rs binds a module with no layout.
fn any_binding(set: u32, binding: u32, kind: Kind) -> Option<(u8, u16)> {
    match kind {
        Kind::Texture => Some(((1 + set) as u8, (4 * binding) as u16)),
        Kind::Uniform => Some(((5 + binding) as u8, 0)),
        Kind::Push => Some((0, 0)),
        Kind::Storage | Kind::UniformMemory => Some(((1 + set) as u8, (16 * binding) as u16)),
        Kind::DynamicOffset => None,
    }
}

/// Off, the check changes nothing: every module here - the GLSL tests,
/// the corpus, the VK test programs' shaders - compiles to the plain
/// compile's code, byte for byte. On, it changes only compute shaders
/// with shared memory: everything else is the same bytes with no sites.
#[test]
fn off_the_code_is_the_plain_compile() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dirs = ["tests/glsl", "tests/corpus", "../vkcompute/shaders", "../vksync/shaders", "../vktex/shaders",
                "../vklayer/shaders", "../vkblend/shaders", "../vkpress/shaders", "../vkmsaa/shaders",
                "../vkatlas/shaders"];
    let (mut compared, mut checked) = (0, 0);
    for d in dirs {
        let mut names: Vec<_> = std::fs::read_dir(root.join(d)).unwrap().map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "spv")).collect();
        names.sort();
        for p in names {
            let w = words(&std::fs::read(&p).unwrap());
            let Ok(plain) = compile_specialized(&w, &any_binding, &[]) else { continue };
            let off = compile_options(&w, &any_binding, &[], Options::default()).unwrap();
            assert_eq!(off.code, plain.code, "{}: the check off changed the code", p.display());
            assert!(off.shared_sites.is_empty());
            let on = compile_options(&w, &any_binding, &[], CHECKED)
                .unwrap_or_else(|e| panic!("{}: the check on does not compile: {e}", p.display()));
            let shared = plain.compute.is_some_and(|i| i.shared_bytes > 0);
            if shared {
                assert_ne!(on.code, plain.code, "{}: shared memory and no check", p.display());
                assert!(!on.shared_sites.is_empty());
                checked += 1;
            } else {
                assert_eq!(on.code, plain.code, "{}: no shared memory, and the check changed the code", p.display());
                assert!(on.shared_sites.is_empty());
            }
            compared += 1;
        }
    }
    assert!(compared >= 80 && checked >= 3, "{compared} modules compared, {checked} checked");
}
