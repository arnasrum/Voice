//! Bounded RTP sequence reordering for a single stream.
//!
//! Packets that arrive in order pass straight through. A gap holds later packets
//! until the missing range arrives (for example from a NACK retransmission) or the
//! deadline expires, after which the held packets are released so the caller can
//! recover at the next keyframe.

use std::time::{Duration, Instant};

/// How long a video stream waits for a missing packet before resyncing.
pub const VIDEO_REORDER_DELAY: Duration = Duration::from_millis(120);
/// Upper bound on held video packets per stream.
pub const VIDEO_REORDER_CAPACITY: usize = 128;

#[derive(Debug, PartialEq, Eq)]
pub enum Pushed<T> {
    /// Packets now in sequence order, ready to process.
    Ready(Vec<T>),
    /// Held behind a missing earlier sequence number.
    Buffered,
    /// Older than the current position or a duplicate; dropped.
    Duplicate,
}

pub struct Reorder<T> {
    delay: Duration,
    capacity: usize,
    next: Option<u16>,
    buffered: Vec<(u16, T)>,
    gap_since: Option<Instant>,
}

impl<T> Reorder<T> {
    pub fn new(delay: Duration, capacity: usize) -> Self {
        Self {
            delay,
            capacity,
            next: None,
            buffered: Vec::new(),
            gap_since: None,
        }
    }

    pub fn reset(&mut self) {
        self.next = None;
        self.buffered.clear();
        self.gap_since = None;
    }

    pub fn is_waiting(&self) -> bool {
        self.gap_since.is_some()
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.gap_since.map(|since| since + self.delay)
    }

    pub fn push(&mut self, sequence: u16, item: T, now: Instant) -> Pushed<T> {
        let Some(next) = self.next else {
            self.next = Some(sequence.wrapping_add(1));
            return Pushed::Ready(vec![item]);
        };
        match sequence.wrapping_sub(next) as i16 {
            0 => {
                let mut ready = vec![item];
                let mut next = next.wrapping_add(1);
                while let Some(index) = self.buffered.iter().position(|(seq, _)| *seq == next) {
                    ready.push(self.buffered.swap_remove(index).1);
                    next = next.wrapping_add(1);
                }
                self.next = Some(next);
                self.gap_since = if self.buffered.is_empty() {
                    None
                } else {
                    Some(now)
                };
                Pushed::Ready(ready)
            }
            distance if distance > 0 => {
                if self.buffered.iter().any(|(seq, _)| *seq == sequence)
                    || self.buffered.len() >= self.capacity
                {
                    return Pushed::Duplicate;
                }
                self.buffered.push((sequence, item));
                self.gap_since.get_or_insert(now);
                Pushed::Buffered
            }
            _ => Pushed::Duplicate,
        }
    }

