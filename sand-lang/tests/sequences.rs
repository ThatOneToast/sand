mod support;
use support::*;

#[test]
fn vectors_pack_nested_values_and_share_state_calls_and_defaults() {
    compile(&analyze_one(
        r#"#![pack(namespace = "lists", minecraft = "26.2")]
struct Node { value: number, title: string, children: Vec<Node> }
global state World { nodes: Vec<Node> = [Node { value: 3, title: "root", children: [] }], empty: Vec<string> }
fn copy(values: Vec<Node>) -> Vec<Node> { return values; }
fn run() {
    let nodes = copy(World.nodes);
    let first = nodes[0];
    let title = first.title;
    let nested: Vec<Vec<number>> = [[1, 2], [3]];
    let value = nested[0][1];
    let missing = nodes[20];
    let defaults: Vec<bool>;
    if defaults == [] { World.empty = [title, "ok"]; }
}
"#,
    ));
}

#[test]
fn stored_elements_support_indexed_assignments_and_borrowed_methods() {
    compile(&analyze_one(
        r#"#![pack(namespace = "lists", minecraft = "26.2")]
struct Point { x: number, name: string, grid: [[number; 2]; 2] }
impl Point { fn move_by(&mut self, dx: number) -> number { self.x += dx; self.name += "!"; return self.x; } }
global state World { points: Vec<Point>, rows: [Vec<Point>; 2] }
fn run() {
    World.points = [Point { x: 1, name: "p", grid: [[1, 2], [3, 4]] }];
    let i = 0;
    World.points[i].x += 5;
    let changed = World.points[i].move_by(3);
    World.points[i].grid[i][1] = 8;
    World.rows[i] = World.points;
    World.rows[i][i].grid[1][i] += 9;
}
"#,
    ));
}

#[test]
fn generic_type_delimiters_format_without_changing_comparisons() {
    let source =
        "fn f(n:number){let values:Vec<Vec<number>>=[[n]];if n>=0{let other:Vec<number> = [n];}}";
    let formatted = sand_lang::format::format(source).unwrap();
    assert!(
        formatted.contains("Vec<Vec<number>> = [[n]];"),
        "{formatted}"
    );
    assert!(formatted.contains("if n >= 0"), "{formatted}");
    assert_eq!(sand_lang::format::format(&formatted).unwrap(), formatted);
}

#[test]
fn vectors_reject_invalid_types_and_scalar_operators() {
    for code in [
        "global state S { a: Vec<number, string> }",
        "global state S { a: Vec<Missing> }",
        "fn f() { let a: Vec<number> = [true]; }",
        "fn f() { let a: Vec<number>; if a in .. { } }",
        "fn f() { let a: string = \"a\"; if a in .. { } }",
        "fn f() { let mut a: Vec<number>; a += []; }",
        "fn f() { let a: Vec<number>; let b = a as number; }",
        "fn f() { let a: Vec<number>; a.push(1); }",
        "fn f() { let mut a: Vec<number>; let b = a.clear(); }",
        "fn f() { let mut a: Vec<number>; a.push(0..2); }",
        "fn f() { let a: Vec<number>; let b = a[0.5]; }",
        "fn f() { let a: Vec<number>; let b = a.slice(false, 2); }",
        "fn f() { let a: Vec<number>; let b: Vec<string> = a.slice(0, 2); }",
        "fn f() { let mut a: Vec<number>; for x in a.borrow_slice(0, 2) {} }",
        "fn f() { let a: Vec<number>; let mut b = a.borrow_slice(0, 2); }",
        "fn f() -> Vec<number> { let a: Vec<number>; let view = a.borrow_slice(0, 2); return view; }",
        "fn f() { let a: Vec<number>; let view = a.borrow_slice(0, 2); let copy = view; }",
        "player state S { values: Vec<number> } impl S { fn bad(&self) { self.values.push(1); } }",
    ] {
        assert!(
            analyze_one(&format!("#![pack(namespace = \"lists\")] {code}")).has_errors(),
            "accepted {code}"
        );
    }
}

