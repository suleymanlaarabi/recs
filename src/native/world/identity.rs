//! Row and slot mappings of static tables, derived from retained batches.
//!
//! Row `row + copy * K + j` of a segment holds slot
//! `slot + copy * period + ranks[j]`, where `K` is the number of ranks. An
//! ordinary run is a segment with one rank.
use super::{STATIC_HANDLE_BASE, World};
use crate::native::rows::Repeat;

/// Most segments resolved by a chain of interval tests.
const SEGMENTS: usize = 4;
/// Largest period whose inverse uses a rank table.
const INVERSE: u32 = 1024;
/// Descriptors kept per table. An irregular table keeps its explicit rows.
const DESCRIPTORS: usize = 64;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::native) enum Ranks {
    /// Ranks `0..K`.
    Run(u32),
    /// Strictly increasing ranks starting at zero.
    Listed(Box<[u32]>),
}

impl Ranks {
    pub fn width(&self) -> u32 {
        match self {
            Self::Run(width) => *width,
            Self::Listed(ranks) => ranks.len() as u32,
        }
    }

    pub fn get(&self, index: u32) -> u32 {
        match self {
            Self::Run(_) => index,
            Self::Listed(ranks) => ranks[index as usize],
        }
    }

    pub fn find(&self, rank: u32) -> Option<u32> {
        match self {
            Self::Run(width) => (rank < *width).then_some(rank),
            Self::Listed(ranks) => ranks.binary_search(&rank).ok().map(|i| i as u32),
        }
    }

    fn last(&self) -> u32 {
        self.get(self.width() - 1)
    }

    fn push(&mut self, rank: u32) {
        match self {
            Self::Run(width) if rank == *width => *width += 1,
            Self::Run(width) => {
                let mut ranks: Vec<_> = (0..*width).collect();
                ranks.push(rank);
                *self = Self::Listed(ranks.into());
            }
            Self::Listed(ranks) => {
                let mut list = std::mem::take(ranks).into_vec();
                list.push(rank);
                *ranks = list.into();
            }
        }
    }

    pub fn valid(&self) -> bool {
        match self {
            Self::Run(width) => *width > 0,
            Self::Listed(ranks) => {
                ranks.first() == Some(&0) && ranks.windows(2).all(|pair| pair[0] < pair[1])
            }
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::native) struct Segment {
    pub row: u32,
    pub slot: u32,
    pub period: u32,
    pub copies: u32,
    pub ranks: Ranks,
}

impl Segment {
    fn single(row: u32, slot: u32) -> Self {
        Self {
            row,
            slot,
            period: 1,
            copies: 1,
            ranks: Ranks::Run(1),
        }
    }

    pub fn rows(&self) -> u64 {
        u64::from(self.copies) * u64::from(self.ranks.width())
    }

    pub fn end(&self) -> u64 {
        u64::from(self.row) + self.rows()
    }

    /// Slots from the first one to one past the last.
    pub fn span(&self) -> u64 {
        u64::from(self.copies - 1) * u64::from(self.period) + u64::from(self.ranks.last()) + 1
    }

    pub fn first_handle(&self) -> u64 {
        STATIC_HANDLE_BASE | u64::from(self.slot)
    }

    /// The slot of a row local to this segment.
    pub fn slot_of(&self, local: u64) -> u64 {
        let width = u64::from(self.ranks.width());
        u64::from(self.slot)
            + local / width * u64::from(self.period)
            + u64::from(self.ranks.get((local % width) as u32))
    }

    /// The table row holding a slot, if this segment holds it.
    pub fn row_of(&self, slot: u64) -> Option<u64> {
        let offset = slot.checked_sub(u64::from(self.slot))?;
        let copy = offset / u64::from(self.period);
        if copy >= u64::from(self.copies) {
            return None;
        }
        let rank = self.ranks.find((offset % u64::from(self.period)) as u32)?;
        Some(u64::from(self.row) + copy * u64::from(self.ranks.width()) + u64::from(rank))
    }

    pub fn valid(&self) -> bool {
        self.copies > 0
            && self.ranks.valid()
            && self.ranks.last() < self.period
            && u64::from(self.slot) + self.span() <= u64::from(u32::MAX)
    }

    /// A single copy does not use its period: keep the smallest one, and fold
    /// a whole run into ordinary consecutive rows.
    fn normalize(&mut self) {
        if self.copies == 1 {
            self.period = self.ranks.last() + 1;
        }
        if let Ranks::Run(width) = self.ranks
            && width == self.period
        {
            self.copies *= width;
            self.period = 1;
            self.ranks = Ranks::Run(1);
        }
    }

    /// Append the next segment when one arithmetic progression holds both.
    fn merge(&mut self, next: &Self) -> bool {
        if self.ranks != Ranks::Run(1) || next.ranks != Ranks::Run(1) {
            return false;
        }
        let stride = if self.copies == 1 {
            next.slot - self.slot
        } else {
            self.period
        };
        if u64::from(next.slot) != u64::from(self.slot) + u64::from(self.copies) * u64::from(stride)
            || (next.copies > 1 && next.period != stride)
        {
            return false;
        }
        self.period = stride;
        self.copies += next.copies;
        true
    }
}

/// Forward mapping shared by every table of a scan; only the base differs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::native) struct Shape {
    pub period: u32,
    pub ranks: Ranks,
}

#[derive(Default)]
pub(super) struct Builder {
    segments: Vec<Segment>,
    batch: Option<usize>,
    irregular: bool,
}

impl Builder {
    pub fn push(&mut self, row: u32, slot: u32, repeat: Option<Repeat>) {
        if self.irregular {
            return;
        }
        match repeat {
            Some(repeat) if self.batch == Some(repeat.batch) => {
                let tail = self.segments.last_mut().unwrap();
                if repeat.copy == 0 {
                    tail.ranks.push(slot - tail.slot);
                } else if u64::from(row - tail.row) == tail.rows() {
                    tail.copies += 1;
                }
                debug_assert_eq!(tail.slot_of(u64::from(row - tail.row)), u64::from(slot));
                return;
            }
            Some(repeat) => {
                debug_assert_eq!(repeat.copy, 0);
                self.batch = Some(repeat.batch);
                self.segments.push(Segment {
                    period: repeat.period,
                    ..Segment::single(row, slot)
                });
            }
            None => {
                self.batch = None;
                let next = Segment::single(row, slot);
                if !self
                    .segments
                    .last_mut()
                    .is_some_and(|tail| tail.merge(&next))
                {
                    self.segments.push(next);
                }
            }
        }
        if self.segments.len() > 4 * DESCRIPTORS {
            self.irregular = true;
            self.segments = Vec::new();
        }
    }

