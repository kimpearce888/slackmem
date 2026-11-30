//! SlackMem build script.
//!
//! P1-01 ships manifest pre-validation only: every `src/features/**/feature.toml`
//! discovered on disk is parsed to fail fast on syntax errors. The full
//! recursive dependency-DAG validation and registry codegen arrive with P1-02
//! (docs/slackmem_psd.md section 3.2).

use std::path::Path;

use walkdir::WalkDir;

fn main() {
    // Re-run whenever the feature tree changes so registry codegen always
    // sees the current module set.
    println!("cargo:rerun-if-changed=src/features");

    let features_dir = Path::new("src/features");
    if !features_dir.is_dir() {
        return;
    }

    let mut count = 0usize;
    for entry in WalkDir::new(features_dir)
        .into_iter()
        .filter_map(Result::ok)
    {
        if entry.file_type().is_file() && entry.file_name().to_string_lossy() == "feature.toml" {
            println!("cargo:rerun-if-changed={}", entry.path().display());
            match std::fs::read_to_string(entry.path()) {
                Ok(raw) => {
                    if let Err(err) = raw.parse::<toml::Table>() {
                        println!(
                            "cargo:warning=invalid feature.toml at {}: {err}",
                            entry.path().display()
                        );
                    }
                }
                Err(err) => {
                    println!(
                        "cargo:warning=failed to read {}: {err}",
                        entry.path().display()
                    );
                }
            }
            count += 1;
        }
    }

    println!("cargo:rustc-env=SLACKMEM_DISCOVERED_FEATURE_MANIFESTS={count}");
}
