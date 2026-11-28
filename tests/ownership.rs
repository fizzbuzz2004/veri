//! End-to-end ownership tests and the `veri check` pipeline.
//!
//! These tests go through the public API (and the CLI binary) rather than the
//! pass internals, so they also pin the diagnostic codes and messages that
//! users see.

use std::process::Command;

use veri::ownership::{self, codes};
use veri::types::{self, Signatures};

fn check_source(src: &str) -> Vec<veri::Diagnostic> {
    let program = veri::parse_program(src).unwrap_or_else(|d| panic!("parse failed: {d:#?}"));
    let (sigs, sig_diagnostics) = Signatures::collect(&program);
    assert!(sig_diagnostics.is_empty(), "{sig_diagnostics:#?}");
    let mut diagnostics = types::check_calls(&program, &sigs);
    diagnostics.extend(ownership::check(&program, &sigs).diagnostics);
    diagnostics
}

fn codes_of(diagnostics: &[veri::Diagnostic]) -> Vec<&'static str> {
    diagnostics.iter().map(|d| d.code).collect()
}

fn example(name: &str) -> String {
    let path = format!("{}/examples/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("cannot read {path}: {err}"))
}

#[test]
fn all_shipped_examples_pass_ownership() {
    for name in ["spec.veri", "loops.veri", "contracts.veri"] {
        let diagnostics = check_source(&example(name));
        assert!(diagnostics.is_empty(), "{name}: {diagnostics:#?}");
    }
}

#[test]
fn use_after_move_reports_the_second_use_and_the_move() {
    let src = r#"
fn total(a: Array<Int>) -> Int { return a[0]; }

fn main() -> Int {
    let nums = [1, 2, 3];
    let first = total(nums);
    let second = total(nums);
    return first + second;
}
"#;
    let diagnostics = check_source(src);
    assert_eq!(codes_of(&diagnostics), vec![codes::USE_AFTER_MOVE]);

    let diag = &diagnostics[0];
    assert_eq!(diag.position(src), "7:24");
    assert!(diag.message.contains("`nums` is used after it was moved"));
    assert_eq!(diag.secondary.len(), 1);
    assert_eq!(diag.position(src).split(':').next().unwrap(), "7");

    // The rendered report points at real source text.
    let rendered = diag.render(&veri::FileId::new("snippet.veri"), src);
    assert!(rendered.contains("let second = total(nums);"), "{rendered}");
    assert!(rendered.contains("was moved here"), "{rendered}");
}

#[test]
fn a_move_through_a_nested_call_chain_is_rejected() {
    let src = r#"
fn head(a: Array<Int>) -> Int requires len(a) > 0 { return a[0]; }
fn via(a: Array<Int>) -> Int requires len(a) > 0 { return head(a); }

fn main() -> Int {
    let nums = [7, 8];
    let x = via(nums);
    return via(nums) + x;
}
"#;
    let diagnostics = check_source(src);
    assert_eq!(codes_of(&diagnostics), vec![codes::USE_AFTER_MOVE]);
}

#[test]
fn copy_arguments_can_be_reused_freely() {
    let src = r#"
fn twice(x: Int) -> Int { return x * 2; }

fn main() -> Int {
    let n = 5;
    let total = twice(n) + twice(n) + twice(n);
    return total + n;
}
"#;
    assert!(check_source(src).is_empty());
}

#[test]
fn a_moved_value_can_be_rebound_and_used_again() {
    let src = r#"
fn head(a: Array<Int>) -> Int { return a[0]; }

fn main() -> Int {
    let nums = [1, 2];
    let a = head(nums);
    nums = [3, 4];
    return a + head(nums);
}
"#;
    assert!(check_source(src).is_empty());
}

#[test]
fn conditional_moves_are_joined_conservatively() {
    // A move on one path, a read on the other, then a read after the join.
    let src = r#"
fn head(a: Array<Int>) -> Int { return a[0]; }

fn main() -> Int {
    let nums = [1, 2];
    let pick = true;
    if pick {
        let a = head(nums);
    }
    return head(nums);
}
"#;
    let diagnostics = check_source(src);
    assert_eq!(codes_of(&diagnostics), vec![codes::USE_AFTER_MOVE]);
}

#[test]
fn a_branch_that_returns_does_not_block_the_other_path() {
    let src = r#"
fn head(a: Array<Int>) -> Int { return a[0]; }

fn main() -> Int {
    let nums = [1, 2];
    if head(nums) > 0 {
        return head(nums);
    }
    return 0;
}
"#;
    // The condition moves `nums`, so the second read still fails; this pins
    // that conditions are uses too.
    let diagnostics = check_source(src);
    assert_eq!(codes_of(&diagnostics), vec![codes::USE_AFTER_MOVE]);
}

#[test]
fn cli_check_reports_a_move_error_and_fails() {
    let dir = std::env::temp_dir().join(format!("veri-move-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join("moved.veri");
    std::fs::write(
        &path,
        "fn head(a: Array<Int>) -> Int { return a[0]; }\n\
         fn main() -> Int {\n\
             let nums = [1, 2];\n\
             let a = head(nums);\n\
             let b = head(nums);\n\
             return a + b;\n\
         }\n",
    )
    .expect("write source");

    let output = Command::new(env!("CARGO_BIN_EXE_veri"))
        .args(["check", path.to_str().expect("utf-8 path")])
        .output()
        .expect("run veri check");
    let _ = std::fs::remove_dir_all(&dir);

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("E0301"), "{stderr}");
    assert!(stderr.contains("used after it was moved"), "{stderr}");
}

#[test]
fn cli_check_still_succeeds_on_valid_programs() {
    let path = format!("{}/examples/spec.veri", env!("CARGO_MANIFEST_DIR"));
    let output = Command::new(env!("CARGO_BIN_EXE_veri"))
        .args(["check", &path])
        .output()
        .expect("run veri check");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("3 functions"), "{stdout}");
}
