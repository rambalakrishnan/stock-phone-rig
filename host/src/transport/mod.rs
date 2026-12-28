//! Control-link transport between the Mac host and the ESP32-S3 firmware.
//!
//! The shared `protocol` crate is the single framed binary protocol for both
//! USB-UART and the BLE GATT control service: COBS-delimited frames decoded by
//! [`protocol::StreamParser`], with exact opcodes/payload layouts in
//! [`protocol::Packet`] / [`protocol::Message`]. [`link::ControlLink`]
//! abstracts the byte transport: a tested in-memory [`link::LoopbackLink`], a
//! Unix termios [`link::SerialLink`], and a documented
//! [`link::BleGattLink`] stub (CoreBluetooth central not implemented yet).
//!
//! [`controller::HostController`] implements the host side of the locked
//! delivery model: reliable sequence-numbered state transitions with same-seq
//! retries and two-phase `AcceptedStarted` ACK + terminal `Done`/`Aborted`/
//! `Failed` event handling, `Busy` with the active sequence, always-accepted
//! `Abort`/`Release`, and latest-wins unacknowledged streaming moves.
//!
//! Everything in this module is pure Rust and unit-tested on Linux; actual
//! timing/MTU behavior against the ESP32-S3 firmware is not verified here.

pub mod controller;
pub mod link;
