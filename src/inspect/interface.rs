//! What is wrong with the interface at one moment: texts over each other, cut
//! by the window, larger than their panel, too small. It reads the lines that
//! `stage` prints at the tick of an image.
use std::collections::{BTreeMap, BTreeSet};

/// An overlap under this many units is a matter of rounding.
const SLACK: f32 = 3.0;
/// The height of a line that is hard to read, about 12 units of letters.
const TINY: f32 = 16.0;
/// Above it: tooltips and menus, which cover the rest on purpose.
const OVERLAY: i64 = 1000;

#[derive(Clone, Copy, Default)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Rect {
    fn meets(&self, other: &Self) -> bool {
        let over = |a: f32, n: f32, b: f32, m: f32| (a + n).min(b + m) - a.max(b);
        over(self.x, self.w, other.x, other.w) > SLACK
            && over(self.y, self.h, other.y, other.h) > SLACK
    }

    fn holds(&self, other: &Self) -> bool {
        other.x >= self.x - SLACK
            && other.y >= self.y - SLACK
            && other.x + other.w <= self.x + self.w + SLACK
            && other.y + other.h <= self.y + self.h + SLACK
    }
}

struct Node {
    up: u64,
    rect: Rect,
    extent: (f32, f32),
    opacity: f32,
    level: i64,
    visible: bool,
}

#[derive(Default)]
struct Moment {
    nodes: BTreeMap<u64, Node>,
    backs: BTreeSet<u64>,
    texts: BTreeMap<u64, String>,
}

/// Each moment by its tick.
#[derive(Default)]
pub struct Interface {
    moments: BTreeMap<u64, Moment>,
}

impl Interface {
    /// Whether the line belongs to the report.
    pub fn read(&mut self, line: &str) -> bool {
        let Some(rest) = line.strip_prefix("@ui ") else {
            return false;
        };
        let _ = self.parse(rest);
        true
    }

    fn parse(&mut self, line: &str) -> Option<()> {
        let mut words = line.splitn(4, ' ');
        let (kind, tick) = (words.next()?, words.next()?.parse().ok()?);
        let id = number(words.next()?)?;
        let rest = words.next().unwrap_or("");
        let moment = self.moments.entry(tick).or_default();
        match kind {
            "box" => {
                let words: Vec<_> = rest.split(' ').collect();
                let n = |index: usize| words.get(index)?.parse::<f32>().ok();
                moment.nodes.insert(
                    id,
                    Node {
                        up: number(words.first()?)?,
                        rect: Rect {
                            x: n(1)?,
                            y: n(2)?,
                            w: n(3)?,
                            h: n(4)?,
                        },
                        extent: (n(7)?, n(8)?),
                        opacity: n(9)?,
                        level: words.get(10)?.parse().ok()?,
                        visible: *words.get(11)? == "true",
                    },
                );
            }
            "back" => drop(moment.backs.insert(id)),
            "text" => drop(moment.texts.insert(id, rest.into())),
            _ => {}
        }
        Some(())
    }

    /// The faults of each moment, and the words that it shows.
    pub fn faults(&self) -> Vec<(u64, Vec<String>, usize)> {
        self.moments
            .iter()
            .map(|(&tick, moment)| {
                let (faults, words) = moment.faults();
                (tick, faults, words)
            })
            .collect()
    }
}

/// An entity prints as a number.
fn number(word: &str) -> Option<u64> {
    word.trim_start_matches('#').parse().ok()
}

fn short(text: &str) -> String {
    let mut out: String = text.chars().take(40).collect();
    if out.len() < text.len() {
        out.push('…');
    }
    out
}

impl Moment {
    /// The node, then those that hold it, up to the root.
    fn chain(&self, id: u64) -> Vec<u64> {
        let mut out = vec![id];
        while let Some(node) = self
            .nodes
            .get(out.last().unwrap())
            .filter(|node| self.nodes.contains_key(&node.up))
        {
            if out.len() > 64 {
                break;
            }
            out.push(node.up);
        }
        out
    }

    fn place(&self, chain: &[u64]) -> Rect {
        let (x, y) = chain
            .iter()
            .map(|id| &self.nodes[id].rect)
            .fold((0.0, 0.0), |(x, y), r| (x + r.x, y + r.y));
        Rect {
            x,
            y,
            ..self.nodes[&chain[0]].rect
        }
    }

