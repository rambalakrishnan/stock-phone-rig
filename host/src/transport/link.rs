//! Transport link abstractions for the Mac <-> ESP32 control channel.
//!
//! Implementations:
//! - [`LoopbackLink`]: in-memory paired endpoints for tests.
//! - [`SerialLink`]: Unix termios serial port (USB-UART bridge; macOS callout
//!   devices usually appear as `/dev/cu.usbmodem*` or `/dev/cu.usbserial*`).
//!   Framing is the shared protocol; the link itself just moves bytes.
//! - [`BleGattLink`]: **stub** for the BLE GATT control service. CoreBluetooth
//!   central support is not implemented; methods return
//!   [`LinkError::Unsupported`].

use crate::transport::codec::{FeedResult, StreamDecoder};
use crate::transport::protocol::{
    encode_packet, Packet, ProtocolError, BLE_MIN_MTU_PAYLOAD, MAX_FRAME_LEN, MAX_PAYLOAD,
};
use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkKind {
    Loopback,
    Serial,
    BleGatt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkCapabilities {
    pub kind: LinkKind,
    /// Maximum single ATT/transport payload (BLE starts at 20 bytes for MTU 23).
    pub mtu: usize,
    /// Maximum frame length accepted by the shared protocol.
    pub max_frame: usize,
    /// Whether the transport itself guarantees delivery (protocol ACKs still apply).
    pub reliable: bool,
    pub encrypted: bool,
}

#[derive(Debug)]
pub enum LinkError {
    Unsupported(&'static str),
    Io(std::io::Error),
    UnsupportedBaud(u32),
    FrameTooLarge(usize),
    Protocol(ProtocolError),
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(msg) => write!(f, "transport unsupported: {msg}"),
            Self::Io(err) => write!(f, "transport I/O error: {err}"),
            Self::UnsupportedBaud(baud) => write!(f, "unsupported serial baud rate {baud}"),
            Self::FrameTooLarge(n) => {
                write!(f, "frame of {n} bytes exceeds maximum {MAX_FRAME_LEN}")
            }
            Self::Protocol(err) => write!(f, "protocol encode error: {err}"),
        }
    }
}

impl std::error::Error for LinkError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::Protocol(err) => Some(err),
            _ => None,
        }
    }
}

impl From<ProtocolError> for LinkError {
    fn from(err: ProtocolError) -> Self {
        Self::Protocol(err)
    }
}

impl From<std::io::Error> for LinkError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

/// Byte-stream transport carrying shared-protocol frames.
pub trait ControlLink {
    fn capabilities(&self) -> LinkCapabilities;

    /// Write raw bytes (typically one encoded frame). Must not silently drop.
    fn send(&mut self, bytes: &[u8]) -> Result<(), LinkError>;

    /// Read up to one transport chunk, waiting up to `timeout`.
    /// Returns `Ok(None)` on timeout.
    fn recv(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, LinkError>;
}

/// Encode and send one packet.
pub fn send_packet(link: &mut dyn ControlLink, packet: &Packet) -> Result<(), LinkError> {
    let frame = encode_packet(packet)?;
    link.send(&frame)
}

/// Receive one chunk (if any) and feed it to `decoder`.
pub fn poll_packets(
    link: &mut dyn ControlLink,
    decoder: &mut StreamDecoder,
    timeout: Duration,
) -> Result<FeedResult, LinkError> {
    match link.recv(timeout)? {
        Some(bytes) => Ok(decoder.push(&bytes)),
        None => Ok(FeedResult::default()),
    }
}

// ---------------------------------------------------------------------------
// Loopback
// ---------------------------------------------------------------------------

#[derive(Default)]
struct LoopbackQueue {
    queue: Mutex<VecDeque<Vec<u8>>>,
    cv: Condvar,
}

/// Paired in-memory link endpoints for protocol tests.
pub struct LoopbackLink {
    inbox: Arc<LoopbackQueue>,
    peer_inbox: Arc<LoopbackQueue>,
}

impl LoopbackLink {
    /// Create two connected endpoints. Bytes sent on one are received on the other.
    pub fn pair() -> (Self, Self) {
        let a = Arc::new(LoopbackQueue::default());
        let b = Arc::new(LoopbackQueue::default());
        (
            Self {
                inbox: Arc::clone(&a),
                peer_inbox: Arc::clone(&b),
            },
            Self {
                inbox: b,
                peer_inbox: a,
            },
        )
    }
}

impl ControlLink for LoopbackLink {
    fn capabilities(&self) -> LinkCapabilities {
        LinkCapabilities {
            kind: LinkKind::Loopback,
            mtu: MAX_PAYLOAD,
            max_frame: MAX_FRAME_LEN,
            reliable: true,
            encrypted: true,
        }
    }

