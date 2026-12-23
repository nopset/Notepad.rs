//! Writes the notices of the libraries that are in the program, which go with it.
//! cargo run --example licenses > target/THIRD-PARTY.txt

use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    process::Command,
};

const TARGET: &str = "x86_64-pc-windows-msvc";

fn cargo(arguments: &[&str]) -> String {
    let done = Command::new(env!("CARGO"))
        .args(arguments)
        .output()
        .expect("cargo runs");
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
    String::from_utf8(done.stdout).unwrap()
}

/// The texts of a library, without the one of Apache when there is another to choose.
fn texts(folder: &Path) -> Vec<String> {
    let mut files: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .flatten()
        .map(|file| file.path())
        .collect();
    files.sort();
    let name = |file: &Path| file.file_name().unwrap().to_string_lossy().to_uppercase();
    files.retain(|file| {
        let name = name(file);
        file.is_file()
            && ["LICENSE", "LICENCE", "COPYING", "COPYRIGHT", "UNLICENSE"]
                .iter()
                .any(|start| name.starts_with(start))
    });
    if files.iter().any(|file| name(file).contains("MIT")) {
        files.retain(|file| !name(file).contains("APACHE") && !name(file).contains("UNLICENSE"));
    }
    let read = files.iter().map(|file| fs::read_to_string(file).unwrap());
    read.map(|text| text.replace("\r\n", "\n").trim().to_owned()).collect()
}

fn main() {
    let tree = cargo(&[
        "tree",
        "-e",
        "normal,no-proc-macro",
        "--target",
        TARGET,
        "--prefix",
        "none",
        "-f",
        "{p}",
    ]);
    let used: BTreeSet<(&str, &str)> = tree
        .lines()
        .filter_map(|line| line.split_once(" v"))
        .map(|(name, rest)| (name, rest.split(' ').next().unwrap()))
        .collect();
    let all: Value = serde_json::from_str(&cargo(&["metadata", "--format-version", "1"])).unwrap();
    let mut notices: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for library in all["packages"].as_array().unwrap() {
        let part = |name: &str| library[name].as_str().unwrap_or_default();
        if part("name") == env!("CARGO_PKG_NAME") || !used.contains(&(part("name"), part("version"))) {
            continue;
        }
        let title = format!("{} {} ({})", part("name"), part("version"), part("license"));
        let texts = texts(Path::new(part("manifest_path")).parent().unwrap());
        assert!(!texts.is_empty(), "{title} has no text of its license");
        notices.entry(texts.join("\n\n")).or_default().push(title);
    }
    println!("notepad.rs contains the libraries below, and the standard library of Rust");
    println!("(MIT OR Apache-2.0, The Rust Project Contributors).");
    for (text, titles) in notices {
        println!("\n{}\n{}\n\n{text}", "=".repeat(80), titles.join("\n"));
    }
}
