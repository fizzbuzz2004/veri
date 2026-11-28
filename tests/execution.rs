//! End-to-end bytecode, VM and CLI tests for Milestone 4.
//!
//! Programs go through the real pipeline (parse -> signatures -> calls ->
//! ownership -> verifier -> compiler -> VM), so a test failing here means the
//! pipeline produced something the machine cannot run.

use std::process::Command;

use veri::bytecode::{BytecodeProgram, Inst};
use veri::compiler;
use veri::types::{self, Signatures};
use veri::vm::{Machine, Value};

/// Parses `src` and asserts the earlier passes accept it.
fn compile_source(src: &str) -> (BytecodeProgram, Signatures) {
    let program = veri::parse_program(src).unwrap_or_else(|d| panic!("parse failed: {d:#?}"));
    let (sigs, sig_diagnostics) = Signatures::collect(&program);
    assert!(sig_diagnostics.is_empty(), "{sig_diagnostics:#?}");

    let mut diagnostics = types::check_calls(&program, &sigs);
    diagnostics.extend(veri::ownership::check(&program, &sigs).diagnostics);
    assert!(diagnostics.is_empty(), "earlier passes: {diagnostics:#?}");

    let report = veri::verifier::verify(&program, &sigs);
    assert!(report.is_ok(), "verifier: {:#?}", report.diagnostics);

    let bytecode = compiler::compile(&program, &sigs).expect("compiles");
    (bytecode, sigs)
}

/// Runs `main` and returns its value.
fn run_source(src: &str) -> Value {
    let (bytecode, _) = compile_source(src);
    let mut machine = Machine::new(&bytecode);
    machine
        .run_main()
        .unwrap_or_else(|err| panic!("vm error: {err}"))
}

fn run_int(src: &str) -> i64 {
    match run_source(src) {
        Value::Int(value) => value,
        other => panic!("expected an Int, got {other:?}"),
    }
}

