//! Shared framed binary control protocol (USB-UART and BLE GATT control).
//!
//! Wire format (all multi-byte integers little-endian):
//!
//! ```text
//! offset  size  field
//! 0       2     magic 0xA5 0x5A
//! 2       1     version (= 1)
//! 3       1     kind
//! 4       1     flags (must be 0)
//! 5       4     seq (u32; reliable commands/ACK/events carry command seq;
//!                     streaming Move/Hello use 0)
//! 9       2     payload_len (u16, <= MAX_PAYLOAD = 256)
//! 11      N     payload
//! 11+N    2     CRC16-CCITT-FALSE (poly 0x1021, init 0xFFFF) over header+payload
//! ```
//!
//! BLE ATT notifications start with a 23-byte MTU (20-byte payload); the
//! framing here tolerates arbitrary chunking and resynchronizes after corrupt
//! bytes. UART uses the same framing.

use std::fmt;

pub const MAGIC: [u8; 2] = [0xA5, 0x5A];
pub const PROTOCOL_VERSION: u8 = 1;
pub const HEADER_LEN: usize = 11;
pub const CRC_LEN: usize = 2;
pub const MAX_PAYLOAD: usize = 256;
pub const MAX_FRAME_LEN: usize = HEADER_LEN + MAX_PAYLOAD + CRC_LEN;
pub const BLE_MIN_MTU_PAYLOAD: usize = 20;
pub const HID_MAX: u16 = 32767;

pub const KIND_HELLO: u8 = 1;
pub const KIND_TAP: u8 = 2;
pub const KIND_SWIPE: u8 = 3;
pub const KIND_DOWN: u8 = 4;
pub const KIND_MOVE: u8 = 5;
pub const KIND_UP: u8 = 6;
pub const KIND_ABORT: u8 = 7;
pub const KIND_RELEASE: u8 = 8;
pub const KIND_STATUS_QUERY: u8 = 9;
pub const KIND_ACK: u8 = 10;
pub const KIND_EVENT: u8 = 11;
pub const KIND_STATUS: u8 = 12;

pub const CAP_RELIABLE_ACK: u32 = 1 << 0;
pub const CAP_STREAMING_MOVES: u32 = 1 << 1;
pub const CAP_ALWAYS_ACCEPT_ABORT: u32 = 1 << 2;
pub const CAP_WATCHDOG: u32 = 1 << 3;

/// Errors from encoding/decoding a single wire frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtocolError {
    TooShort,
    BadMagic,
    UnsupportedVersion(u8),
    UnknownKind(u8),
    InvalidFlags(u8),
    LengthMismatch { declared: usize, actual: usize },
    TrailingBytes(usize),
    PayloadTooLarge(usize),
    InvalidPayload(&'static str),
    CoordinateOutOfRange { x: u16, y: u16 },
    BadCrc { expected: u16, actual: u16 },
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort => f.write_str("frame shorter than header + CRC"),
            Self::BadMagic => f.write_str("bad frame magic"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported protocol version {v}"),
            Self::UnknownKind(k) => write!(f, "unknown message kind {k}"),
            Self::InvalidFlags(v) => write!(f, "invalid reserved flags 0x{v:02x}"),
            Self::LengthMismatch { declared, actual } => {
                write!(f, "declared payload length {declared} does not match frame bytes {actual}")
            }
            Self::TrailingBytes(n) => write!(f, "frame has {n} trailing bytes"),
            Self::PayloadTooLarge(n) => write!(f, "payload length {n} exceeds {MAX_PAYLOAD}"),
            Self::InvalidPayload(msg) => write!(f, "invalid payload: {msg}"),
            Self::CoordinateOutOfRange { x, y } => {
                write!(f, "coordinate ({x}, {y}) outside HID range 0..={HID_MAX}")
            }
            Self::BadCrc { expected, actual } => {
                write!(f, "bad CRC: computed 0x{expected:04x}, frame has 0x{actual:04x}")
            }
        }
    }
}

