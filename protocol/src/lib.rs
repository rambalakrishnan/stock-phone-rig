#![forbid(unsafe_code)]
//! Shared framed binary control protocol for the stock-phone optical/HID rig.
//!
//! The same protocol runs over USB-UART and over the BLE GATT control service.
//! It has no third-party dependencies and uses only `std`.
//!
//! # Wire framing
//!
//! One frame is COBS-encoded and terminated by a single `0x00` delimiter byte.
//! The unescaped frame layout (all multi-byte integers little-endian) is:
//!
//! ```text
//! offset  size  field
//! 0       1     version (must be 1)
//! 1       1     kind (opcode; see `Kind`)
//! 2       1     flags (see `flags` module)
//! 3       4     seq (u32 LE)
//! 7       2     payload_len (u16 LE, 0..=256)
//! 9       N     payload (N bytes, layout depends on kind)
//! 9+N     2     crc16 (u16 LE, CRC-16/CCITT-FALSE over version..payload)
//! ```
//!
//! Maximum unescaped frame: `9 + 256 + 2 = 267` bytes.
//! Maximum COBS-encoded frame without delimiter: `267 + 267/254 + 1 = 269` bytes.
//! Maximum wire frame including delimiter: `270` bytes.
//!
//! # Reliability model
//!
//! * **Reliable plane**: every kind except `Move` is a reliable, state-changing
//!   command or response. Commands carry a sequence number and are explicitly
//!   acknowledged. Retrying the same `seq` must return the previously recorded
//!   state/in-progress result without re-executing the command (`Dedupe`).
//! * **Streaming plane**: `Move` (opcode `0x0D`) is unacknowledged, latest-wins
//!   position data carrying a `session_id`; stale moves from an older session
//!   can be discarded by the receiver.
//! * **Two-phase atomic gestures**: validation/start produces an immediate
//!   `Ack` with status `AcceptedStarted`; when the physical gesture completes
//!   (or is aborted/fails), a terminal `Event` (`Done`, `Aborted`, or `Failed`)
//!   carries the same `seq`. A retried command returns its current state from
//!   the dedupe window.
//! * `Abort` and `Release` are always accepted, even while another reliable
//!   command is busy. Overlapping reliable commands are rejected by the
//!   receiver with `Ack` status `Busy` plus the active command's `seq`.
//!
//! # Opcodes and payload layouts
//!
//! Payload fields are little-endian; coordinates are `u16` in `0..=32767`
//! (HID digitizer units), durations are `u32` milliseconds, `steps` is `u16`.
//!
//! ```text
//! kind           opcode  payload (bytes after the 9-byte header)
//! Tap            0x01    x u16, y u16, duration_ms u32                       (8 B)
//! Hold           0x02    x u16, y u16, duration_ms u32                       (8 B)
//! Swipe / Drag   0x03    x1 u16, y1 u16, x2 u16, y2 u16,
//!                        duration_ms u32, steps u16, easing u8              (15 B)
//! Down           0x04    session_id u32, x u16, y u16                        (8 B)
//! Up             0x05    session_id u32                                      (4 B)
//! Abort          0x06    empty                                               (0 B)
//! Release        0x07    empty                                               (0 B)
//! SetBackend     0x08    backend u8                                          (1 B)
//! Ping           0x09    nonce u32                                           (4 B)
//! Ack            0x0A    status u8, active_seq u32                           (5 B)
//! Event          0x0B    status u8 (1=Done,2=Aborted,3=Failed), detail u8   (2 B)
//! Status         0x0C    status u8, active_seq u32, backend u8,
//!                        active_session u32                                  (10 B)
//! Move (stream)  0x0D    session_id u32, x u16, y u16                        (8 B)
//! ```
//!
//! `Packet` owns the structured packet API, while `messages` provides typed
//! payload helpers and exact layout encode/decode. `wire::StreamParser` turns
//! arbitrary byte chunks from either transport into packets or errors.

pub mod cobs;
pub mod crc;
pub mod dedupe;
pub mod error;
pub mod messages;
pub mod packet;
pub mod types;
pub mod wire;

pub use cobs::{decode, encode};
pub use crc::{crc16_ccitt_false, crc16_update};
pub use dedupe::{Accept, Dedupe};
pub use error::{CobsError, ProtocolError};
pub use messages::*;
pub use packet::Packet;
pub use types::*;
pub use wire::StreamParser;

/// Protocol version byte in every frame header.
pub const VERSION: u8 = 1;

/// Fixed header length: version, kind, flags, seq, payload_len.
pub const HEADER_LEN: usize = 9;

/// CRC-16 length at the end of every unescaped frame.
pub const CRC_LEN: usize = 2;

/// Smallest legal unescaped frame (empty payload).
pub const MIN_FRAME_LEN: usize = HEADER_LEN + CRC_LEN;

/// Maximum payload length in bytes.
pub const MAX_PAYLOAD: usize = 256;

/// Maximum unescaped frame length in bytes.
pub const MAX_FRAME_LEN: usize = HEADER_LEN + MAX_PAYLOAD + CRC_LEN;

/// Maximum COBS-encoded frame length without the trailing `0x00` delimiter.
pub const MAX_ENCODED_FRAME_LEN: usize = MAX_FRAME_LEN + MAX_FRAME_LEN / 254 + 1;

/// Maximum wire frame length including the trailing `0x00` delimiter.
pub const MAX_WIRE_FRAME_LEN: usize = MAX_ENCODED_FRAME_LEN + 1;

/// COBS frame delimiter byte.
pub const DELIMITER: u8 = 0x00;

// Compile-time guards against constant drift.
const _: () = assert!(MAX_FRAME_LEN == 267);
const _: () = assert!(MAX_ENCODED_FRAME_LEN == 269);
const _: () = assert!(MAX_WIRE_FRAME_LEN == 270);
const _: () = assert!(MAX_ENCODED_FRAME_LEN == cobs::max_encoded_len(MAX_FRAME_LEN));
