//! The documentation rules, checked on every test run: the main README is short and links every
//! component's README, every component has one, and the golden path of the main README is run for
//! real, so it cannot go stale unseen.

use std::fs;
use std::path::{Path, PathBuf};

/// The most lines the main README may have. Organisation ADR product-standards-and-cryptography
/// sets the limit.
const MAX_MAIN_README_LINES: usize = 100;

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn main_readme() -> String {
    fs::read_to_string(repository().join("README.md")).expect("the main README")
}

#[test]
fn the_main_readme_is_short() {
    let lines = main_readme().lines().count();
    assert!(
        lines <= MAX_MAIN_README_LINES,
        "the main README has {lines} lines; move detail to the README of the component that owns it"
    );
}

#[test]
fn every_component_has_a_readme_that_the_main_readme_links() {
    let main = main_readme();
    let mut names: Vec<String> = fs::read_dir(repository().join("crates"))
        .expect("read crates/")
        .filter_map(Result::ok)
        .filter(|entry| entry.path().join("Cargo.toml").exists())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names.len(), 6, "found {names:?}");
    for name in names {
        let readme = repository().join("crates").join(&name).join("README.md");
        let text = fs::read_to_string(&readme)
            .unwrap_or_else(|_| panic!("component {name} has no README.md"));
        assert!(
            text.trim().len() > 100,
            "the README of {name} is hardly written"
        );
        assert!(
            main.contains("(crates/)"),
            "the main README does not link the crates/ folder"
        );
    }
}

/// The text of the first `sh` block under the heading "Golden path". Only the Unix test runs it.
#[cfg(unix)]
fn golden_path() -> String {
    let readme = main_readme();
    let after_heading = readme.split("### Use").nth(1).expect("a 'Use' heading");
    let block = after_heading
        .split("```sh\n")
        .nth(1)
        .expect("an sh block under the heading");
    block
        .split("\n```")
        .next()
        .expect("the end of the block")
        .to_string()
}

#[cfg(unix)]
#[test]
fn the_golden_path_of_the_main_readme_runs() {
    use std::process::{Command, Stdio};

    // `poet-proc` is on the PATH, as the README's Install section makes it.
    let binary = Path::new(env!("CARGO_BIN_EXE_poet-proc"));
    let path = format!(
        "{}:{}",
        binary.parent().unwrap().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let output = Command::new("sh")
        .args(["-ec", &golden_path()])
        .env("PATH", &path)
        .stdin(Stdio::null())
        .output()
        .expect("run sh");
    let (out, err) = (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    );
    assert!(
        output.status.success(),
        "the golden path failed:\n{out}\n{err}"
    );
    assert!(
        out.contains("hello"),
        "the program's output is shown:\n{out}"
    );
    assert!(
        err.contains("poet-proc: exit code 0"),
        "the report is shown:\n{err}"
    );
    assert!(
        out.contains("\"timed_out\": true"),
        "the limit stopped the program:\n{out}"
    );
}
