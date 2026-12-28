//! Streaming byte parser for COBS-delimited protocol frames.
//!
//! Feed arbitrary byte chunks (including one byte at a time, multiple frames
//! per chunk, and empty chunks). Bytes accumulate until a `0x00` delimiter:
//!
//! * An empty segment (leading or repeated delimiters) is ignored.
//! * A segment longer than [`crate::MAX_ENCODED_FRAME_LEN`] sets an overflow
//!   flag and is counted until the next delimiter, then reported as
//!   [`ProtocolError::FrameTooLong`] with the segment's encoded length.
//! * Otherwise the segment is COBS-decoded and validated into a [`Packet`].
//!   Invalid/corrupt segments produce an error event and the parser resyncs at
//!   the delimiter.
//! * Bytes without a delimiter remain buffered until the next feed or
//!   [`StreamParser::reset`] (for example after a transport reconnect).
//!
//! The callback receives each result in stream order, so events for valid
//! frames are never lost when a malformed segment appears between them.

use crate::cobs;
use crate::error::ProtocolError;
use crate::packet::Packet;
use crate::{MAX_ENCODED_FRAME_LEN, MAX_FRAME_LEN};

/// Stateful incremental decoder for the wire framing.
#[derive(Debug, Clone)]
pub struct StreamParser {
    buf: [u8; MAX_ENCODED_FRAME_LEN],
    len: usize,
    overflow: bool,
    overflow_len: usize,
}

impl StreamParser {
    /// Create an empty parser.
    pub const fn new() -> Self {
        Self {
            buf: [0u8; MAX_ENCODED_FRAME_LEN],
            len: 0,
            overflow: false,
            overflow_len: 0,
        }
    }

    /// Discard any partially accumulated segment.
    pub fn reset(&mut self) {
        self.len = 0;
        self.overflow = false;
        self.overflow_len = 0;
    }

    /// Number of bytes currently buffered for the in-progress segment.
    pub fn pending_len(&self) -> usize {
        if self.overflow {
            self.overflow_len
        } else {
            self.len
        }
    }

    /// Feed a chunk of wire bytes, invoking `on_event` for each completed
    /// frame or framing error in stream order.
    pub fn feed<F>(&mut self, chunk: &[u8], mut on_event: F)
    where
        F: FnMut(Result<Packet, ProtocolError>),
    {
        for &byte in chunk {
            if byte == 0 {
                self.finish_segment(&mut on_event);
            } else if self.overflow {
                self.overflow_len = self.overflow_len.saturating_add(1);
            } else if self.len < MAX_ENCODED_FRAME_LEN {
                self.buf[self.len] = byte;
                self.len += 1;
            } else {
                // This byte is the (MAX_ENCODED_FRAME_LEN + 1)-th of the segment.
                self.overflow = true;
                self.overflow_len = self.len.saturating_add(1);
            }
        }
    }

    /// Convenience wrapper around [`StreamParser::feed`] collecting all events.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<Result<Packet, ProtocolError>> {
        let mut events = Vec::new();
        self.feed(chunk, |event| events.push(event));
        events
    }

    fn finish_segment<F>(&mut self, on_event: &mut F)
    where
        F: FnMut(Result<Packet, ProtocolError>),
    {
        if self.overflow {
            let len = self.overflow_len;
            self.reset();
            on_event(Err(ProtocolError::FrameTooLong { len }));
            return;
        }
        if self.len == 0 {
            return;
        }

        let segment_len = self.len;
        let mut frame = [0u8; MAX_ENCODED_FRAME_LEN];
        let decoded = cobs::decode_into(&self.buf[..segment_len], &mut frame);
        self.len = 0;

        match decoded {
            Ok(frame_len) if frame_len > MAX_FRAME_LEN => {
                on_event(Err(ProtocolError::FrameTooLong { len: frame_len }));
            }
            Ok(frame_len) => {
                on_event(Packet::decode_frame(&frame[..frame_len]));
            }
            Err(err) => {
                on_event(Err(ProtocolError::Cobs(err)));
            }
        }
    }
}

impl Default for StreamParser {
    fn default() -> Self {
        Self::new()
    }
}
