//! Every SPIR-V module found in a directory named by SPV_DIR, compiled,
//! with what stops each one. For DXVK's own built-in shaders, pulled out
//! of its DLLs: the list of what the compiler still lacks. Ignored by
//! default because the directory is not part of the repository.

use shader::{compile_with, Kind};

fn any_binding(set: u32, binding: u32, kind: Kind) -> Option<(u8, u16)> {
    match kind {
        Kind::Texture => Some(((1 + set) as u8, (4 * binding) as u16)),
        Kind::Uniform => Some(((5 + binding) as u8, 0)),
        Kind::Push => Some((0, 0)),
    }
}

#[test]
#[ignore]
fn every_extracted_module() {
    let Ok(dir) = std::env::var("SPV_DIR") else { return };
    let mut names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
    names.sort();
    let (mut ok, mut bad) = (0, 0);
    for p in names {
        let b = std::fs::read(&p).unwrap();
        let w: Vec<u32> = b.chunks(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        let name = p.file_name().unwrap().to_string_lossy().to_string();
        match std::panic::catch_unwind(|| compile_with(&w, &any_binding)) {
            Ok(Ok(c)) => { ok += 1; println!("ok    {name}: {} instructions", c.code.len() / 4) }
            Ok(Err(e)) => { bad += 1; println!("FAIL  {name}: {e:?}") }
            Err(_) => { bad += 1; println!("PANIC {name}") }
        }
    }
    println!("{ok} compiled, {bad} did not");
}
