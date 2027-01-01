//! Shaders the driver compiled on the card, run through the compiler on
//! the build machine against the layouts they were compiled with: the
//! SPIR-V and the layout line pulled from boot logs (`vulkan: dump N` -
//! userland/vulkan pipeline.rs), each `<name>.spv` with a `<name>.layout`
//! beside it holding the line after "layout:"; and DXVK's own built-in
//! shaders, extracted from its DLLs, with no layout - bound as
//! tests/extracted.rs binds them.
//!
//! What is here is only what may be: DXVK's built-in shaders (zlib, see
//! tests/corpus/README) and shaders this project wrote (its VK test
//! programs). A game's shaders stay out of the repository: with
//! SHADER_CORPUS naming a directory laid out the same way, the ignored
//! test runs those too.

use shader::{compile_specialized, Kind};
use std::path::Path;

/// A layout as the driver's dump line says it: each binding's (set,
/// binding, descriptor type, count, byte offset), each uniform buffer's
/// (set, binding, first buffer slot index, count), each dynamic
/// buffer's (set, binding, first word, count), the specialization
/// constants.
#[derive(Default)]
struct Layout {
    slots: Vec<(u32, u32, u32, u32, u32)>,
    uniform: Vec<(u32, u32, usize, u32)>,
    dynamic: Vec<(u32, u32, usize, u32)>,
    spec: Vec<(u32, u64)>,
}

fn parse(line: &str) -> Layout {
    let mut l = Layout::default();
    let mut parts = line.split('|');
    for t in parts.next().unwrap_or("").split_whitespace() {
        // s.b:kindxcount@offset
        let (sb, rest) = t.split_once(':').unwrap();
        let (s, b) = sb.split_once('.').unwrap();
        let (kc, off) = rest.split_once('@').unwrap();
        let (k, c) = kc.split_once('x').unwrap();
        l.slots.push((s.parse().unwrap(), b.parse().unwrap(), k.parse().unwrap(), c.parse().unwrap(), off.parse().unwrap()));
    }
    let list = |p: Option<&str>, word: &str| -> Vec<(u32, u32, usize, u32)> {
        p.unwrap_or("").trim().trim_start_matches(word).split_whitespace().map(|t| {
            // s.b->first+count
            let (sb, fc) = t.split_once("->").unwrap();
            let (s, b) = sb.split_once('.').unwrap();
            let (f, c) = fc.split_once('+').unwrap();
            (s.parse().unwrap(), b.parse().unwrap(), f.parse().unwrap(), c.parse().unwrap())
        }).collect()
    };
    l.uniform = list(parts.next(), "uniform");
    l.dynamic = list(parts.next(), "dynamic");
    l.spec = parts.next().unwrap_or("").trim().trim_start_matches("spec").split_whitespace().map(|t| {
        let (id, v) = t.split_once('=').unwrap();
        (id.parse().unwrap(), u64::from_str_radix(v.trim_start_matches("0x"), 16).unwrap())
    }).collect();
    l
}

/// The driver's binding callback (pipeline.rs compile_full) for a layout:
/// texture words and buffer descriptors in their set's constant buffer
/// (slot 1 + set), uniform buffers in slots 5 to 15 (5 to 7 for a grid)
/// or else read by address, dynamic offsets at 272 in slot 0.
fn bind_for<'a>(l: &'a Layout, compute: bool) -> impl Fn(u32, u32, Kind) -> Option<(u8, u16)> + 'a {
    move |set, binding, kind| {
        let slot = l.slots.iter().find(|s| s.0 == set && s.1 == binding);
        let texture_word = |k: u32| matches!(k, 0..=5);
        match kind {
            Kind::Push => Some((0, 0)),
            Kind::Texture => slot.filter(|s| texture_word(s.2) && set < 4).map(|s| ((1 + set) as u8, s.4 as u16)),
            Kind::Storage => slot.filter(|s| matches!(s.2, 7 | 9) && set < 4).map(|s| ((1 + set) as u8, s.4 as u16)),
            Kind::UniformMemory => slot.filter(|s| matches!(s.2, 6 | 8) && set < 4).map(|s| ((1 + set) as u8, s.4 as u16)),
            Kind::DynamicOffset => l.dynamic.iter().find(|d| d.0 == set && d.1 == binding).map(|d| (0, (272 + 4 * d.2) as u16)),
            Kind::Uniform => {
                if let Some(s) = slot.filter(|s| s.2 == 1_000_138_000) {
                    return (set < 4).then_some(((1 + set) as u8, s.4 as u16));
                }
                let b = l.uniform.iter().find(|b| b.0 == set && b.1 == binding)?;
                let slots = if compute { 3 } else { 11 };
                (b.2 + b.3 as usize <= slots).then_some(((5 + b.2) as u8, 0))
            }
        }
    }
}