    pub fn finish(self) -> Option<Vec<Segment>> {
        if self.irregular {
            return None;
        }
        let mut segments: Vec<Segment> = Vec::with_capacity(self.segments.len());
        for mut segment in self.segments {
            segment.normalize();
            if !segments.last_mut().is_some_and(|tail| tail.merge(&segment)) {
                segments.push(segment);
            }
        }
        (segments.len() <= DESCRIPTORS).then_some(segments)
    }
}

impl World {
    pub fn segments(&self, table: usize) -> Option<&[Segment]> {
        self.tables[table].identity.as_deref()
    }

    /// Whether handles and rows of a table map to each other by a short chain
    /// of arithmetic segments.
    pub fn computed(&self, table: usize) -> bool {
        self.segments(table).is_some_and(|segments| {
            segments.len() <= SEGMENTS
                && segments.iter().all(|segment| {
                    matches!(segment.ranks, Ranks::Run(_)) || segment.period <= INVERSE
                })
        })
    }

    /// The handle of the first row, when all rows have consecutive handles.
    pub fn first_handle(&self, table: usize) -> Option<u64> {
        match self.segments(table)? {
            [segment] if segment.ranks == Ranks::Run(1) && segment.period == 1 => {
                Some(segment.first_handle())
            }
            _ => None,
        }
    }

    /// The handle of row zero, used as the base of a scan shape.
    pub fn handle_base(&self, table: usize) -> u64 {
        self.segments(table)
            .and_then(<[_]>::first)
            .map_or(0, Segment::first_handle)
    }

    /// A forward mapping shared by all non-empty tables, each one a single
    /// segment.
    pub fn shape(&self, tables: &[usize]) -> Option<Shape> {
        let mut shape: Option<(Shape, bool)> = None;
        for &table in tables {
            let segment = match self.segments(table)? {
                [] => continue,
                [segment] => segment,
                _ => return None,
            };
            let repeated = segment.copies > 1;
            match &mut shape {
                None => {
                    shape = Some((
                        Shape {
                            period: segment.period,
                            ranks: segment.ranks.clone(),
                        },
                        repeated,
                    ))
                }
                Some((shape, fixed)) => {
                    if shape.ranks != segment.ranks {
                        return None;
                    }
                    if repeated {
                        if *fixed && shape.period != segment.period {
                            return None;
                        }
                        shape.period = segment.period;
                        *fixed = true;
                    }
                }
            }
        }
        shape.map(|(shape, _)| shape)
    }
}