    fn send(&mut self, bytes: &[u8]) -> Result<(), LinkError> {
        if bytes.len() > MAX_FRAME_LEN {
            return Err(LinkError::FrameTooLarge(bytes.len()));
        }
        let mut queue = self
            .peer_inbox
            .queue
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        queue.push_back(bytes.to_vec());
        drop(queue);
        self.peer_inbox.cv.notify_one();
        Ok(())
    }

    fn recv(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, LinkError> {
        let queue = self.inbox.queue.lock().unwrap_or_else(|e| e.into_inner());
        if queue.is_empty() {
            let (mut queue, _) = self
                .inbox
                .cv
                .wait_timeout_while(queue, timeout, |q| q.is_empty())
                .unwrap_or_else(|e| e.into_inner());
            Ok(queue.pop_front())
        } else {
            let mut queue = queue;
            Ok(queue.pop_front())
        }
    }
}

// ---------------------------------------------------------------------------
// Unix serial (termios) link
// ---------------------------------------------------------------------------

#[cfg(unix)]
fn baud_to_speed(baud: u32) -> Result<libc::speed_t, LinkError> {
    let speed = match baud {
        9_600 => libc::B9600,
        19_200 => libc::B19200,
        38_400 => libc::B38400,
        57_600 => libc::B57600,
        115_200 => libc::B115200,
        230_400 => libc::B230400,
        // macOS and Linux both define these in libc; some libc builds omit
        // B460800/B921600 for certain targets, so only use the common set.
        _ => return Err(LinkError::UnsupportedBaud(baud)),
    };
    Ok(speed as libc::speed_t)
}

#[cfg(unix)]
fn configure_serial(fd: std::os::unix::io::RawFd, baud: u32) -> Result<(), LinkError> {
    let speed = baud_to_speed(baud)?;
    // SAFETY: fd is a valid open file descriptor owned by the caller; termios
    // is a plain C struct initialized by tcgetattr before use.
    unsafe {
        let mut tio: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(fd, &mut tio) != 0 {
            return Err(LinkError::Io(std::io::Error::last_os_error()));
        }
        libc::cfmakeraw(&mut tio);
        tio.c_cflag |= libc::CLOCAL | libc::CREAD;
        if libc::cfsetspeed(&mut tio, speed) != 0 {
            return Err(LinkError::Io(std::io::Error::last_os_error()));
        }
        if libc::tcsetattr(fd, libc::TCSANOW, &tio) != 0 {
            return Err(LinkError::Io(std::io::Error::last_os_error()));
        }
    }
    Ok(())
}

/// Unix termios byte-stream link. Sending writes one protocol frame; receiving
/// returns raw chunks (feed them to [`StreamDecoder`]).
#[cfg(unix)]
pub struct SerialLink {
    file: std::fs::File,
    capabilities: LinkCapabilities,
}

#[cfg(unix)]
impl SerialLink {
    /// Open and configure `path` (e.g. `/dev/cu.usbmodem*` on macOS).
    pub fn open(path: &std::path::Path, baud: u32) -> Result<Self, LinkError> {
        use std::os::unix::io::AsRawFd;
        // Validate baud before opening so unsupported rates fail fast.
        let _ = baud_to_speed(baud)?;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)?;
        configure_serial(file.as_raw_fd(), baud)?;
        Ok(Self {
            file,
            capabilities: LinkCapabilities {
                kind: LinkKind::Serial,
                mtu: 64,
                max_frame: MAX_FRAME_LEN,
                reliable: true,
                encrypted: false,
            },
        })
    }
}

#[cfg(unix)]
impl ControlLink for SerialLink {
    fn capabilities(&self) -> LinkCapabilities {
        self.capabilities
    }