/// Any binding found where tests/extracted.rs looks: for shaders with no
/// recorded layout.
fn any_binding(set: u32, binding: u32, kind: Kind) -> Option<(u8, u16)> {
    match kind {
        Kind::Texture => Some(((1 + set) as u8, (4 * binding) as u16)),
        Kind::Uniform => Some(((5 + binding) as u8, 0)),
        Kind::Push => Some((0, 0)),
        Kind::Storage | Kind::UniformMemory => Some(((1 + set) as u8, (16 * binding) as u16)),
        Kind::DynamicOffset => None,
    }
}

/// Whether a module's entry point is a compute shader (OpEntryPoint's
/// execution model 5).
fn is_compute(w: &[u32]) -> bool {
    let mut at = 5;
    while at < w.len() {
        let (n, op) = ((w[at] >> 16) as usize, w[at] & 0xffff);
        if op == 15 {
            return w[at + 1] == 5;
        }
        at += n.max(1);
    }
    false
}

/// Every module in `dir`: what each compiled to, or why not.
fn run(dir: &Path) -> Vec<(String, Result<usize, String>)> {
    let mut names: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "spv")).collect();
    names.sort();
    let mut out = Vec::new();
    for p in names {
        let b = std::fs::read(&p).unwrap();
        let w: Vec<u32> = b.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        let name = p.file_stem().unwrap().to_string_lossy().to_string();
        let layout = std::fs::read_to_string(p.with_extension("layout")).ok().map(|s| parse(s.trim()));
        let r = std::panic::catch_unwind(|| match &layout {
            Some(l) => compile_specialized(&w, &bind_for(l, is_compute(&w)), &l.spec),
            None => compile_specialized(&w, &any_binding, &[]),
        });
        // And the registers it was given, against the lives they were
        // given for (compile/check.rs).
        let registers = match &layout {
            Some(l) => shader::allocation_checked(&w, &bind_for(l, is_compute(&w)), &l.spec, Default::default()),
            None => shader::allocation_checked(&w, &any_binding, &[], Default::default()),
        };
        out.push((name, match r {
            Ok(Ok(c)) => match highest_written(&c.code) {
                Some(r) if c.registers < r as u32 + 3 => Err(format!(
                    "writes R{r} under a register count of {} - the card would stop it, register out of range", c.registers)),
                _ => registers.map(|()| c.code.len() / 4),
            },
            Ok(Err(e)) => Err(e),
            Err(_) => Err("PANIC".into()),
        }));
    }
    out
}

/// The highest register the code writes: each instruction's destination
/// field (bits 23:16), RZ aside, skipping what has no register there -
/// control flow, barriers, stores and reductions, whose bits there are
/// other fields or nothing. On Volta and later the SM stops a warp that
/// touches a register past its count less the two it keeps.
fn highest_written(code: &[u32]) -> Option<u8> {
    code.chunks(4).filter_map(|w| {
        let opcode = w[0] & 0xfff;
        let dst = ((w[0] >> 16) & 0xff) as u8;
        let no_destination = matches!(opcode,
            0x947 | 0x94d | 0x945 | 0x941 | 0x942 | 0x355 | 0x918 | 0x992 | 0x98f | 0xb1d
            | 0x385 | 0x386 | 0x387 | 0x388 | 0x98e);
        (!no_destination && dst != 255).then_some(dst)
    }).max()
}