fn example(name: &str) -> String {
    let path = format!("{}/examples/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("cannot read {path}: {err}"))
}

// ---------------------------------------------------------------------------
// Compilation and register allocation
// ---------------------------------------------------------------------------

#[test]
fn arithmetic_compiles_to_register_instructions() {
    let (bytecode, _) = compile_source(
        r#"
fn main() -> Int {
    let a = 2 + 3 * 4;
    return a - 1;
}
"#,
    );
    let function = &bytecode.functions[bytecode.main];
    let text = function.disassemble();

    assert!(text.contains("mul"), "{text}");
    assert!(text.contains("add"), "{text}");
    assert!(text.contains("sub"), "{text}");
    // Every function ends with a return.
    assert!(matches!(function.code.last(), Some(Inst::Ret { .. })));
}

#[test]
fn parameters_occupy_the_first_registers_and_are_never_overwritten() {
    let (bytecode, _) = compile_source(
        r#"
fn area(w: Int, h: Int) -> Int {
    return w * h;
}

fn main() -> Int {
    return area(3, 4);
}
"#,
    );
    let function = bytecode
        .functions
        .iter()
        .find(|f| f.name == "area")
        .expect("area");
    assert_eq!(function.arity, 2);
    assert!(text_has(function, "mul        r2, r0, r1"));
}

fn text_has(function: &veri::bytecode::Function, needle: &str) -> bool {
    function.disassemble().contains(needle)
}

#[test]
fn temporaries_are_reused_rather_than_growing_the_frame() {
    // Ten separate statements: a naive allocator would need ten registers,
    // a reusing one needs a couple.
    let (bytecode, _) = compile_source(
        r#"
fn main() -> Int {
    let a = 1 + 2;
    let b = 3 + 4;
    let c = 5 + 6;
    let d = 7 + 8;
    let e = 9 + 10;
    let f = a + b;
    let g = c + d;
    return e + f + g;
}
"#,
    );
    let function = &bytecode.functions[bytecode.main];
    // Seven locals plus a single scratch register fits comfortably.
    assert!(
        function.registers <= 10,
        "expected a compact frame, got {} registers:\n{}",
        function.registers,
        function.disassemble()
    );
}

#[test]
fn a_deep_expression_stays_within_a_small_frame() {
    let (bytecode, _) = compile_source(
        r#"
fn main() -> Int {
    return ((1 + 2) + (3 + 4)) * ((5 + 6) + (7 + 8));
}
"#,
    );
    let function = &bytecode.functions[bytecode.main];
    assert!(
        function.registers <= 12,
        "frame grew to {} registers:\n{}",
        function.registers,
        function.disassemble()
    );
}

#[test]
fn a_local_survives_a_condition_that_uses_it() {
    // `n > 0` must not write its Bool into `n`'s register.
    let (bytecode, _) = compile_source(
        r#"
fn main() -> Int {
    let n = 3;
    let done = n > 0;
    return n;
}
"#,
    );
    let function = &bytecode.functions[bytecode.main];
    // The comparison writes somewhere other than the register holding `n`.
    let cmp = function
        .code
        .iter()
        .find(|inst| matches!(inst, Inst::CmpGt { .. }))
        .expect("a comparison");
    if let Inst::CmpGt { dest, lhs, .. } = cmp {
        assert_ne!(dest, lhs, "comparison overwrote its own operand");
    }
}

#[test]
fn control_flow_becomes_compare_and_jump() {
    let (bytecode, _) = compile_source(
        r#"
fn main() -> Int {
    let total = 0;
    let i = 0;
    while i < 3 {
        total = total + i;
        i = i + 1;
    }
    return total;
}
"#,
    );
    let function = &bytecode.functions[bytecode.main];
    assert!(
        function
            .code
            .iter()
            .any(|inst| matches!(inst, Inst::JumpIfFalse { .. })),
        "{}",
        function.disassemble()
    );
    assert!(
        function
            .code
            .iter()
            .any(|inst| matches!(inst, Inst::Jump { .. })),
        "{}",
        function.disassemble()
    );
    // Jump targets must land inside the function.
    for inst in &function.code {
        match inst {
            Inst::Jump { target } | Inst::JumpIfFalse { target, .. } => {
                assert!(
                    *target <= function.code.len(),
                    "target {target} out of range"
                );
            }
            _ => {}
        }
    }
}

#[test]
fn calls_reference_the_callee_index() {
    let (bytecode, _) = compile_source(
        r#"
fn double(x: Int) -> Int {
    return x * 2;
}

fn main() -> Int {
    return double(21);
}
"#,
    );
    let main = &bytecode.functions[bytecode.main];
    let callee = main
        .code
        .iter()
        .find_map(|inst| match inst {
            Inst::Call { callee, .. } => Some(*callee),
            _ => None,
        })
        .expect("a call");
    assert_eq!(bytecode.functions[callee].name, "double");
}

#[test]
fn arrays_compile_to_new_array_and_array_get() {
    let (bytecode, _) = compile_source(
        r#"
fn main() -> Int {
    let nums = [10, 20, 30];
    return nums[2];
}
"#,
    );
    let function = &bytecode.functions[bytecode.main];
    assert!(
        function
            .code
            .iter()
            .any(|inst| matches!(inst, Inst::NewArray { .. })),
        "{}",
        function.disassemble()
    );
    assert!(
        function
            .code
            .iter()
            .any(|inst| matches!(inst, Inst::ArrayGet { .. })),
        "{}",
        function.disassemble()
    );
}

#[test]
fn a_program_without_main_is_a_compile_error() {
    let program = veri::parse_program(
        r#"
fn helper(x: Int) -> Int {
    return x + 1;
}
"#,
    )
    .expect("parses");
    let (sigs, _) = Signatures::collect(&program);
    let error = compiler::compile(&program, &sigs).expect_err("no main");
    assert!(error.message.contains("main"), "{error}");
}

// ---------------------------------------------------------------------------
// VM execution
// ---------------------------------------------------------------------------

#[test]
fn arithmetic_and_comparisons_evaluate() {
    assert_eq!(
        run_int(
            r#"
fn main() -> Int {
    let a = 7;
    let b = 3;
    return a * b - (a / b) + (a % b) * 2;
}
"#
        ),
        21 - 2 + 2
    );
}

#[test]
fn boolean_logic_and_conditionals_evaluate() {
    assert_eq!(
        run_int(
            r#"
fn main() -> Int {
    let x = 5;
    let y = 8;
    if x < y && !(x == y) {
        return 1;
    }
    return 0;
}
"#
        ),
        1
    );
}

#[test]
fn a_while_loop_runs_to_completion() {
    assert_eq!(
        run_int(
            r#"
fn main() -> Int {
    let total = 0;
    let i = 1;
    while i <= 5 {
        total = total + i;
        i = i + 1;
    }
    return total;
}
"#
        ),
        15
    );
}

#[test]
fn recursion_descends_and_returns() {
    assert_eq!(
        run_int(
            r#"
fn fact(n: Int) -> Int
    requires n >= 0
{
    if n <= 1 {
        return 1;
    }
    return n * fact(n - 1);
}

fn main() -> Int {
    return fact(6);
}
"#
        ),
        720
    );
}

#[test]
fn nested_calls_keep_their_arguments() {
    // `inc(inc(x))` catches clobbered parameter registers.
    assert_eq!(
        run_int(
            r#"
fn inc(x: Int) -> Int {
    return x + 1;
}

fn twice(x: Int) -> Int {
    return inc(inc(x));
}

fn main() -> Int {
    let a = twice(10);
    let b = inc(a);
    return a + b;
}
"#
        ),
        25
    );
}

#[test]
fn arrays_are_built_indexed_and_measured() {
    let value = run_source(
        r#"
fn second(a: Array<Int>) -> Int
    requires len(a) > 1
{
    return a[1];
}

fn main() -> Int {
    let nums = [4, 8, 15, 16];
    let value = second(nums);
    let other = [1, 2, 3];
    return value + len(other) * 100;
}
"#,
    );
    assert_eq!(value, Value::Int(8 + 300));
}

#[test]
fn a_function_can_take_and_return_arrays() {
    let value = run_source(
        r#"
fn second(a: Array<Int>) -> Int
    requires len(a) > 1
{
    return a[1];
}

fn main() -> Int {
    let nums = [9, 7, 5];
    return second(nums);
}
"#,
    );
    assert_eq!(value, Value::Int(7));
}

#[test]
fn booleans_are_values_too() {
    let value = run_source(
        r#"
fn main() -> Int {
    let flag = 3 > 2;
    if flag {
        return 1;
    }
    return 0;
}
"#,
    );
    assert_eq!(value, Value::Int(1));
}

#[test]
fn division_truncates_towards_zero() {
    assert_eq!(
        run_int(
            r#"
fn main() -> Int {
    let a = 7;
    let b = 2;
    return a / b * 10 + (a % b);
}
"#
        ),
        31
    );
}

#[test]
fn every_example_executes_to_its_expected_result() {
    let cases = [
        ("spec.veri", 10),
        ("loops.veri", 20),
        ("contracts.veri", 5),
        ("verified.veri", 36),
    ];
    for (name, expected) in cases {
        let source = example(name);
        assert_eq!(run_int(&source), expected, "{name}");
    }
}

#[test]
fn the_machine_counts_executed_instructions() {
    let (bytecode, _) = compile_source(
        r#"
fn main() -> Int {
    return 1 + 2;
}
"#,
    );
    let mut machine = Machine::new(&bytecode);
    machine.run_main().expect("runs");
    assert!(machine.steps() > 0, "no instructions were executed");
}

#[test]
fn a_runaway_loop_hits_the_step_limit() {
    // The verifier accepts this, so the compiled program really does loop for
    // ever; the machine must stop rather than hang.
    let (bytecode, _) = compile_source(
        r#"
fn main() -> Int {
    let i = 0;
    while i < 10 {
        i = i;
    }
    return 0;
}
"#,
    );
    let mut machine = Machine::new(&bytecode).with_step_limit(100);
    let error = machine.run_main().expect_err("should stop");
    assert!(error.message.contains("step limit"), "{error}");
}

#[test]
fn hand_built_bytecode_reports_runtime_errors_instead_of_panicking() {
    use veri::bytecode::{Const, Function};

    // `1 / 0` would never pass the verifier, but the machine must stay total.
    let function = Function::new(
        "main",
        0,
        3,
        vec![
            Inst::LoadConst {
                dest: 0,
                value: Const::Int(1),
            },
            Inst::LoadConst {
                dest: 1,
                value: Const::Int(0),
            },
            Inst::Div {
                dest: 2,
                lhs: 0,
                rhs: 1,
            },
            Inst::Ret { value: 2 },
        ],
    );
    let program = BytecodeProgram::new(vec![function], 0);
    let error = Machine::new(&program)
        .run_main()
        .expect_err("divide by zero");
    assert!(error.message.contains("division by zero"), "{error}");
}

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

fn binary() -> Command {
    Command::new(env!("CARGO_BIN_EXE_veri"))
}

#[test]
fn cli_run_prints_main_result() {
    let path = format!("{}/examples/spec.veri", env!("CARGO_MANIFEST_DIR"));
    let output = binary().args(["run", &path]).output().expect("run veri");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "10");
}

