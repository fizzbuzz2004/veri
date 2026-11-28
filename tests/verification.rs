//! End-to-end verification tests and the `veri check` pipeline.
//!
//! These go through the public API and the CLI binary, so they also pin the
//! diagnostic codes and the counterexample text that users see.

use std::process::Command;

use veri::types::{self, Signatures};
use veri::verifier::{self, codes, VerifyReport};

/// Runs the whole `check` pipeline on `src` and returns the verification
/// report, asserting that earlier passes are clean so a failure points at the
/// verifier rather than at syntax or ownership.
fn verify_source(src: &str) -> VerifyReport {
    let program = veri::parse_program(src).unwrap_or_else(|d| panic!("parse failed: {d:#?}"));
    let (sigs, sig_diagnostics) = Signatures::collect(&program);
    assert!(sig_diagnostics.is_empty(), "{sig_diagnostics:#?}");

    let mut earlier = types::check_calls(&program, &sigs);
    earlier.extend(veri::ownership::check(&program, &sigs).diagnostics);
    assert!(earlier.is_empty(), "earlier passes reported: {earlier:#?}");

    verifier::verify(&program, &sigs)
}

fn codes_of(report: &VerifyReport) -> Vec<&'static str> {
    report.codes()
}

fn counterexample_of(report: &VerifyReport) -> String {
    report
        .diagnostics
        .iter()
        .flat_map(|d| d.notes.iter())
        .find(|note| note.starts_with("counterexample:"))
        .cloned()
        .unwrap_or_else(|| panic!("no counterexample in {:#?}", report.diagnostics))
}

fn example(name: &str) -> String {
    let path = format!("{}/examples/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("cannot read {path}: {err}"))
}

#[test]
fn the_specification_example_verifies_cleanly() {
    let report = verify_source(&example("spec.veri"));
    assert!(report.is_ok(), "{:#?}", report.diagnostics);
    assert_eq!(report.proven, 5);
}

#[test]
fn every_shipped_example_verifies() {
    for name in ["spec.veri", "verified.veri", "contracts.veri", "loops.veri"] {
        let report = verify_source(&example(name));
        assert!(report.is_ok(), "{name}: {:#?}", report.diagnostics);
    }
}

#[test]
fn division_by_zero_reports_the_zero_divisor() {
    let src = r#"
fn scale(value: Int, factor: Int) -> Int {
    return value * 10 / factor;
}
"#;
    let report = verify_source(src);
    assert_eq!(codes_of(&report), vec![codes::DIVISION_BY_ZERO]);

    let counterexample = counterexample_of(&report);
    assert!(counterexample.contains("factor = 0"), "{counterexample}");

    // The rendering points at the real expression and carries the code.
    let diagnostic = &report.diagnostics[0];
    let rendered = diagnostic.render(&veri::FileId::new("scale.veri"), src);
    assert!(rendered.contains("E0401"), "{rendered}");
    assert!(rendered.contains("value * 10 / factor"), "{rendered}");
}

#[test]
fn an_index_without_a_bound_is_reported_with_the_index() {
    let src = r#"
fn at(arr: Array<Int>, i: Int) -> Int {
    return arr[i];
}
"#;
    let report = verify_source(src);
    assert_eq!(codes_of(&report), vec![codes::INDEX_OUT_OF_BOUNDS]);
    let counterexample = counterexample_of(&report);
    assert!(counterexample.contains("i ="), "{counterexample}");
    assert!(counterexample.contains("len(arr) = 0"), "{counterexample}");
}

#[test]
fn a_bounds_clause_makes_the_index_safe() {
    let src = r#"
fn at(arr: Array<Int>, i: Int) -> Int
    requires i >= 0 && i < len(arr)
{
    return arr[i];
}
"#;
    assert!(verify_source(src).is_ok());
}

#[test]
fn a_precondition_violation_names_the_offending_argument() {
    let src = r#"
fn at(arr: Array<Int>, i: Int) -> Int
    requires i >= 0 && i < len(arr)
{
    return arr[i];
}

fn main() -> Int {
    let nums = [1, 2, 3];
    return at(nums, 9);
}
"#;
    let report = verify_source(src);
    assert_eq!(codes_of(&report), vec![codes::PRECONDITION]);
    let counterexample = counterexample_of(&report);
    assert!(counterexample.contains("i = 9"), "{counterexample}");
}

#[test]
fn a_broken_argument_refinement_is_reported() {
    let src = r#"
fn root(n: { x: Int | x >= 0 }) -> Int {
    return n;
}

fn main() -> Int {
    return root(-1);
}
"#;
    let report = verify_source(src);
    assert_eq!(codes_of(&report), vec![codes::ARGUMENT_REFINEMENT]);
}

#[test]
fn a_broken_return_refinement_is_reported() {
    let src = r#"
fn positive(x: Int) -> { r: Int | r > 0 } {
    return x - 5;
}
"#;
    let report = verify_source(src);
    assert_eq!(codes_of(&report), vec![codes::RETURN_REFINEMENT]);
    let counterexample = counterexample_of(&report);
    assert!(counterexample.contains("x = 5"), "{counterexample}");
}

#[test]
fn a_broken_postcondition_is_reported() {
    let src = r#"
fn double(x: Int) -> Int
    ensures result > x
{
    return x;
}
"#;
    let report = verify_source(src);
    assert_eq!(codes_of(&report), vec![codes::POSTCONDITION]);
}

#[test]
fn a_valid_postcondition_is_proven() {
    let src = r#"
fn double(x: Int) -> Int
    ensures result == x * 2
{
    return x + x;
}
"#;
    let report = verify_source(src);
    assert!(report.is_ok(), "{:#?}", report.diagnostics);
    assert_eq!(report.proven, 1);
}

#[test]
fn several_failures_are_reported_in_one_run() {
    let src = r#"
fn first(a: Int, b: Int) -> Int {
    return a / b;
}

fn second(arr: Array<Int>, i: Int) -> Int {
    return arr[i];
}
"#;
    let report = verify_source(src);
    assert_eq!(
        codes_of(&report),
        vec![codes::DIVISION_BY_ZERO, codes::INDEX_OUT_OF_BOUNDS]
    );
}

#[test]
fn cli_check_proves_obligations_and_reports_the_count() {
    let path = format!("{}/examples/verified.veri", env!("CARGO_MANIFEST_DIR"));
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
    assert!(stdout.contains("7 functions"), "{stdout}");
    assert!(stdout.contains("obligations proved"), "{stdout}");
}

#[test]
fn cli_check_fails_with_a_counterexample_on_a_broken_program() {
    let dir = std::env::temp_dir().join(format!("veri-verify-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join("broken.veri");
    std::fs::write(
        &path,
        "fn risky(a: Int, b: Int) -> Int {\n    return a / b;\n}\n\n\
         fn main() -> Int {\n    return risky(1, 0);\n}\n",
    )
    .expect("write source");

    let output = Command::new(env!("CARGO_BIN_EXE_veri"))
        .args(["check", path.to_str().expect("utf-8 path")])
        .output()
        .expect("run veri check");
    let _ = std::fs::remove_dir_all(&dir);

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("E0401"), "{stderr}");
    assert!(stderr.contains("counterexample"), "{stderr}");
    assert!(stderr.contains("b = 0"), "{stderr}");
}