impl std::error::Error for ProtocolError {}

/// CRC16-CCITT-FALSE (poly 0x1021, init 0xFFFF, no reflection, no final xor).
pub fn crc16_ccitt(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &byte in data {
        crc ^= (byte as u16) << 8;
        for _ in 0..8 {
            if crc & 0x8000 != 0 {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

/// Which phone input backend the ESP32 currently owns (single active input).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputBackend {
    None,
    BleHogp,
    UsbOtg,
}

impl InputBackend {
    pub fn to_u8(self) -> u8 {
        match self {
            Self::None => 0,
            Self::BleHogp => 1,
            Self::UsbOtg => 2,
        }
    }

    pub fn from_u8(v: u8) -> Result<Self, ProtocolError> {
        match v {
            0 => Ok(Self::None),
            1 => Ok(Self::BleHogp),
            2 => Ok(Self::UsbOtg),
            _ => Err(ProtocolError::InvalidPayload("unknown input backend")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hello {
    pub capabilities: u32,
    pub max_frame: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TapCmd {
    pub x: u16,
    pub y: u16,
    pub duration_ms: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwipeCmd {
    pub x1: u16,
    pub y1: u16,
    pub x2: u16,
    pub y2: u16,
    pub duration_ms: u16,
    pub steps: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DownCmd {
    pub session_id: u32,
    pub x: u16,
    pub y: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MoveCmd {
    pub session_id: u32,
    pub x: u16,
    pub y: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpCmd {
    pub session_id: u32,
    pub x: u16,
    pub y: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AckStatus {
    /// Immediate transport/engine acceptance; a terminal Event follows.
    AcceptedStarted,
    /// Engine busy with another reliable command; response carries its seq.
    Busy { active_seq: u32 },
    /// Command failed validation before execution.
    Rejected { code: u8 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalStatus {
    Done,
    Aborted,
    Failed,
}

impl TerminalStatus {
    pub fn to_u8(self) -> u8 {
        match self {
            Self::Done => 0,
            Self::Aborted => 1,
            Self::Failed => 2,
        }
    }

    pub fn from_u8(v: u8) -> Result<Self, ProtocolError> {
        match v {
            0 => Ok(Self::Done),
            1 => Ok(Self::Aborted),
            2 => Ok(Self::Failed),
            _ => Err(ProtocolError::InvalidPayload("unknown terminal status")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventBody {
    pub status: TerminalStatus,
    pub detail: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusBody {
    pub active_seq: u32,
    pub active_backend: InputBackend,
    pub control_mtu: u16,
    pub watchdog_ms: u16,
    pub last_terminal_seq: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    Hello(Hello),
    Tap(TapCmd),
    Swipe(SwipeCmd),
    Down(DownCmd),
    Move(MoveCmd),
    Up(UpCmd),
    Abort,
    Release,
    StatusQuery,
    Ack(AckStatus),
    Event(EventBody),
    Status(StatusBody),
}

impl Body {
    pub fn kind(&self) -> u8 {
        match self {
            Self::Hello(_) => KIND_HELLO,
            Self::Tap(_) => KIND_TAP,
            Self::Swipe(_) => KIND_SWIPE,
            Self::Down(_) => KIND_DOWN,
            Self::Move(_) => KIND_MOVE,
            Self::Up(_) => KIND_UP,
            Self::Abort => KIND_ABORT,
            Self::Release => KIND_RELEASE,
            Self::StatusQuery => KIND_STATUS_QUERY,
            Self::Ack(_) => KIND_ACK,
            Self::Event(_) => KIND_EVENT,
            Self::Status(_) => KIND_STATUS,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Hello(_) => "Hello",
            Self::Tap(_) => "Tap",
            Self::Swipe(_) => "Swipe",
            Self::Down(_) => "Down",
            Self::Move(_) => "Move",
            Self::Up(_) => "Up",
            Self::Abort => "Abort",
            Self::Release => "Release",
            Self::StatusQuery => "StatusQuery",
            Self::Ack(_) => "Ack",
            Self::Event(_) => "Event",
            Self::Status(_) => "Status",
        }
    }

    /// Reliable state-changing gesture commands tracked by the host
    /// controller (Abort/Release are also reliable but always accepted).
    pub fn is_gesture_command(&self) -> bool {
        matches!(self, Self::Tap(_) | Self::Swipe(_) | Self::Down(_) | Self::Up(_))
    }

    pub fn is_always_accepted(&self) -> bool {
        matches!(self, Self::Abort | Self::Release | Self::StatusQuery)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    pub seq: u32,
    pub body: Body,
}

fn check_hid(x: u16, y: u16) -> Result<(), ProtocolError> {
    if x > HID_MAX || y > HID_MAX {
        Err(ProtocolError::CoordinateOutOfRange { x, y })
    } else {
        Ok(())
    }
}

fn validate_payload_len(body: &Body) -> Result<usize, ProtocolError> {
    match body {
        Body::Hello(h) => {
            if h.max_frame == 0 || (h.max_frame as usize) > MAX_FRAME_LEN {
                return Err(ProtocolError::InvalidPayload(
                    "hello max_frame outside 1..=MAX_FRAME_LEN",
                ));
            }
            Ok(6)
        }
        Body::Tap(c) => {
            check_hid(c.x, c.y)?;
            if c.duration_ms == 0 {
                return Err(ProtocolError::InvalidPayload("tap duration_ms must be > 0"));
            }
            Ok(6)
        }
        Body::Swipe(c) => {
            check_hid(c.x1, c.y1)?;
            check_hid(c.x2, c.y2)?;
            if c.duration_ms == 0 {
                return Err(ProtocolError::InvalidPayload("swipe duration_ms must be > 0"));
            }
            if c.steps == 0 {
                return Err(ProtocolError::InvalidPayload("swipe steps must be > 0"));
            }
            Ok(12)
        }
        Body::Down(c) => {
            check_hid(c.x, c.y)?;
            Ok(8)
        }
        Body::Move(c) => {
            check_hid(c.x, c.y)?;
            Ok(8)
        }
        Body::Up(c) => {
            check_hid(c.x, c.y)?;
            Ok(8)
        }
        Body::Abort | Body::Release | Body::StatusQuery => Ok(0),
        Body::Ack(status) => match status {
            AckStatus::AcceptedStarted => Ok(1),
            AckStatus::Busy { .. } => Ok(5),
            AckStatus::Rejected { .. } => Ok(2),
        },
        Body::Event(_) => Ok(2),
        Body::Status(_) => Ok(13),
    }
}

/// Encode one packet into a complete wire frame (header + payload + CRC).
pub fn encode_packet(packet: &Packet) -> Result<Vec<u8>, ProtocolError> {
    let payload_len = validate_payload_len(&packet.body)?;
    if payload_len > MAX_PAYLOAD {
        return Err(ProtocolError::PayloadTooLarge(payload_len));
    }
    let mut frame = Vec::with_capacity(HEADER_LEN + payload_len + CRC_LEN);
    frame.extend_from_slice(&MAGIC);
    frame.push(PROTOCOL_VERSION);
    frame.push(packet.body.kind());
    frame.push(0); // flags
    frame.extend_from_slice(&packet.seq.to_le_bytes());
    frame.extend_from_slice(&(payload_len as u16).to_le_bytes());

    match &packet.body {
        Body::Hello(h) => {
            frame.extend_from_slice(&h.capabilities.to_le_bytes());
            frame.extend_from_slice(&h.max_frame.to_le_bytes());
        }
        Body::Tap(c) => {
            frame.extend_from_slice(&c.x.to_le_bytes());
            frame.extend_from_slice(&c.y.to_le_bytes());
            frame.extend_from_slice(&c.duration_ms.to_le_bytes());
        }
        Body::Swipe(c) => {
            for v in [c.x1, c.y1, c.x2, c.y2, c.duration_ms, c.steps] {
                frame.extend_from_slice(&v.to_le_bytes());
            }
        }
        Body::Down(c) => {
            frame.extend_from_slice(&c.session_id.to_le_bytes());
            frame.extend_from_slice(&c.x.to_le_bytes());
            frame.extend_from_slice(&c.y.to_le_bytes());
        }
        Body::Move(c) => {
            frame.extend_from_slice(&c.session_id.to_le_bytes());
            frame.extend_from_slice(&c.x.to_le_bytes());
            frame.extend_from_slice(&c.y.to_le_bytes());
        }
        Body::Up(c) => {
            frame.extend_from_slice(&c.session_id.to_le_bytes());
            frame.extend_from_slice(&c.x.to_le_bytes());
            frame.extend_from_slice(&c.y.to_le_bytes());
        }
        Body::Abort | Body::Release | Body::StatusQuery => {}
        Body::Ack(status) => match status {
            AckStatus::AcceptedStarted => frame.push(0),
            AckStatus::Busy { active_seq } => {
                frame.push(1);
                frame.extend_from_slice(&active_seq.to_le_bytes());
            }
            AckStatus::Rejected { code } => {
                frame.push(2);
                frame.push(*code);
            }
        },
        Body::Event(e) => {
            frame.push(e.status.to_u8());
            frame.push(e.detail);
        }
        Body::Status(s) => {
            frame.extend_from_slice(&s.active_seq.to_le_bytes());
            frame.push(s.active_backend.to_u8());
            frame.extend_from_slice(&s.control_mtu.to_le_bytes());
            frame.extend_from_slice(&s.watchdog_ms.to_le_bytes());
            frame.extend_from_slice(&s.last_terminal_seq.to_le_bytes());
        }
    }
    debug_assert_eq!(frame.len(), HEADER_LEN + payload_len);
    let crc = crc16_ccitt(&frame);
    frame.extend_from_slice(&crc.to_le_bytes());
    Ok(frame)
}

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], ProtocolError> {
        if self.data.len().saturating_sub(self.pos) < n {
            return Err(ProtocolError::InvalidPayload("payload too short"));
        }
        let out = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(out)
    }

    fn u8(&mut self) -> Result<u8, ProtocolError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, ProtocolError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, ProtocolError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn finish(&self) -> Result<(), ProtocolError> {
        if self.pos == self.data.len() {
            Ok(())
        } else {
            Err(ProtocolError::InvalidPayload("unexpected trailing payload bytes"))
        }
    }
}

fn decode_body(kind: u8, payload: &[u8]) -> Result<Body, ProtocolError> {
    let mut c = Cursor::new(payload);
    let body = match kind {
        KIND_HELLO => {
            let capabilities = c.u32()?;
            let max_frame = c.u16()?;
            c.finish()?;
            let body = Body::Hello(Hello {
                capabilities,
                max_frame,
            });
            validate_payload_len(&body)?;
            body
        }
        KIND_TAP => {
            let x = c.u16()?;
            let y = c.u16()?;
            let duration_ms = c.u16()?;
            c.finish()?;
            let body = Body::Tap(TapCmd { x, y, duration_ms });
            validate_payload_len(&body)?;
            body
        }
        KIND_SWIPE => {
            let x1 = c.u16()?;
            let y1 = c.u16()?;
            let x2 = c.u16()?;
            let y2 = c.u16()?;
            let duration_ms = c.u16()?;
            let steps = c.u16()?;
            c.finish()?;
            let body = Body::Swipe(SwipeCmd {
                x1,
                y1,
                x2,
                y2,
                duration_ms,
                steps,
            });
            validate_payload_len(&body)?;
            body
        }
        KIND_DOWN => {
            let session_id = c.u32()?;
            let x = c.u16()?;
            let y = c.u16()?;
            c.finish()?;
            let body = Body::Down(DownCmd { session_id, x, y });
            validate_payload_len(&body)?;
            body
        }
        KIND_MOVE => {
            let session_id = c.u32()?;
            let x = c.u16()?;
            let y = c.u16()?;
            c.finish()?;
            let body = Body::Move(MoveCmd { session_id, x, y });
            validate_payload_len(&body)?;
            body
        }
        KIND_UP => {
            let session_id = c.u32()?;
            let x = c.u16()?;
            let y = c.u16()?;
            c.finish()?;
            let body = Body::Up(UpCmd { session_id, x, y });
            validate_payload_len(&body)?;
            body
        }
        KIND_ABORT => {
            c.finish()?;
            Body::Abort
        }
        KIND_RELEASE => {
            c.finish()?;
            Body::Release
        }
        KIND_STATUS_QUERY => {
            c.finish()?;
            Body::StatusQuery
        }
        KIND_ACK => {
            let tag = c.u8()?;
            let status = match tag {
                0 => AckStatus::AcceptedStarted,
                1 => {
                    let active_seq = c.u32()?;
                    AckStatus::Busy { active_seq }
                }
                2 => {
                    let code = c.u8()?;
                    AckStatus::Rejected { code }
                }
                _ => return Err(ProtocolError::InvalidPayload("unknown ACK status")),
            };
            c.finish()?;
            Body::Ack(status)
        }
        KIND_EVENT => {
            let status = TerminalStatus::from_u8(c.u8()?)?;
            let detail = c.u8()?;
            c.finish()?;
            Body::Event(EventBody { status, detail })
        }
        KIND_STATUS => {
            let active_seq = c.u32()?;
            let active_backend = InputBackend::from_u8(c.u8()?)?;
            let control_mtu = c.u16()?;
            let watchdog_ms = c.u16()?;
            let last_terminal_seq = c.u32()?;
            c.finish()?;
            Body::Status(StatusBody {
                active_seq,
                active_backend,
                control_mtu,
                watchdog_ms,
                last_terminal_seq,
            })
        }
        other => return Err(ProtocolError::UnknownKind(other)),
    };
    Ok(body)
}

/// Decode one complete frame. The input must contain exactly one frame.
pub fn decode_packet(frame: &[u8]) -> Result<Packet, ProtocolError> {
    if frame.len() < HEADER_LEN + CRC_LEN {
        return Err(ProtocolError::TooShort);
    }
    if frame[0..2] != MAGIC {
        return Err(ProtocolError::BadMagic);
    }
    let version = frame[2];
    if version != PROTOCOL_VERSION {
        return Err(ProtocolError::UnsupportedVersion(version));
    }
    let kind = frame[3];
    let flags = frame[4];
    if flags != 0 {
        return Err(ProtocolError::InvalidFlags(flags));
    }
    let seq = u32::from_le_bytes([frame[5], frame[6], frame[7], frame[8]]);
    let payload_len = u16::from_le_bytes([frame[9], frame[10]]) as usize;
    if payload_len > MAX_PAYLOAD {
        return Err(ProtocolError::PayloadTooLarge(payload_len));
    }
    let expected_len = HEADER_LEN + payload_len + CRC_LEN;
    if frame.len() < expected_len {
        return Err(ProtocolError::LengthMismatch {
            declared: payload_len,
            actual: frame.len().saturating_sub(HEADER_LEN + CRC_LEN),
        });
    }
    if frame.len() > expected_len {
        return Err(ProtocolError::TrailingBytes(frame.len() - expected_len));
    }
    let body_end = HEADER_LEN + payload_len;
    let expected_crc = crc16_ccitt(&frame[..body_end]);
    let actual_crc = u16::from_le_bytes([frame[body_end], frame[body_end + 1]]);
    if expected_crc != actual_crc {
        return Err(ProtocolError::BadCrc {
            expected: expected_crc,
            actual: actual_crc,
        });
    }
    let body = decode_body(kind, &frame[HEADER_LEN..body_end])?;
    Ok(Packet { seq, body })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(packet: Packet) {
        let encoded = encode_packet(&packet).unwrap();
        assert_eq!(encoded.len(), HEADER_LEN + CRC_LEN + match &packet.body {
            Body::Hello(_) => 6,
            Body::Tap(_) => 6,
            Body::Swipe(_) => 12,
            Body::Down(_) | Body::Move(_) | Body::Up(_) => 8,
            Body::Abort | Body::Release | Body::StatusQuery => 0,
            Body::Ack(AckStatus::AcceptedStarted) => 1,
            Body::Ack(AckStatus::Busy { .. }) => 5,
            Body::Ack(AckStatus::Rejected { .. }) => 2,
            Body::Event(_) => 2,
            Body::Status(_) => 13,
        });
        assert_eq!(decode_packet(&encoded).unwrap(), packet);
    }

    #[test]
    fn crc_ccitt_known_vector() {
        // Standard CRC16-CCITT-FALSE check value for "123456789".
        assert_eq!(crc16_ccitt(b"123456789"), 0x29B1);
        assert_eq!(crc16_ccitt(b""), 0xFFFF);
    }

    #[test]
    fn all_message_kinds_roundtrip() {
        roundtrip(Packet {
            seq: 0,
            body: Body::Hello(Hello {
                capabilities: CAP_RELIABLE_ACK | CAP_STREAMING_MOVES | CAP_ALWAYS_ACCEPT_ABORT | CAP_WATCHDOG,
                max_frame: MAX_FRAME_LEN as u16,
            }),
        });
        roundtrip(Packet {
            seq: 1,
            body: Body::Tap(TapCmd { x: 0, y: HID_MAX, duration_ms: 50 }),
        });
        roundtrip(Packet {
            seq: 2,
            body: Body::Swipe(SwipeCmd {
                x1: 100,
                y1: 200,
                x2: 300,
                y2: 400,
                duration_ms: 250,
                steps: 12,
            }),
        });
        roundtrip(Packet {
            seq: 3,
            body: Body::Down(DownCmd { session_id: 7, x: 10, y: 20 }),
        });
        roundtrip(Packet {
            seq: 0,
            body: Body::Move(MoveCmd { session_id: 7, x: 11, y: 21 }),
        });
        roundtrip(Packet {
            seq: 4,
            body: Body::Up(UpCmd { session_id: 7, x: 12, y: 22 }),
        });
        roundtrip(Packet { seq: 5, body: Body::Abort });
        roundtrip(Packet { seq: 6, body: Body::Release });
        roundtrip(Packet { seq: 7, body: Body::StatusQuery });
        roundtrip(Packet { seq: 1, body: Body::Ack(AckStatus::AcceptedStarted) });
        roundtrip(Packet { seq: 1, body: Body::Ack(AckStatus::Busy { active_seq: 9 }) });
        roundtrip(Packet { seq: 1, body: Body::Ack(AckStatus::Rejected { code: 3 }) });
        roundtrip(Packet {
            seq: 1,
            body: Body::Event(EventBody { status: TerminalStatus::Done, detail: 0 }),
        });
        roundtrip(Packet {
            seq: 1,
            body: Body::Event(EventBody { status: TerminalStatus::Aborted, detail: 1 }),
        });
        roundtrip(Packet {
            seq: 1,
            body: Body::Event(EventBody { status: TerminalStatus::Failed, detail: 2 }),
        });
        roundtrip(Packet {
            seq: 7,
            body: Body::Status(StatusBody {
                active_seq: 3,
                active_backend: InputBackend::BleHogp,
                control_mtu: 23,
                watchdog_ms: 1000,
                last_terminal_seq: 2,
            }),
        });
    }

    #[test]
    fn corrupt_crc_is_rejected() {
        let packet = Packet {
            seq: 1,
            body: Body::Tap(TapCmd { x: 100, y: 200, duration_ms: 40 }),
        };
        let mut encoded = encode_packet(&packet).unwrap();
        let last = encoded.len() - 1;
        encoded[last] ^= 0xFF;
        assert!(matches!(decode_packet(&encoded), Err(ProtocolError::BadCrc { .. })));
    }

    #[test]
    fn truncated_and_trailing_frames_are_rejected() {
        let packet = Packet {
            seq: 1,
            body: Body::Abort,
        };
        let encoded = encode_packet(&packet).unwrap();
        assert_eq!(
            decode_packet(&encoded[..encoded.len() - 1]),
            Err(ProtocolError::TooShort)
        );
        let tap_frame = encode_packet(&Packet {
            seq: 1,
            body: Body::Tap(TapCmd { x: 1, y: 2, duration_ms: 30 }),
        })
        .unwrap();
        assert_eq!(
            decode_packet(&tap_frame[..tap_frame.len() - 1]),
            Err(ProtocolError::LengthMismatch { declared: 6, actual: 5 })
        );
        let mut with_extra = encoded.clone();
        with_extra.push(0);
        assert_eq!(decode_packet(&with_extra), Err(ProtocolError::TrailingBytes(1)));
        assert_eq!(decode_packet(&[]), Err(ProtocolError::TooShort));
    }

    #[test]
    fn bad_header_fields_are_rejected() {
        let packet = Packet { seq: 1, body: Body::Release };
        let encoded = encode_packet(&packet).unwrap();

        let mut bad_magic = encoded.clone();
        bad_magic[0] = 0;
        assert_eq!(decode_packet(&bad_magic), Err(ProtocolError::BadMagic));

        let mut bad_version = encoded.clone();
        bad_version[2] = 9;
        assert_eq!(decode_packet(&bad_version), Err(ProtocolError::UnsupportedVersion(9)));

        let mut bad_flags = encoded.clone();
        bad_flags[4] = 1;
        assert_eq!(decode_packet(&bad_flags), Err(ProtocolError::InvalidFlags(1)));

        let mut bad_kind = encoded.clone();
        bad_kind[3] = 200;
        // CRC still matches since we did not recompute it, so decoding reaches
        // the kind check only after CRC validation. Recompute CRC.
        let crc = crc16_ccitt(&bad_kind[..HEADER_LEN]);
        let len = bad_kind.len();
        bad_kind[len - 2..].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(decode_packet(&bad_kind), Err(ProtocolError::UnknownKind(200)));
    }

    #[test]
    fn coordinate_and_payload_validation() {
        let err = encode_packet(&Packet {
            seq: 1,
            body: Body::Tap(TapCmd { x: HID_MAX + 1, y: 0, duration_ms: 40 }),
        });
        assert_eq!(
            err,
            Err(ProtocolError::CoordinateOutOfRange { x: HID_MAX + 1, y: 0 })
        );
        assert!(matches!(
            encode_packet(&Packet {
                seq: 1,
                body: Body::Swipe(SwipeCmd { x1: 0, y1: 0, x2: 10, y2: 10, duration_ms: 100, steps: 0 }),
            }),
            Err(ProtocolError::InvalidPayload(_))
        ));
        assert!(matches!(
            encode_packet(&Packet {
                seq: 1,
                body: Body::Tap(TapCmd { x: 0, y: 0, duration_ms: 0 }),
            }),
            Err(ProtocolError::InvalidPayload(_))
        ));

        // Wrong payload length for a kind.
        let mut frame = encode_packet(&Packet { seq: 1, body: Body::Abort }).unwrap();
        frame[9..11].copy_from_slice(&1u16.to_le_bytes());
        frame.insert(HEADER_LEN, 0);
        let crc = crc16_ccitt(&frame[..HEADER_LEN + 1]);
        let start = HEADER_LEN + 1;
        frame[start..start + 2].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(
            decode_packet(&frame),
            Err(ProtocolError::InvalidPayload("unexpected trailing payload bytes"))
        );
    }
}
