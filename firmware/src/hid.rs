//! Single-touch HOGP digitizer report map and 7-byte report encoder.
//!
//! This module is deliberately free of ESP-IDF dependencies so it can be compiled and
//! unit-tested on the host with `rustc --test src/hid.rs`.

/// Maximum logical X/Y coordinate declared by the report map (0..32767).
pub const MAX_COORD: u16 = 32767;

/// HID Report ID for the single-touch digitizer report.
pub const TOUCH_REPORT_ID: u8 = 1;

/// Contact identifier for the single finger (only contact 0 is used).
pub const CONTACT_ID: u8 = 0;

/// Length of the HOGP touch notification payload (no Report ID prefix on GATT).
pub const TOUCH_REPORT_LEN: usize = 7;

/// Exact Android-compatible Digitizer / Touch Screen report map (Report ID 1).
///
/// Touch Screen usage (0x04) + Contact Identifier (0x51) + Contact Count (0x54) make
/// Linux hid-multitouch classify the device as a direct touchscreen (INPUT_PROP_DIRECT).
/// The Feature report declares Contact Count Maximum = 1.
pub const TOUCH_REPORT_MAP: &[u8] = &[
    0x05, 0x0D, // Usage Page (Digitizers)
    0x09, 0x04, // Usage (Touch Screen) -> INPUT_PROP_DIRECT
    0xA1, 0x01, // Collection (Application)
    0x85, 0x01, //   Report ID (1)
    0x09, 0x22, //   Usage (Finger)
    0xA1, 0x02, //   Collection (Logical)
    0x09, 0x42, //     Tip Switch
    0x15, 0x00, 0x25, 0x01, //     Logical Min 0, Max 1
    0x75, 0x01, 0x95, 0x01, //     Size 1, Count 1
    0x81, 0x02, //     Input (Data,Var,Abs) -> byte 0 bit 0
    0x75, 0x07, 0x95, 0x01, //     pad 7 bits
    0x81, 0x03, //     Input (Const)
    0x05, 0x01, //     Usage Page (Generic Desktop)
    0x09, 0x30, 0x09, 0x31, //     Usage X, Y
    0x15, 0x00, //     Logical Min 0
    0x26, 0xFF, 0x7F, //     Logical Max 32767
    0x75, 0x10, 0x95, 0x02, //     Size 16, Count 2
    0x81, 0x02, //     Input -> bytes 1-2 X, 3-4 Y (LE)
    0x05, 0x0D, //     Usage Page (Digitizers)
    0x09, 0x51, //     Contact Identifier (0x51) -> hid-multitouch
    0x15, 0x00, 0x25, 0x01, //     Logical Min 0, Max 1
    0x75, 0x08, 0x95, 0x01, //     Size 8, Count 1
    0x81, 0x02, //     Input -> byte 5 (contact id)
    0x09, 0x54, //     Contact Count
    0x15, 0x00, 0x25, 0x01, //     Logical Min 0, Max 1
    0x75, 0x08, 0x95, 0x01, //     Size 8, Count 1
    0x81, 0x02, //     Input -> byte 6 (contact count)
    0xC0, //   End Collection (Logical)
    0x09, 0x55, //   Contact Count Maximum
    0x15, 0x00, 0x25, 0x01, //   Logical Min 0, Max 1
    0x75, 0x08, 0x95, 0x01, //   Size 8, Count 1
    0xB1, 0x02, //   Feature -> max contacts = 1
    0xC0, // End Collection (Application)
];

const _: () = assert!(TOUCH_REPORT_MAP.len() == 87);

/// Build one 7-byte touch report:
/// `[tip | pad, X lo, X hi, Y lo, Y hi, contact_id, contact_count]`.
///
/// X/Y are clamped to the report map's 0..32767 range. Contact count is 1 while the tip
/// is down and 0 on release.
pub fn build_touch_report(tip: bool, x: u16, y: u16) -> [u8; TOUCH_REPORT_LEN] {
    let x = x.min(MAX_COORD);
    let y = y.min(MAX_COORD);
    let x_bytes = x.to_le_bytes();
    let y_bytes = y.to_le_bytes();

    [
        u8::from(tip),
        x_bytes[0],
        x_bytes[1],
        y_bytes[0],
        y_bytes[1],
        CONTACT_ID,
        u8::from(tip),
    ]
}

/// Stateful encoder that avoids duplicate absolute coordinates while the tip is down.
///
/// Linux input core suppresses duplicate absolute coordinates, which can make a second
/// contact without a fresh coordinate land at (0, 0). While tip is down, if a requested
/// axis equals the last sent value, that axis is nudged by one raw unit (1/32768 of the
/// panel, sub-pixel). The tracker is intentionally retained across release so a repeated
/// tap at the same coordinate is nudged too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TouchEncoder {
    last_pos: Option<(u16, u16)>,
    down: bool,
}

impl TouchEncoder {
    pub const fn new() -> Self {
        Self {
            last_pos: None,
            down: false,
        }
    }

    pub const fn is_down(&self) -> bool {
        self.down
    }

    pub fn last_position(&self) -> Option<(u16, u16)> {
        self.last_pos
    }

    /// Start (or restart) a touch contact at `(x, y)` with tip down.
    pub fn down(&mut self, x: u16, y: u16) -> [u8; TOUCH_REPORT_LEN] {
        let (x, y) = self.encode_down_position(x, y);
        self.down = true;
        build_touch_report(true, x, y)
    }

