//! Structured packet API, frame validation, and COBS wire encoding.
//!
//! Unescaped frame layout:
//! `version u8 (1) | kind u8 | flags u8 | seq u32 LE | payload_len u16 LE |
//! payload | crc16 u16 LE`. The CRC is CRC-16/CCITT-FALSE over the bytes from
//! `version` through the final payload byte. On the wire, the entire unescaped
//! frame is COBS-encoded and a single `0x00` delimiter is appended.

use crate::cobs;
use crate::crc::crc16_ccitt_false;
use crate::error::ProtocolError;
use crate::messages::{
    Ack, Down, Event, Hold, Message, Move, Ping, SetBackend, StatusReport, Swipe, Tap, Up,
};
use crate::types::{flags, Backend, Coord, Kind, Status, TerminalStatus};
use crate::{
    CRC_LEN, DELIMITER, HEADER_LEN, MAX_ENCODED_FRAME_LEN, MAX_FRAME_LEN, MAX_PAYLOAD, MAX_WIRE_FRAME_LEN,
    MIN_FRAME_LEN, VERSION,
};

/// A validated protocol packet (header fields plus raw payload bytes).
///
/// Use [`Packet::from_message`] or the convenience constructors for typed
/// payloads, [`Packet::message`] to decode the payload back into a typed
/// [`Message`], and [`Packet::to_wire`] / [`Packet::encode_wire`] to produce
/// wire bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    kind: Kind,
    flags: u8,
    seq: u32,
    payload: Vec<u8>,
}

impl Packet {
    /// Construct a packet with the default flags for `kind`, validating the
    /// payload length (maximum 256 bytes).
    pub fn new(kind: Kind, seq: u32, payload: Vec<u8>) -> Result<Self, ProtocolError> {
        Self::with_flags(kind, flags::default_for(kind), seq, payload)
    }

    /// Construct a packet with explicit flags, validating payload length.
    pub fn with_flags(
        kind: Kind,
        flags: u8,
        seq: u32,
        payload: Vec<u8>,
    ) -> Result<Self, ProtocolError> {
        if payload.len() > MAX_PAYLOAD {
            return Err(ProtocolError::PayloadTooLong {
                len: payload.len(),
            });
        }
        Ok(Self {
            kind,
            flags,
            seq,
            payload,
        })
    }

    /// Construct a packet from a typed message, setting default flags for its
    /// kind. Infallible: all typed payloads are fixed-size and ≤256 bytes.
    pub fn from_message(seq: u32, message: Message) -> Self {
        let kind = message.kind();
        Self {
            kind,
            flags: flags::default_for(kind),
            seq,
            payload: message.encode_payload(),
        }
    }

    /// Protocol version carried by this packet (always [`VERSION`]).
    pub const fn version(&self) -> u8 {
        VERSION
    }

    /// Packet kind / opcode.
    pub const fn kind(&self) -> Kind {
        self.kind
    }

    /// Header flags byte.
    pub const fn flags(&self) -> u8 {
        self.flags
    }

    /// Command/response sequence number.
    pub const fn seq(&self) -> u32 {
        self.seq
    }

    /// Raw payload bytes.
    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    /// Payload length in bytes.
    pub fn payload_len(&self) -> usize {
        self.payload.len()
    }

    /// Consume the packet and return its raw payload.
    pub fn into_payload(self) -> Vec<u8> {
        self.payload
    }

    /// Decode the raw payload into its typed [`Message`] representation.
    pub fn message(&self) -> Result<Message, ProtocolError> {
        Message::decode_payload(self.kind, &self.payload)
    }

    /// Reliable-plane tap command.
    pub fn tap(seq: u32, x: Coord, y: Coord, duration_ms: u32) -> Self {
        Self::from_message(
            seq,
            Message::Tap(Tap {
                x,
                y,
                duration_ms,
            }),
        )
    }