    fn send(&mut self, bytes: &[u8]) -> Result<(), LinkError> {
        use std::io::Write;
        if bytes.len() > MAX_FRAME_LEN {
            return Err(LinkError::FrameTooLarge(bytes.len()));
        }
        self.file.write_all(bytes)?;
        self.file.flush()?;
        Ok(())
    }

    fn recv(&mut self, timeout: Duration) -> Result<Option<Vec<u8>>, LinkError> {
        use std::os::unix::io::AsRawFd;
        let fd = self.file.as_raw_fd();
        let millis = timeout.as_millis().min(i32::MAX as u128) as i32;
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: pfd is a valid single pollfd for the lifetime of the call.
        let ready = unsafe { libc::poll(&mut pfd, 1, millis) };
        if ready < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                return Ok(None);
            }
            return Err(LinkError::Io(err));
        }
        if ready == 0 {
            return Ok(None);
        }
        if pfd.revents & libc::POLLIN == 0 {
            if pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                return Ok(None);
            }
            return Ok(None);
        }
        let mut buf = [0u8; 512];
        // SAFETY: buf is writable and its length is passed exactly.
        let n = unsafe {
            libc::read(
                fd,
                buf.as_mut_ptr().cast::<libc::c_void>(),
                buf.len(),
            )
        };
        if n < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted
                || err.kind() == std::io::ErrorKind::WouldBlock
            {
                return Ok(None);
            }
            return Err(LinkError::Io(err));
        }
        if n == 0 {
            return Ok(None);
        }
        Ok(Some(buf[..n as usize].to_vec()))
    }
}

#[cfg(not(unix))]
pub struct SerialLink {
    _private: (),
}

#[cfg(not(unix))]
impl SerialLink {
    pub fn open(_path: &std::path::Path, _baud: u32) -> Result<Self, LinkError> {
        Err(LinkError::Unsupported(
            "serial termios link is only implemented on Unix targets",
        ))
    }
}

#[cfg(not(unix))]
impl ControlLink for SerialLink {
    fn capabilities(&self) -> LinkCapabilities {
        LinkCapabilities {
            kind: LinkKind::Serial,
            mtu: 64,
            max_frame: MAX_FRAME_LEN,
            reliable: true,
            encrypted: false,
        }
    }

    fn send(&mut self, _bytes: &[u8]) -> Result<(), LinkError> {
        Err(LinkError::Unsupported("serial link unsupported on this target"))
    }

    fn recv(&mut self, _timeout: Duration) -> Result<Option<Vec<u8>>, LinkError> {
        Err(LinkError::Unsupported("serial link unsupported on this target"))
    }
}

// ---------------------------------------------------------------------------
// BLE GATT control-service stub
// ---------------------------------------------------------------------------

/// Stub for the future BLE GATT control link.
///
/// The ESP32-S3 advertises a custom control service alongside HOGP; the Mac
/// would act as a CoreBluetooth central. CoreBluetooth bindings and
/// connect/discover/notify/write state are not implemented in this scaffold,
/// so every operation returns [`LinkError::Unsupported`]. UUIDs are retained
/// so config can be validated/echoed when the implementation lands.
#[derive(Debug, Clone)]
pub struct BleGattLink {
    pub service_uuid: Option<String>,
    pub tx_uuid: Option<String>,
    pub rx_uuid: Option<String>,
}

impl BleGattLink {
    pub fn new(
        service_uuid: Option<String>,
        tx_uuid: Option<String>,
        rx_uuid: Option<String>,
    ) -> Self {
        Self {
            service_uuid,
            tx_uuid,
            rx_uuid,
        }
    }
}

