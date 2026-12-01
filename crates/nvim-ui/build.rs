//! Builds the bundled plugins (`lua/gpui/` at the repository's root), the
//! help file (`doc/`) and the health check's stub (`lua/neovim_gpui/`) into
//! the binary: `$OUT_DIR/plugins.rs` lists each file with its contents, and a
//! hash of them all that names the folder they're unpacked to.

use std::path::{Path, PathBuf};

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(&path, out);
        } else if path.extension().is_some_and(|e| e == "lua" || e == "txt") {
            out.push(path);
        }
    }
}

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let root = manifest.join("../..").canonicalize().unwrap();
    // The plugins, and :help neovim-gpui with the file that lets
    // :checkhealth find the app's check.
    let mut files = Vec::new();
    for dir in ["lua/gpui", "lua/neovim_gpui", "doc"] {
        let dir = root.join(dir);
        println!("cargo:rerun-if-changed={}", dir.display());
        collect(&dir, &mut files);
    }
    files.sort();

    // FNV-1a over each file's path and contents.
    let mut hash: u64 = 0xcbf29ce484222325;
    let mut feed = |bytes: &[u8]| {
        for b in bytes {
            hash ^= u64::from(*b);
            hash = hash.wrapping_mul(0x100000001b3);
        }
    };
    let mut list = String::new();
    for file in &files {
        println!("cargo:rerun-if-changed={}", file.display());
        let rel = file
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        feed(rel.as_bytes());
        feed(&[0]);
        feed(&std::fs::read(file).unwrap());
        feed(&[0]);
        list.push_str(&format!(
            "    ({rel:?}, include_str!({:?})),\n",
            file.display().to_string()
        ));
    }
    let code = format!(
        "/// The bundled plugins' files, by path from the plugin root.\n\
         pub const PLUGINS: &[(&str, &str)] = &[\n{list}];\n\
         /// A hash of [`PLUGINS`], naming the folder they're unpacked to.\n\
         pub const PLUGINS_HASH: &str = \"{hash:016x}\";\n"
    );
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("plugins.rs");
    std::fs::write(out, code).unwrap();
}
