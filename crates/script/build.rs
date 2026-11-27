//! The engine's identity: a hash of the vendored zapcode's source (any
//! patch changes it), so a run knows whether its engine is the one it started on.

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            files(&p, out);
        } else {
            out.push(p);
        }
    }
}

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor/zapcode-core");
    let mut all = vec![root.join("Cargo.toml")];
    files(&root.join("src"), &mut all);
    all.sort();
    let mut h = Sha256::new();
    for p in &all {
        h.update(p.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/").as_bytes());
        h.update(std::fs::read(p).unwrap());
    }
    let hex: String = h.finalize().iter().take(6).map(|b| format!("{b:02x}")).collect();
    println!("cargo:rustc-env=SUBNET_ZAPCODE_ENGINE=zapcode-{hex}");
    println!("cargo:rerun-if-changed={}", root.display());
}
