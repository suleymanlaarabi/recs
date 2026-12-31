use super::frictions::refused;
use super::*;

#[test]
fn a_buffer_sorts_and_holds_a_heap() {
    let text = r#"
struct Who(rank: u32, at: u32)
struct Item(cost: f32, who: Who)
mut list: Buffer<Item> = [];
mut nums: Buffer<i32> = [];
fn order(l: &mut Buffer<Item>) { l.sort_by(who.rank); }
fn show(l: &Buffer<Item>) { for v in l { print("{v.cost}/{v.who.rank}/{v.who.at} "); } println(""); }
system Run in Startup {
    for i in 0..9 { list.push(Item {(hash(i as u32) % 7) as f32, {hash(i as u32) % 5, i as u32}}); }
    show(&list);
    list.sort_by(cost); show(&list);
    list.sort_by(-cost); show(&list);
    order(&mut list); show(&list);
    nums.sort_by(); nums.pop_min(); println(nums.count);
    for i in 0..12 { nums.push((hash(i as u32) % 20) as i32 - 10); }
    nums.sort_by(); for v in nums { print("{v} "); } println("");
    list.clear();
    for i in 0..9 { list.push_min(Item {(hash(i as u32) % 7) as f32, {0, i as u32}}, cost); }
    while list.count > 0 { let top = list[0].cost; list.pop_min(cost); print("{top} "); }
    mut big: Buffer<u32> = [];
    for i in 0..3000 { big.push(hash(i as u32) % 900); }
    big.sort_by();
    mut wrong = 0;
    for i in 1..3000 { if big[i] < big[i - 1] { wrong += 1; } }
    println("{wrong} {big.count}");
}
"#;
    let expected = "0/0/0 5/2/1 4/0/2 3/3/3 4/1/4 3/1/5 0/2/6 5/3/7 0/3/8 \n0/0/0 0/2/6 0/3/8 3/3/3 3/1/5 4/0/2 4/1/4 5/2/1 5/3/7 \n5/2/1 5/3/7 4/0/2 4/1/4 3/3/3 3/1/5 0/0/0 0/2/6 0/3/8 \n4/0/2 0/0/0 4/1/4 3/1/5 5/2/1 0/2/6 5/3/7 3/3/3 0/3/8 \n0\n-10 -9 -5 -4 -3 2 3 3 8 8 9 9 \n0 0 0 3 3 4 4 5 5 0 3000\n";
    for output in run_llvm(text, &["--ticks", "1"]) {
        assert_eq!(String::from_utf8(success(output)).unwrap(), expected);
    }
    let list = "struct P(a: i32) mut b: Buffer<P> = []; system R";
    refused(
        &format!("{list} {{ b.sort_by(a + 1); }}"),
        "E205",
        "field of the elements",
    );
    refused(
        &format!("{list} {{ b.push_min(); }}"),
        "E205",
        "number of arguments",
    );
    refused(&format!("{list} {{ b.sort_by(z); }}"), "E308", "");
}

#[test]
fn a_place_reads_and_writes_the_variable_it_names() {
    let text = r#"
struct Bottom(waist: f32 = 3, lit: bool = true)
mut bottom: Bottom = Bottom {};
mut gap: f32 = 2;
mut front: f32 = 1;
struct Grip(up: place f32, across: place f32 = place none)
const GRIPS: [Grip; 2] = [Grip {place bottom.waist}, Grip {place gap, place front}];
fn total() -> f32 { return front + gap + bottom.waist; }
fn solve(s: place f32) { let from = s.value; s.value = from + 1; s.value *= 2; println("{from} {s.value} {total()}"); }
system Run in Startup {
    for i in 0..2 { let g = GRIPS[i]; solve(g.up); if g.across != place none { solve(g.across); } }
    let b = place bottom.lit;
    b.value = !b.value;
    println("{bottom.lit} {b == place bottom.lit}");
}
system Watch when changed gap { println("gap {gap}"); }
"#;
    let expected = "3 8 11\n2 6 15\n1 4 18\nfalse true\ngap 6\n";
    check_run(text, 3, 16_000_000, expected, None);
    let empty = "mut a: f32 = 1; fn f(s: place f32) { println(s.value); } system R { f(place a); f(place none); }";
    for output in run_llvm(empty, &["--ticks", "1"]) {
        assert!(String::from_utf8_lossy(&output.stderr).contains("N111"));
    }
    refused(
        "const K: f32 = 1; system R { let p = place K; }",
        "E306",
        "mut global",
    );
    refused(
        "mut l: Buffer<f32> = []; system R { let p = place l; }",
        "E306",
        "one value",
    );
    refused(
        "mut a: i32 = 1; mut b: f32 = 1; fn f(s: place f32) {} system R { f(place a); f(place b); }",
        "E305",
        "place f32",
    );
}