    fn faults(&self) -> (Vec<String>, usize) {
        let mut out = Vec::new();
        let mut words = 0;
        let shown: Vec<_> = self
            .nodes
            .keys()
            .map(|&id| self.chain(id))
            .filter(|chain| {
                chain.iter().all(|id| {
                    let n = &self.nodes[id];
                    n.visible && n.opacity > 0.3 && n.level < OVERLAY
                }) && self.nodes[&chain[0]].rect.w > 0.0
                    && self.nodes[&chain[0]].rect.h > 0.0
            })
            .collect();
        // A screen over the game covers what is under it: its root comes last.
        let covers = |id: &u64| self.backs.contains(id);
        let cover = shown
            .iter()
            .filter(|chain| chain.len() == 1 && covers(&chain[0]))
            .map(|chain| chain[0])
            .max();
        let mut boxes: Vec<(Vec<u64>, Rect, Option<&str>)> = Vec::new();
        for chain in shown {
            let root = *chain.last().unwrap();
            if cover.is_some_and(|cover| cover != root) {
                continue;
            }
            let (node, mut rect) = (&self.nodes[&chain[0]], self.place(&chain));
            let window = self.nodes[&root].rect;
            let text = self.texts.get(&chain[0]).map(|text| &**text);
            if let Some(text) = text {
                words += text
                    .split_whitespace()
                    .filter(|word| word.chars().any(char::is_alphabetic))
                    .count();
                let line = short(text);
                if node.extent.1 > 0.0 && node.extent.1 < TINY {
                    out.push(format!("`{line}` is too small to read"));
                }
                // Where the letters are, not the whole box.
                if !self.backs.contains(&chain[0]) && node.extent.0 > 0.0 {
                    if node.extent.0 > rect.w + SLACK {
                        rect.w = node.extent.0;
                    }
                    rect.h = rect.h.max(node.extent.1);
                }
                if !window.holds(&rect) {
                    out.push(format!("`{line}` is cut by the edge of the window"));
                }
                if let Some(at) = chain[1..]
                    .iter()
                    .position(|id| self.backs.contains(id) && *id != root)
                    && !self.place(&chain[at + 1..]).holds(&rect)
                {
                    out.push(format!("`{line}` leaves its panel"));
                }
            } else if !self.backs.contains(&chain[0]) || chain.len() == 1 {
                continue;
            }
            boxes.push((chain, rect, text));
        }
        // Two things that do not hold each other.
        let name = |(chain, _, text): &(Vec<u64>, Rect, Option<&str>)| match text {
            Some(text) => Some(short(text)),
            None => boxes
                .iter()
                .find(|(inside, _, text)| text.is_some() && inside.contains(&chain[0]))
                .and_then(|(_, _, text)| text.map(short)),
        };
        let mut pairs = BTreeSet::new();
        for (index, a) in boxes.iter().enumerate() {
            for b in &boxes[index + 1..] {
                let family = a.0.contains(&b.0[0]) || b.0.contains(&a.0[0]);
                if !family && a.1.meets(&b.1) {
                    let of = |found: Option<String>| {
                        found.unwrap_or_else(|| "a panel without text".into())
                    };
                    let (a, b) = (of(name(a)), of(name(b)));
                    if a != b {
                        pairs.insert(if a < b { (a, b) } else { (b, a) });
                    }
                }
            }
        }
        out.extend(
            pairs
                .into_iter()
                .take(6)
                .map(|(a, b)| format!("`{a}` and `{b}` are over each other")),
        );
        (out, words)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_that_meet_leave_or_vanish_are_told() {
        let mut found = Interface::default();
        for line in [
            "@ui box 5 1 0 0 0 1280 720 0 0 0 0 1 0 true",
            "@ui box 5 2 1 100 100 200 40 0 0 0 0 1 0 true",
            "@ui box 5 3 2 10 10 180 20 0 0 260 20 1 0 true",
            "@ui box 5 4 1 120 110 90 20 0 0 90 20 1 0 true",
            "@ui box 5 5 1 1250 600 90 20 0 0 90 20 1 0 true",
            "@ui box 5 6 1 120 110 90 20 0 0 90 20 1 0 false",
            "@ui back 5 2",
            "@ui text 5 3 A long title",
            "@ui text 5 4 Over it",
            "@ui text 5 5 Cut",
            "@ui text 5 6 Hidden",
        ] {
            assert!(found.read(line));
        }
        let (tick, faults, words) = found.faults().remove(0);
        assert_eq!((tick, words), (5, 6));
        assert_eq!(
            faults,
            [
                "`A long title` leaves its panel",
                "`Cut` is cut by the edge of the window",
                "`A long title` and `Over it` are over each other",
            ]
        );
    }
}
