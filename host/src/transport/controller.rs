//! Host-side state machine for the hybrid delivery model.
//!
//! Uses the shared `protocol` crate packet/message types and exact wire
//! layouts:
//! - Reliable plane: sequence-numbered state transitions (`Tap`, `Hold`,
//!   `Swipe`, low-level `Down`/`Up`, `Abort`, `Release`, `SetBackend`,
//!   `Ping`). Each packet gets a fresh non-zero seq; retries reuse the same
//!   seq and identical bytes so firmware dedupe is safe. The engine issues an
//!   immediate `Ack` (`AcceptedStarted`) and a later terminal `Event`
//!   (`Done`/`Aborted`/`Failed`, codes 1/2/3) carrying the same seq.
//! - Streaming plane: low-level `Move` updates are unacknowledged and
//!   latest-wins; [`HostController::queue_move`] coalesces to one pending move.
//! - Single-owner input engine: overlapping reliable gesture commands are
//!   rejected host-side with `Busy { active_seq }` (and firmware `Ack::Busy` is
//!   also surfaced). `Abort`/`Release` are always accepted; `SetBackend` is
//!   only allowed while idle; `Ping` is a reliable liveness probe that does
//!   not own the input engine.
//!
//! This module is deterministic (timestamps passed in) and unit-tested on Linux.

use protocol::{
    Ack, Down, Hold, Message, Move, Packet, Ping, SetBackend, Status, StatusReport, Swipe, Tap,
    TerminalStatus, Up,
};
use std::collections::BTreeMap;
use std::fmt;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostControllerConfig {
    pub retry_after: Duration,
    pub command_timeout: Duration,
}

