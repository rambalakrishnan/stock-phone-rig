//! Typed message payloads with exact little-endian wire layouts.
//!
//! Every payload is placed immediately after the 9-byte frame header; its
//! length is also recorded in the header's `payload_len` field. Decoding
//! requires an exact length match for the kind.
//!
//! | Type           | Kind       | Field layout (LE) |
//! |----------------|------------|-------------------|
//! | `Tap`          | `Tap`      | `x u16, y u16, duration_ms u32` (8 B) |
//! | `Hold`         | `Hold`     | `x u16, y u16, duration_ms u32` (8 B) |
//! | `Swipe`        | `Swipe`    | `x1 u16, y1 u16, x2 u16, y2 u16, duration_ms u32, steps u16, easing u8` (15 B) |
//! | `Down`         | `Down`     | `session_id u32, x u16, y u16` (8 B) |
//! | `Up`           | `Up`       | `session_id u32` (4 B) |
//! | `Move`         | `Move`     | `session_id u32, x u16, y u16` (8 B) |
//! | (unit)         | `Abort`    | empty (0 B) |
//! | (unit)         | `Release`  | empty (0 B) |
//! | `SetBackend`   | `SetBackend` | `backend u8` (1 B) |
//! | `Ping`         | `Ping`     | `nonce u32` (4 B) |
//! | `Ack`          | `Ack`      | `status u8, active_seq u32` (5 B) |
//! | `Event`        | `Event`    | `status u8 (TerminalStatus), detail u8` (2 B) |
//! | `StatusReport` | `Status`   | `status u8, active_seq u32, backend u8, active_session u32` (10 B) |

use crate::error::ProtocolError;
use crate::types::{Backend, Coord, Easing, Kind, Status, TerminalStatus};

fn expect_len(kind: Kind, payload: &[u8], expected: usize) -> Result<(), ProtocolError> {
    if payload.len() != expected {
        return Err(ProtocolError::InvalidPayloadLength {
            kind,
            expected,
            actual: payload.len(),
        });
    }
    Ok(())
}

fn push_u16(out: &mut Vec<u8>, value: u16) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn read_u16(payload: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([payload[offset], payload[offset + 1]])
}

fn read_u32(payload: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        payload[offset],
        payload[offset + 1],
        payload[offset + 2],
        payload[offset + 3],
    ])
}

/// Atomic tap: press at `(x, y)`, hold `duration_ms`, release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tap {
    pub x: Coord,
    pub y: Coord,
    pub duration_ms: u32,
}

impl Tap {
    pub const LEN: usize = 8;

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::LEN);
        push_u16(&mut out, self.x.get());
        push_u16(&mut out, self.y.get());
        push_u32(&mut out, self.duration_ms);
        out
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        expect_len(Kind::Tap, payload, Self::LEN)?;
        Ok(Self {
            x: Coord::new(read_u16(payload, 0))?,
            y: Coord::new(read_u16(payload, 2))?,
            duration_ms: read_u32(payload, 4),
        })
    }
}

/// Atomic hold: press at `(x, y)`, hold `duration_ms`, release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hold {
    pub x: Coord,
    pub y: Coord,
    pub duration_ms: u32,
}

impl Hold {
    pub const LEN: usize = 8;

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::LEN);
        push_u16(&mut out, self.x.get());
        push_u16(&mut out, self.y.get());
        push_u32(&mut out, self.duration_ms);
        out
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        expect_len(Kind::Hold, payload, Self::LEN)?;
        Ok(Self {
            x: Coord::new(read_u16(payload, 0))?,
            y: Coord::new(read_u16(payload, 2))?,
            duration_ms: read_u32(payload, 4),
        })
    }
}

/// Atomic swipe/drag from `(x1, y1)` to `(x2, y2)` with `steps` interpolated
/// moves and an easing curve.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Swipe {
    pub x1: Coord,
    pub y1: Coord,
    pub x2: Coord,
    pub y2: Coord,
    pub duration_ms: u32,
    pub steps: u16,
    pub easing: Easing,
}

/// Alias emphasizing the drag operation.
pub type Drag = Swipe;

