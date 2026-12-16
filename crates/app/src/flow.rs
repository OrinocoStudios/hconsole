//! One flow for a tab: its command blocks and the agent's entries, in the
//! order they came. A block remembers how many entries the feed had when it
//! finished; the feed only grows, so that count places it.

use std::ops::Range;

/// A piece of the flow, drawn in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Segment {
    /// Consecutive blocks, by index into the tab's blocks.
    Blocks(Range<usize>),
    /// One feed entry, by index.
    Entry(usize),
}

/// The flow for blocks finished after so many entries each (ascending) and
/// a feed of `entries` entries.
pub fn interleave(anchors: impl IntoIterator<Item = usize>, entries: usize) -> Vec<Segment> {
    let mut anchors = anchors.into_iter().peekable();
    let mut flow = Vec::new();
    let mut next = 0;
    for entry in 0..=entries {
        // The blocks that finished before this entry came (or any time, last).
        let start = next;
        while anchors
            .next_if(|&at| at <= entry || entry == entries)
            .is_some()
        {
            next += 1;
        }
        if next > start {
            flow.push(Segment::Blocks(start..next));
        }
        if entry < entries {
            flow.push(Segment::Entry(entry));
        }
    }
    flow
}

#[cfg(test)]
mod tests {
    use super::*;
    use Segment::{Blocks, Entry};

    #[test]
    fn only_blocks_make_one_run() {
        assert_eq!(interleave([0, 0, 0], 0), vec![Blocks(0..3)]);
    }

    #[test]
    fn only_entries_come_in_order() {
        assert_eq!(interleave([], 2), vec![Entry(0), Entry(1)]);
    }

    #[test]
    fn nothing_makes_no_flow() {
        assert_eq!(interleave([], 0), vec![]);
    }

    #[test]
    fn blocks_sit_after_the_entries_they_followed() {
        // Two commands, a question and its reply, one more command.
        assert_eq!(
            interleave([0, 0, 2], 3),
            vec![Blocks(0..2), Entry(0), Entry(1), Blocks(2..3), Entry(2)]
        );
    }

    #[test]
    fn a_block_past_the_feed_goes_last() {
        assert_eq!(interleave([5], 1), vec![Entry(0), Blocks(0..1)]);
    }
}
