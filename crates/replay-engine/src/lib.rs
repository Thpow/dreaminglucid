//! Deterministic replay engine.
//!
//! Provides a single, monotonic, k-way-merged stream of `Event`s, advancing a
//! `ManualClock` in step. Determinism guarantees:
//!
//! 1. Events are merged in strict (timestamp, stream_id, seq) order. Ties on
//!    timestamp are broken first by stream id, then by sequence number, so
//!    the output is total-ordered and reproducible.
//! 2. The clock advances monotonically and never moves backwards.
//! 3. The engine never spawns a task or reads wall time on the hot path.

#![deny(unsafe_code)]
#![warn(missing_docs)]

use core_types::{ManualClock, Ts};
use event_model::{Event, EventEnvelope};
use std::collections::BinaryHeap;
use std::cmp::Ordering;

/// A single named event source for the replay engine. The producer must
/// guarantee timestamps are non-decreasing.
pub struct EventSource {
    stream_id: u32,
    next_seq: u64,
    iter: Box<dyn Iterator<Item = Event> + Send>,
}

impl EventSource {
    /// Wrap any iterator of events as a replay source.
    pub fn new(stream_id: u32, iter: impl Iterator<Item = Event> + Send + 'static) -> Self {
        Self {
            stream_id,
            next_seq: 0,
            iter: Box::new(iter),
        }
    }
}

/// Heap entry for k-way merge. We want a *min-heap*, so `Ord` is reversed.
#[derive(Debug, Clone)]
struct HeapEntry {
    ts: Ts,
    stream: u32,
    seq: u64,
    event: Event,
}

impl PartialEq for HeapEntry {
    fn eq(&self, other: &Self) -> bool {
        self.ts == other.ts && self.stream == other.stream && self.seq == other.seq
    }
}

impl Eq for HeapEntry {}

impl PartialOrd for HeapEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for HeapEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        // Reversed for BinaryHeap (which is a max-heap by default).
        other
            .ts
            .cmp(&self.ts)
            .then_with(|| other.stream.cmp(&self.stream))
            .then_with(|| other.seq.cmp(&self.seq))
    }
}

/// Replay engine that merges multiple `EventSource`s into a single deter-
/// ministic event stream and advances a `ManualClock` accordingly.
pub struct ReplayEngine {
    sources: Vec<EventSource>,
    heap: BinaryHeap<HeapEntry>,
    clock: ManualClock,
    initialized: bool,
    last_emitted_ts: Ts,
}

impl ReplayEngine {
    /// Construct an engine with the given clock and sources.
    pub fn new(clock: ManualClock, sources: Vec<EventSource>) -> Self {
        Self {
            sources,
            heap: BinaryHeap::new(),
            clock,
            initialized: false,
            last_emitted_ts: Ts::MIN,
        }
    }

    /// Borrow the engine's clock.
    pub fn clock(&self) -> &ManualClock {
        &self.clock
    }

    fn prime(&mut self) {
        for src in self.sources.iter_mut() {
            if let Some(ev) = src.iter.next() {
                let entry = HeapEntry {
                    ts: ev.ts(),
                    stream: src.stream_id,
                    seq: src.next_seq,
                    event: ev,
                };
                src.next_seq += 1;
                self.heap.push(entry);
            }
        }
        self.initialized = true;
    }

    /// Drain the engine, invoking `on_event` for each event in deterministic
    /// order. Returns the number of events emitted.
    ///
    /// `on_event` returns `false` to request early termination (used by the
    /// risk engine to stop after a kill switch fires).
    pub fn drain<F>(&mut self, mut on_event: F) -> u64
    where
        F: FnMut(&EventEnvelope) -> bool,
    {
        if !self.initialized {
            self.prime();
        }
        let mut emitted = 0u64;
        while let Some(entry) = self.heap.pop() {
            // Monotonic clock: advance to entry.ts.
            self.clock.advance_to(entry.ts);
            debug_assert!(entry.ts >= self.last_emitted_ts);
            self.last_emitted_ts = entry.ts;

            // Pull the next event from this source if available, *before* we
            // call the user callback. This keeps merge ordering correct even
            // if the callback synthesizes new events into a separate sink.
            if let Some(src) = self
                .sources
                .iter_mut()
                .find(|s| s.stream_id == entry.stream)
            {
                if let Some(next_ev) = src.iter.next() {
                    debug_assert!(
                        next_ev.ts() >= entry.ts,
                        "event source produced out-of-order events on stream {}",
                        entry.stream
                    );
                    let next_seq = src.next_seq;
                    src.next_seq += 1;
                    self.heap.push(HeapEntry {
                        ts: next_ev.ts(),
                        stream: entry.stream,
                        seq: next_seq,
                        event: next_ev,
                    });
                }
            }

            let envelope = EventEnvelope {
                seq: entry.seq,
                stream: entry.stream,
                event: entry.event,
            };
            emitted += 1;
            if !on_event(&envelope) {
                break;
            }
        }
        emitted
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_types::{Price, Ts};
    use event_model::{Bar, Event};

    fn bar(ts: i64, p: f64) -> Event {
        Event::Bar(Bar {
            ts: Ts::from_nanos(ts),
            duration_ns: 1,
            open: Price::new(p),
            high: Price::new(p),
            low: Price::new(p),
            close: Price::new(p),
            volume: 1,
        })
    }

    #[test]
    fn merges_streams_in_timestamp_order() {
        let s1 = vec![bar(1, 1.0), bar(3, 1.0), bar(5, 1.0)].into_iter();
        let s2 = vec![bar(2, 2.0), bar(4, 2.0), bar(6, 2.0)].into_iter();
        let mut engine = ReplayEngine::new(
            ManualClock::at(Ts::from_nanos(0)),
            vec![EventSource::new(0, s1), EventSource::new(1, s2)],
        );
        let mut seen = Vec::new();
        engine.drain(|env| {
            seen.push(env.event.ts().nanos());
            true
        });
        assert_eq!(seen, vec![1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn ties_broken_by_stream_then_seq() {
        let s1 = vec![bar(1, 1.0), bar(1, 1.0)].into_iter();
        let s2 = vec![bar(1, 2.0)].into_iter();
        let mut engine = ReplayEngine::new(
            ManualClock::at(Ts::from_nanos(0)),
            vec![EventSource::new(0, s1), EventSource::new(7, s2)],
        );
        let mut streams = Vec::new();
        engine.drain(|env| {
            streams.push(env.stream);
            true
        });
        // stream 0 (both events) comes before stream 7
        assert_eq!(streams, vec![0, 0, 7]);
    }
}
