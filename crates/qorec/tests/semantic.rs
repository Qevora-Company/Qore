//! Semantic graph tests use real checked programs, including loaded modules.

use qorec::semantic::{graph, Graph, GRAPH_SCHEMA_VERSION};
use std::path::Path;
use std::process::Command;

fn calls(g: &Graph, symbol: &str) -> Vec<String> {
    let f = g.functions.iter().find(|f| f.name == symbol).unwrap();
    let mut names: Vec<_> = f.calls.iter().map(|&id| g.functions[id].name.clone()).collect();
    names.sort_unstable();
    names
}

#[test]
fn resolves_modules_and_recursive_cycles() {
    let source = r#"
fn leaf() -> int { 1 }

mod other {
    fn leaf() -> int { 2 }
    pub fn route() -> int { leaf() }
}

fn cycle_a(n: int) -> int {
    if n == 0 { leaf() } else { cycle_b(n - 1) }
}

fn cycle_b(n: int) -> int { cycle_a(n) }
fn isolated() -> int { other::route() }

fn main() {
    print(cycle_a(3))
    print(cycle_a(1))
}
"#;
    let (program, map) = qorec::check_source("graph.qore", source).unwrap();
    let g = Graph::from_program(&program, &map);
    assert_eq!(g.files, ["graph.qore"]);
    assert_eq!(g.functions[g.entry].name, "main");
    assert_eq!(calls(&g, "other::route"), ["other::leaf"]);
    assert_eq!(calls(&g, "cycle_a"), ["cycle_b", "leaf"]);
    assert_eq!(calls(&g, "main"), ["cycle_a"]);
    let impact = g.impact("leaf").unwrap();
    assert_eq!(impact.direct_callers, ["cycle_a"]);
    assert_eq!(impact.affected, ["cycle_a", "cycle_b", "leaf", "main"]);
    assert_eq!(g.impact("other::leaf").unwrap().affected, ["isolated", "other::leaf", "other::route"]);
    assert!(g.impact("missing").is_none());
    for f in &g.functions {
        let span = f.name_span;
        let name = &source[span.start as usize..span.end as usize];
        assert_eq!(name, f.name.rsplit("::").next().unwrap());
    }
}

#[test]
fn finds_nested_calls_and_parameter_modes() {
    let (program, map) = qorec::check_source("tour.qore", include_str!("programs/tour.qore")).unwrap();
    let g = Graph::from_program(&program, &map);
    assert_eq!(calls(&g, "main"), ["area", "bump", "fib", "fill", "show", "sum", "swap", "two_digits"]);
    assert_eq!(calls(&g, "fib"), ["fib"]);
    assert_eq!(calls(&g, "two_digits"), ["digit"]);
    assert_eq!(g.impact("digit").unwrap().affected, ["digit", "main", "two_digits"]);
    let bump = g.functions.iter().find(|f| f.name == "bump").unwrap();
    assert_eq!(bump.params[0].mode, "mutable");
    assert_eq!(bump.params[0].ty, "Counter");
    assert_eq!(bump.params[1].mode, "value");
}

#[test]
fn loads_external_modules_and_emits_versioned_json() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/programs/modules.qore");
    let g = graph(&root).unwrap();
    assert_eq!(g.files.len(), 3);
    assert_eq!(calls(&g, "main"), ["geometry::area", "geometry::shapes::describe", "util::clamp"]);
    let area = g.functions.iter().find(|f| f.name == "geometry::area").unwrap();
    assert!(g.files[area.name_span.file as usize].ends_with("geometry.qore"));
    let run = || Command::new(env!("CARGO_BIN_EXE_qorec")).arg(&root).args(["--emit", "graph"]).output().unwrap();
    let output = run();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(output.stdout, run().stdout, "graph output must be deterministic");
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["schema"], GRAPH_SCHEMA_VERSION);
    assert_eq!(json["graph"]["functions"][g.entry]["name"], "main");
}

#[test]
fn invalid_programs_do_not_emit_graphs() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/compile_fail/unknown_name.qore");
    let output =
        Command::new(env!("CARGO_BIN_EXE_qorec")).arg(root).args(["--emit", "graph", "--message-format", "json"]).output().unwrap();
    assert!(!output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(!stdout.trim().is_empty());
    for line in stdout.lines() {
        let json: serde_json::Value = serde_json::from_str(line).unwrap();
        assert_eq!(json["severity"], "error");
        assert!(json.get("graph").is_none());
    }
}

#[test]
fn generic_instances_are_deduplicated_and_have_resolved_call_edges() {
    let source = r#"
        mod lib {
            pub fn id[T](x: T) -> T { x }
            pub fn twice[T](x: T) -> T { id::[T](id::[T](x)) }
        }
        const N: int = 2
        fn main() {
            let a = lib::twice::[[int; N]]([1, 2])
            let b = lib::twice::[[int; 1 + 1]]([3, 4])
            print(a[0] + b[0])
        }
    "#;
    let (program, map) = qorec::check_source("generic.qore", source).unwrap();
    let g = qorec::semantic::Graph::from_program(&program, &map);
    assert_eq!(g.functions.len(), 3);
    let name = "lib::id[[int;2]]";
    let impact = g.impact(name).unwrap();
    assert_eq!(impact.direct_callers, ["lib::twice[[int;2]]"]);
    assert_eq!(impact.affected, [name, "lib::twice[[int;2]]", "main"]);
}

#[test]
fn type_impact_tracks_nested_layouts_temporary_values_and_callers() {
    let source = r#"
struct Leaf { n: int }
struct Wrapper[T] { value: [T; 1] }
enum State { Ready(Wrapper[Leaf]), Empty }
fn read(x: State) -> int {
    match x {
        State::Ready(w) => w.value[0].n,
        State::Empty => 0
    }
}
fn transient() -> int { (Leaf { n: 8 }).n }
fn unrelated() -> int { 10 }
fn main() {
    print(read(State::Empty))
    print(transient())
}
"#;
    let (program, map) = qorec::check_source("type_graph.qore", source).unwrap();
    let g = Graph::from_program(&program, &map);
    let impact = g.impact("Leaf").unwrap();
    assert_eq!(impact.changed_kind, "struct");
    assert!(impact.direct_callers.is_empty());
    assert_eq!(impact.direct_type_users, ["Wrapper[Leaf]", "read", "transient"]);
    assert_eq!(impact.affected, ["Leaf", "State", "Wrapper[Leaf]", "main", "read", "transient"]);
    assert_eq!(g.impact("State").unwrap().affected, ["State", "main", "read"]);
    assert_eq!(g.impact("read").unwrap().affected, ["main", "read"]);
    assert!(!impact.affected.contains(&"unrelated".to_string()));
}