    /// Reliable-plane hold command.
    pub fn hold(seq: u32, x: Coord, y: Coord, duration_ms: u32) -> Self {
        Self::from_message(
            seq,
            Message::Hold(Hold {
                x,
                y,
                duration_ms,
            }),
        )
    }

    /// Reliable-plane swipe/drag command.
    pub fn swipe(seq: u32, swipe: Swipe) -> Self {
        Self::from_message(seq, Message::Swipe(swipe))
    }

    /// Reliable-plane low-level touch-down command.
    pub fn down(seq: u32, session_id: u32, x: Coord, y: Coord) -> Self {
        Self::from_message(
            seq,
            Message::Down(Down {
                session_id,
                x,
                y,
            }),
        )
    }

    /// Reliable-plane low-level touch-up command.
    pub fn up(seq: u32, session_id: u32) -> Self {
        Self::from_message(seq, Message::Up(Up { session_id }))
    }

    /// Streaming-plane latest-wins move update (unacknowledged).
    pub fn move_to(seq: u32, session_id: u32, x: Coord, y: Coord) -> Self {
        Self::from_message(
            seq,
            Message::Move(Move {
                session_id,
                x,
                y,
            }),
        )
    }

    /// Reliable-plane abort command (empty payload, always accepted).
    pub fn abort(seq: u32) -> Self {
        Self::from_message(seq, Message::Abort)
    }

    /// Reliable-plane release command (empty payload, always accepted).
    pub fn release(seq: u32) -> Self {
        Self::from_message(seq, Message::Release)
    }

    /// Reliable-plane backend selection command.
    pub fn set_backend(seq: u32, backend: Backend) -> Self {
        Self::from_message(seq, Message::SetBackend(SetBackend { backend }))
    }

    /// Reliable-plane ping command.
    pub fn ping(seq: u32, nonce: u32) -> Self {
        Self::from_message(seq, Message::Ping(Ping { nonce }))
    }

    /// Reliable-plane acknowledgement response.
    pub fn ack(seq: u32, status: Status, active_seq: u32) -> Self {
        Self::from_message(seq, Message::Ack(Ack { status, active_seq }))
    }

    /// Reliable-plane terminal event response.
    pub fn event(seq: u32, status: TerminalStatus, detail: u8) -> Self {
        Self::from_message(seq, Message::Event(Event { status, detail }))
    }

    /// Terminal `Done` event with detail 0.
    pub fn done(seq: u32) -> Self {
        Self::event(seq, TerminalStatus::Done, 0)
    }

    /// Terminal `Aborted` event with detail 0.
    pub fn aborted(seq: u32) -> Self {
        Self::event(seq, TerminalStatus::Aborted, 0)
    }

    /// Terminal `Failed` event with a reason code.
    pub fn failed(seq: u32, detail: u8) -> Self {
        Self::event(seq, TerminalStatus::Failed, detail)
    }

    /// Reliable-plane status report response.
    pub fn status(seq: u32, report: StatusReport) -> Self {
        Self::from_message(seq, Message::Status(report))
    }

    /// Encode the unescaped frame into `out`, returning its byte length.
    pub fn encode_frame(&self, out: &mut [u8]) -> Result<usize, ProtocolError> {
        let payload_len = self.payload.len();
        if payload_len > MAX_PAYLOAD {
            return Err(ProtocolError::PayloadTooLong { len: payload_len });
        }
        let frame_len = HEADER_LEN + payload_len + CRC_LEN;
        if out.len() < frame_len {
            return Err(ProtocolError::BufferTooSmall {
                needed: frame_len,
                have: out.len(),
            });
        }

        out[0] = VERSION;
        out[1] = u8::from(self.kind);
        out[2] = self.flags;
        out[3..7].copy_from_slice(&self.seq.to_le_bytes());
        out[7..9].copy_from_slice(&(payload_len as u16).to_le_bytes());
        out[HEADER_LEN..HEADER_LEN + payload_len].copy_from_slice(&self.payload);

        let crc_end = HEADER_LEN + payload_len;
        let crc = crc16_ccitt_false(&out[..crc_end]);
        out[crc_end..crc_end + CRC_LEN].copy_from_slice(&crc.to_le_bytes());
        Ok(frame_len)
    }

