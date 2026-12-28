//! Consistent Overhead Byte Stuffing (COBS) codec.
//!
//! Encoded frames contain no `0x00` bytes, so a single `0x00` can delimit
//! frames on a byte stream. The delimiter itself is not emitted by
//! [`encode_into`] or [`encode`]; callers (for example [`crate::Packet`])
//! append the delimiter after the encoded frame.

use crate::error::CobsError;

/// Worst-case encoded length for `src_len` source bytes.
///
/// Formula: `src_len + floor(src_len / 254) + 1`. The empty input encodes to
/// one byte (`[0x01]`).
pub const fn max_encoded_len(src_len: usize) -> usize {
    src_len + src_len / 254 + 1
}

/// Encode `src` with COBS into `dst`, returning the number of encoded bytes.
///
/// `dst` must be at least [`max_encoded_len`]`(src.len())` bytes long.
pub fn encode_into(src: &[u8], dst: &mut [u8]) -> Result<usize, CobsError> {
    let needed = max_encoded_len(src.len());
    if dst.len() < needed {
        return Err(CobsError::BufferTooSmall {
            needed,
            have: dst.len(),
        });
    }

    if src.is_empty() {
        dst[0] = 1;
        return Ok(1);
    }

    let mut code_index = 0usize;
    let mut write_index = 1usize;
    let mut code: u8 = 1;

    for &byte in src {
        if byte == 0 {
            dst[code_index] = code;
            code = 1;
            code_index = write_index;
            write_index += 1;
        } else {
            dst[write_index] = byte;
            write_index += 1;
            code += 1;
            if code == 0xFF {
                dst[code_index] = code;
                code = 1;
                code_index = write_index;
                write_index += 1;
            }
        }
    }

    dst[code_index] = code;
    Ok(write_index)
}

/// Convenience allocating COBS encoder.
pub fn encode(src: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; max_encoded_len(src.len())];
    let len = encode_into(src, &mut out).expect("allocated max_encoded_len buffer");
    out.truncate(len);
    out
}

/// Decode a COBS-encoded frame (without delimiter) into `dst`.
///
/// Returns the number of decoded bytes. Embedded `0x00` bytes and code bytes
/// that overrun the input are rejected.
pub fn decode_into(src: &[u8], dst: &mut [u8]) -> Result<usize, CobsError> {
    if src.is_empty() {
        return Err(CobsError::EmptyInput);
    }

    let mut read_index = 0usize;
    let mut write_index = 0usize;

    while read_index < src.len() {
        let code = src[read_index];
        if code == 0 {
            return Err(CobsError::ZeroByte);
        }
        read_index += 1;

        let data_len = (code - 1) as usize;
        if src.len() - read_index < data_len {
            return Err(CobsError::InvalidCode);
        }
        if dst.len() - write_index < data_len {
            return Err(CobsError::BufferTooSmall {
                needed: write_index + data_len,
                have: dst.len(),
            });
        }

        let end = read_index + data_len;
        while read_index < end {
            let byte = src[read_index];
            if byte == 0 {
                return Err(CobsError::ZeroByte);
            }
            dst[write_index] = byte;
            write_index += 1;
            read_index += 1;
        }

        // A code byte below 0xFF implies an implicit zero after its data
        // bytes, except when this group ends the input.
        if code < 0xFF && read_index < src.len() {
            if write_index >= dst.len() {
                return Err(CobsError::BufferTooSmall {
                    needed: write_index + 1,
                    have: dst.len(),
                });
            }
            dst[write_index] = 0;
            write_index += 1;
        }
    }

    Ok(write_index)
}

/// Convenience allocating COBS decoder.
pub fn decode(src: &[u8]) -> Result<Vec<u8>, CobsError> {
    if src.is_empty() {
        return Err(CobsError::EmptyInput);
    }
    // COBS decoding never produces more bytes than the encoded input.
    let mut out = vec![0u8; src.len()];
    let len = decode_into(src, &mut out)?;
    out.truncate(len);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_zero_inputs() {
        assert_eq!(encode(&[]), vec![0x01]);
        assert_eq!(decode(&[0x01]).unwrap(), Vec::<u8>::new());
        assert_eq!(encode(&[0x00]), vec![0x01, 0x01]);
        assert_eq!(decode(&[0x01, 0x01]).unwrap(), vec![0x00]);
    }

    #[test]
    fn group_boundaries() {
        for len in [1usize, 2, 253, 254, 255, 256, 267] {
            for fill in [0x00u8, 0x01, 0xFF] {
                let src = vec![fill; len];
                let encoded = encode(&src);
                // `max_encoded_len` is the worst case; zero-filled input uses
                // one code byte per zero instead of data bytes (still <= worst).
                assert!(encoded.len() <= max_encoded_len(len));
                if fill != 0x00 {
                    assert_eq!(encoded.len(), max_encoded_len(len));
                }
                assert!(!encoded.contains(&0));
                assert_eq!(decode(&encoded).unwrap(), src);
            }
        }
    }

    #[test]
    fn rejects_malformed_input() {
        assert_eq!(decode(&[]), Err(CobsError::EmptyInput));
        assert_eq!(decode(&[0x00]), Err(CobsError::ZeroByte));
        assert_eq!(decode(&[0x02, 0x00]), Err(CobsError::ZeroByte));
        assert_eq!(decode(&[0x02]), Err(CobsError::InvalidCode));
        assert_eq!(decode(&[0x05, 0x01, 0x02]), Err(CobsError::InvalidCode));
        let mut out = [0u8; 1];
        assert!(matches!(
            decode_into(&[0x03, 0x01, 0x02], &mut out),
            Err(CobsError::BufferTooSmall { .. })
        ));
        let mut small = [0u8; 1];
        assert!(matches!(
            encode_into(&[1, 2], &mut small),
            Err(CobsError::BufferTooSmall { .. })
        ));
    }
}
