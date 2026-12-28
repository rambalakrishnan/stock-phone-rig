//! CRC-16/CCITT-FALSE: polynomial `0x1021`, initial value `0xFFFF`,
//! no input/output reflection, no final XOR.

/// Initial CRC register value for CRC-16/CCITT-FALSE.
pub const CRC16_CCITT_FALSE_INIT: u16 = 0xFFFF;

/// Generator polynomial for CRC-16/CCITT-FALSE.
pub const CRC16_CCITT_FALSE_POLY: u16 = 0x1021;

/// Update a running CRC-16/CCITT-FALSE value with `data`.
pub const fn crc16_update(mut crc: u16, data: &[u8]) -> u16 {
    let mut index = 0;
    while index < data.len() {
        crc ^= (data[index] as u16) << 8;
        let mut bit = 0;
        while bit < 8 {
            if crc & 0x8000 != 0 {
                crc = (crc << 1) ^ CRC16_CCITT_FALSE_POLY;
            } else {
                crc <<= 1;
            }
            bit += 1;
        }
        index += 1;
    }
    crc
}

/// Compute CRC-16/CCITT-FALSE over `data`.
pub const fn crc16_ccitt_false(data: &[u8]) -> u16 {
    crc16_update(CRC16_CCITT_FALSE_INIT, data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_check_value() {
        assert_eq!(crc16_ccitt_false(b"123456789"), 0x29B1);
        assert_eq!(crc16_ccitt_false(b""), 0xFFFF);
    }

    #[test]
    fn incremental_matches_one_shot() {
        let data = b"hello protocol frame";
        let one_shot = crc16_ccitt_false(data);
        let incremental = crc16_update(
            crc16_update(CRC16_CCITT_FALSE_INIT, &data[..5]),
            &data[5..],
        );
        assert_eq!(one_shot, incremental);
    }
}
