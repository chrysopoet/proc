//! The process-tree footprint of a command (ADR execution-and-measurement): on macOS, the largest
//! sampled footprint of
//! the command's process and of every process below it by parent id. Real processes only.

#[cfg(target_os = "macos")]
use std::time::Duration;

use poet_proc::{Program, Start};
use poet_proc_process::System;

/// A `sh` that starts a `perl` holding 200 MiB, and waits for it, so the memory is in a process
/// below the command and not in the command's own process.
#[cfg(target_os = "macos")]
fn holding_below_the_command() -> Start {
    Start::new("sh").args(["-c", r#"perl -e '$x = "a" x (200 << 20); sleep 2'; true"#])
}

#[cfg(target_os = "macos")]
#[test]
fn the_tree_footprint_includes_a_process_below_the_command() {
    let execution = System::default()
        .execute(&holding_below_the_command(), None)
        .unwrap();
    let tree = execution
        .tree_peak_footprint
        .expect("macOS reads a tree footprint");
    assert!(
        tree >= 180 << 20,
        "{tree} bytes for a 200 MiB string below the command"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn a_command_with_nothing_below_it_has_a_small_tree() {
    let execution = System::default()
        .execute(&Start::new("sh").args(["-c", "printf ok"]), None)
        .unwrap();
    let tree = execution
        .tree_peak_footprint
        .expect("macOS reads a tree footprint");
    assert!(
        tree > 0 && tree < 64 << 20,
        "{tree} bytes for a shell alone"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn the_tree_is_sampled_while_the_command_runs_and_not_after() {
    // The `perl` ends after 2 s, so the tree is read while the command waits for it: the sum is
    // taken in the poll, not once at the end, when the `perl` would be gone.
    let execution = System::default()
        .execute(&holding_below_the_command(), Some(Duration::from_secs(20)))
        .unwrap();
    assert!(execution
        .tree_peak_footprint
        .is_some_and(|bytes| bytes >= 180 << 20));
}

#[cfg(not(target_os = "macos"))]
#[test]
fn there_is_no_tree_footprint_off_macos() {
    let execution = System::default()
        .execute(&Start::new("sh").args(["-c", "printf ok"]), None)
        .unwrap();
    assert_eq!(execution.tree_peak_footprint, None);
}
