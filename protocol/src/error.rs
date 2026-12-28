//! Protocol and COBS error types.

use core::fmt;

use crate::types::Kind;

/// Errors produced by the COBS codec.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CobsError {
    /// An empty encoded frame was passed to [`crate::cobs::decode_into`].
    EmptyInput,
    /// An encoded frame contained an embedded `0x00` delimiter byte.
    ZeroByte,
    /// A code byte referred to more data bytes than remain in the input.
    InvalidCode,
    /// The destination slice was too small for the encoded/decoded bytes.
    BufferTooSmall { needed: usize, have: usize },
}

impl fmt::Display for CobsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CobsError::EmptyInput => write!(f, "empty COBS input"),
            CobsError::ZeroByte => write!(f, "embedded zero byte in COBS frame"),
            CobsError::InvalidCode => write!(f, "invalid COBS code byte"),
            CobsError::BufferTooSmall { needed, have } => {
                write!(f, "COBS buffer too small: need {needed} bytes, have {have}")
            }
        }
    }
}

impl std::error::Error for CobsError {}

/// Errors produced while decoding or validating protocol frames.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtocolError {
    /// The output buffer was smaller than required.
    BufferTooSmall { needed: usize, have: usize },
    /// A wire frame was empty (or only a delimiter).
    EmptyFrame,
    /// Unescaped frame shorter than [`crate::MIN_FRAME_LEN`].
    FrameTooShort { len: usize },
    /// Unescaped frame longer than [`crate::MAX_FRAME_LEN`], or a COBS segment
    /// longer than [`crate::MAX_ENCODED_FRAME_LEN`].
    FrameTooLong { len: usize },
    /// Frame header version was not [`crate::VERSION`].
    BadVersion { got: u8 },
    /// Frame header kind byte was not a known [`Kind`].
    UnknownKind(u8),
    /// Payload length exceeded [`crate::MAX_PAYLOAD`].
    PayloadTooLong { len: usize },
    /// The frame size did not match `HEADER_LEN + payload_len + CRC_LEN`.
    /// `declared` is the `payload_len` header field; `actual` is `frame.len()`.
    PayloadLengthMismatch { declared: usize, actual: usize },
    /// CRC in the frame did not match the computed CRC.
    /// `expected` is the CRC carried in the frame; `actual` is the computed one.
    CrcMismatch { expected: u16, actual: u16 },
    /// COBS encoding/decoding failed.
    Cobs(CobsError),
    /// A typed payload did not have its exact documented length.
    InvalidPayloadLength {
        kind: Kind,
        expected: usize,
        actual: usize,
    },
    /// Coordinate outside the HID range `0..=32767`.
    InvalidCoord(u16),
    /// Unknown `Status` discriminant.
    InvalidStatus(u8),
    /// Unknown/non-terminal `TerminalStatus` discriminant.
    InvalidTerminalStatus(u8),
    /// Unknown `Easing` discriminant.
    InvalidEasing(u8),
    /// Unknown `Backend` discriminant.
    InvalidBackend(u8),
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProtocolError::BufferTooSmall { needed, have } => {
                write!(f, "buffer too small: need {needed} bytes, have {have}")
            }
            ProtocolError::EmptyFrame => write!(f, "empty protocol frame"),
            ProtocolError::FrameTooShort { len } => write!(f, "frame too short: {len} bytes"),
            ProtocolError::FrameTooLong { len } => write!(f, "frame too long: {len} bytes"),
            ProtocolError::BadVersion { got } => {
                write!(f, "unsupported protocol version {got}")
            }
            ProtocolError::UnknownKind(kind) => write!(f, "unknown packet kind 0x{kind:02X}"),
            ProtocolError::PayloadTooLong { len } => write!(f, "payload too long: {len} bytes"),
            ProtocolError::PayloadLengthMismatch { declared, actual } => write!(
                f,
                "payload length mismatch: header declares {declared}, frame is {actual} bytes"
            ),
            ProtocolError::CrcMismatch { expected, actual } => write!(
                f,
                "CRC mismatch: frame carries 0x{expected:04X}, computed 0x{actual:04X}"
            ),
            ProtocolError::Cobs(err) => write!(f, "COBS error: {err}"),
            ProtocolError::InvalidPayloadLength {
                kind,
                expected,
                actual,
            } => write!(
                f,
                "invalid {kind:?} payload length: expected {expected}, got {actual}"
            ),
            ProtocolError::InvalidCoord(value) => {
                write!(f, "coordinate {value} outside HID range 0..=32767")
            }
            ProtocolError::InvalidStatus(value) => write!(f, "invalid status 0x{value:02X}"),
            ProtocolError::InvalidTerminalStatus(value) => {
                write!(f, "invalid terminal status 0x{value:02X}")
            }
            ProtocolError::InvalidEasing(value) => write!(f, "invalid easing 0x{value:02X}"),
            ProtocolError::InvalidBackend(value) => write!(f, "invalid backend 0x{value:02X}"),
        }
    }
}

impl std::error::Error for ProtocolError {}

impl From<CobsError> for ProtocolError {
    fn from(value: CobsError) -> Self {
        ProtocolError::Cobs(value)
    }
}