    /// Move the active contact to `(x, y)` with tip down.
    pub fn move_to(&mut self, x: u16, y: u16) -> [u8; TOUCH_REPORT_LEN] {
        let (x, y) = self.encode_down_position(x, y);
        self.down = true;
        build_touch_report(true, x, y)
    }

    /// Release the contact at the last sent position (contact count 0, tip up).
    pub fn up(&mut self) -> [u8; TOUCH_REPORT_LEN] {
        let (x, y) = self.last_pos.unwrap_or((0, 0));
        self.down = false;
        // Keep `last_pos` so the next down at the same coordinates gets nudged.
        build_touch_report(false, x, y)
    }

    fn encode_down_position(&mut self, x: u16, y: u16) -> (u16, u16) {
        let mut x = x.min(MAX_COORD);
        let mut y = y.min(MAX_COORD);

        if let Some((last_x, last_y)) = self.last_pos {
            x = nudge_if_equal(x, last_x);
            y = nudge_if_equal(y, last_y);
        }

        self.last_pos = Some((x, y));
        (x, y)
    }
}

impl Default for TouchEncoder {
    fn default() -> Self {
        Self::new()
    }
}

fn nudge_if_equal(value: u16, last: u16) -> u16 {
    if value != last {
        return value;
    }
    if value == MAX_COORD {
        value - 1
    } else {
        value + 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXPECTED_REPORT_MAP: [u8; 87] = [
        0x05, 0x0D, 0x09, 0x04, 0xA1, 0x01, 0x85, 0x01, 0x09, 0x22, 0xA1, 0x02, 0x09, 0x42,
        0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x01, 0x81, 0x02, 0x75, 0x07, 0x95, 0x01,
        0x81, 0x03, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x15, 0x00, 0x26, 0xFF, 0x7F, 0x75,
        0x10, 0x95, 0x02, 0x81, 0x02, 0x05, 0x0D, 0x09, 0x51, 0x15, 0x00, 0x25, 0x01, 0x75,
        0x08, 0x95, 0x01, 0x81, 0x02, 0x09, 0x54, 0x15, 0x00, 0x25, 0x01, 0x75, 0x08, 0x95,
        0x01, 0x81, 0x02, 0xC0, 0x09, 0x55, 0x15, 0x00, 0x25, 0x01, 0x75, 0x08, 0x95, 0x01,
        0xB1, 0x02, 0xC0,
    ];

    #[test]
    fn report_map_exact_bytes() {
        assert_eq!(TOUCH_REPORT_MAP.len(), 87);
        assert_eq!(TOUCH_REPORT_MAP, &EXPECTED_REPORT_MAP);
    }

    #[test]
    fn down_report_layout() {
        let mut encoder = TouchEncoder::new();
        let report = encoder.down(0x1234, 0x5678);
        assert_eq!(report, [0x01, 0x34, 0x12, 0x78, 0x56, 0x00, 0x01]);
        assert!(encoder.is_down());
        assert_eq!(encoder.last_position(), Some((0x1234, 0x5678)));
    }

    #[test]
    fn up_uses_last_position_and_zero_counts() {
        let mut encoder = TouchEncoder::new();
        encoder.down(100, 200);
        let report = encoder.up();
        assert_eq!(report, [0x00, 100, 0, 200, 0, 0x00, 0x00]);
        assert!(!encoder.is_down());
        assert_eq!(encoder.last_position(), Some((100, 200)));
    }

    #[test]
    fn repeated_down_same_coordinate_is_nudged() {
        let mut encoder = TouchEncoder::new();
        encoder.down(100, 200);
        encoder.up();
        let second = encoder.down(100, 200);
        assert_eq!(second, [0x01, 101, 0, 201, 0, 0x00, 0x01]);
        assert_eq!(encoder.last_position(), Some((101, 201)));

        // The raw coordinate now differs from the last sent coordinate, so it is sent as-is.
        encoder.up();
        let third = encoder.down(100, 200);
        assert_eq!(third, [0x01, 100, 0, 200, 0, 0x00, 0x01]);
    }

    #[test]
    fn move_same_coordinate_nudges_each_axis() {
        let mut encoder = TouchEncoder::new();
        encoder.down(500, 600);
        let report = encoder.move_to(500, 600);
        assert_eq!(report, [0x01, 0xF5, 0x01, 0x59, 0x02, 0x00, 0x01]);
        assert_eq!(encoder.last_position(), Some((501, 601)));
    }

    #[test]
    fn boundary_nudge_and_clamping() {
        let mut encoder = TouchEncoder::new();
        encoder.down(MAX_COORD, MAX_COORD);
        encoder.up();
        let report = encoder.down(MAX_COORD, MAX_COORD);
        let expected_x = MAX_COORD - 1;
        assert_eq!(
            report,
            [
                0x01,
                expected_x as u8,
                (expected_x >> 8) as u8,
                expected_x as u8,
                (expected_x >> 8) as u8,
                0x00,
                0x01,
            ]
        );

        let clamped = build_touch_report(true, u16::MAX, u16::MAX);
        assert_eq!(&clamped[1..5], &[0xFF, 0x7F, 0xFF, 0x7F]);
    }

    #[test]
    fn up_before_down_is_safe() {
        let mut encoder = TouchEncoder::new();
        let report = encoder.up();
        assert_eq!(report, [0; TOUCH_REPORT_LEN]);
        assert!(!encoder.is_down());
    }
}