fn report(results: &[(String, Result<usize, String>)]) -> usize {
    let mut bad = 0;
    for (name, r) in results {
        match r {
            Ok(n) => println!("ok    {name}: {n} instructions"),
            Err(e) => { bad += 1; println!("FAIL  {name}: {e}") }
        }
    }
    println!("{} compiled, {bad} did not", results.len() - bad);
    bad
}

/// Modules of the corpus the compiler refuses, why, and why that is
/// not a gap a program reaches here: each must fail with that reason (so
/// a change that makes one compile, or fail differently, is seen).
const REFUSED: &[(&str, &str, &str)] = &[
    // DXVK's compute mip generator (dxvk_mipgen): DXVK only uses it with
    // shaderFloat16 and shaderSubgroupUniformControlFlow, which the
    // driver does not report.
    ("dxvk-builtin-d3d11.dll_00645300_17192", "module-level opcode 39",
     "DXVK's compute mipgen needs shaderFloat16, not reported"),
    ("dxvk-builtin-dxgi.dll_004b7a00_17192", "module-level opcode 39",
     "the same shader in dxgi.dll"),
];

#[test]
fn every_shader_in_the_corpus_compiles() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let results = run(&dir);
    assert!(results.len() >= 30, "the corpus is {} modules", results.len());
    report(&results);
    for (name, r) in &results {
        match (REFUSED.iter().find(|x| x.0 == name), r) {
            (None, Err(e)) => panic!("{name} does not compile: {e}"),
            (Some((_, why, _)), Err(e)) => assert!(e.contains(why), "{name} now fails differently: {e}"),
            (Some(_), Ok(_)) => panic!("{name} compiles now - take it off REFUSED"),
            (None, Ok(_)) => {}
        }
    }
}

/// The corpus run on the build machine with and without relief
/// (compile/relieve.rs, compile/run.rs): threads with made-up worlds
/// must do the same either way. Few of these modules hold enough for
/// relief to touch them; the private corpus' do
/// (`relief_changes_nothing_a_private_corpus_does`).
#[test]
fn relief_changes_nothing_the_corpus_does() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let mut names: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "spv")).collect();
    names.sort();
    let mut compared = 0;
    for p in names {
        let b = std::fs::read(&p).unwrap();
        let w: Vec<u32> = b.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        let layout = std::fs::read_to_string(p.with_extension("layout")).ok().map(|s| parse(s.trim()));
        let r = match &layout {
            Some(l) => shader::relief_agrees(&w, &bind_for(l, is_compute(&w)), &l.spec, Default::default(), 16, 2000),
            None => shader::relief_agrees(&w, &any_binding, &[], Default::default(), 16, 2000),
        };
        let name = p.file_stem().unwrap().to_string_lossy().to_string();
        match (REFUSED.iter().any(|x| x.0 == name), r) {
            (true, _) => {}
            (false, Ok(_)) => compared += 1,
            (false, Err(e)) => panic!("{name} does something else with relief: {e}"),
        }
    }
    assert!(compared >= 30, "{compared} modules compared");
}

#[test]
#[ignore]
fn every_shader_in_a_private_corpus_compiles() {
    let Ok(dir) = std::env::var("SHADER_CORPUS") else { return };
    let results = run(Path::new(&dir));
    assert_eq!(report(&results), 0, "modules of {dir} that do not compile");
}

