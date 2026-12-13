//! The dependency rule of the architecture principles: dependencies point inward, and no crate
//! depends on a crate it must not know. Read from each crate's manifest, so the rule is checked on
//! every test run.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

/// The sequester crates each crate may depend on in its normal `[dependencies]` section.
fn allowed(crate_name: &str) -> &'static [&'static str] {
    match crate_name {
        // ADR s4fz: the core depends on nothing.
        "sequester" => &[],
        // ADR s4fz: each adapter knows only the core.
        "sequester-process" => &["sequester"],
        "sequester-probe" => &["sequester"],
        "sequester-testkit" => &["sequester"],
        // ADR s4fz: the command composes the adapters; it holds no rule of its own.
        "sequester-cli" => &["sequester", "sequester-probe", "sequester-process"],
        // A stand-in for a product that depends on sequester: its tests do the using.
        "sequester-consumer" => &[],
        other => panic!("crate '{other}' has no dependency rule; add one with its ADR"),
    }
}

fn crates_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

/// The sequester crates named in a manifest's normal dependencies (not dev-dependencies).
fn normal_dependencies(manifest: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut in_normal = false;
    for line in manifest.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            // A dependency for one system is still a dependency.
            in_normal = line == "[dependencies]"
                || (line.starts_with("[target.") && line.ends_with(".dependencies]"));
            continue;
        }
        if in_normal {
            let name = line.split(['=', '.', ' ']).next().unwrap_or("").trim();
            if name.starts_with("sequester") {
                found.insert(name.to_string());
            }
        }
    }
    found
}

#[test]
fn every_crate_depends_only_on_its_allowed_crates() {
    let mut checked = 0;
    for entry in fs::read_dir(crates_dir()).expect("read crates/") {
        let dir = entry.expect("crate directory").path();
        let manifest_path = dir.join("Cargo.toml");
        if !manifest_path.exists() {
            continue;
        }
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        let manifest = fs::read_to_string(&manifest_path).expect("read manifest");
        let expected: BTreeSet<String> = allowed(&name).iter().map(|s| s.to_string()).collect();
        assert_eq!(
            normal_dependencies(&manifest),
            expected,
            "{name} depends on crates its rule does not allow"
        );
        checked += 1;
    }
    assert_eq!(checked, 6, "every crate in crates/ must have a rule");
}

#[test]
fn the_core_depends_on_nothing_at_all() {
    let manifest = fs::read_to_string(crates_dir().join("sequester/Cargo.toml")).unwrap();
    let section = manifest
        .split("[dependencies]")
        .nth(1)
        .expect("a [dependencies] section")
        .split('[')
        .next()
        .unwrap();
    assert!(
        section.trim().is_empty(),
        "the core has dependencies: {section}"
    );
}

/// Whether a source file uses `unsafe` code, as a block, a function or an implementation.
fn uses_unsafe(source: &str) -> bool {
    source
        .lines()
        .map(str::trim_start)
        .filter(|line| !line.starts_with("//"))
        .any(|line| {
            line.contains("unsafe {") || line.contains("unsafe fn") || line.contains("unsafe impl")
        })
}

/// ADR k6dh: only the process adapter has `unsafe` code.
#[test]
fn only_the_process_adapter_has_unsafe_code() {
    for entry in fs::read_dir(crates_dir()).expect("read crates/") {
        let dir = entry.expect("crate directory").path();
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        let Ok(sources) = fs::read_dir(dir.join("src")) else {
            continue;
        };
        for source in sources {
            let path = source.expect("source file").path();
            let text = fs::read_to_string(&path).unwrap_or_default();
            if name != "sequester-process" {
                assert!(!uses_unsafe(&text), "{} has unsafe code", path.display());
            }
        }
    }
}

/// Every library crate warns on a public item without documentation, which clippy with warnings as
/// errors turns into a failure.
#[test]
fn every_library_crate_warns_on_missing_docs() {
    for name in [
        "sequester",
        "sequester-process",
        "sequester-probe",
        "sequester-testkit",
    ] {
        let lib = fs::read_to_string(crates_dir().join(name).join("src/lib.rs")).unwrap();
        assert!(lib.contains("#![warn(missing_docs)]"), "{name}");
    }
}
