//! `recs play`: a scenario file prepares a game, plays it with scripted input
//! and checks conditions after given ticks. The conditions become a generated
//! system, so the type checker covers them like the rest of the game.
use crate::source::Program;
use std::fmt::Write;

/// A `tests/*.play` file. Lines are numbered from one.
#[derive(Debug, Default)]
pub struct Scenario {
    pub title: String,
    pub requirement: String,
    /// A duration literal, given to `--tick-period`.
    pub step: String,
    pub given: Vec<(usize, String)>,
    /// The steps of `--input`.
    pub input: String,
    pub expect: Vec<Expectation>,
    pub images: Vec<Image>,
    pub end: u64,
}

#[derive(Debug)]
pub struct Expectation {
    pub line: usize,
    pub tick: u64,
    pub condition: String,
}

#[derive(Debug)]
pub struct Image {
    pub line: usize,
    pub tick: u64,
    pub sentence: String,
}

impl Scenario {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut out = Self {
            step: "16ms".into(),
            ..Self::default()
        };
        let mut end = None;
        for (index, raw) in text.lines().enumerate() {
            let line = index + 1;
            let raw = raw.trim();
            if raw.is_empty() || raw.starts_with("//") {
                continue;
            }
            let (word, rest) = raw.split_once(char::is_whitespace).unwrap_or((raw, ""));
            let rest = rest.trim();
            let wrong = |what: &str| format!("line {line}: {what}");
            match word {
                "scenario" => {
                    out.title = quoted(rest).ok_or_else(|| wrong("expected scenario \"title\""))?
                }
                "requirement" => {
                    out.requirement =
                        quoted(rest).ok_or_else(|| wrong("expected requirement \"sentence\""))?
                }
                "step" => {
                    if !rest.starts_with(|c: char| c.is_ascii_digit())
                        || rest.contains(char::is_whitespace)
                    {
                        return Err(wrong("expected a duration such as step 16ms"));
                    }
                    out.step = rest.into();
                }
                "given" => {
                    if rest.is_empty() {
                        return Err(wrong("expected a statement after given"));
                    }
                    let close = if rest.ends_with([';', '}']) { "" } else { ";" };
                    out.given.push((line, format!("{rest}{close}")));
                }
                "input" => {
                    if rest.is_empty() {
                        return Err(wrong("expected steps such as input 5-40:Right"));
                    }
                    if !out.input.is_empty() {
                        out.input.push(' ');
                    }
                    out.input.push_str(rest);
                }
                "at" => {
                    let (tick, rest) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
                    let tick = tick
                        .parse()
                        .ok()
                        .filter(|&tick| tick > 0)
                        .ok_or_else(|| wrong("expected a tick from 1 after at"))?;
                    let (what, rest) = rest
                        .trim()
                        .split_once(char::is_whitespace)
                        .unwrap_or(("", ""));
                    let rest = rest.trim();
                    match what {
                        "expect" if !rest.is_empty() => out.expect.push(Expectation {
                            line,
                            tick,
                            condition: rest.trim_end_matches(';').into(),
                        }),
                        "image" => out.images.push(Image {
                            line,
                            tick,
                            sentence: quoted(rest)
                                .ok_or_else(|| wrong("expected at N image \"sentence\""))?,
                        }),
                        _ => {
                            return Err(wrong(
                                "expected at N expect condition, or at N image \"sentence\"",
                            ));
                        }
                    }
                }
                "end" => {
                    end = Some(
                        rest.parse::<u64>()
                            .ok()
                            .filter(|&tick| tick > 0)
                            .ok_or_else(|| wrong("expected a tick after end"))?,
                    )
                }
                _ => {
                    return Err(wrong(
                        "expected scenario, requirement, step, given, input, at or end",
                    ));
                }
            }
        }
        if out.expect.is_empty() && out.images.is_empty() {
            return Err("a scenario needs at least one `at N expect condition`".into());
        }
        let last = out
            .expect
            .iter()
            .map(|e| e.tick)
            .chain(out.images.iter().map(|i| i.tick))
            .max();
        out.end = end.unwrap_or(0).max(last.unwrap_or(1));
        Ok(out)
    }
}

fn quoted(text: &str) -> Option<String> {
    let inner = text.strip_prefix('"')?.strip_suffix('"')?;
    (!inner.is_empty()).then(|| inner.replace("\\\"", "\""))
}

/// The part before a comparison outside of any bracket or string.
fn left_side(condition: &str) -> Option<&str> {
    let bytes = condition.as_bytes();
    let (mut depth, mut text, mut found) = (0, false, None);
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if text => i += 1,
            b'"' => text = !text,
            _ if text => {}
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'&' | b'|' if depth == 0 && bytes.get(i + 1) == Some(&bytes[i]) => return None,
            b'=' | b'!' if depth == 0 && bytes.get(i + 1) == Some(&b'=') => {
                found = found.or(Some(i));
                i += 1;
            }
            b'<' | b'>' if depth == 0 && bytes.get(i + 1) != Some(&bytes[i]) => {
                found = found.or(Some(i))
            }
            b'<' | b'>' if depth == 0 => i += 1,
            _ => {}
        }
        i += 1;
    }
    let left = condition[..found?].trim();
    (!left.is_empty() && !left.contains('"')).then_some(left)
}

