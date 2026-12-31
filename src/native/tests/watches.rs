use super::frictions::refused;
use super::*;

#[test]
fn a_buffer_wakes_what_watches_it() {
    let text = r#"
struct Cord(size: f32)
resource Var(items: Buffer<i32> = [], cords: Buffer<Cord> = [], other: Buffer<i32> = [], n: u32 = bind Var.cords.count, total: i32 = bind sum(), tick: i32 = 0)
fn sum() -> i32 { mut t = 0; for v in Var.items { t += v; } return t; }
fn grow(b: &mut Buffer<i32>) { b.push(5); }
system Step {
    Var.tick += 1;
    if Var.tick == 2 { Var.cords.push(Cord {1.0}); }
    if Var.tick == 3 { Var.cords[0].size = 2.0; }
    if Var.tick == 4 { Var.cords[0].size = 2.0; Var.other.push(1); }
    if Var.tick == 5 { Var.cords.clear(); Var.cords.push(Cord {3.0}); }
    if Var.tick == 6 { grow(&mut Var.items); }
    if Var.tick == 7 { grow(&mut Var.other);  }
    if Var.tick == 8 { Var.items[0] = 6; }
    if Var.tick == 9 { Var.items[0] = 2; Var.items.push(4); }
    if Var.tick == 10 { parallel for i in 0..Var.items.count { Var.items[i] = 1; } }
    if Var.tick == 11 { for &mut c in Var.cords { c.size += 1; } }
    if Var.tick == 12 { stop; }
}
on changed(Var.cords.count) as OnCount after Step { println("{Var.tick} count {Var.cords.count}"); }
on changed(Var.cords) as OnList after Step { println("{Var.tick} cords"); }
on changed(Var.items) as OnItems after Step { println("{Var.tick} items"); }
on changed(Var.total, Var.n) as OnTotal after Step { println("{Var.tick} total {Var.total} n {Var.n}"); }
"#;
    let expected = "1 count 0\n1 cords\n1 items\n1 total 0 n 0\n2 count 1\n2 cords\n2 total 0 n 1\n3 cords\n5 cords\n6 items\n6 total 5 n 1\n8 items\n8 total 6 n 1\n9 items\n10 items\n10 total 2 n 1\n11 cords\n";
    for output in run_llvm(text, &["--ticks", "14"]) {
        assert_eq!(String::from_utf8(success(output)).unwrap(), expected);
    }
}

#[test]
fn a_bound_value_follows_a_buffer() {
    let text = r#"
resource Var(cords: Buffer<f32> = [], pick: u32 = 0u32, n: i32 = 0)
struct Lamp(lit: bool = false, value: f32 = 0)
struct Shown(long: bool = false, at: f32 = 0.0)
lamp { Shown: {long: bind Var.cords.count > 1, at: bind if Var.pick < Var.cords.count { Var.cords[Var.pick] } else { -4.0 }} }
system Step {
    Var.n += 1;
    if Var.n == 2 { Var.cords.push(1); }
    if Var.n == 3 { Var.cords.push(7); }
    if Var.n == 4 { Var.cords[0] = 9; }
    if Var.n == 5 { Var.pick = 1; }
    if Var.n == 6 { Var.cords[1] = 3; }
    if Var.n == 7 { Var.cords.clear(); }
}
system Show after Step { if let s = lamp[Shown] { print("{s.long} {s.at}, "); } }
"#;
    let text = format!("use engine;{text}");
    let expected = "false 0, false -4, false 1, true 1, true 9, true 7, true 3, ";
    for output in run_llvm(&text, &["--ticks", "7"]) {
        assert_eq!(String::from_utf8(success(output)).unwrap(), expected);
    }
}

#[test]
fn a_watched_buffer_keeps_the_rules_of_a_reaction() {
    refused(
        "resource Var(list: Buffer<i32> = [])\non changed(Var.list) as Fill { Var.list.push(1); }",
        "E327",
        "own sources",
    );
    refused(
        "resource Var(list: Buffer<i32> = [])\non changed(Var.list.count) as Fill { Var.list.push(1); }",
        "E327",
        "own sources",
    );
    refused(
        "resource Var(list: Buffer<i32> = [], all: list = bind Var.list)\n",
        "E306",
        "buffer",
    );
}
