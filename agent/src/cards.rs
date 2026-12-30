//! Short pages about the language, the engine and the libraries. The first
//! line of a card names it, the second lists the words that call for it.
use crate::files::CARDS;
use crate::world::World;
use std::sync::OnceLock;

pub struct Card {
    pub name: &'static str,
    pub words: Vec<&'static str>,
    pub text: &'static str,
}

pub fn all() -> &'static [Card] {
    static ALL: OnceLock<Vec<Card>> = OnceLock::new();
    ALL.get_or_init(|| {
        CARDS
            .iter()
            .filter(|(file, _)| file.ends_with(".md"))
            .map(|(file, text)| {
                let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
                let words = first
                    .trim_start_matches("words:")
                    .split(',')
                    .map(str::trim)
                    .filter(|word| !word.is_empty());
                Card {
                    name: file.trim_end_matches(".md"),
                    words: words.collect(),
                    text: rest.trim_start(),
                }
            })
            .collect()
    })
}

pub fn names() -> Vec<&'static str> {
    all().iter().map(|card| card.name).collect()
}

pub fn find(name: &str) -> Option<&'static Card> {
    all()
        .iter()
        .find(|card| card.name == name.trim().trim_end_matches(".md"))
}

/// The cards for a piece of code or a request, the most relevant first.
pub fn choose(text: &str) -> Vec<&'static Card> {
    let has = |word: &str| {
        text.match_indices(word).any(|(at, _)| {
            let edge = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric() && c != '_');
            edge(text[..at].chars().next_back()) && edge(text[at + word.len()..].chars().next())
        })
    };
    let mut found: Vec<_> = all()
        .iter()
        .map(|card| (card.words.iter().filter(|word| has(word)).count(), card))
        .filter(|(n, _)| *n > 0)
        .collect();
    found.sort_by_key(|(count, _)| std::cmp::Reverse(*count));
    found.into_iter().map(|(_, card)| card).collect()
}

/// The code of a few declarations, to choose cards from.
pub fn code(world: &World, ids: &[usize]) -> String {
    ids.iter().map(|&id| world.code(id)).collect()
}
