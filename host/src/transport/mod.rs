//! Control-link transport between the Mac host and the ESP32-S3 firmware.
//!
//! One shared framed binary protocol ([`protocol`]) runs over both USB-UART
//! and the BLE GATT control service. [`codec::StreamDecoder`] handles stream
//! fragmentation and resynchronization after corrupt/truncated bytes.
//! [`link::ControlLink`] abstracts the byte transport: a tested in-memory
//! [`link::LoopbackLink`], a Unix termios [`link::SerialLink`], and a
//! documented [`link::BleGattLink`] stub (CoreBluetooth central not
//! implemented yet).
//!
//! [`controller::HostController`] implements the host side of the locked
//! delivery model: reliable sequence-numbered state transitions with same-seq
//! retries and two-phase `ACCEPTED_STARTED` + terminal `DONE`/`ABORTED`/
//! `FAILED` handling, `BUSY` with the active sequence, always-accepted
//! `Abort`/`Release`, and latest-wins unacknowledged streaming moves.
//!
//! Everything in this module is pure Rust and unit-tested on Linux; actual
//! timing/MTU behavior against the ESP32-S3 firmware is not verified here.

pub mod codec;
pub mod controller;
pub mod link;
pub mod protocol;
