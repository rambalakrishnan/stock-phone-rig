//! Host-side state machine for the hybrid delivery model.
//!
//! - Reliable plane: sequence-numbered state transitions (`Tap`, `Swipe`,
//!   low-level `Down`/`Up`, `Abort`, `Release`). Each packet gets a fresh
//!   non-zero seq; retries reuse the same seq and identical bytes so firmware
//!   dedupe is safe. The engine issues an immediate `Ack::AcceptedStarted` and
//!   a later `Event` with `Done`/`Aborted`/`Failed` carrying the same seq.
//! - Streaming plane: low-level `Move` updates are unacknowledged and
//!   latest-wins; [`HostController::queue_move`] coalesces to one pending move.
//! - Single-owner input engine: overlapping reliable gesture commands are
//!   rejected host-side with `Busy { active_seq }` (and firmware `Ack::Busy` is
//!   also surfaced). `Abort`/`Release` are always accepted; status queries are
//!   untracked request/response.
//!
//! This module is deterministic (timestamps passed in) and unit-tested on Linux.

use crate::transport::protocol::{
    AckStatus, Body, DownCmd, Hello, MoveCmd, Packet, StatusBody, SwipeCmd, TapCmd,
    TerminalStatus, UpCmd,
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
    Rejected { seq: u32, code: u8 },
    /// Status response to a `StatusQuery`.
    Status(StatusBody),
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
    state: PendingState,
    last_sent: Instant,
    started_at: Instant,
    attempts: u32,
    /// True for gesture commands that own the single input engine.
    owns_engine: bool,
}

pub struct HostController {
    cfg: HostControllerConfig,
    next_seq: u32,
    /// Timed gesture (`Tap`/`Swipe`) accepted and awaiting terminal event.
    active_seq: Option<u32>,
    /// Low-level `Down` session accepted and not yet closed by `Up`/abort/release.
    down_seq: Option<u32>,
    down_session_id: Option<u32>,
    pending: BTreeMap<u32, Pending>,
    pending_move: Option<MoveCmd>,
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
    /// gesture, open low-level Down session, or a pending gesture command).
    pub fn busy_seq(&self) -> Option<u32> {
        self.active_seq
            .or(self.down_seq)
            .or_else(|| self.pending_gesture_seq())
    }

    fn send_reliable(&mut self, body: Body, now: Instant) -> Result<Packet, HostError> {
        let allowed = matches!(
            body,
            Body::Tap(_)
                | Body::Swipe(_)
                | Body::Down(_)
                | Body::Up(_)
                | Body::Abort
                | Body::Release
        );
        if !allowed {
            return Err(HostError::InvalidCommand(
                "expected Tap/Swipe/Down/Up/Abort/Release",
            ));
        }

        // Gesture commands must wait for the engine. Up is allowed while a
        // low-level Down session is open (it closes that session). Abort and
        // Release are always accepted.
        let is_gesture = body.is_gesture_command();
        let is_up = matches!(body, Body::Up(_));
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

        let seq = self.alloc_seq();
        let packet = Packet { seq, body };
        let owns_engine = matches!(
            packet.body,
            Body::Tap(_) | Body::Swipe(_) | Body::Down(_)
        );
        self.pending.insert(
            seq,
            Pending {
                packet: packet.clone(),
                state: PendingState::AwaitingAck,
                last_sent: now,
                started_at: now,
                attempts: 1,
                owns_engine,
            },
        );
        Ok(packet)
    }

    pub fn send_tap(&mut self, cmd: TapCmd, now: Instant) -> Result<Packet, HostError> {
        self.send_reliable(Body::Tap(cmd), now)
    }

    pub fn send_swipe(&mut self, cmd: SwipeCmd, now: Instant) -> Result<Packet, HostError> {
        self.send_reliable(Body::Swipe(cmd), now)
    }

    pub fn send_down(&mut self, cmd: DownCmd, now: Instant) -> Result<Packet, HostError> {
        self.send_reliable(Body::Down(cmd), now)
    }

    pub fn send_up(&mut self, cmd: UpCmd, now: Instant) -> Result<Packet, HostError> {
        self.send_reliable(Body::Up(cmd), now)
    }

    /// Always accepted while busy.
    pub fn send_abort(&mut self, now: Instant) -> Result<Packet, HostError> {
        self.send_reliable(Body::Abort, now)
    }

    /// Always accepted while busy.
    pub fn send_release(&mut self, now: Instant) -> Result<Packet, HostError> {
        self.send_reliable(Body::Release, now)
    }

    /// Allocate an untracked status-query packet (response arrives as `Status`).
    pub fn status_query(&mut self) -> Packet {
        let seq = self.alloc_seq();
        Packet {
            seq,
            body: Body::StatusQuery,
        }
    }

