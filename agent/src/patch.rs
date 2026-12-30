//! The difference between two states of the code, as a patch.
use crate::draft::Files;
use std::collections::BTreeSet;
use std::fmt::Write as _;

pub fn patch(old: &Files, new: &Files) -> String {
    let mut out = String::new();
    for name in old.keys().chain(new.keys()).collect::<BTreeSet<_>>() {
        if old.get(name) == new.get(name) || !name.ends_with(".ecs") {
            continue;
        }
        let text = |files: &Files| {
            files
                .get(name)
                .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
                .unwrap_or_default()
        };
        let side = |files: &Files, mark: &str| {
            if files.contains_key(name) {
                format!("{mark}/{name}")
            } else {
                "/dev/null".into()
            }
        };
        let _ = write!(
            out,
            "--- {}\n+++ {}\n{}",
            side(old, "a"),
            side(new, "b"),
            hunks(&lines(&text(old), &text(new)))
        );
    }
    out
}

/// The changed lines with two lines around them.
fn hunks(all: &[(char, &str)]) -> String {
    let near = |index: usize| {
        all[index.saturating_sub(2)..(index + 3).min(all.len())]
            .iter()
            .any(|(mark, _)| *mark != ' ')
    };
    let (mut out, mut old, mut new, mut index) = (String::new(), 1, 1, 0);
    while index < all.len() {
        if !near(index) {
            // Far from a change, a line is on both sides.
            (old, new, index) = (old + 1, new + 1, index + 1);
            continue;
        }
        let end = (index..all.len())
            .find(|index| !near(*index))
            .unwrap_or(all.len());
        let count = |other: char| {
            all[index..end]
                .iter()
                .filter(|(mark, _)| *mark != other)
                .count()
        };
        let (before, after) = (count('+'), count('-'));
        // An empty side counts from the line before it.
        let _ = writeln!(
            out,
            "@@ -{},{before} +{},{after} @@",
            old - usize::from(before == 0),
            new - usize::from(after == 0)
        );
        for (mark, line) in &all[index..end] {
            let _ = writeln!(out, "{mark}{line}");
        }
        (old, new, index) = (old + before, new + after, end);
    }
    out
}

/// All lines of both texts, with their mark.
fn lines<'a>(old: &'a str, new: &'a str) -> Vec<(char, &'a str)> {
    let (old, new): (Vec<_>, Vec<_>) = (old.lines().collect(), new.lines().collect());
    let start = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let end = old[start..]
        .iter()
        .rev()
        .zip(new[start..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (a, b) = (&old[start..old.len() - end], &new[start..new.len() - end]);
    let mut all: Vec<(char, &str)> = old[..start].iter().map(|line| (' ', *line)).collect();
    if a.len().saturating_mul(b.len()) > 4_000_000 {
        // Too long to align: show both whole.
        all.extend(
            a.iter()
                .map(|line| ('-', *line))
                .chain(b.iter().map(|line| ('+', *line))),
        );
    } else {
        // Longest common subsequence, from the end.
        let width = b.len() + 1;
        let mut best = vec![0u32; (a.len() + 1) * width];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                best[i * width + j] = if a[i] == b[j] {
                    best[(i + 1) * width + j + 1] + 1
                } else {
                    best[(i + 1) * width + j].max(best[i * width + j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < a.len() || j < b.len() {
            if i < a.len() && j < b.len() && a[i] == b[j] {
                all.push((' ', a[i]));
                (i, j) = (i + 1, j + 1);
            } else if j == b.len()
                || i < a.len() && best[(i + 1) * width + j] >= best[i * width + j + 1]
            {
                all.push(('-', a[i]));
                i += 1;
            } else {
                all.push(('+', b[j]));
                j += 1;
            }
        }
    }
    all.extend(old[old.len() - end..].iter().map(|line| (' ', *line)));
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::component::diff::DiffFile;

    #[test]
    fn a_patch_shows_the_changed_lines_and_their_surroundings() {
        let patch = |old, new| hunks(&lines(old, new));
        assert_eq!(
            patch("a\nb\nc\nd\ne\nf\n", "a\nb\nc\nD\ne\nf\ng\n"),
            "@@ -2,5 +2,6 @@\n b\n c\n-d\n+D\n e\n f\n+g\n"
        );
        assert_eq!(patch("", "a\n"), "@@ -0,0 +1,1 @@\n+a\n");
        assert!(patch("same", "same").is_empty());
        let far = patch("a\n1\n2\n3\n4\n5\nb\n", "A\n1\n2\n3\n4\n5\nB\n");
        assert!(
            far.contains("@@ -1,3 +1,3 @@") && far.contains("@@ -5,3 +5,3 @@"),
            "{far}"
        );
        let whole = format!(
            "--- a/x.ecs\n+++ b/x.ecs\n{far}--- /dev/null\n+++ b/y.ecs\n{}",
            patch("", "a\n")
        );
        assert_eq!(DiffFile::parse(&whole).unwrap().len(), 2);
    }
}