    /// Decode and validate an unescaped frame (no COBS, no delimiter).
    pub fn decode_frame(frame: &[u8]) -> Result<Self, ProtocolError> {
        let len = frame.len();
        if len > MAX_FRAME_LEN {
            return Err(ProtocolError::FrameTooLong { len });
        }
        if len < MIN_FRAME_LEN {
            return Err(ProtocolError::FrameTooShort { len });
        }

        let version = frame[0];
        if version != VERSION {
            return Err(ProtocolError::BadVersion { got: version });
        }
        let kind = Kind::try_from(frame[1])?;
        let flags = frame[2];
        let seq = u32::from_le_bytes([frame[3], frame[4], frame[5], frame[6]]);
        let declared = u16::from_le_bytes([frame[7], frame[8]]) as usize;
        if declared > MAX_PAYLOAD {
            return Err(ProtocolError::PayloadTooLong { len: declared });
        }
        let expected_len = HEADER_LEN + declared + CRC_LEN;
        if len != expected_len {
            return Err(ProtocolError::PayloadLengthMismatch {
                declared,
                actual: len,
            });
        }

        let crc_offset = len - CRC_LEN;
        let expected_crc = u16::from_le_bytes([frame[crc_offset], frame[crc_offset + 1]]);
        let actual_crc = crc16_ccitt_false(&frame[..crc_offset]);
        if expected_crc != actual_crc {
            return Err(ProtocolError::CrcMismatch {
                expected: expected_crc,
                actual: actual_crc,
            });
        }

        let payload = frame[HEADER_LEN..crc_offset].to_vec();
        Ok(Self {
            kind,
            flags,
            seq,
            payload,
        })
    }

    /// Append the COBS-encoded frame and trailing `0x00` delimiter to `out`.
    pub fn encode_wire(&self, out: &mut Vec<u8>) -> Result<(), ProtocolError> {
        let mut frame = [0u8; MAX_FRAME_LEN];
        let frame_len = self.encode_frame(&mut frame)?;
        let mut encoded = [0u8; MAX_ENCODED_FRAME_LEN];
        let encoded_len = cobs::encode_into(&frame[..frame_len], &mut encoded)?;
        out.extend_from_slice(&encoded[..encoded_len]);
        out.push(DELIMITER);
        Ok(())
    }

    /// Allocate and return wire bytes (COBS-encoded frame plus trailing `0x00`).
    pub fn to_wire(&self) -> Result<Vec<u8>, ProtocolError> {
        let mut out = Vec::with_capacity(MAX_WIRE_FRAME_LEN);
        self.encode_wire(&mut out)?;
        Ok(out)
    }

    /// Decode a single COBS wire frame. A single trailing `0x00` delimiter is
    /// accepted and stripped; embedded zero bytes are rejected.
    pub fn decode_wire(wire: &[u8]) -> Result<Self, ProtocolError> {
        let encoded = match wire.last() {
            Some(&DELIMITER) => &wire[..wire.len() - 1],
            _ => wire,
        };
        if encoded.is_empty() {
            return Err(ProtocolError::EmptyFrame);
        }
        if encoded.len() > MAX_ENCODED_FRAME_LEN {
            return Err(ProtocolError::FrameTooLong {
                len: encoded.len(),
            });
        }
        let mut frame = [0u8; MAX_FRAME_LEN];
        let frame_len = cobs::decode_into(encoded, &mut frame)?;
        Self::decode_frame(&frame[..frame_len])
    }

    /// Alias for [`Packet::decode_wire`].
    pub fn from_wire(wire: &[u8]) -> Result<Self, ProtocolError> {
        Self::decode_wire(wire)
    }
}