    /// Best-effort decode of a status response; `StatusQuery` tracking is not
    /// required because the response carries the engine state directly.
    pub fn hello(&self, hello: Hello) -> Packet {
        Packet {
            seq: 0,
            body: Body::Hello(hello),
        }
    }

    /// Queue a latest-wins streaming move; an older unsent move is replaced.
    pub fn queue_move(&mut self, cmd: MoveCmd) {
        if self.pending_move.replace(cmd).is_some() {
            self.overwritten_moves += 1;
        }
    }

    /// Take the latest queued move (if any) for transmission.
    pub fn take_move(&mut self) -> Option<Packet> {
        let body = self.pending_move.take()?;
        Some(Packet {
            seq: 0,
            body: Body::Move(body),
        })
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

    /// Apply an inbound ACK/Event/Status packet and return resulting events.
    pub fn on_packet(&mut self, packet: Packet, _now: Instant) -> Vec<ControllerEvent> {
        let mut events = Vec::new();
        match packet.body {
            Body::Ack(status) => {
                let seq = packet.seq;
                let Some(pending) = self.pending.get_mut(&seq) else {
                    events.push(ControllerEvent::UnexpectedAck { seq });
                    return events;
                };
                match status {
                    AckStatus::AcceptedStarted => {
                        pending.state = PendingState::AcceptedAwaitingTerminal;
                        let body = pending.packet.body.clone();
                        let owns_engine = pending.owns_engine;
                        if owns_engine {
                            match &body {
                                Body::Down(cmd) => {
                                    self.down_seq = Some(seq);
                                    self.down_session_id = Some(cmd.session_id);
                                }
                                Body::Tap(_) | Body::Swipe(_) => {
                                    self.active_seq = Some(seq);
                                }
                                _ => {}
                            }
                        }
                        events.push(ControllerEvent::ReliableAccepted { seq });
                    }
                    AckStatus::Busy { active_seq: busy } => {
                        self.pending.remove(&seq);
                        if busy != 0 {
                            self.active_seq = Some(busy);
                        } else {
                            self.active_seq = None;
                        }
                        events.push(ControllerEvent::Busy {
                            seq,
                            active_seq: busy,
                        });
                    }
                    AckStatus::Rejected { code } => {
                        self.pending.remove(&seq);
                        events.push(ControllerEvent::Rejected { seq, code });
                    }
                }
            }
            Body::Event(event) => {
                let seq = packet.seq;
                let removed = self.pending.remove(&seq);
                let body = removed.as_ref().map(|p| p.packet.body.clone());
                if self.active_seq == Some(seq) {
                    self.active_seq = None;
                }
                match body {
                    Some(Body::Down(_)) => {
                        // A Down terminal with Done means the low-level touch
                        // session remains open until Up/Abort/Release; failures
                        // close the session.
                        if event.status != TerminalStatus::Done && self.down_seq == Some(seq) {
                            self.down_seq = None;
                            self.down_session_id = None;
                        }
                    }
                    Some(Body::Up(_)) => {
                        // Up closes the low-level session on any terminal state.
                        self.down_seq = None;
                        self.down_session_id = None;
                    }
                    Some(Body::Abort) | Some(Body::Release) => {
                        // Abort/Release return the engine to idle; any command
                        // owning the engine remains pending until its own
                        // terminal event arrives, but a down session closes.
                        self.down_seq = None;
                        self.down_session_id = None;
                        if self.active_seq == Some(seq) {
                            self.active_seq = None;
                        }
                    }
                    _ => {}
                }
                self.last_terminal_seq = Some(seq);
                events.push(ControllerEvent::ReliableTerminal {
                    seq,
                    status: event.status,
                    detail: event.detail,
                });
            }
            Body::Status(status) => {
                if status.active_seq != 0 {
                    self.active_seq = Some(status.active_seq);
                } else {
                    self.active_seq = None;
                }
                if status.active_backend == crate::transport::protocol::InputBackend::None {
                    self.down_seq = None;
                    self.down_session_id = None;
                }
                events.push(ControllerEvent::Status(status));
            }
            _ => {
                // Inbound command/hello/move are not meaningful for the host
                // controller; ignore without emitting events.
            }
        }
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::protocol::{
        encode_packet, EventBody, InputBackend, MoveCmd, TerminalStatus,
    };

    fn tap(x: u16, y: u16) -> TapCmd {
        TapCmd {
            x,
            y,
            duration_ms: 40,
        }
    }

    fn ack(seq: u32, status: AckStatus) -> Packet {
        Packet {
            seq,
            body: Body::Ack(status),
        }
    }

    fn event(seq: u32, status: TerminalStatus) -> Packet {
        Packet {
            seq,
            body: Body::Event(EventBody { status, detail: 0 }),
        }
    }

    #[test]
    fn tap_accept_then_done_unblocks_next_tap() {
        let t0 = Instant::now();
        let mut c = HostController::with_defaults();
        let p1 = c.send_tap(tap(100, 200), t0).unwrap();
        assert_eq!(p1.seq, 1);
        assert_eq!(c.pending_count(), 1);
        assert_eq!(c.pending_is_accepted(1), Some(false));

        let ev = c.on_packet(ack(1, AckStatus::AcceptedStarted), t0);
        assert_eq!(ev, vec![ControllerEvent::ReliableAccepted { seq: 1 }]);
        assert_eq!(c.active_seq(), Some(1));
        assert_eq!(c.pending_is_accepted(1), Some(true));

        // Overlapping gesture is rejected host-side with active seq.
        assert_eq!(
            c.send_tap(tap(1, 2), t0),
            Err(HostError::Busy { active_seq: 1 })
        );

        let ev = c.on_packet(event(1, TerminalStatus::Done), t0);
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
        assert_eq!(p2.seq, 2);
    }

    #[test]
    fn retry_reuses_identical_packet_and_seq_after_interval() {
        let t0 = Instant::now();
        let mut c = HostController::with_defaults();
        let p = c.send_tap(tap(10, 20), t0).unwrap();
        assert_eq!(c.pending_attempts(p.seq), Some(1));
        assert!(c.retry_due(t0 + Duration::from_millis(99)).is_none());
        let retry = c.retry_due(t0 + Duration::from_millis(100)).unwrap();
        assert_eq!(retry, p);
        assert_eq!(c.pending_attempts(p.seq), Some(2));
        assert_eq!(
            encode_packet(&retry).unwrap(),
            encode_packet(&p).unwrap()
        );
        assert_eq!(c.pending_count(), 1);
        // Retry can continue while AcceptedStarted but terminal event is late.
        let _ = c.on_packet(ack(p.seq, AckStatus::AcceptedStarted), t0);
        let retry2 = c.retry_due(t0 + Duration::from_millis(200)).unwrap();
        assert_eq!(retry2.seq, p.seq);
        assert_eq!(c.pending_attempts(p.seq), Some(3));
    }

    #[test]
    fn firmware_busy_surfaces_active_seq_and_status_idle_clears_it() {
        let t0 = Instant::now();
        let mut c = HostController::with_defaults();
        let p = c.send_tap(tap(10, 20), t0).unwrap();
        let ev = c.on_packet(ack(p.seq, AckStatus::Busy { active_seq: 9 }), t0);
        assert_eq!(
            ev,
            vec![ControllerEvent::Busy {
                seq: p.seq,
                active_seq: 9
            }]
        );
        assert_eq!(c.pending_count(), 0);
        assert_eq!(c.active_seq(), Some(9));
        assert_eq!(
            c.send_tap(tap(1, 1), t0),
            Err(HostError::Busy { active_seq: 9 })
        );

        let status = StatusBody {
            active_seq: 0,
            active_backend: InputBackend::None,
            control_mtu: 20,
            watchdog_ms: 1000,
            last_terminal_seq: 9,
        };
        let ev = c.on_packet(
            Packet {
                seq: 0,
                body: Body::Status(status),
            },
            t0,
        );
        assert_eq!(ev, vec![ControllerEvent::Status(status)]);
        assert_eq!(c.active_seq(), None);
        assert!(c.send_tap(tap(1, 1), t0).is_ok());
    }

    #[test]
    fn rejected_ack_clears_pending_without_accepting() {
        let t0 = Instant::now();
        let mut c = HostController::with_defaults();
        let p = c.send_tap(tap(1, 2), t0).unwrap();
        let ev = c.on_packet(ack(p.seq, AckStatus::Rejected { code: 7 }), t0);
        assert_eq!(
            ev,
            vec![ControllerEvent::Rejected {
                seq: p.seq,
                code: 7
            }]
        );
        assert_eq!(c.pending_count(), 0);
        assert_eq!(c.active_seq(), None);
        assert!(c.send_tap(tap(3, 4), t0).is_ok());
    }

    #[test]
    fn abort_and_release_are_accepted_while_busy_and_reset_to_idle() {
        let t0 = Instant::now();
        let mut c = HostController::with_defaults();
        let p = c.send_tap(tap(10, 20), t0).unwrap();
        let _ = c.on_packet(ack(p.seq, AckStatus::AcceptedStarted), t0);
        assert_eq!(c.active_seq(), Some(1));

        let abort = c.send_abort(t0).unwrap();
        assert_eq!(abort.seq, 2);
        assert_eq!(abort.body, Body::Abort);
        assert_eq!(c.pending_count(), 2);
        let ev = c.on_packet(ack(abort.seq, AckStatus::AcceptedStarted), t0);
        assert_eq!(ev, vec![ControllerEvent::ReliableAccepted { seq: 2 }]);
        // Active gesture remains until its terminal event.
        assert_eq!(c.active_seq(), Some(1));

        let ev = c.on_packet(event(abort.seq, TerminalStatus::Aborted), t0);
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
        assert_eq!(rel.body, Body::Release);
        let _ = c.on_packet(ack(rel.seq, AckStatus::AcceptedStarted), t0);
        let ev = c.on_packet(event(rel.seq, TerminalStatus::Done), t0);
        assert!(matches!(
            ev.as_slice(),
            [ControllerEvent::ReliableTerminal { seq, status: TerminalStatus::Done, .. }] if *seq == rel.seq
        ));
    }

    #[test]
    fn low_level_down_blocks_gestures_until_up_completes() {
        let t0 = Instant::now();
        let mut c = HostController::with_defaults();
        let down = c
            .send_down(DownCmd {
                session_id: 77,
                x: 500,
                y: 600,
            }, t0)
            .unwrap();
        let _ = c.on_packet(ack(down.seq, AckStatus::AcceptedStarted), t0);
        assert_eq!(c.down_seq(), Some(down.seq));
        assert_eq!(c.down_session_id(), Some(77));
        // Down terminal Done keeps the low-level session open.
        let _ = c.on_packet(event(down.seq, TerminalStatus::Done), t0);
        assert_eq!(c.down_seq(), Some(down.seq));
        assert_eq!(c.active_seq(), None);

        // A normal gesture is refused while the session is open.
        assert_eq!(
            c.send_tap(tap(1, 1), t0),
            Err(HostError::Busy {
                active_seq: down.seq
            })
        );

        // Streaming moves are latest-wins and do not consume ACKs.
        c.queue_move(MoveCmd {
            session_id: 77,
            x: 501,
            y: 601,
        });
        c.queue_move(MoveCmd {
            session_id: 77,
            x: 502,
            y: 602,
        });
        assert_eq!(c.overwritten_moves(), 1);
        let mv = c.take_move().unwrap();
        assert_eq!(mv.seq, 0);
        assert_eq!(
            mv.body,
            Body::Move(MoveCmd {
                session_id: 77,
                x: 502,
                y: 602
            })
        );
        assert!(c.take_move().is_none());

        // Up is allowed while the Down session is open.
        let up = c
            .send_up(UpCmd {
                session_id: 77,
                x: 502,
                y: 602,
            }, t0)
            .unwrap();
        let _ = c.on_packet(ack(up.seq, AckStatus::AcceptedStarted), t0);
        let _ = c.on_packet(event(up.seq, TerminalStatus::Done), t0);
        assert_eq!(c.down_seq(), None);
        assert_eq!(c.down_session_id(), None);
        assert!(c.send_tap(tap(1, 1), t0).is_ok());
    }

    #[test]
    fn unknown_ack_and_duplicate_event_handling() {
        let t0 = Instant::now();
        let mut c = HostController::with_defaults();
        assert_eq!(
            c.on_packet(ack(99, AckStatus::AcceptedStarted), t0),
            vec![ControllerEvent::UnexpectedAck { seq: 99 }]
        );
        // A terminal event for an unknown seq is still surfaced and recorded
        // as the last terminal seq.
        let ev = c.on_packet(event(50, TerminalStatus::Failed), t0);
        assert_eq!(
            ev,
            vec![ControllerEvent::ReliableTerminal {
                seq: 50,
                status: TerminalStatus::Failed,
                detail: 0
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
            vec![p.seq]
        );
    }

    #[test]
    fn status_query_is_untracked_and_hello_uses_seq_zero() {
        let mut c = HostController::with_defaults();
        let q = c.status_query();
        assert_eq!(q.seq, 1);
        assert_eq!(q.body, Body::StatusQuery);
        assert_eq!(c.pending_count(), 0);
        let h = c.hello(Hello {
            capabilities: 0b1111,
            max_frame: 269,
        });
        assert_eq!(h.seq, 0);
        assert_eq!(c.pending_count(), 0);
    }

    #[test]
    fn invalid_body_is_rejected() {
        let t0 = Instant::now();
        let mut c = HostController::with_defaults();
        let err = c
            .send_reliable(
                Body::Move(MoveCmd {
                    session_id: 1,
                    x: 1,
                    y: 1,
                }),
                t0,
            )
            .unwrap_err();
        assert_eq!(err, HostError::InvalidCommand("expected Tap/Swipe/Down/Up/Abort/Release"));
        assert_eq!(c.pending_count(), 0);
    }

    #[test]
    fn non_gesture_events_are_ignored() {
        let t0 = Instant::now();
        let mut c = HostController::with_defaults();
        let ev = c.on_packet(
            Packet {
                seq: 0,
                body: Body::Move(MoveCmd {
                    session_id: 1,
                    x: 2,
                    y: 3,
                }),
            },
            t0,
        );
        assert!(ev.is_empty());
    }
}