impl ControlLink for BleGattLink {
    fn capabilities(&self) -> LinkCapabilities {
        LinkCapabilities {
            kind: LinkKind::BleGatt,
            mtu: BLE_MIN_MTU_PAYLOAD,
            max_frame: MAX_FRAME_LEN,
            reliable: false,
            encrypted: false,
        }
    }

    fn send(&mut self, _bytes: &[u8]) -> Result<(), LinkError> {
        Err(LinkError::Unsupported(
            "BLE GATT control link is a stub; CoreBluetooth central is not implemented",
        ))
    }

    fn recv(&mut self, _timeout: Duration) -> Result<Option<Vec<u8>>, LinkError> {
        Err(LinkError::Unsupported(
            "BLE GATT control link is a stub; CoreBluetooth central is not implemented",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::protocol::{AckStatus, Body, TapCmd};

    #[test]
    fn loopback_roundtrips_encoded_packets() {
        let (mut a, mut b) = LoopbackLink::pair();
        let packet = Packet {
            seq: 42,
            body: Body::Tap(TapCmd {
                x: 1000,
                y: 2000,
                duration_ms: 60,
            }),
        };
        send_packet(&mut a, &packet).unwrap();

        let mut decoder = StreamDecoder::new();
        let got = poll_packets(&mut b, &mut decoder, Duration::from_millis(100)).unwrap();
        assert_eq!(got.packets, vec![packet]);
        assert_eq!(got.discarded_bytes, 0);

        // Reverse direction.
        let ack = Packet {
            seq: 42,
            body: Body::Ack(AckStatus::AcceptedStarted),
        };
        send_packet(&mut b, &ack).unwrap();
        let mut decoder_a = StreamDecoder::new();
        let got_ack = poll_packets(&mut a, &mut decoder_a, Duration::from_millis(100)).unwrap();
        assert_eq!(got_ack.packets, vec![ack]);
    }

    #[test]
    fn loopback_recv_times_out_when_empty() {
        let (_a, mut b) = LoopbackLink::pair();
        let start = std::time::Instant::now();
        assert_eq!(b.recv(Duration::from_millis(5)).unwrap(), None);
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn loopback_rejects_oversized_frames() {
        let (mut a, _b) = LoopbackLink::pair();
        let err = a.send(&vec![0u8; MAX_FRAME_LEN + 1]).unwrap_err();
        assert!(matches!(err, LinkError::FrameTooLarge(n) if n == MAX_FRAME_LEN + 1));
    }

    #[test]
    fn ble_stub_reports_capabilities_and_unsupported_errors() {
        let mut link = BleGattLink::new(
            Some("0000aaaa-0000-1000-8000-00805f9b34fb".into()),
            Some("tx".into()),
            Some("rx".into()),
        );
        let caps = link.capabilities();
        assert_eq!(caps.kind, LinkKind::BleGatt);
        assert_eq!(caps.mtu, BLE_MIN_MTU_PAYLOAD);
        assert_eq!(caps.max_frame, MAX_FRAME_LEN);
        assert!(!caps.reliable);
        assert!(matches!(link.send(&[1, 2, 3]), Err(LinkError::Unsupported(_))));
        assert!(matches!(
            link.recv(Duration::from_millis(1)),
            Err(LinkError::Unsupported(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn serial_baud_validation_accepts_supported_and_rejects_unknown() {
        assert!(baud_to_speed(9_600).is_ok());
        assert!(baud_to_speed(115_200).is_ok());
        assert!(baud_to_speed(230_400).is_ok());
        assert!(matches!(
            baud_to_speed(12_345),
            Err(LinkError::UnsupportedBaud(12_345))
        ));
        // Unsupported baud fails before attempting to open the device.
        let err = SerialLink::open(std::path::Path::new("/nonexistent/rig-serial"), 12_345)
            .err()
            .unwrap();
        assert!(matches!(err, LinkError::UnsupportedBaud(12_345)));
    }
}
