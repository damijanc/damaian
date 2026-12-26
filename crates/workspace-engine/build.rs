//! Packs `popular_skills/` into the engine (spec 121 §5.1).
//!
//! The file list is generated from the folder, so a file added to a package
//! cannot be left out of the build by forgetting to name it somewhere.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::{env, fs};

fn main() {
    let root =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("set by cargo")).join("popular_skills");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", root.display());

    let mut table = String::from("static SHIPPED_FILES: &[(&str, &[ShippedFile])] = &[\n");
    for package in sorted_entries(&root) {
        if !package.is_dir() {
            continue;
        }
        let mut files = Vec::new();
        collect_files(&package, &mut files);
        let _ = writeln!(table, "    ({:?}, &[", file_name(&package));
        for file in files {
            let relative = file.strip_prefix(&package).expect("inside the package");
            let _ = writeln!(
                table,
                "        ShippedFile {{ path: {:?}, bytes: include_bytes!({:?}) }},",
                relative.to_str().expect("a UTF-8 path"),
                file.to_str().expect("a UTF-8 path"),
            );
        }
        table.push_str("    ]),\n");
    }
    table.push_str("];\n");

    let out = PathBuf::from(env::var("OUT_DIR").expect("set by cargo"));
    fs::write(out.join("popular_skills.rs"), table).expect("the output folder is writable");
}

fn collect_files(folder: &Path, files: &mut Vec<PathBuf>) {
    for path in sorted_entries(folder) {
        if path.is_dir() {
            collect_files(&path, files);
        } else {
            files.push(path);
        }
    }
}

/// Hidden entries are left out: Finder's `.DS_Store` on a developer's Mac must
/// not change what ships.
fn sorted_entries(folder: &Path) -> Vec<PathBuf> {
    let mut entries: Vec<PathBuf> = fs::read_dir(folder)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", folder.display()))
        .map(|entry| entry.expect("a readable entry").path())
        .filter(|path| !file_name(path).starts_with('.'))
        .collect();
    entries.sort();
    entries
}

fn file_name(path: &Path) -> &str {
    path.file_name()
        .and_then(|name| name.to_str())
        .expect("a UTF-8 file name")
}
