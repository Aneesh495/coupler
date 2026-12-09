use coupler::lexer::Lexer;
use coupler::parser::Parser;
use coupler::passes::commutation::cancel_redundant_gates;
use coupler::passes::decompose::decompose_to_native_basis;
use coupler::passes::scheduling::compute_asap_schedule;

#[test]
fn test_end_to_end_bell_pipeline() {
    let src = "OPENQASM 3.0; qubit[2] q; h q[0]; cx q[0], q[1];";
    let mut lexer = Lexer::new(src);
    let tokens = lexer.tokenize().unwrap();
    let mut parser = Parser::new(tokens);
    let prog = parser.parse_program().unwrap();

    let decomposed = decompose_to_native_basis(&prog);
    let optimized = cancel_redundant_gates(&decomposed);
    let sched = compute_asap_schedule(&optimized);

    assert!(sched.total_duration_dt > 0);
    assert!(sched.critical_path_depth > 0);
}

#[test]
fn compile_rejects_unknown_and_incomplete_arguments() {
    use std::process::Command;

    let circuit = concat!(env!("CARGO_MANIFEST_DIR"), "/circuits/calibration/randomized_benchmarking_2q.qasm");
    let cli = env!("CARGO_BIN_EXE_coupler");

    for (args, expected) in [
        (&["--route"][..], "requires a topology"),
        (&["--route", "hexx"][..], "unknown routing topology"),
        (&["--decompse"][..], "unknown compile option"),
        (&["--route", "grid", "--route", "hex"][..], "may only be specified once"),
    ] {
        let output = Command::new(cli).args(["compile", circuit]).args(args).output().unwrap();
        assert!(!output.status.success(), "unexpected success for {args:?}");
        assert!(output.stdout.is_empty(), "{args:?} started compilation");
        assert!(String::from_utf8_lossy(&output.stderr).contains(expected));
    }

    let output = Command::new(cli)
        .args(["compile", circuit, "--decompose", "--route", "grid", "--cancel"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{:?}", output);
    assert!(String::from_utf8_lossy(&output.stdout).contains("After SABRE routing on grid"));
}