    /// Release held packets once the deadline has passed, skipping the gap.
    pub fn expire(&mut self, now: Instant) -> Option<Vec<T>> {
        let since = self.gap_since?;
        if now < since + self.delay {
            return None;
        }
        self.gap_since = None;
        let Some(next) = self.next else {
            self.buffered.clear();
            return None;
        };
        let mut buffered = std::mem::take(&mut self.buffered);
        buffered.sort_by_key(|(seq, _)| seq.wrapping_sub(next) as i16);
        if let Some((last, _)) = buffered.last() {
            self.next = Some(last.wrapping_add(1));
        }
        Some(buffered.into_iter().map(|(_, item)| item).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn at(millis: u64) -> Instant {
        BASE.with(|base| *base + Duration::from_millis(millis))
    }

    thread_local! {
        static BASE: Instant = Instant::now();
    }

    fn reorder() -> Reorder<u16> {
        Reorder::new(Duration::from_millis(100), 8)
    }

    #[test]
    fn in_order_packets_pass_straight_through() {
        let mut reorder = reorder();
        assert_eq!(reorder.push(10, 10, at(0)), Pushed::Ready(vec![10]));
        assert_eq!(reorder.push(11, 11, at(1)), Pushed::Ready(vec![11]));
        assert!(!reorder.is_waiting());
        assert_eq!(reorder.deadline(), None);
    }

    #[test]
    fn a_gap_holds_and_filling_it_releases_in_order() {
        let mut reorder = reorder();
        assert_eq!(reorder.push(10, 10, at(0)), Pushed::Ready(vec![10]));
        assert_eq!(reorder.push(12, 12, at(20)), Pushed::Buffered);
        assert_eq!(reorder.push(13, 13, at(21)), Pushed::Buffered);
        assert!(reorder.is_waiting());
        assert_eq!(reorder.deadline(), Some(at(120)));
        assert_eq!(
            reorder.push(11, 11, at(40)),
            Pushed::Ready(vec![11, 12, 13])
        );
        assert!(!reorder.is_waiting());
    }

    #[test]
    fn filling_a_gap_keeps_waiting_for_a_later_one() {
        let mut reorder = reorder();
        assert_eq!(reorder.push(10, 10, at(0)), Pushed::Ready(vec![10]));
        assert_eq!(reorder.push(12, 12, at(10)), Pushed::Buffered);
        assert_eq!(reorder.push(14, 14, at(15)), Pushed::Buffered);
        assert_eq!(reorder.push(11, 11, at(30)), Pushed::Ready(vec![11, 12]));
        assert!(reorder.is_waiting());
        assert_eq!(reorder.deadline(), Some(at(130)));
        assert_eq!(reorder.push(13, 13, at(50)), Pushed::Ready(vec![13, 14]));
    }

    #[test]
    fn duplicates_and_packets_older_than_the_gap_are_dropped() {
        let mut reorder = reorder();
        assert_eq!(reorder.push(10, 10, at(0)), Pushed::Ready(vec![10]));
        assert_eq!(reorder.push(10, 10, at(1)), Pushed::Duplicate);
        assert_eq!(reorder.push(9, 9, at(2)), Pushed::Duplicate);
        assert_eq!(reorder.push(12, 12, at(3)), Pushed::Buffered);
        assert_eq!(reorder.push(12, 12, at(4)), Pushed::Duplicate);
        assert_eq!(reorder.push(11, 11, at(5)), Pushed::Ready(vec![11, 12]));
        assert_eq!(reorder.push(11, 11, at(6)), Pushed::Duplicate);
    }

    #[test]
    fn an_unfilled_gap_expires_and_skips_the_missing_packet() {
        let mut reorder = reorder();
        assert_eq!(reorder.push(10, 10, at(0)), Pushed::Ready(vec![10]));
        assert_eq!(reorder.push(12, 12, at(10)), Pushed::Buffered);
        assert_eq!(reorder.push(13, 13, at(11)), Pushed::Buffered);
        assert_eq!(reorder.expire(at(109)), None);
        assert_eq!(reorder.expire(at(110)), Some(vec![12, 13]));
        assert!(!reorder.is_waiting());
        assert_eq!(reorder.push(11, 11, at(120)), Pushed::Duplicate);
        assert_eq!(reorder.push(14, 14, at(121)), Pushed::Ready(vec![14]));
    }

    #[test]
    fn the_window_wraps_across_the_sequence_space() {
        let mut reorder = reorder();
        assert_eq!(
            reorder.push(65535, 65535, at(0)),
            Pushed::Ready(vec![65535])
        );
        assert_eq!(reorder.push(1, 1, at(1)), Pushed::Buffered);
        assert_eq!(reorder.push(0, 0, at(2)), Pushed::Ready(vec![0, 1]));
        assert_eq!(reorder.push(2, 2, at(3)), Pushed::Ready(vec![2]));
    }

    #[test]
    fn the_buffer_is_bounded() {
        let mut reorder = reorder();
        assert_eq!(reorder.push(1, 1, at(0)), Pushed::Ready(vec![1]));
        for sequence in 3..=10 {
            assert_eq!(reorder.push(sequence, sequence, at(1)), Pushed::Buffered);
        }
        assert_eq!(reorder.push(11, 11, at(2)), Pushed::Duplicate);
        assert_eq!(
            reorder.push(2, 2, at(3)),
            Pushed::Ready(vec![2, 3, 4, 5, 6, 7, 8, 9, 10])
        );
    }

    #[test]
    fn reset_clears_held_packets_and_the_sequence_position() {
        let mut reorder = reorder();
        assert_eq!(reorder.push(10, 10, at(0)), Pushed::Ready(vec![10]));
        assert_eq!(reorder.push(12, 12, at(1)), Pushed::Buffered);
        reorder.reset();
        assert!(!reorder.is_waiting());
        assert_eq!(reorder.expire(at(200)), None);
        assert_eq!(reorder.push(4, 4, at(201)), Pushed::Ready(vec![4]));
    }
}