impl Default for HostControllerConfig {
    fn default() -> Self {
        Self {
            retry_after: Duration::from_millis(100),
            command_timeout: Duration::from_millis(5000),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostError {
    Busy { active_seq: u32 },
    InvalidCommand(&'static str),
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy { active_seq } => {
                write!(f, "input engine busy with active seq {active_seq}")
            }
            Self::InvalidCommand(msg) => write!(f, "invalid reliable command: {msg}"),
        }
    }
}

impl std::error::Error for HostError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControllerEvent {
    /// Firmware acknowledged a reliable command and started it.
    ReliableAccepted { seq: u32 },
    /// Terminal event for a reliable command (same seq as the command).
    ReliableTerminal {
        seq: u32,
        status: TerminalStatus,
        detail: u8,
    },
    /// Engine/firmware busy; `active_seq` is the command currently owning it.
    Busy { seq: u32, active_seq: u32 },
    /// Firmware rejected a reliable command before execution.
    Rejected { seq: u32 },
    /// Status report from the input engine.
    Status(StatusReport),
    /// ACK for a seq with no tracked pending command.
    UnexpectedAck { seq: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingState {
    AwaitingAck,
    AcceptedAwaitingTerminal,
}

#[derive(Debug, Clone)]
struct Pending {
    packet: Packet,
    message: Message,
    state: PendingState,
    last_sent: Instant,
    started_at: Instant,
    attempts: u32,
    /// True for reliable commands that own (or gate) the single input engine.
    owns_engine: bool,
}

pub struct HostController {
    cfg: HostControllerConfig,
    next_seq: u32,
    /// Timed gesture (`Tap`/`Hold`/`Swipe`) accepted and awaiting terminal event.
    active_seq: Option<u32>,
    /// Low-level `Down` session accepted and not yet closed by `Up`/abort/release.
    down_seq: Option<u32>,
    down_session_id: Option<u32>,
    pending: BTreeMap<u32, Pending>,
    pending_move: Option<Move>,
    overwritten_moves: u64,
    last_terminal_seq: Option<u32>,
}

impl HostController {
    pub fn new(cfg: HostControllerConfig) -> Self {
        Self {
            cfg,
            next_seq: 1,
            active_seq: None,
            down_seq: None,
            down_session_id: None,
            pending: BTreeMap::new(),
            pending_move: None,
            overwritten_moves: 0,
            last_terminal_seq: None,
        }
    }

    pub fn with_defaults() -> Self {
        Self::new(HostControllerConfig::default())
    }

    pub fn config(&self) -> HostControllerConfig {
        self.cfg
    }

    pub fn active_seq(&self) -> Option<u32> {
        self.active_seq
    }

    pub fn down_seq(&self) -> Option<u32> {
        self.down_seq
    }

    pub fn down_session_id(&self) -> Option<u32> {
        self.down_session_id
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    /// Whether a tracked reliable command has received `AcceptedStarted` and
    /// is waiting for its terminal `Event`.
    pub fn pending_is_accepted(&self, seq: u32) -> Option<bool> {
        self.pending
            .get(&seq)
            .map(|p| matches!(p.state, PendingState::AcceptedAwaitingTerminal))
    }

    /// Number of times a pending reliable command has been sent (initial send
    /// plus same-seq retries).
    pub fn pending_attempts(&self, seq: u32) -> Option<u32> {
        self.pending.get(&seq).map(|p| p.attempts)
    }

    pub fn overwritten_moves(&self) -> u64 {
        self.overwritten_moves
    }

    pub fn last_terminal_seq(&self) -> Option<u32> {
        self.last_terminal_seq
    }

    fn alloc_seq(&mut self) -> u32 {
        let seq = self.next_seq;
        let next = seq.wrapping_add(1);
        self.next_seq = if next == 0 { 1 } else { next };
        seq
    }

    fn pending_gesture_seq(&self) -> Option<u32> {
        self.pending
            .iter()
            .find(|(_, p)| p.owns_engine)
            .map(|(seq, _)| *seq)
    }

    /// Sequence currently owning the input engine, if any (active timed
    /// gesture, open low-level Down session, or a pending engine command).
    pub fn busy_seq(&self) -> Option<u32> {
        self.active_seq
            .or(self.down_seq)
            .or_else(|| self.pending_gesture_seq())
    }

    fn send_reliable(&mut self, message: Message, now: Instant) -> Result<Packet, HostError> {
        let allowed = matches!(
            &message,
            Message::Tap(_)
                | Message::Hold(_)
                | Message::Swipe(_)
                | Message::Down(_)
                | Message::Up(_)
                | Message::Abort
                | Message::Release
                | Message::SetBackend(_)
                | Message::Ping(_)
        );
        if !allowed {
            return Err(HostError::InvalidCommand(
                "expected Tap/Hold/Swipe/Down/Up/Abort/Release/SetBackend/Ping",
            ));
        }

        let is_gesture = matches!(
            &message,
            Message::Tap(_)
                | Message::Hold(_)
                | Message::Swipe(_)
                | Message::Down(_)
                | Message::Up(_)
        );
        let is_up = matches!(&message, Message::Up(_));
        let requires_idle = matches!(&message, Message::SetBackend(_));

        // Gesture commands must wait for the engine. Up is allowed while a
        // low-level Down session is open (it closes that session). Abort and
        // Release are always accepted.
        if is_gesture {
            if let Some(active) = self.active_seq {
                return Err(HostError::Busy { active_seq: active });
            }
            if let Some(pending_seq) = self.pending_gesture_seq() {
                return Err(HostError::Busy {
                    active_seq: pending_seq,
                });
            }
            if let Some(down_seq) = self.down_seq {
                if !is_up {
                    return Err(HostError::Busy {
                        active_seq: down_seq,
                    });
                }
            }
        }
        if requires_idle {
            if let Some(busy) = self.busy_seq() {
                return Err(HostError::Busy { active_seq: busy });
            }
        }

        let seq = self.alloc_seq();
        let packet = Packet::from_message(seq, message);
        let owns_engine = matches!(
            &message,
            Message::Tap(_)
                | Message::Hold(_)
                | Message::Swipe(_)
                | Message::Down(_)
                | Message::SetBackend(_)
        );
        self.pending.insert(
            seq,
            Pending {
                packet: packet.clone(),
                message,
                state: PendingState::AwaitingAck,
                last_sent: now,
                started_at: now,
                attempts: 1,
                owns_engine,
            },
        );
        Ok(packet)
    }

    pub fn send_tap(&mut self, cmd: Tap, now: Instant) -> Result<Packet, HostError> {
        self.send_reliable(Message::Tap(cmd), now)
    }

    pub fn send_hold(&mut self, cmd: Hold, now: Instant) -> Result<Packet, HostError> {
        self.send_reliable(Message::Hold(cmd), now)
    }

    pub fn send_swipe(&mut self, cmd: Swipe, now: Instant) -> Result<Packet, HostError> {
        self.send_reliable(Message::Swipe(cmd), now)
    }

    pub fn send_down(&mut self, cmd: Down, now: Instant) -> Result<Packet, HostError> {
        self.send_reliable(Message::Down(cmd), now)
    }

    pub fn send_up(&mut self, cmd: Up, now: Instant) -> Result<Packet, HostError> {
        self.send_reliable(Message::Up(cmd), now)
    }

    /// Always accepted while busy.
    pub fn send_abort(&mut self, now: Instant) -> Result<Packet, HostError> {
        self.send_reliable(Message::Abort, now)
    }

    /// Always accepted while busy.
    pub fn send_release(&mut self, now: Instant) -> Result<Packet, HostError> {
        self.send_reliable(Message::Release, now)
    }

    /// Reliable backend selection; only allowed while the input engine is idle.
    pub fn send_set_backend(
        &mut self,
        cmd: SetBackend,
        now: Instant,
    ) -> Result<Packet, HostError> {
        self.send_reliable(Message::SetBackend(cmd), now)
    }

    /// Reliable liveness/RTT probe carrying a nonce.
    pub fn send_ping(&mut self, cmd: Ping, now: Instant) -> Result<Packet, HostError> {
        self.send_reliable(Message::Ping(cmd), now)
    }

    /// Queue a latest-wins streaming move; an older unsent move is replaced.
    pub fn queue_move(&mut self, cmd: Move) {
        if self.pending_move.replace(cmd).is_some() {
            self.overwritten_moves += 1;
        }
    }

    /// Take the latest queued move (if any) for transmission.
    pub fn take_move(&mut self) -> Option<Packet> {
        let message = self.pending_move.take()?;
        Some(Packet::from_message(0, Message::Move(message)))
    }

    /// Retry the oldest pending reliable command if its retry interval elapsed.
    /// Returns the identical packet (same seq) for re-encoding/resend.
    pub fn retry_due(&mut self, now: Instant) -> Option<Packet> {
        let retry_after = self.cfg.retry_after;
        for pending in self.pending.values_mut() {
            if now.saturating_duration_since(pending.last_sent) >= retry_after {
                pending.last_sent = now;
                pending.attempts += 1;
                return Some(pending.packet.clone());
            }
        }
        None
    }

    /// Pending command seqs that have exceeded `command_timeout` without a
    /// terminal event.
    pub fn timed_out(&self, now: Instant) -> Vec<u32> {
        self.pending
            .iter()
            .filter(|(_, p)| {
                now.saturating_duration_since(p.started_at) >= self.cfg.command_timeout
            })
            .map(|(seq, _)| *seq)
            .collect()
    }

    /// Apply an inbound Ack/Event/Status packet and return resulting events.
    pub fn on_packet(&mut self, packet: Packet, _now: Instant) -> Vec<ControllerEvent> {
        let mut events = Vec::new();
        let Ok(message) = packet.message() else {
            return events;
        };
        match message {
            Message::Ack(ack) => self.on_ack(packet.seq(), ack, &mut events),
            Message::Event(event) => {
                self.finish_pending(packet.seq(), event.status, event.detail, &mut events);
            }
            Message::Status(report) => {
                if report.active_seq != 0 {
                    self.active_seq = Some(report.active_seq);
                } else {
                    self.active_seq = None;
                }
                if report.active_session == 0 {
                    self.down_seq = None;
                    self.down_session_id = None;
                } else if self.down_seq.is_some() {
                    self.down_session_id = Some(report.active_session);
                }
                events.push(ControllerEvent::Status(report));
            }
            _ => {
                // Inbound commands/moves are not meaningful for the host
                // controller; ignore without emitting events.
            }
        }
        events
    }

    fn on_ack(&mut self, seq: u32, ack: Ack, events: &mut Vec<ControllerEvent>) {
        let Some(pending) = self.pending.get(&seq) else {
            events.push(ControllerEvent::UnexpectedAck { seq });
            return;
        };
        let message = pending.message;

        match ack.status {
            Status::AcceptedStarted | Status::InProgress => {
                if let Some(pending) = self.pending.get_mut(&seq) {
                    pending.state = PendingState::AcceptedAwaitingTerminal;
                }
                match message {
                    Message::Down(cmd) => {
                        self.down_seq = Some(seq);
                        self.down_session_id = Some(cmd.session_id);
                    }
                    Message::Tap(_) | Message::Hold(_) | Message::Swipe(_) => {
                        self.active_seq = Some(seq);
                    }
                    _ => {}
                }
                events.push(ControllerEvent::ReliableAccepted { seq });
            }
            Status::Busy => {
                self.pending.remove(&seq);
                if ack.active_seq != 0 {
                    self.active_seq = Some(ack.active_seq);
                } else {
                    self.active_seq = None;
                }
                events.push(ControllerEvent::Busy {
                    seq,
                    active_seq: ack.active_seq,
                });
            }
            Status::Rejected | Status::Idle => {
                self.pending.remove(&seq);
                events.push(ControllerEvent::Rejected { seq });
            }
            Status::Done | Status::Aborted | Status::Failed => {
                let terminal = TerminalStatus::try_from(ack.status)
                    .expect("Done/Aborted/Failed map to terminal statuses");
                self.finish_pending(seq, terminal, 0, events);
            }
        }
    }

    fn finish_pending(
        &mut self,
        seq: u32,
        status: TerminalStatus,
        detail: u8,
        events: &mut Vec<ControllerEvent>,
    ) {
        let removed = self.pending.remove(&seq);
        if self.active_seq == Some(seq) {
            self.active_seq = None;
        }
        match removed.as_ref().map(|p| p.message) {
            Some(Message::Down(cmd)) => {
                // A Down terminal with Done means the low-level touch session
                // remains open until Up/Abort/Release; failures close it.
                if status == TerminalStatus::Done {
                    self.down_seq = Some(seq);
                    self.down_session_id = Some(cmd.session_id);
                } else if self.down_seq == Some(seq) {
                    self.down_seq = None;
                    self.down_session_id = None;
                }
            }
            Some(Message::Up(_)) => {
                // Up closes the low-level session on any terminal state.
                self.down_seq = None;
                self.down_session_id = None;
            }
            Some(Message::Abort) | Some(Message::Release) => {
                // Abort/Release return the engine to idle; any command
                // owning the engine remains pending until its own terminal
                // event arrives, but a down session closes.
                self.down_seq = None;
                self.down_session_id = None;
            }
            _ => {}
        }
        self.last_terminal_seq = Some(seq);
        events.push(ControllerEvent::ReliableTerminal {
            seq,
            status,
            detail,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::{Backend, Coord, Easing, Kind};

    fn coord(value: u16) -> Coord {
        Coord::new(value).unwrap()
    }

    fn tap(x: u16, y: u16) -> Tap {
        Tap {
            x: coord(x),
            y: coord(y),
            duration_ms: 40,
        }
    }

    fn ack(seq: u32, status: Status, active_seq: u32) -> Packet {
        Packet::ack(seq, status, active_seq)
    }

    fn event(seq: u32, status: TerminalStatus, detail: u8) -> Packet {
        Packet::event(seq, status, detail)
    }

    #[test]
    fn tap_accept_then_done_unblocks_next_tap() {
        let t0 = Instant::now();
        let mut c = HostController::with_defaults();
        let p1 = c.send_tap(tap(100, 200), t0).unwrap();
        assert_eq!(p1.seq(), 1);
        assert_eq!(p1.kind(), Kind::Tap);
        assert_eq!(p1.message(), Ok(Message::Tap(tap(100, 200))));
        assert_eq!(c.pending_count(), 1);
        assert_eq!(c.pending_is_accepted(1), Some(false));

        // Shared Ack payload is fixed 5 bytes: status + active_seq.
        let ack_packet = ack(1, Status::AcceptedStarted, 0);
        assert_eq!(ack_packet.payload(), &[0x00, 0x00, 0x00, 0x00, 0x00]);
        let ev = c.on_packet(ack_packet, t0);
        assert_eq!(ev, vec![ControllerEvent::ReliableAccepted { seq: 1 }]);
        assert_eq!(c.active_seq(), Some(1));
        assert_eq!(c.pending_is_accepted(1), Some(true));

        // Overlapping gesture is rejected host-side with active seq.
        assert_eq!(
            c.send_tap(tap(1, 2), t0),
            Err(HostError::Busy { active_seq: 1 })
        );

        // Event terminal code for Done is 1 plus detail.
        let done = event(1, TerminalStatus::Done, 0);
        assert_eq!(done.payload(), &[0x01, 0x00]);
        let ev = c.on_packet(done, t0);
        assert_eq!(
            ev,
            vec![ControllerEvent::ReliableTerminal {
                seq: 1,
                status: TerminalStatus::Done,
                detail: 0
            }]
        );
        assert_eq!(c.active_seq(), None);
        assert_eq!(c.pending_count(), 0);
        assert_eq!(c.last_terminal_seq(), Some(1));

        let p2 = c.send_tap(tap(3, 4), t0).unwrap();
        assert_eq!(p2.seq(), 2);
    }

    #[test]
    fn retry_reuses_identical_packet_and_seq_after_interval() {
        let t0 = Instant::now();
        let mut c = HostController::with_defaults();
        let p = c.send_tap(tap(10, 20), t0).unwrap();
        assert_eq!(c.pending_attempts(p.seq()), Some(1));
        assert!(c.retry_due(t0 + Duration::from_millis(99)).is_none());
        let retry = c.retry_due(t0 + Duration::from_millis(100)).unwrap();
        assert_eq!(retry, p);
        assert_eq!(c.pending_attempts(p.seq()), Some(2));
        assert_eq!(retry.to_wire().unwrap(), p.to_wire().unwrap());
        assert_eq!(c.pending_count(), 1);
        // Retry can continue while AcceptedStarted but terminal event is late.
        let _ = c.on_packet(ack(p.seq(), Status::AcceptedStarted, 0), t0);
        let retry2 = c.retry_due(t0 + Duration::from_millis(200)).unwrap();
        assert_eq!(retry2.seq(), p.seq());
        assert_eq!(c.pending_attempts(p.seq()), Some(3));
    }

    #[test]
    fn firmware_busy_surfaces_active_seq_and_status_idle_clears_it() {
        let t0 = Instant::now();
        let mut c = HostController::with_defaults();
        let p = c.send_tap(tap(10, 20), t0).unwrap();
        let ev = c.on_packet(ack(p.seq(), Status::Busy, 9), t0);
        assert_eq!(
            ev,
            vec![ControllerEvent::Busy {
                seq: p.seq(),
                active_seq: 9
            }]
        );
        assert_eq!(c.pending_count(), 0);
        assert_eq!(c.active_seq(), Some(9));
        assert_eq!(
            c.send_tap(tap(1, 1), t0),
            Err(HostError::Busy { active_seq: 9 })
        );

        let status = StatusReport {
            status: Status::Idle,
            active_seq: 0,
            backend: Backend::Auto,
            active_session: 0,
        };
        let ev = c.on_packet(Packet::status(0, status), t0);
        assert_eq!(ev, vec![ControllerEvent::Status(status)]);
        assert_eq!(c.active_seq(), None);
        assert!(c.send_tap(tap(1, 1), t0).is_ok());
    }

    #[test]
    fn rejected_ack_clears_pending_without_accepting() {
        let t0 = Instant::now();
        let mut c = HostController::with_defaults();
        let p = c.send_tap(tap(1, 2), t0).unwrap();
        let ev = c.on_packet(ack(p.seq(), Status::Rejected, 0), t0);
        assert_eq!(ev, vec![ControllerEvent::Rejected { seq: p.seq() }]);
        assert_eq!(c.pending_count(), 0);
        assert_eq!(c.active_seq(), None);
        assert!(c.send_tap(tap(3, 4), t0).is_ok());
    }

    #[test]
    fn abort_and_release_are_accepted_while_busy_and_reset_to_idle() {
        let t0 = Instant::now();
        let mut c = HostController::with_defaults();
        let p = c.send_tap(tap(10, 20), t0).unwrap();
        let _ = c.on_packet(ack(p.seq(), Status::AcceptedStarted, 0), t0);
        assert_eq!(c.active_seq(), Some(1));

        let abort = c.send_abort(t0).unwrap();
        assert_eq!(abort.seq(), 2);
        assert_eq!(abort.kind(), Kind::Abort);
        assert_eq!(abort.message(), Ok(Message::Abort));
        assert_eq!(c.pending_count(), 2);
        let ev = c.on_packet(ack(abort.seq(), Status::AcceptedStarted, 0), t0);
        assert_eq!(ev, vec![ControllerEvent::ReliableAccepted { seq: 2 }]);
        // Active gesture remains until its terminal event.
        assert_eq!(c.active_seq(), Some(1));

        // Event terminal code for Aborted is 2 plus detail.
        let aborted = event(abort.seq(), TerminalStatus::Aborted, 0);
        assert_eq!(aborted.payload(), &[0x02, 0x00]);
        let ev = c.on_packet(aborted, t0);
        assert_eq!(
            ev,
            vec![ControllerEvent::ReliableTerminal {
                seq: 2,
                status: TerminalStatus::Aborted,
                detail: 0
            }]
        );
        assert_eq!(c.down_seq(), None);

        // Release is also always accepted, even with no active gesture.
        let rel = c.send_release(t0).unwrap();
        assert_eq!(rel.kind(), Kind::Release);
        assert_eq!(rel.message(), Ok(Message::Release));
        let _ = c.on_packet(ack(rel.seq(), Status::AcceptedStarted, 0), t0);
        let ev = c.on_packet(event(rel.seq(), TerminalStatus::Done, 0), t0);
        assert!(matches!(
            ev.as_slice(),
            [ControllerEvent::ReliableTerminal { seq, status: TerminalStatus::Done, .. }] if *seq == rel.seq()
        ));
    }

    #[test]
    fn low_level_down_blocks_gestures_until_up_completes() {
        let t0 = Instant::now();
        let mut c = HostController::with_defaults();
        let down_cmd = Down {
            session_id: 77,
            x: coord(500),
            y: coord(600),
        };
        let down = c.send_down(down_cmd, t0).unwrap();
        assert_eq!(down.kind(), Kind::Down);
        assert_eq!(down.message(), Ok(Message::Down(down_cmd)));
        let _ = c.on_packet(ack(down.seq(), Status::AcceptedStarted, 0), t0);
        assert_eq!(c.down_seq(), Some(down.seq()));
        assert_eq!(c.down_session_id(), Some(77));
        // Down terminal Done keeps the low-level session open.
        let _ = c.on_packet(event(down.seq(), TerminalStatus::Done, 0), t0);
        assert_eq!(c.down_seq(), Some(down.seq()));
        assert_eq!(c.active_seq(), None);

        // A normal gesture is refused while the session is open.
        assert_eq!(
            c.send_tap(tap(1, 1), t0),
            Err(HostError::Busy {
                active_seq: down.seq()
            })
        );

        // Streaming moves are latest-wins and do not consume ACKs.
        c.queue_move(Move {
            session_id: 77,
            x: coord(501),
            y: coord(601),
        });
        c.queue_move(Move {
            session_id: 77,
            x: coord(502),
            y: coord(602),
        });
        assert_eq!(c.overwritten_moves(), 1);
        let mv = c.take_move().unwrap();
        assert_eq!(mv.seq(), 0);
        assert_eq!(mv.kind(), Kind::Move);
        assert_eq!(
            mv.message(),
            Ok(Message::Move(Move {
                session_id: 77,
                x: coord(502),
                y: coord(602)
            }))
        );
        assert!(c.take_move().is_none());

        // Up is allowed while the Down session is open.
        let up_cmd = Up { session_id: 77 };
        let up = c.send_up(up_cmd, t0).unwrap();
        assert_eq!(up.kind(), Kind::Up);
        assert_eq!(up.message(), Ok(Message::Up(up_cmd)));
        let _ = c.on_packet(ack(up.seq(), Status::AcceptedStarted, 0), t0);
        let _ = c.on_packet(event(up.seq(), TerminalStatus::Done, 0), t0);
        assert_eq!(c.down_seq(), None);
        assert_eq!(c.down_session_id(), None);
        assert!(c.send_tap(tap(1, 1), t0).is_ok());
    }

    #[test]
    fn unknown_ack_and_duplicate_event_handling() {
        let t0 = Instant::now();
        let mut c = HostController::with_defaults();
        assert_eq!(
            c.on_packet(ack(99, Status::AcceptedStarted, 0), t0),
            vec![ControllerEvent::UnexpectedAck { seq: 99 }]
        );
        // Event terminal code for Failed is 3 plus detail. A terminal event
        // for an unknown seq is still surfaced and recorded.
        let failed = event(50, TerminalStatus::Failed, 5);
        assert_eq!(failed.payload(), &[0x03, 0x05]);
        let ev = c.on_packet(failed, t0);
        assert_eq!(
            ev,
            vec![ControllerEvent::ReliableTerminal {
                seq: 50,
                status: TerminalStatus::Failed,
                detail: 5
            }]
        );
        assert_eq!(c.last_terminal_seq(), Some(50));
    }

    #[test]
    fn timed_out_lists_only_stale_pending_commands() {
        let t0 = Instant::now();
        let mut c = HostController::with_defaults();
        let p = c.send_tap(tap(1, 2), t0).unwrap();
        assert!(c.timed_out(t0 + Duration::from_millis(100)).is_empty());
        assert_eq!(
            c.timed_out(t0 + Duration::from_millis(5000)),
            vec![p.seq()]
        );
    }

    #[test]
    fn hold_swipe_set_backend_and_ping_use_shared_protocol_messages() {
        let t0 = Instant::now();
        let mut c = HostController::with_defaults();

        let hold_cmd = Hold {
            x: coord(100),
            y: coord(200),
            duration_ms: 900,
        };
        let hold = c.send_hold(hold_cmd, t0).unwrap();
        assert_eq!(hold.seq(), 1);
        assert_eq!(hold.kind(), Kind::Hold);
        assert_eq!(hold.message(), Ok(Message::Hold(hold_cmd)));
        // SetBackend is only allowed while the engine is idle.
        assert_eq!(
            c.send_set_backend(
                SetBackend {
                    backend: Backend::BleHogp
                },
                t0
            ),
            Err(HostError::Busy { active_seq: hold.seq() })
        );
        let _ = c.on_packet(ack(hold.seq(), Status::AcceptedStarted, 0), t0);
        let _ = c.on_packet(event(hold.seq(), TerminalStatus::Done, 0), t0);
        assert_eq!(c.pending_count(), 0);

        let swipe_cmd = Swipe {
            x1: coord(1),
            y1: coord(2),
            x2: coord(3),
            y2: coord(4),
            duration_ms: 500,
            steps: 30,
            easing: Easing::EaseInOut,
        };
        let swipe = c.send_swipe(swipe_cmd, t0).unwrap();
        assert_eq!(swipe.kind(), Kind::Swipe);
        assert_eq!(swipe.message(), Ok(Message::Swipe(swipe_cmd)));
        let _ = c.on_packet(ack(swipe.seq(), Status::AcceptedStarted, 0), t0);
        let _ = c.on_packet(event(swipe.seq(), TerminalStatus::Done, 0), t0);

        let set_cmd = SetBackend {
            backend: Backend::BleHogp,
        };
        let set = c.send_set_backend(set_cmd, t0).unwrap();
        assert_eq!(set.kind(), Kind::SetBackend);
        assert_eq!(set.message(), Ok(Message::SetBackend(set_cmd)));
        assert_eq!(set.payload(), &[2]);
        let _ = c.on_packet(ack(set.seq(), Status::AcceptedStarted, 0), t0);
        let _ = c.on_packet(event(set.seq(), TerminalStatus::Done, 0), t0);

        let ping_cmd = Ping {
            nonce: 0xDEADBEEF,
        };
        let ping = c.send_ping(ping_cmd, t0).unwrap();
        assert_eq!(ping.kind(), Kind::Ping);
        assert_eq!(ping.message(), Ok(Message::Ping(ping_cmd)));
        assert_eq!(ping.payload(), &[0xEF, 0xBE, 0xAD, 0xDE]);
        let _ = c.on_packet(ack(ping.seq(), Status::AcceptedStarted, 0), t0);
        let ev = c.on_packet(event(ping.seq(), TerminalStatus::Done, 0), t0);
        assert_eq!(
            ev,
            vec![ControllerEvent::ReliableTerminal {
                seq: ping.seq(),
                status: TerminalStatus::Done,
                detail: 0
            }]
        );
    }

    #[test]
    fn invalid_body_is_rejected() {
        let t0 = Instant::now();
        let mut c = HostController::with_defaults();
        let err = c
            .send_reliable(
                Message::Move(Move {
                    session_id: 1,
                    x: coord(1),
                    y: coord(1),
                }),
                t0,
            )
            .unwrap_err();
        assert_eq!(
            err,
            HostError::InvalidCommand(
                "expected Tap/Hold/Swipe/Down/Up/Abort/Release/SetBackend/Ping"
            )
        );
        assert_eq!(c.pending_count(), 0);
    }

    #[test]
    fn non_gesture_events_are_ignored() {
        let t0 = Instant::now();
        let mut c = HostController::with_defaults();
        let ev = c.on_packet(
            Packet::from_message(
                0,
                Message::Move(Move {
                    session_id: 1,
                    x: coord(2),
                    y: coord(3),
                }),
            ),
            t0,
        );
        assert!(ev.is_empty());
    }
}