#[test]
fn cli_run_executes_every_example() {
    for (name, expected) in [
        ("spec.veri", "10"),
        ("loops.veri", "20"),
        ("contracts.veri", "5"),
        ("verified.veri", "36"),
    ] {
        let path = format!("{}/examples/{name}", env!("CARGO_MANIFEST_DIR"));
        let output = binary().args(["run", &path]).output().expect("run veri");
        assert!(
            output.status.success(),
            "{name} stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            expected,
            "{name}"
        );
    }
}

#[test]
fn cli_disasm_names_functions_and_numbers_instructions() {
    let path = format!("{}/examples/spec.veri", env!("CARGO_MANIFEST_DIR"));
    let output = binary().args(["disasm", &path]).output().expect("run veri");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("fn safe_div"), "{stdout}");
    assert!(stdout.contains("div"), "{stdout}");
    assert!(stdout.contains("ret"), "{stdout}");
    assert!(stdout.contains("array_get"), "{stdout}");
}

#[test]
fn cli_run_refuses_a_program_that_fails_verification() {
    let dir = std::env::temp_dir().join(format!("veri-m4-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join("unsafe.veri");
    std::fs::write(
        &path,
        "fn risky(a: Int, b: Int) -> Int {\n    return a / b;\n}\n\n\
         fn main() -> Int {\n    return risky(1, 0);\n}\n",
    )
    .expect("write");

    let output = binary()
        .args(["run", path.to_str().expect("utf-8")])
        .output()
        .expect("run veri");
    let _ = std::fs::remove_dir_all(&dir);

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("E0401"), "{stderr}");
    // Nothing was printed as a result.
    assert!(String::from_utf8_lossy(&output.stdout).trim().is_empty());
}