#[test]
fn immutable_local_vector_ranges_are_iterable_even_across_waits() {
    compile(&analyze_one(
        r#"
#![pack(namespace = "lists", minecraft = "26.2")]
global state Report { total: number }
fn run(values: Vec<number>, start: number, end: number) {
    for value in values.borrow_slice(start, end) {
        wait(1, server = true);
        Report.total += value;
    }
}
"#,
    ));
}

#[test]
fn native_vector_fixture_compiles() {
    compile(&analyze_one(include_str!("fixtures/sequences.sand")));
}

#[test]
fn expanded_defaults_stop_before_exponential_allocation() {
    let analysis = analyze_one(
        r#"#![pack(namespace = "limits")]
global state Data { nested: Vec<Vec<number>> = [[0; 1024]; 1024] }
"#,
    );
    assert!(
        errors(&analysis)
            .iter()
            .any(|message| message.contains("expanded State default"))
    );
    let piece = "x".repeat(2048);
    let analysis = analyze_one(&format!(
        r#"#![pack(namespace = "limits")]
global state Data {{ values: [string; 1024] = ["{piece}"; 1024] }}
"#
    ));
    assert!(
        errors(&analysis)
            .iter()
            .any(|message| message.contains("expanded State default"))
    );
}

#[test]
fn named_borrows_capture_bounds_and_keep_shadowed_sources_across_waits() {
    let analysis = analyze_one(
        r#"
#![pack(namespace = "view_probe", minecraft = "26.2")]
global state Results { sum: number }

fn run(value: number) {
    let values = [1, value, 10];
    let mut end = 3;
    let view = values.borrow_slice(1, end);
    end = 1;
    let values = [99];
    wait(2, server = true);
    for item in view { Results.sum += item; }
    Results.sum += values[0] + end;
}
"#,
    );
    let pack = compile(&analysis);
    let program = serde_json::to_string(&analysis.program.unwrap()).unwrap();
    assert!(program.contains("_first"), "{program}");
    assert!(program.contains("_last"), "{program}");
    assert!(
        pack.resources
            .keys()
            .any(|path| path.contains("server_wait_admit"))
    );
}

#[test]
fn borrowed_views_cannot_be_captured_by_closures() {
    let source = r#"
#![pack(namespace = "view_probe")]
fn run() {
    let values = [1, 2, 3];
    let view = values.borrow_slice(0, 2);
    let f: fn() = move || { for item in view {} };
    f();
}
"#;
    let analysis = analyze_one(source);
    assert!(
        errors(&analysis)
            .iter()
            .any(|error| error.contains("cannot capture a borrowed slice"))
    );
}

#[test]
fn named_borrowed_slices_read_lengths_and_elements_without_escaping() {
    let source = r#"
#![pack(namespace = "view_probe", minecraft = "26.2")]
struct Entry { value: number, label: string }
global state Results { total: number, label: string }
pub fn run(index: number) {
    let source: Vec<Entry> = [
        Entry { value: 3, label: "north" },
        Entry { value: 8, label: "south" },
        Entry { value: 11, label: "west" },
    ];
    let selected = source.borrow_slice(1, 2147483647);
    let array = [10, 20, 30];
    let inner = array.borrow_slice(-99, 2);
    let text = "a⛰🙂!";
    let chars = text.borrow_slice(1, 3);
    let empty = text.borrow_slice(10, 2);
    wait(2, server = true);
    if empty.is_empty() && selected.len() == 2 {
        Results.total = selected[index].value + inner[1] + empty.len();
        Results.label = chars.get_or(index, "?");
    }
}
"#;
    let analysis = analyze_one(source);
    compile(&analysis);
    let program = serde_json::to_string(&analysis.program.unwrap()).unwrap();
    assert!(program.contains("\"relation\":\"lt\""));
    assert!(program.contains("\"operator\":\"min\""));
    assert!(program.contains("\"op\":\"data_read\""));
}

