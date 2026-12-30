use super::frictions::refused;
use super::*;

#[test]
fn a_buffer_wakes_what_watches_it() {
    let text = r#"
struct Cord(size: f32)
mut items: Buffer<i32> = [];
mut cords: Buffer<Cord> = [];
mut other: Buffer<i32> = [];
derive n = cords.count;
derive total = sum();
fn sum() -> i32 { mut t = 0; for v in items { t += v; } return t; }
fn grow(b: &mut Buffer<i32>) { b.push(5); }
mut tick = 0;
system Step {
    tick += 1;
    if tick == 2 { cords.push(Cord {1.0}); }
    if tick == 3 { cords[0].size = 2.0; }
    if tick == 4 { cords[0].size = 2.0; other.push(1); }
    if tick == 5 { cords.clear(); cords.push(Cord {3.0}); }
    if tick == 6 { grow(&mut items); }
    if tick == 7 { grow(&mut other);  }
    if tick == 8 { items[0] = 6; }
    if tick == 9 { items[0] = 2; items.push(4); }
    if tick == 10 { parallel for i in 0..items.count { items[i] = 1; } }
    if tick == 11 { for &mut c in cords { c.size += 1; } }
    if tick == 12 { stop; }
}
system OnCount when changed cords.count after Step { println("{tick} count {cords.count}"); }
system OnList when changed cords after Step { println("{tick} cords"); }
system OnItems when changed items after Step { println("{tick} items"); }
system OnTotal when changed (total, n) after Step { println("{tick} total {total} n {n}"); }
"#;
    let expected = "1 count 0\n1 cords\n1 items\n1 total 0 n 0\n2 count 1\n2 cords\n2 total 0 n 1\n3 cords\n5 cords\n6 items\n6 total 5 n 1\n8 items\n8 total 6 n 1\n9 items\n10 items\n10 total 2 n 1\n11 cords\n";
    for output in run_llvm(text, &["--ticks", "14"]) {
        assert_eq!(String::from_utf8(success(output)).unwrap(), expected);
    }
}

#[test]
fn a_bound_value_follows_a_buffer() {
    let text = r#"
mut cords: Buffer<f32> = [];
mut pick = 0u32;
mut n = 0;
struct Lamp(lit: bool = false, value: f32 = 0)
derive Shown for (l: Lamp) { long = cords.count > 1; at = if pick < cords.count { cords[pick] } else { -l.value }; }
lamp { Lamp: {value: 4} }
system Step {
    n += 1;
    if n == 2 { cords.push(1); }
    if n == 3 { cords.push(7); }
    if n == 4 { cords[0] = 9; }
    if n == 5 { pick = 1; }
    if n == 6 { cords[1] = 3; }
    if n == 7 { cords.clear(); }
}
system Show after Step { if let s = lamp[Shown] { print("{s.long} {s.at}, "); } }
"#;
    let expected = "false -4, false 1, true 1, true 9, true 7, true 3, false -4, ";
    for output in run_llvm(text, &["--ticks", "7"]) {
        assert_eq!(String::from_utf8(success(output)).unwrap(), expected);
    }
}

#[test]
fn a_watched_buffer_keeps_the_rules_of_a_reaction() {
    refused(
        "mut list: Buffer<i32> = [];\nsystem Fill when changed list { list.push(1); }",
        "E327",
        "own sources",
    );
    refused(
        "mut list: Buffer<i32> = [];\nsystem Fill when changed list.count { list.push(1); }",
        "E327",
        "own sources",
    );
    refused(
        "mut list: Buffer<i32> = [];\nderive all = list;",
        "E306",
        "buffer",
    );
}
