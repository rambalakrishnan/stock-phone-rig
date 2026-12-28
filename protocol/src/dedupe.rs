//! Bounded sequence-number dedupe window for reliable commands.
//!
//! The window is intentionally instantiated per control peer and session
//! (`(peer, session_id)`), or cleared on a new session/boot. A retried reliable
//! command with a sequence number still in the window returns the previously
//! recorded state and must not be re-executed.
//!
//! # State transitions
//!
//! * [`Dedupe::accept`] on an unseen sequence records [`Status::AcceptedStarted`]
//!   and returns [`Accept::New`]; the receiver may start the command and send
//!   the immediate transport ACK.
//! * [`Dedupe::update`] can move it to [`Status::InProgress`] (or any other
//!   status).
//! * [`Dedupe::finish`] records a terminal result (`Done`, `Aborted`, `Failed`).
//! * [`Dedupe::accept`] on a sequence still in the window returns
//!   [`Accept::Duplicate`] with the stored status and does not mutate the
//!   window or request re-execution.
//!
//! Capacity is bounded. Entries are kept in FIFO acceptance order; accepting a
//! new sequence when full evicts the oldest entry first. A sequence that has
//! aged out of the window can therefore be treated as new again, so hosts must
//! not have more than `capacity` unretired/reconciled reliable commands in
//! flight without a session reset.

use std::collections::VecDeque;

use crate::types::{Status, TerminalStatus};

/// Result of looking up/claiming a reliable sequence number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Accept {
    /// Sequence was not in the window and has now been recorded as
    /// [`Status::AcceptedStarted`]; execute the command.
    New,
    /// Sequence was already present; replay this stored status without
    /// re-executing the command.
    Duplicate(Status),
}

/// Bounded dedupe window keyed by reliable command sequence number.
#[derive(Debug, Clone)]
pub struct Dedupe {
    capacity: usize,
    entries: VecDeque<(u32, Status)>,
}

impl Dedupe {
    /// Default window capacity used by [`Dedupe::default`].
    pub const DEFAULT_CAPACITY: usize = 32;

    /// Create an empty window with a fixed maximum number of entries.
    ///
    /// # Panics
    ///
    /// Panics if `capacity == 0`; a dedupe window needs at least one slot.
    pub fn new(capacity: usize) -> Self {
        assert!(capacity > 0, "Dedupe capacity must be at least 1");
        Self {
            capacity,
            entries: VecDeque::with_capacity(capacity),
        }
    }

    /// Maximum number of tracked sequence numbers.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Current number of tracked sequence numbers.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// True if no sequence numbers are tracked.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Look up the stored state without mutating the window.
    pub fn check(&self, seq: u32) -> Option<Status> {
        self.entries
            .iter()
            .find(|(entry_seq, _)| *entry_seq == seq)
            .map(|(_, status)| *status)
    }

    /// Alias for [`Dedupe::check`].
    pub fn status(&self, seq: u32) -> Option<Status> {
        self.check(seq)
    }

    /// True if `seq` is currently inside the dedupe window.
    pub fn contains(&self, seq: u32) -> bool {
        self.check(seq).is_some()
    }

    /// Claim `seq` for execution.
    ///
    /// * Unseen sequence: records [`Status::AcceptedStarted`], evicting the
    ///   oldest entry if the window is full, and returns [`Accept::New`].
    /// * Seen sequence: returns [`Accept::Duplicate`] with the stored
    ///   (prior/in-progress/terminal) state without modifying anything.
    pub fn accept(&mut self, seq: u32) -> Accept {
        if let Some(status) = self.check(seq) {
            return Accept::Duplicate(status);
        }
        if self.entries.len() == self.capacity {
            self.entries.pop_front();
        }
        self.entries.push_back((seq, Status::AcceptedStarted));
        Accept::New
    }

    /// Update the stored status for an existing sequence. Returns `false` if
    /// the sequence is not in the window (never inserts a new entry).
    pub fn update(&mut self, seq: u32, status: Status) -> bool {
        if let Some((_, stored)) = self
            .entries
            .iter_mut()
            .find(|(entry_seq, _)| *entry_seq == seq)
        {
            *stored = status;
            true
        } else {
            false
        }
    }

    /// Record a terminal result for an existing sequence. Returns `false` if
    /// the sequence is not in the window.
    pub fn finish(&mut self, seq: u32, terminal: TerminalStatus) -> bool {
        self.update(seq, Status::from(terminal))
    }

    /// Clear all entries, e.g. on a new session or boot.
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

impl Default for Dedupe {
    fn default() -> Self {
        Self::new(Self::DEFAULT_CAPACITY)
    }
}
