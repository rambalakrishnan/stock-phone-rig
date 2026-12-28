//! Byte-stream decoder for the shared control protocol.
//!
//! Handles arbitrary chunk boundaries (including BLE 20-byte payload chunks)
//! and resynchronizes after garbage, bad CRCs, or implausible lengths by
//! discarding bytes until a valid frame is found.

use crate::transport::protocol::{
    decode_packet, Packet, CRC_LEN, HEADER_LEN, MAGIC, MAX_PAYLOAD,
};

/// Result of feeding a chunk to [`StreamDecoder`].
#[derive(Debug, Default)]
pub struct FeedResult {
    pub packets: Vec<Packet>,
    pub discarded_bytes: usize,
}

/// Incremental frame decoder with magic/CRC resync.
#[derive(Debug, Default)]
pub struct StreamDecoder {
    buf: Vec<u8>,
}

impl StreamDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn buffered_len(&self) -> usize {
        self.buf.len()
    }

    fn find_magic(&self) -> Option<usize> {
        if self.buf.len() < 2 {
            return None;
        }
        self.buf
            .windows(2)
            .position(|w| w[0] == MAGIC[0] && w[1] == MAGIC[1])
    }

    /// Feed raw bytes; returns complete decoded packets and how many bytes
    /// were discarded while resynchronizing.
    pub fn push(&mut self, data: &[u8]) -> FeedResult {
        self.buf.extend_from_slice(data);
        let mut out = FeedResult::default();

        loop {
            if self.buf.is_empty() {
                break;
            }
            let Some(pos) = self.find_magic() else {
                // Keep a trailing first magic byte in case the second byte is
                // in the next chunk.
                let keep = usize::from(self.buf.last() == Some(&MAGIC[0]));
                let discard = self.buf.len() - keep;
                out.discarded_bytes += discard;
                self.buf.drain(..discard);
                break;
            };
            if pos > 0 {
                out.discarded_bytes += pos;
                self.buf.drain(..pos);
                continue;
            }
            if self.buf.len() < HEADER_LEN {
                break;
            }
            let payload_len = u16::from_le_bytes([self.buf[9], self.buf[10]]) as usize;
            if payload_len > MAX_PAYLOAD {
                // Not a plausible header: skip this magic byte and resync.
                out.discarded_bytes += 1;
                self.buf.remove(0);
                continue;
            }
            let total = HEADER_LEN + payload_len + CRC_LEN;
            if self.buf.len() < total {
                // Wait for more bytes.
                break;
            }
            match decode_packet(&self.buf[..total]) {
                Ok(packet) => {
                    self.buf.drain(..total);
                    out.packets.push(packet);
                }
                Err(_) => {
                    // Bad CRC/version/payload: skip one byte and look for the
                    // next magic sequence.
                    out.discarded_bytes += 1;
                    self.buf.remove(0);
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::protocol::{
        encode_packet, AckStatus, Body, TapCmd, HEADER_LEN, MAX_PAYLOAD,
    };

    fn tap(seq: u32) -> Packet {
        Packet {
            seq,
            body: Body::Tap(TapCmd {
                x: 100 + seq as u16,
                y: 200,
                duration_ms: 40,
            }),
        }
    }

    #[test]
    fn decodes_frame_split_one_byte_at_a_time() {
        let packet = tap(7);
        let encoded = encode_packet(&packet).unwrap();
        let mut decoder = StreamDecoder::new();
        let mut packets = Vec::new();
        let mut total_discarded = 0;
        for byte in &encoded {
            let res = decoder.push(std::slice::from_ref(byte));
            packets.extend(res.packets);
            total_discarded += res.discarded_bytes;
        }
        assert_eq!(total_discarded, 0);
        assert_eq!(packets, vec![packet]);
        assert_eq!(decoder.buffered_len(), 0);
    }

    #[test]
    fn decodes_multiple_frames_in_one_chunk() {
        let a = tap(1);
        let b = Packet {
            seq: 2,
            body: Body::Ack(AckStatus::AcceptedStarted),
        };
        let mut bytes = encode_packet(&a).unwrap();
        bytes.extend_from_slice(&encode_packet(&b).unwrap());
        let res = StreamDecoder::new().push(&bytes);
        assert_eq!(res.discarded_bytes, 0);
        assert_eq!(res.packets, vec![a, b]);
    }

    #[test]
    fn skips_garbage_prefix_and_keeps_partial_magic() {
        let packet = tap(3);
        let encoded = encode_packet(&packet).unwrap();
        let mut bytes = vec![0x00, 0x11, 0x22, MAGIC[0]]; // trailing magic[0]
        bytes.extend_from_slice(&encoded);
        let mut decoder = StreamDecoder::new();
        let res = decoder.push(&bytes);
        assert_eq!(res.packets, vec![packet]);
        // The three garbage bytes plus the stale trailing 0xA5 (which formed a
        // false partial magic before the real frame's 0xA5 0x5A) are discarded.
        assert_eq!(res.discarded_bytes, 4);
        assert_eq!(decoder.buffered_len(), 0);
    }

    #[test]
    fn resyncs_after_bad_crc_frame_then_valid_frame() {
        let bad = tap(1);
        let good = tap(2);
        let mut bad_bytes = encode_packet(&bad).unwrap();
        let last = bad_bytes.len() - 1;
        bad_bytes[last] ^= 0x55;
        let mut stream = bad_bytes;
        stream.extend_from_slice(&encode_packet(&good).unwrap());

        let res = StreamDecoder::new().push(&stream);
        assert_eq!(res.packets, vec![good]);
        assert!(res.discarded_bytes > 0);
    }

    #[test]
    fn resyncs_after_implausible_payload_length() {
        let good = tap(9);
        let mut stream = vec![MAGIC[0], MAGIC[1], 1, 2, 0, 0, 0, 0, 0];
        // Payload length larger than MAX_PAYLOAD (little-endian 0xFFFF).
        stream.extend_from_slice(&[0xFF, 0xFF]);
        stream.extend_from_slice(&encode_packet(&good).unwrap());
        let res = StreamDecoder::new().push(&stream);
        assert_eq!(res.packets, vec![good]);
        assert!(res.discarded_bytes >= 1);
    }

    #[test]
    fn truncated_frame_stays_buffered_until_completed() {
        let packet = tap(4);
        let encoded = encode_packet(&packet).unwrap();
        let split = HEADER_LEN + 2;
        let mut decoder = StreamDecoder::new();
        let first = decoder.push(&encoded[..split]);
        assert!(first.packets.is_empty());
        assert_eq!(first.discarded_bytes, 0);
        assert_eq!(decoder.buffered_len(), split);
        let second = decoder.push(&encoded[split..]);
        assert_eq!(second.packets, vec![packet]);
        assert_eq!(second.discarded_bytes, 0);
        assert_eq!(decoder.buffered_len(), 0);
    }

    #[test]
    fn all_garbage_discards_everything_but_possible_magic() {
        let mut decoder = StreamDecoder::new();
        let res = decoder.push(&[1, 2, 3, 4, 0xA5]);
        assert_eq!(res.packets.len(), 0);
        assert_eq!(res.discarded_bytes, 4);
        assert_eq!(decoder.buffered_len(), 1);
        let res2 = decoder.push(&[0x00]);
        assert_eq!(res2.packets.len(), 0);
        // [0xA5, 0x00] contains no full magic; both bytes are discarded.
        assert_eq!(res2.discarded_bytes, 2);
        assert_eq!(decoder.buffered_len(), 0);
    }

    #[test]
    fn header_with_max_payload_len_is_not_rejected_early() {
        // Construct a valid header claiming MAX_PAYLOAD and ensure it waits,
        // not discards.
        let mut decoder = StreamDecoder::new();
        let mut header = Vec::new();
        header.extend_from_slice(&MAGIC);
        header.push(1);
        header.push(2);
        header.push(0);
        header.extend_from_slice(&0u32.to_le_bytes());
        header.extend_from_slice(&(MAX_PAYLOAD as u16).to_le_bytes());
        let res = decoder.push(&header);
        assert_eq!(res.discarded_bytes, 0);
        assert!(res.packets.is_empty());
        assert_eq!(decoder.buffered_len(), header.len());
    }
}