#[test]
fn borrowed_slices_reject_mutation_methods() {
    let analysis = analyze_one(
        r#"
#![pack(namespace = "view_probe", minecraft = "26.2")]
fn run() {
    let source = [1, 2, 3];
    let view = source.borrow_slice(0, 2);
    let _result: bool = view.push(4);
}
"#,
    );
    assert!(
        errors(&analysis)
            .iter()
            .any(|message| message.contains("a borrowed slice supports"))
    );
}

#[test]
fn views_accept_nested_bounds_and_inline_iteration_across_waits() {
    let analysis = analyze_one(include_str!("fixtures/nested_views.sand"));
    let pack = compile(&analysis);
    let exported = pack
        .resources
        .iter()
        .filter(|(path, _)| path.ends_with(".mcfunction"))
        .map(|(_, value)| std::str::from_utf8(value).unwrap())
        .collect::<Vec<_>>();
    assert!(
        exported
            .iter()
            .any(|body| body.contains("scoreboard players operation"))
    );
    assert!(
        exported
            .iter()
            .any(|body| body.contains("data modify storage"))
    );
}

const MUTABLE: &str = include_str!("fixtures/mutable_views.sand");

#[test]
fn mutable_slice_parameters_accept_arrays_vectors_and_ranges_across_waits() {
    let source = include_str!("fixtures/mutable_slice_parameters.sand");
    compile(&analyze_one(source));
    let identical = source.replace(
        "array_range.borrow_slice_mut(1, 2)",
        "vector_range.borrow_slice_mut(0, 2)",
    );
    assert!(
        errors(&analyze_one(&identical))
            .iter()
            .any(|error| error.contains("exclusive access"))
    );
}

#[test]
fn mutable_views_and_borrow_parameters_share_guarded_addresses() {
    let analysis = analyze_one(MUTABLE);
    compile(&analysis);
    let program = serde_json::to_string(&analysis.program.unwrap()).unwrap();
    assert!(program.contains("borrow_"));
    assert!(program.contains("\"relation\":\"lt\""));
    assert!(program.contains("\"op\":\"suspend\""));
}

#[test]
fn mutable_views_reject_overlapping_access_and_explicit_borrows_reject_aliasing() {
    for (old, new, expected) in [
        (
            "view[index] += 6;",
            "values[1] = 9;",
            "already mutably borrowed",
        ),
        ("sub[0] += 1;", "view[1] += 1;", "already mutably borrowed"),
        (
            "exchange(view[0], head[0]);",
            "exchange(view[0], view[1]);",
            "must refer to disjoint storage",
        ),
        (
            "exchange(fixed[0], fixed[1]);",
            "exchange(fixed[0], fixed[index]);",
            "must refer to disjoint storage",
        ),
        (
            "exchange(pair.first, pair.second);",
            "exchange(pair.first, pair.first);",
            "must refer to disjoint storage",
        ),
        (
            "exchange(pair.first, pair.second);",
            "touch(pair, pair.first);",
            "must refer to disjoint storage",
        ),
        (
            "let mut values: Vec<number>",
            "let values: Vec<number>",
            "needs a mutable local",
        ),
        (
            "view[index] += 6;",
            "let _copied = values.len();",
            "already mutably borrowed",
        ),
        ("add(4, view[0])", "add(4, 7)", "not writable"),
        (
            "append_later(values);",
            "append_later(Extra.items);",
            "held across a wait must be local",
        ),
        (
            "for value in items { total += value; }",
            "items[0] = 1;",
            "this borrowed view is read-only",
        ),
    ] {
        let source = format!(
            "{}\nglobal state Extra {{ items: Vec<number> }}",
            MUTABLE.replacen(old, new, 1)
        );
        let diagnostics = errors(&analyze_one(&source));
        assert!(
            diagnostics.iter().any(|message| message.contains(expected)),
            "{expected}: {diagnostics:?}"
        );
    }
}