/// Prints each element of the interface at the tick of an image, for
/// `interface::Interface`: its box in its parent, its paint and its text.
const BOXES: &str = "
    for __id: entity, &__b: UiLayout, &__a: UiAppearance, &__p: UiPosition, (ChildOf, as __up) {
        println(\"@ui box {__Play.tick} {__id} {__up} {__b.x} {__b.y} {__b.width} {__b.height} {__b.content_x} {__b.content_y} {__b.extent_width} {__b.extent_height} {__a.opacity} {__p.z_index} {__a.visibility == UiVisibility.Visible}\");
    }
    for __id: entity, &__c: UiBackground { if __c.color.a > 40 { println(\"@ui back {__Play.tick} {__id}\"); } }
    for __id: entity, &__t: UiText { if __t.value != \"\" { println(\"@ui text {__Play.tick} {__id} {__t.value}\"); } }
";

/// The names of `ui` exist only in a program that uses it.
fn has_interface(program: &Program) -> bool {
    let source = program.source(crate::source::FileId(0));
    crate::parse_compact(&source).is_ok_and(|ast| {
        ast.declarations().any(|(_, node)| match node.kind {
            crate::syntax::ast::Decl::Struct { name, .. } => {
                ast.spelling(&source, name.symbol) == Some("UiLayout")
            }
            _ => false,
        })
    })
}

/// Link the preparation and the checks of several scenarios to a game. The
/// program runs the one whose index is in `RECS_CHOSEN`, else the first. Each
/// check prints `@play NUMBER true|false`, and with `values`, `@value NUMBER LEFT`
/// for a comparison. Returns the scenario and its line for each generated line.
pub fn stage(
    program: &mut Program,
    scenarios: &[&Scenario],
    values: bool,
) -> Result<Vec<(usize, usize)>, String> {
    let mut out = String::new();
    let mut lines = Vec::new();
    let mut put = |case: usize, origin: usize, text: &str| {
        writeln!(out, "{text}").unwrap();
        lines.extend(text.split('\n').map(|_| (case, origin)));
    };
    put(0, 0, "private resource __Play(tick: u64 = 0)");
    put(0, 0, "phase __PlayCheck after Update");
    let mut before: Option<String> = None;
    for (case, scenario) in scenarios.iter().enumerate() {
        for (index, (line, statement)) in scenario.given.iter().enumerate() {
            let name = format!("__PlayGiven{case}_{index}");
            let after = before.map_or(String::new(), |before| format!(" after {before}"));
            put(
                case,
                *line,
                &format!("system {name} in Startup{after} {{ if __chosen(0u32) == {case}u32 {{"),
            );
            put(case, *line, statement);
            put(case, *line, "} }");
            before = Some(name);
        }
    }
    let interface = has_interface(program);
    put(
        0,
        0,
        "system __PlayRun in __PlayCheck {\n    __Play.tick += 1;",
    );
    for (case, scenario) in scenarios.iter().enumerate() {
        put(case, 0, &format!("    if __chosen(0u32) == {case}u32 {{"));
        for (index, expect) in scenario.expect.iter().enumerate() {
            let mut put = |text: &str| put(case, expect.line, text);
            put(&format!("    if __Play.tick == {} {{", expect.tick));
            put(&format!("if {}", expect.condition));
            put(&format!(
                "{{ println(\"@play {index} true\"); }} else {{ println(\"@play {index} false\");"
            ));
            if values && let Some(left) = left_side(&expect.condition) {
                put(&format!("println(\"@value {index} {{{left}}}\");"));
            }
            put("} }");
        }
        put(case, 0, "    }");
    }
    // The boxes are the same for every scenario: their code is there once.
    let pictures: Vec<_> = (scenarios.iter().enumerate())
        .flat_map(|(case, scenario)| scenario.images.iter().map(move |image| (case, image.tick)))
        .filter(|(_, tick)| *tick > 0)
        .map(|(case, tick)| format!("__chosen(0u32) == {case}u32 && __Play.tick == {tick}"))
        .collect();
    if !pictures.is_empty() && interface {
        put(0, 0, "    mut __shown = false;");
        for picture in &pictures {
            put(0, 0, &format!("    if {picture} {{ __shown = true; }}"));
        }
        put(0, 0, &format!("    if __shown {{ {BOXES} }}"));
    }
    put(0, 0, "}");
    program.link_generated("scenario", &out)?;
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scenario_reports_its_wrong_line_and_ends_after_its_last_check() {
        let text = "scenario \"Coin\"\nrequirement \"Coins \\\"count\\\"\"\n// note\ngiven transition Game.Playing\n\
                    input 5-9:Right\ninput 12:Space\nat 60 expect score == 1;\nat 70 image \"gone\"\nend 10";
        let scenario = Scenario::parse(text).unwrap();
        assert_eq!(scenario.requirement, "Coins \"count\"");
        assert_eq!(scenario.given, [(4, "transition Game.Playing;".into())]);
        assert_eq!(scenario.input, "5-9:Right 12:Space");
        assert_eq!(scenario.expect[0].condition, "score == 1");
        assert_eq!(scenario.end, 70);
        for (text, line) in [
            ("at 0 expect a", "line 1"),
            ("end 5\nat x", "line 2"),
            ("scenario x", "line 1"),
        ] {
            assert!(Scenario::parse(text).unwrap_err().contains(line), "{text}");
        }
        assert!(Scenario::parse("scenario \"x\"").is_err());
    }

    #[test]
    fn only_a_lone_comparison_has_a_value_to_show() {
        assert_eq!(left_side("score == 1"), Some("score"));
        assert_eq!(left_side("f(a < b) >= 2"), Some("f(a < b)"));
        assert_eq!(left_side("a << 2 != 4"), Some("a << 2"));
        assert_eq!(left_side("a == 1 && b == 2"), None);
        assert_eq!(left_side("Game.Over"), None);
    }
}