/// How many registers each module of a private corpus is given, the most
/// first: a count for looking at, not a check. The card runs fewer
/// threads at once the more registers each has, so a compute shader with
/// a hundred and fifty is slow whatever it does.
#[test]
#[ignore]
fn the_registers_a_private_corpus_takes() {
    let Ok(dir) = std::env::var("SHADER_CORPUS") else { return };
    let mut names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "spv")).collect();
    names.sort();
    let mut rows = Vec::new();
    for p in names {
        let b = std::fs::read(&p).unwrap();
        let w: Vec<u32> = b.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        let layout = std::fs::read_to_string(p.with_extension("layout")).ok().map(|s| parse(s.trim()));
        let r = std::panic::catch_unwind(|| match &layout {
            Some(l) => compile_specialized(&w, &bind_for(l, is_compute(&w)), &l.spec),
            None => compile_specialized(&w, &any_binding, &[]),
        });
        if let Ok(Ok(c)) = r {
            rows.push((c.registers, c.code.len() / 4, is_compute(&w), p.file_stem().unwrap().to_string_lossy().to_string()));
        }
    }
    rows.sort_by(|a, b| b.cmp(a));
    // The forty heaviest, or as many as SHADER_ROWS says.
    let shown = std::env::var("SHADER_ROWS").ok().and_then(|n| n.parse().ok()).unwrap_or(40);
    for (registers, instructions, compute, name) in rows.iter().take(shown) {
        println!("{registers:4} registers  {instructions:6} instructions  {}  {name}", if *compute { "compute" } else { "       " });
    }
    let over = |n: u32| rows.iter().filter(|r| r.0 > n).count();
    println!("{} modules; over 32 registers: {}, over 64: {}, over 128: {}", rows.len(), over(32), over(64), over(128));
}

/// What holds the registers of one module of a private corpus
/// (SHADER_MODULE, its file name without the extension): where the most
/// values are alive at once and what they are.
#[test]
#[ignore]
fn what_a_module_holds() {
    let (Ok(dir), Ok(name)) = (std::env::var("SHADER_CORPUS"), std::env::var("SHADER_MODULE")) else { return };
    let p = Path::new(&dir).join(format!("{name}.spv"));
    let b = std::fs::read(&p).unwrap();
    let w: Vec<u32> = b.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    let layout = std::fs::read_to_string(p.with_extension("layout")).ok().map(|s| parse(s.trim()));
    let listing = std::env::var("SHADER_LISTING").is_ok();
    let r = match &layout {
        Some(l) => shader::pressure(&w, &bind_for(l, is_compute(&w)), &l.spec, Default::default(), listing),
        None => shader::pressure(&w, &any_binding, &[], Default::default(), listing),
    };
    println!("{}", r.unwrap());
}

/// Every module of a private corpus run on the build machine with and
/// without relief (compile/relieve.rs, compile/run.rs): threads with
/// made-up worlds must do the same either way. Says, for the modules
/// relief changed, how much of what it made the threads ran.
#[test]
#[ignore]
fn relief_changes_nothing_a_private_corpus_does() {
    let Ok(dir) = std::env::var("SHADER_CORPUS") else { return };
    let threads = std::env::var("SHADER_THREADS").ok().and_then(|n| n.parse().ok()).unwrap_or(48);
    let mut names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "spv")).collect();
    names.sort();
    let (mut changed, mut again, mut again_run, mut wrong) = (0, 0, 0, 0);
    for p in names {
        let b = std::fs::read(&p).unwrap();
        let w: Vec<u32> = b.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        let layout = std::fs::read_to_string(p.with_extension("layout")).ok().map(|s| parse(s.trim()));
        let r = match &layout {
            Some(l) => shader::relief_agrees(&w, &bind_for(l, is_compute(&w)), &l.spec, Default::default(), threads, 6000),
            None => shader::relief_agrees(&w, &any_binding, &[], Default::default(), threads, 6000),
        };
        let name = p.file_stem().unwrap().to_string_lossy().to_string();
        match r {
            Ok(a) if a.again > 0 => {
                println!("{name}: {} operations, {} with relief; {} made again, {} of them run; {} things done, {} of {threads} threads to the end",
                         a.held, a.relieved, a.again, a.again_run, a.effects, a.ended);
                changed += 1;
                again += a.again;
                again_run += a.again_run;
            }
            Ok(_) => {}
            Err(e) => {
                println!("WRONG {name}: {e}");
                wrong += 1;
            }
        }
    }
    println!("{changed} modules changed by relief; {again} operations made again, {again_run} of them run by some thread");
    assert_eq!(wrong, 0, "modules that do something else with relief");
}