impl Swipe {
    pub const LEN: usize = 15;

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::LEN);
        push_u16(&mut out, self.x1.get());
        push_u16(&mut out, self.y1.get());
        push_u16(&mut out, self.x2.get());
        push_u16(&mut out, self.y2.get());
        push_u32(&mut out, self.duration_ms);
        push_u16(&mut out, self.steps);
        out.push(u8::from(self.easing));
        out
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        expect_len(Kind::Swipe, payload, Self::LEN)?;
        Ok(Self {
            x1: Coord::new(read_u16(payload, 0))?,
            y1: Coord::new(read_u16(payload, 2))?,
            x2: Coord::new(read_u16(payload, 4))?,
            y2: Coord::new(read_u16(payload, 6))?,
            duration_ms: read_u32(payload, 8),
            steps: read_u16(payload, 12),
            easing: Easing::try_from(payload[14])?,
        })
    }
}

/// Low-level touch-down beginning a primitive session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Down {
    pub session_id: u32,
    pub x: Coord,
    pub y: Coord,
}

impl Down {
    pub const LEN: usize = 8;

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::LEN);
        push_u32(&mut out, self.session_id);
        push_u16(&mut out, self.x.get());
        push_u16(&mut out, self.y.get());
        out
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        expect_len(Kind::Down, payload, Self::LEN)?;
        Ok(Self {
            session_id: read_u32(payload, 0),
            x: Coord::new(read_u16(payload, 4))?,
            y: Coord::new(read_u16(payload, 6))?,
        })
    }
}

/// Low-level touch-up ending a primitive session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Up {
    pub session_id: u32,
}

impl Up {
    pub const LEN: usize = 4;

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::LEN);
        push_u32(&mut out, self.session_id);
        out
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        expect_len(Kind::Up, payload, Self::LEN)?;
        Ok(Self {
            session_id: read_u32(payload, 0),
        })
    }
}

/// Streaming latest-wins move update for an open session (unacknowledged).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Move {
    pub session_id: u32,
    pub x: Coord,
    pub y: Coord,
}

impl Move {
    pub const LEN: usize = 8;

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::LEN);
        push_u32(&mut out, self.session_id);
        push_u16(&mut out, self.x.get());
        push_u16(&mut out, self.y.get());
        out
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        expect_len(Kind::Move, payload, Self::LEN)?;
        Ok(Self {
            session_id: read_u32(payload, 0),
            x: Coord::new(read_u16(payload, 4))?,
            y: Coord::new(read_u16(payload, 6))?,
        })
    }
}

/// Select the active phone input backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetBackend {
    pub backend: Backend,
}

impl SetBackend {
    pub const LEN: usize = 1;

    pub fn encode(&self) -> Vec<u8> {
        vec![u8::from(self.backend)]
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        expect_len(Kind::SetBackend, payload, Self::LEN)?;
        Ok(Self {
            backend: Backend::try_from(payload[0])?,
        })
    }
}

/// Liveness/RTT probe nonce.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ping {
    pub nonce: u32,
}

impl Ping {
    pub const LEN: usize = 4;

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::LEN);
        push_u32(&mut out, self.nonce);
        out
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        expect_len(Kind::Ping, payload, Self::LEN)?;
        Ok(Self {
            nonce: read_u32(payload, 0),
        })
    }
}

/// Acknowledgement for the reliable command whose sequence is in the frame header.
///
/// `status` is `AcceptedStarted` on the immediate transport ACK, `Busy` when
/// another command is active (with `active_seq` naming it), `Rejected` on
/// validation failure, or a terminal state when replaying a duplicate.
/// `active_seq` is the currently executing reliable sequence, or `0` if none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ack {
    pub status: Status,
    pub active_seq: u32,
}

impl Ack {
    pub const LEN: usize = 5;

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::LEN);
        out.push(u8::from(self.status));
        push_u32(&mut out, self.active_seq);
        out
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        expect_len(Kind::Ack, payload, Self::LEN)?;
        Ok(Self {
            status: Status::try_from(payload[0])?,
            active_seq: read_u32(payload, 1),
        })
    }
}

/// Terminal event for a reliable gesture. The frame header carries the same
/// sequence number as the originating command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Event {
    pub status: TerminalStatus,
    /// Zero on success; receiver-defined reason code when `Failed`.
    pub detail: u8,
}

impl Event {
    pub const LEN: usize = 2;

    pub fn encode(&self) -> Vec<u8> {
        vec![u8::from(self.status), self.detail]
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        expect_len(Kind::Event, payload, Self::LEN)?;
        Ok(Self {
            status: TerminalStatus::try_from(payload[0])?,
            detail: payload[1],
        })
    }
}

