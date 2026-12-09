//! Coupler CLI: Command-line interface for OpenQASM 3.0 compilation, simulation, and verification.

use coupler::ast::{Program, Statement};
use coupler::lexer::Lexer;
use coupler::parser::Parser;
use coupler::passes::commutation::cancel_redundant_gates;
use coupler::passes::decompose::decompose_to_native_basis;
use coupler::passes::routing::SabreRouter;
use coupler::passes::scheduling::compute_asap_schedule;
use coupler::rhai_engine::runner::RhaiRunner;
use coupler::simulator::stabilizer::StabilizerTableau;
use coupler::simulator::statevector::StateVector;
use coupler::topology::grid::generate_2d_grid;
use coupler::topology::heavy_hex::generate_heavy_hex;
use coupler::types::QubitRef;
use coupler::VERSION;
use std::collections::HashMap;
use std::env;
use std::fs;
use std::process;

fn print_usage() {
    println!("Coupler v{} - A hardware-aware OpenQASM 3.0 execution engine", VERSION);
    println!();
    println!("USAGE:");
    println!("  coupler <COMMAND> [OPTIONS] [ARGS...]");
    println!();
    println!("COMMANDS:");
    println!("  stats <file.qasm>              Display circuit statistics (gates, qubits, depth)");
    println!("  schedule <file.qasm>           Compute ASAP timing schedule and critical path");
    println!("  compile <file.qasm> [flags]    Run compiler passes (decompose, cancel, route)");
    println!("  simulate <file.qasm> [backend] Simulate circuit (statevector or stabilizer)");
    println!("  rhai <script.rhai>             Execute Rhai control plane script");
    println!("  version                        Show engine version");
    println!();
    println!("FLAGS:");
    println!("  --decompose                    Decompose to native hardware basis");
    println!("  --cancel                       Run gate cancellation pass");
    println!("  --route <grid|hex>             Route circuit onto physical coupling graph");
}

fn read_program(path: &str) -> Result<Program, String> {
    let source = fs::read_to_string(path).map_err(|err| format!("cannot read '{path}': {err}"))?;
    let tokens = Lexer::new(&source)
        .tokenize()
        .map_err(|err| format!("cannot tokenize '{path}': {err}"))?;
    Parser::new(tokens)
        .parse_program()
        .map_err(|err| format!("cannot parse '{path}': {err}"))
}

fn read_program_or_exit(path: &str) -> Program {
    match read_program(path) {
        Ok(program) => program,
        Err(err) => {
            eprintln!("Error: {err}");
            process::exit(1);
        }
    }
}

fn count_referenced_qubits(program: &Program) -> u128 {
    let widths: HashMap<_, _> = program.statements.iter().filter_map(|stmt| match stmt {
        Statement::QubitDecl { name, size: Some(size) } => Some((name.as_str(), *size)),
        _ => None,
    }).collect();
    let refs = program.referenced_qubits();
    let whole: HashMap<_, _> = refs.iter().filter_map(|qubit| match qubit {
        QubitRef::Single(name) => widths.get(name.as_str()).map(|&size| (name.as_str(), size)),
        _ => None,
    }).collect();

    // Keep the CLI count distinct without allocating an entry per register element.
    refs.iter().map(|qubit| match qubit {
        QubitRef::Single(name) => whole.get(name.as_str()).map_or(1, |&size| size as u128),
        QubitRef::Register(name, index) if whole.get(name.as_str()).is_some_and(|&size| *index < size) => 0,
        QubitRef::Variable(name, _) if whole.contains_key(name.as_str()) => 0,
        _ => 1,
    }).sum()
}

#[derive(Default)]
struct CompileOptions<'a> {
    decompose: bool,
    cancel: bool,
    route: Option<&'a str>,
}