#[test]
fn a_track_is_a_function_of_time() {
    let text = r#"
use engine;
track Lift(cycle: 50s) -> f32 { 1s: 0, 4.8s: 5.2 ease Smooth, 12.4s: 5.2, 16.2s: 0 ease Smooth }
track Path -> Vec2 { 0s: Vec2 {0, 0}, 2s: Vec2 {4, 2}, 3s: Vec2 {4, 0} ease Out, 4s: Vec2 {} ease Step }
track Way -> Quat { 0s: rotation_y(0deg), 1s: rotation_y(90deg) }
track Dye -> Color { 0s: #ff0000, 1s: #0000ff }
track Hop(cycle: 2s) -> f32 { 0s: 0, 1s: 1 ease Bounce, 2s: 0 ease Elastic }
fn same(a: f32, b: f32) -> bool { return abs(a - b) < 0.00001; }
system Run in Startup {
    mut wrong = 0;
    for i in 0..60 {
        let t = i * 0.8f32;
        let want = 5.2 * (smoothstep(1, 4.8, t) - smoothstep(12.4, 16.2, t));
        if !same(Lift(t), want) || !same(Lift(t + 50), want) { wrong += 1; }
    }
    println("{wrong} {Lift(3)} {Lift(100003s) - Lift(3) == 0} {Lift(-47)}");
    println("{Path(1).x} {Path(2.5).y} {Path(3.5).x} {Path(9).x} {Way(0.5).y} {Dye(0.5).r} {Hop(0.25)} {Hop(1)}");
}
"#;
    let expected = "0 2.8050735 true 2.8050735\n2 0.5 4 0 0.38268343 187 0.47265625 1\n";
    for output in run_llvm(text, &["--ticks", "1"]) {
        assert_eq!(String::from_utf8(success(output)).unwrap(), expected);
    }
    refused(
        "use engine; track A -> f32 { 2s: 0, 1s: 1 }",
        "E205",
        "must increase",
    );
    refused(
        "use engine; track A(cycle: 1s) -> f32 { 2s: 0 }",
        "E205",
        "end of the cycle",
    );
    refused(
        "use engine; track A -> bool { 2s: true, 3s: false }",
        "E309",
        "no function lerp takes bool",
    );
    refused(
        "use engine; mut v = 1.0f32; track A -> f32 { 2s: v }",
        "E3",
        "",
    );
}

#[test]
fn a_generic_declaration_takes_types_and_fields() {
    let text = r#"
use engine;
struct Tween<F>(to: F.Type, over: duration, from: F.Type = to, spent: duration = 0ns)
event Tweened<F>(target: entity)
system Tweens<F> for (id: entity, &mut v: F, &mut t: Tween<F>) {
    if t.spent == 0ns { t.from = v; }
    t.spent = min(t.spent + time.delta, t.over);
    v = lerp(t.from, t.to, (t.spent.seconds() / t.over.seconds()) as f32);
    if t.spent == t.over { id.remove(Tween<F>); emit Tweened<F>(id); }
}
struct Pair<A, B>(a: A, b: B)
fn second<A, B>(p: &Pair<A, B>) -> B { return p.b; }
fn read<F>(id: entity, none: F.Type) -> F.Type { if let v = id[F] { return v; } return none; }
struct Lamp(power: f32 = 0, lit: bool = false)
ball { Transform3d: {{0, 0, 0}} Lamp }
system Go in Startup {
    ball.add(Tween<Transform3d.position>, {{4, 0, 0}, 40ms});
    ball.add(Tween<Lamp.power>, {10, 20ms});
    let p = Pair<u32, Pair<f32, bool>> {7, {2.5, true}};
    println("{p.a} {second<u32, Pair<f32, bool>>(&p).a} {read<Lamp.lit>(ball, true)}");
}
on Tweened<Lamp.power>(e) { println("lamp"); }
on<F> Tweened<F>(e) { println("any"); }
system Show for (p: Transform3d.position, w: Lamp.power) where p.x > 0 after Tweens<Transform3d.position> after Tweens<Lamp.power> { println("{p.x} {w}"); }
system Light in Shutdown {
    for &mut lit: Lamp.lit where !lit { lit = true; }
    if let lit = ball[Lamp].lit { println(lit); }
}
"#;
    for output in run_llvm(text, &["--ticks", "5", "--tick-period", "10ms"]) {
        let shown = String::from_utf8(success(output)).unwrap();
        let mut lines: Vec<_> = shown.lines().collect();
        // Two handlers of one event have no order between them.
        assert_eq!(lines.iter().filter(|&&line| line == "any").count(), 2);
        assert_eq!(lines.iter().filter(|&&line| line == "lamp").count(), 1);
        lines.retain(|&line| line != "any" && line != "lamp");
        assert_eq!(
            lines,
            ["7 2.5 false", "1 5", "2 10", "3 10", "4 10", "4 10", "true"]
        );
    }
    refused("system Lost<K> {}", "E205", "which arguments");
    refused(
        "struct L<A, B>(a: A, b: B) x { L<u32>: {1, 2} }",
        "E205",
        "takes 2 arguments",
    );
    refused(
        "struct T<F>(to: F.Type) struct C(a: f32) x { T<C.b>: {1} }",
        "E306",
        "no single value",
    );
    refused(
        "struct More<T>(n: u32 = 0) fn grow<T>() { grow<More<T>>(); } system R { grow<u32>(); }",
        "E205",
        "too many instances",
    );
}