/// Input-engine and link/backend status report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusReport {
    pub status: Status,
    /// Currently active reliable command sequence, or 0 if none.
    pub active_seq: u32,
    /// Active (or reported) phone input backend.
    pub backend: Backend,
    /// Active low-level primitive session ID, or 0 if none.
    pub active_session: u32,
}

impl StatusReport {
    pub const LEN: usize = 10;

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::LEN);
        out.push(u8::from(self.status));
        push_u32(&mut out, self.active_seq);
        out.push(u8::from(self.backend));
        push_u32(&mut out, self.active_session);
        out
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        expect_len(Kind::Status, payload, Self::LEN)?;
        Ok(Self {
            status: Status::try_from(payload[0])?,
            active_seq: read_u32(payload, 1),
            backend: Backend::try_from(payload[5])?,
            active_session: read_u32(payload, 6),
        })
    }
}

/// Complete typed payload variant for a packet kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Message {
    Tap(Tap),
    Hold(Hold),
    Swipe(Swipe),
    Down(Down),
    Up(Up),
    Move(Move),
    Abort,
    Release,
    SetBackend(SetBackend),
    Ping(Ping),
    Ack(Ack),
    Event(Event),
    Status(StatusReport),
}

impl Message {
    /// Packet kind corresponding to this message.
    pub const fn kind(&self) -> Kind {
        match self {
            Message::Tap(_) => Kind::Tap,
            Message::Hold(_) => Kind::Hold,
            Message::Swipe(_) => Kind::Swipe,
            Message::Down(_) => Kind::Down,
            Message::Up(_) => Kind::Up,
            Message::Move(_) => Kind::Move,
            Message::Abort => Kind::Abort,
            Message::Release => Kind::Release,
            Message::SetBackend(_) => Kind::SetBackend,
            Message::Ping(_) => Kind::Ping,
            Message::Ack(_) => Kind::Ack,
            Message::Event(_) => Kind::Event,
            Message::Status(_) => Kind::Status,
        }
    }

    /// True for reliable-plane messages (everything except `Move`).
    pub const fn is_reliable(&self) -> bool {
        self.kind().is_reliable()
    }

    /// Encode the exact payload bytes for this message. Infallible because all
    /// typed fields are already validated and fixed-size.
    pub fn encode_payload(&self) -> Vec<u8> {
        match self {
            Message::Tap(msg) => msg.encode(),
            Message::Hold(msg) => msg.encode(),
            Message::Swipe(msg) => msg.encode(),
            Message::Down(msg) => msg.encode(),
            Message::Up(msg) => msg.encode(),
            Message::Move(msg) => msg.encode(),
            Message::Abort | Message::Release => Vec::new(),
            Message::SetBackend(msg) => msg.encode(),
            Message::Ping(msg) => msg.encode(),
            Message::Ack(msg) => msg.encode(),
            Message::Event(msg) => msg.encode(),
            Message::Status(msg) => msg.encode(),
        }
    }

    /// Decode `payload` according to `kind`, enforcing exact length and field
    /// ranges.
    pub fn decode_payload(kind: Kind, payload: &[u8]) -> Result<Self, ProtocolError> {
        match kind {
            Kind::Tap => Tap::decode(payload).map(Message::Tap),
            Kind::Hold => Hold::decode(payload).map(Message::Hold),
            Kind::Swipe => Swipe::decode(payload).map(Message::Swipe),
            Kind::Down => Down::decode(payload).map(Message::Down),
            Kind::Up => Up::decode(payload).map(Message::Up),
            Kind::Move => Move::decode(payload).map(Message::Move),
            Kind::Abort => {
                expect_len(Kind::Abort, payload, 0)?;
                Ok(Message::Abort)
            }
            Kind::Release => {
                expect_len(Kind::Release, payload, 0)?;
                Ok(Message::Release)
            }
            Kind::SetBackend => SetBackend::decode(payload).map(Message::SetBackend),
            Kind::Ping => Ping::decode(payload).map(Message::Ping),
            Kind::Ack => Ack::decode(payload).map(Message::Ack),
            Kind::Event => Event::decode(payload).map(Message::Event),
            Kind::Status => StatusReport::decode(payload).map(Message::Status),
        }
    }
}