fn compile_options(args: &[String]) -> Result<CompileOptions<'_>, String> {
    let mut opts = CompileOptions::default();
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        match arg {
            "--decompose" => opts.decompose = true,
            "--cancel" => opts.cancel = true,
            "--route" => {
                if opts.route.is_some() {
                    return Err("--route may only be specified once".into());
                }
                match args.next() {
                    Some(topology @ ("grid" | "hex")) => opts.route = Some(topology),
                    None => return Err("--route requires a topology (grid or hex)".into()),
                    Some(other) => return Err(format!("unknown routing topology '{other}'; expected grid or hex")),
                }
            }
            other => return Err(format!("unknown compile option '{other}'")),
        }
    }
    Ok(opts)
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        print_usage();
        process::exit(1);
    }

    match args[1].as_str() {
        "version" | "-v" | "--version" => {
            println!("Coupler v{}", VERSION);
        }
        "stats" => {
            if args.len() < 3 {
                eprintln!("Error: Missing QASM file path");
                process::exit(1);
            }
            let prog = read_program_or_exit(&args[2]);

            let qubit_count = count_referenced_qubits(&prog);
            let gate_count = prog.count_gates();
            let sched = compute_asap_schedule(&prog);

            println!("=== Circuit Statistics: {} ===", args[2]);
            println!("OpenQASM Version:    {}", prog.version.as_deref().unwrap_or("2.0/implicit"));
            println!("Referenced Qubits:   {}", qubit_count);
            println!("Total Gate Count:    {}", gate_count);
            println!("Critical Path Depth: {}", sched.critical_path_depth);
            println!("Total Duration (dt): {}", sched.total_duration_dt);
        }
        "schedule" => {
            if args.len() < 3 {
                eprintln!("Error: Missing QASM file path");
                process::exit(1);
            }
            let prog = read_program_or_exit(&args[2]);
            let sched = compute_asap_schedule(&prog);

            println!("=== ASAP Schedule Report: {} ===", args[2]);
            println!("Critical Path Depth: {}", sched.critical_path_depth);
            println!("Total Duration (dt): {} (~{:.2} ns)", sched.total_duration_dt, sched.total_duration_dt as f64 * 0.222);
            println!("\nPer-Qubit Operations:");
            let mut sorted_qubits: Vec<_> = sched.qubit_depths.iter().collect();
            sorted_qubits.sort_by_key(|(k, _)| (*k).clone());
            for (q, d) in sorted_qubits {
                println!("  {:12} : {} ops", q, d);
            }
        }
        "compile" => {
            if args.len() < 3 {
                eprintln!("Error: Missing QASM file path");
                process::exit(1);
            }
            let opts = compile_options(&args[3..]).unwrap_or_else(|err| {
                eprintln!("Error: {err}");
                process::exit(1);
            });
            let mut prog = read_program_or_exit(&args[2]);

            println!("Initial gate count: {}", prog.count_gates());

            if opts.decompose {
                prog = decompose_to_native_basis(&prog);
                println!("After decomposition: {} gates", prog.count_gates());
            }

            if opts.cancel {
                prog = cancel_redundant_gates(&prog);
                println!("After cancellation: {} gates", prog.count_gates());
            }

            if let Some(topo_type) = opts.route {
                let graph = if topo_type == "hex" {
                    generate_heavy_hex(2)
                } else {
                    generate_2d_grid(4, 4)
                };
                let num_qubits = prog.referenced_qubits().len().max(4);
                let mut router = SabreRouter::new(&graph, num_qubits);
                prog = router.route_program(&prog, |q| {
                    q.to_string().chars().filter(|c| c.is_ascii_digit()).collect::<String>().parse::<usize>().unwrap_or(0)
                });
                println!("After SABRE routing on {}: {} gates", topo_type, prog.count_gates());
            }

            println!("Compilation complete.");
        }
        "simulate" => {
            if args.len() < 3 {
                eprintln!("Error: Missing QASM file path");
                process::exit(1);
            }
            let backend = args.get(3).map(|s| s.as_str()).unwrap_or("statevector");
            let prog = read_program_or_exit(&args[2]);
            let num_qubits = prog.referenced_qubits().len().max(2);

            match backend {
                "stabilizer" => {
                    let mut tab = StabilizerTableau::new(num_qubits);
                    println!("Simulating {} qubits on Aaronson-Gottesman stabilizer tableau...", num_qubits);
                    for i in 0..num_qubits {
                        let res = tab.measure(i, false);
                        println!("  Measured Qubit {}: {}", i, if res { 1 } else { 0 });
                    }
                }
                _ => {
                    let mut sim = StateVector::new(num_qubits);
                    let mut qmap = HashMap::new();
                    for (i, q) in prog.referenced_qubits().iter().enumerate() {
                        qmap.insert(q.to_string(), i);
                    }
                    sim.execute_program(&prog, &qmap).expect("Simulation error");
                    let probs = sim.probabilities();
                    println!("Statevector simulation complete ({} qubits). Non-zero states:", num_qubits);
                    for (idx, &p) in probs.iter().enumerate() {
                        if p > 1e-6 {
                            println!("  |{:0width$b}> : {:.6} ({:.2}%)", idx, p, p * 100.0, width = num_qubits);
                        }
                    }
                }
            }
        }
        "rhai" => {
            if args.len() < 3 {
                eprintln!("Error: Missing Rhai script path");
                process::exit(1);
            }
            let runner = RhaiRunner::new();
            match runner.run_file(&args[2]) {
                Ok(result) => println!("Rhai execution succeeded: {:?}", result),
                Err(err) => {
                    eprintln!("Rhai execution error: {}", err);
                    process::exit(1);
                }
            }
        }
        cmd => {
            eprintln!("Unknown command: {}", cmd);
            print_usage();
            process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{count_referenced_qubits, read_program, Lexer, Parser};

    #[test]
    fn missing_circuit_path_is_reported() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/no-such-circuit.qasm");
        match read_program(path) {
            Ok(_) => panic!("unexpected circuit at {path}"),
            Err(err) => assert!(err.starts_with(&format!("cannot read '{path}':"))),
        }
    }

    fn referenced_count(source: &str) -> u128 {
        let tokens = Lexer::new(source).tokenize().unwrap();
        let program = Parser::new(tokens).parse_program().unwrap();
        count_referenced_qubits(&program)
    }

    #[test]
    fn whole_register_subsumes_its_indexed_refs_only() {
        assert_eq!(referenced_count(
            "OPENQASM 3.0; qubit[4] q; qubit[7] unused; qubit t; reset q; h q[1]; h t;"
        ), 5);
        assert_eq!(referenced_count(
            "OPENQASM 3.0; qubit[8] q; h q[5]; h q[1]; h q[5];"
        ), 2);
        assert_eq!(referenced_count("OPENQASM 3.0; qubit[9] q; barrier q;"), 9);
    }

}
