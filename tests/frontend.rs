//! End-to-end front-end tests: parse the shipped examples and check that the
//! CLI reports syntax errors through `ariadne`.

use std::process::Command;

use veri::ast::{ContractKind, ExprKind, StmtKind, Type};

fn example(name: &str) -> String {
    let path = format!("{}/examples/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("cannot read {path}: {err}"))
}

#[test]
fn spec_example_parses_and_keeps_contracts() {
    let src = example("spec.veri");
    let program = veri::parse_program(&src).expect("spec example should parse");

    let names: Vec<&str> = program
        .functions
        .iter()
        .map(|f| f.name.name.as_str())
        .collect();
    assert_eq!(names, vec!["safe_div", "get_element", "main"]);

    let get_element = program.function("get_element").expect("get_element");
    assert_eq!(get_element.params[0].ty, Type::Array(Box::new(Type::Int)));
    assert!(get_element.params[0].ty.is_move_only());
    assert_eq!(
        get_element.params[1].ty.to_string(),
        "{ i: Int | (i >= 0) }"
    );
    let requires: Vec<String> = get_element
        .requires()
        .map(|c| c.predicate.to_string())
        .collect();
    assert_eq!(requires.len(), 1);
    assert!(requires[0].contains("len(arr)"));

    let main = program.main_function().expect("main");
    let StmtKind::Let { initializer, .. } = &main.body.stmts[0].kind else {
        panic!("expected the array binding");
    };
    assert!(matches!(&initializer.kind, ExprKind::ArrayLit(items) if items.len() == 3));
}

#[test]
fn all_examples_parse_without_diagnostics() {
    for name in ["spec.veri", "loops.veri", "contracts.veri"] {
        let src = example(name);
        match veri::parse_program(&src) {
            Ok(program) => assert!(
                program.main_function().is_some(),
                "{name} has no main function"
            ),
            Err(diagnostics) => panic!("{name} failed to parse: {diagnostics:#?}"),
        }
    }
}

#[test]
fn contracts_example_orders_requires_before_ensures() {
    let src = example("contracts.veri");
    let program = veri::parse_program(&src).expect("contracts example");
    let inc = program.function("inc").expect("inc");
    assert_eq!(
        inc.contracts
            .iter()
            .map(|c| c.kind.clone())
            .collect::<Vec<_>>(),
        vec![ContractKind::Requires, ContractKind::Ensures]
    );
}

#[test]
fn loops_example_parses_while_and_if() {
    let src = example("loops.veri");
    let program = veri::parse_program(&src).expect("loops example");
    let main = program.main_function().expect("main");
    assert!(main
        .body
        .stmts
        .iter()
        .any(|s| matches!(s.kind, StmtKind::While { .. })));
    let abs_diff = program.function("abs_diff").expect("abs_diff");
    assert!(abs_diff
        .body
        .stmts
        .iter()
        .any(|s| matches!(s.kind, StmtKind::If { .. })));
}

#[test]
fn syntax_errors_name_a_line_and_column() {
    let src = "fn main() -> Int {\n    let x = ;\n}\n";
    let diagnostics = veri::parse_program(src).expect_err("should not parse");
    assert_eq!(diagnostics.len(), 1);
    let diag = &diagnostics[0];
    assert_eq!(diag.position(src), "2:13");
    let rendered = diag.render(&veri::FileId::new("inline.veri"), src);
    assert!(rendered.contains("let x = ;"), "{rendered}");
}

#[test]
fn cli_check_succeeds_on_the_spec_example() {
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
    assert!(stdout.contains("checked 3 functions"), "{stdout}");
}

#[test]
fn cli_check_fails_with_a_rendered_error() {
    let dir = std::env::temp_dir().join(format!("veri-cli-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join("broken.veri");
    std::fs::write(&path, "fn main() -> Int {\n    return 1 +\n}\n").expect("write source");

    let output = Command::new(env!("CARGO_BIN_EXE_veri"))
        .args(["check", path.to_str().expect("utf-8 path")])
        .output()
        .expect("run veri check");

    let _ = std::fs::remove_dir_all(&dir);

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("error"), "{stderr}");
    assert!(stderr.contains("E01"), "{stderr}");
}

#[test]
fn cli_reports_a_missing_file() {
    let output = Command::new(env!("CARGO_BIN_EXE_veri"))
        .args(["check", "/definitely/not/here.veri"])
        .output()
        .expect("run veri check");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("cannot read"), "{stderr}");
}
