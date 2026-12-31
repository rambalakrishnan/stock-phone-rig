//! Normalized HUD region extraction from a rectified Hay Day frame.
//!
//! Each field is cropped from the rectified image, upscaled 2x, and recognized
//! independently so nearby icons do not get merged into the number.

use anyhow::{anyhow, Context, Result};
use image::imageops::{crop_imm, resize, FilterType};
use ocrs::{ImageSource, OcrEngine, OcrEngineParams};
use perception::Image;
use rten::Model;
use std::path::Path;

/// Coordinates are fractions of the rectified image (reference 960x444).
#[derive(Clone, Copy, Debug)]
pub struct Roi {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

const fn roi(x0: f32, y0: f32, x1: f32, y1: f32) -> Roi {
    Roi { x0, y0, x1, y1 }
}

// Reference boxes in a 960x444 rectified frame:
// coins     (825, 7)-(900, 42)
// diamonds  (854, 38)-(896, 70)
// tokens    (842, 80)-(894, 112)
// level     (26, 20)-(72, 62)
// capacity  (848, 394)-(946, 426)
pub const ROI_COINS: Roi = roi(825.0 / 960.0, 7.0 / 444.0, 900.0 / 960.0, 42.0 / 444.0);
pub const ROI_DIAMONDS: Roi = roi(854.0 / 960.0, 38.0 / 444.0, 896.0 / 960.0, 70.0 / 444.0);
pub const ROI_TOKENS: Roi = roi(842.0 / 960.0, 80.0 / 444.0, 894.0 / 960.0, 112.0 / 444.0);
pub const ROI_LEVEL: Roi = roi(26.0 / 960.0, 20.0 / 444.0, 72.0 / 960.0, 62.0 / 444.0);
pub const ROI_CAPACITY: Roi = roi(848.0 / 960.0, 394.0 / 444.0, 946.0 / 960.0, 426.0 / 444.0);
const ROI_SCALE: f32 = 2.0;

pub struct OcrEngineHandle {
    engine: OcrEngine,
}

impl OcrEngineHandle {
    pub fn load(det_path: &Path, rec_path: &Path) -> Result<Self> {
        let detection = Model::load_file(det_path)
            .with_context(|| format!("load OCR detection model {}", det_path.display()))?;
        let recognition = Model::load_file(rec_path)
            .with_context(|| format!("load OCR recognition model {}", rec_path.display()))?;
        let engine = OcrEngine::new(OcrEngineParams {
            detection_model: Some(detection),
            recognition_model: Some(recognition),
            ..Default::default()
        })
        .map_err(|e| anyhow!("create ocrs engine: {e}"))?;
        Ok(Self { engine })
    }

    pub fn lines(&self, image: &Image) -> Result<Vec<String>> {
        let source =
            ImageSource::from_bytes(image.as_raw(), (image.width(), image.height()))
                .map_err(|e| anyhow!("prepare OCR image: {e}"))?;
        let input = self
            .engine
            .prepare_input(source)
            .map_err(|e| anyhow!("ocrs prepare input: {e}"))?;
        let words = self
            .engine
            .detect_words(&input)
            .map_err(|e| anyhow!("ocrs detect words: {e}"))?;
        let lines = self.engine.find_text_lines(&input, &words);
        let recognized = self
            .engine
            .recognize_text(&input, &lines)
            .map_err(|e| anyhow!("ocrs recognize: {e}"))?;
        Ok(recognized
            .iter()
            .flatten()
            .map(|line| line.to_string())
            .filter(|text| !text.is_empty())
            .collect())
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct HudRaw {
    pub coins: Option<String>,
    pub diamonds: Option<String>,
    pub tokens: Option<String>,
    pub level: Option<String>,
    pub capacity: Option<String>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct HudReading {
    pub coins: Option<u32>,
    pub diamonds: Option<u32>,
    pub tokens: Option<u32>,
    pub level: Option<u32>,
    pub capacity_used: Option<u32>,
    pub capacity_total: Option<u32>,
    pub raw: HudRaw,
}

/// Parse an integer from noisy OCR text by keeping its ASCII digits.
pub fn parse_integer(raw: &str) -> Option<u32> {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse().ok()
}

/// Parse a `used/total` ratio. OCR can insert spaces around the slash.
pub fn parse_ratio(raw: &str) -> Option<(u32, u32)> {
    let compact: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    let (left, right) = compact.split_once('/')?;
    if left.is_empty()
        || right.is_empty()
        || !left.chars().all(|c| c.is_ascii_digit())
        || !right.chars().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    Some((left.parse().ok()?, right.parse().ok()?))
}

fn crop_roi(image: &Image, roi: Roi, scale: f32) -> Option<Image> {
    let iw = image.width() as f32;
    let ih = image.height() as f32;
    if iw < 1.0 || ih < 1.0 {
        return None;
    }
    let x0 = (roi.x0 * iw).floor().clamp(0.0, iw) as u32;
    let y0 = (roi.y0 * ih).floor().clamp(0.0, ih) as u32;
    let x1 = (roi.x1 * iw).ceil().clamp(0.0, iw) as u32;
    let y1 = (roi.y1 * ih).ceil().clamp(0.0, ih) as u32;
    let w = x1.saturating_sub(x0);
    let h = y1.saturating_sub(y0);
    if w == 0 || h == 0 {
        return None;
    }
    let crop = crop_imm(image, x0, y0, w, h).to_image();
    let nw = ((w as f32) * scale).round().max(1.0) as u32;
    let nh = ((h as f32) * scale).round().max(1.0) as u32;
    Some(resize(&crop, nw, nh, FilterType::Triangle))
}

fn ocr_roi(engine: &OcrEngineHandle, image: &Image, name: &str, roi: Roi) -> Option<String> {
    let crop = crop_roi(image, roi, ROI_SCALE)?;
    let lines = match engine.lines(&crop) {
        Ok(lines) => lines,
        Err(err) => {
            eprintln!("hud {name}: OCR failed: {err:#}");
            return None;
        }
    };
    // Prefer the line with the most digits; this drops stray single glyphs.
    lines
        .into_iter()
        .map(|line| {
            let digits = line.chars().filter(|c| c.is_ascii_digit()).count();
            (digits, line)
        })
        .filter(|(digits, _)| *digits > 0)
        .max_by_key(|(digits, _)| *digits)
        .map(|(_, line)| line.trim().to_owned())
}

pub fn extract(engine: &OcrEngineHandle, image: &Image) -> HudReading {
    let raw = HudRaw {
        coins: ocr_roi(engine, image, "coins", ROI_COINS),
        diamonds: ocr_roi(engine, image, "diamonds", ROI_DIAMONDS),
        tokens: ocr_roi(engine, image, "tokens", ROI_TOKENS),
        level: ocr_roi(engine, image, "level", ROI_LEVEL),
        capacity: ocr_roi(engine, image, "capacity", ROI_CAPACITY),
    };
    let capacity = raw.capacity.as_deref().and_then(parse_ratio);
    HudReading {
        coins: raw.coins.as_deref().and_then(parse_integer),
        diamonds: raw.diamonds.as_deref().and_then(parse_integer),
        tokens: raw.tokens.as_deref().and_then(parse_integer),
        level: raw.level.as_deref().and_then(parse_integer),
        capacity_used: capacity.map(|(used, _)| used),
        capacity_total: capacity.map(|(_, total)| total),
        raw,
    }
}

fn json_escape(value: &str) -> String {
    let mut out = String::new();
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn opt_u32(value: Option<u32>) -> String {
    value
        .map(|v| v.to_string())
        .unwrap_or_else(|| "null".to_owned())
}

fn opt_str(value: Option<&str>) -> String {
    value
        .map(|s| format!("\"{}\"", json_escape(s)))
        .unwrap_or_else(|| "null".to_owned())
}

impl HudReading {
    /// Number of independent logical HUD fields parsed from this frame.
    /// Capacity counts once, and only when both `used` and `total` parsed.
    pub fn confirmed_field_count(&self) -> usize {
        let fields = [
            self.coins.is_some(),
            self.diamonds.is_some(),
            self.tokens.is_some(),
            self.level.is_some(),
            self.capacity_used.is_some() && self.capacity_total.is_some(),
        ];
        fields.into_iter().filter(|present| *present).count()
    }

    /// Conservative admission rule: at least two independent parsed fields.
    pub fn is_plausible(&self) -> bool {
        self.confirmed_field_count() >= 2
    }

    /// Single-line JSON object for JSONL observation records.
    pub fn to_json_compact(&self) -> String {
        format!(
            "{{\"coins\":{},\"diamonds\":{},\"tokens\":{},\"level\":{},\"capacity\":{{\"used\":{},\"total\":{}}},\"raw\":{{\"coins\":{},\"diamonds\":{},\"tokens\":{},\"level\":{},\"capacity\":{}}}}}",
            opt_u32(self.coins),
            opt_u32(self.diamonds),
            opt_u32(self.tokens),
            opt_u32(self.level),
            opt_u32(self.capacity_used),
            opt_u32(self.capacity_total),
            opt_str(self.raw.coins.as_deref()),
            opt_str(self.raw.diamonds.as_deref()),
            opt_str(self.raw.tokens.as_deref()),
            opt_str(self.raw.level.as_deref()),
            opt_str(self.raw.capacity.as_deref()),
        )
    }

    pub fn to_json(&self) -> String {
        let mut s = String::new();
        s.push_str("{\n");
        s.push_str(&format!("  \"coins\": {},\n", opt_u32(self.coins)));
        s.push_str(&format!("  \"diamonds\": {},\n", opt_u32(self.diamonds)));
        s.push_str(&format!("  \"tokens\": {},\n", opt_u32(self.tokens)));
        s.push_str(&format!("  \"level\": {},\n", opt_u32(self.level)));
        s.push_str("  \"capacity\": {\n");
        s.push_str(&format!(
            "    \"used\": {},\n",
            opt_u32(self.capacity_used)
        ));
        s.push_str(&format!(
            "    \"total\": {}\n",
            opt_u32(self.capacity_total)
        ));
        s.push_str("  },\n");
        s.push_str("  \"raw\": {\n");
        s.push_str(&format!(
            "    \"coins\": {},\n",
            opt_str(self.raw.coins.as_deref())
        ));
        s.push_str(&format!(
            "    \"diamonds\": {},\n",
            opt_str(self.raw.diamonds.as_deref())
        ));
        s.push_str(&format!(
            "    \"tokens\": {},\n",
            opt_str(self.raw.tokens.as_deref())
        ));
        s.push_str(&format!(
            "    \"level\": {},\n",
            opt_str(self.raw.level.as_deref())
        ));
        s.push_str(&format!(
            "    \"capacity\": {}\n",
            opt_str(self.raw.capacity.as_deref())
        ));
        s.push_str("  }\n");
        s.push_str("}\n");
        s
    }

    pub fn summary(&self) -> String {
        let cap = match (self.capacity_used, self.capacity_total) {
            (Some(u), Some(t)) => format!("{u}/{t}"),
            _ => "?".to_owned(),
        };
        format!(
            "coins={} diamonds={} tokens={} level={} capacity={}",
            self.coins.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
            self.diamonds.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
            self.tokens.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
            self.level.map(|v| v.to_string()).unwrap_or_else(|| "?".into()),
            cap
        )
    }
}

/// Per-field temporal agreement result for the current reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HudAgreement {
    pub coins: bool,
    pub diamonds: bool,
    pub tokens: bool,
    pub level: bool,
    pub capacity: bool,
}

impl HudAgreement {
    /// True when every logical field is present and agreed across the window.
    pub fn all(&self) -> bool {
        self.coins && self.diamonds && self.tokens && self.level && self.capacity
    }

    pub fn to_json_compact(&self) -> String {
        format!(
            "{{\"coins\":{},\"diamonds\":{},\"tokens\":{},\"level\":{},\"capacity\":{}}}",
            self.coins, self.diamonds, self.tokens, self.level, self.capacity
        )
    }
}

/// Sliding-window agreement tracker. Only feed accepted/plausible readings;
/// call [`HudStabilizer::reset`] whenever screen admission fails so a phone
/// disappearing or a cutscene cannot carry stale agreement forward.
#[derive(Debug, Clone)]
pub struct HudStabilizer {
    window: usize,
    recent: Vec<HudReading>,
}

impl HudStabilizer {
    pub fn new(window: usize) -> Self {
        Self {
            window: window.max(1),
            recent: Vec::new(),
        }
    }

    pub fn reset(&mut self) {
        self.recent.clear();
    }

    pub fn update(&mut self, reading: &HudReading) -> HudAgreement {
        self.recent.push(reading.clone());
        if self.recent.len() > self.window {
            self.recent.remove(0);
        }
        let full = self.recent.len() >= self.window;
        let same = |get: fn(&HudReading) -> Option<u32>| -> bool {
            if !full {
                return false;
            }
            let first = get(&self.recent[0]);
            first.is_some() && self.recent.iter().all(|r| get(r) == first)
        };
        let capacity = if !full {
            false
        } else {
            let first = self.recent[0]
                .capacity_used
                .zip(self.recent[0].capacity_total);
            first.is_some()
                && self
                    .recent
                    .iter()
                    .all(|r| r.capacity_used.zip(r.capacity_total) == first)
        };
        HudAgreement {
            coins: same(|r| r.coins),
            diamonds: same(|r| r.diamonds),
            tokens: same(|r| r.tokens),
            level: same(|r| r.level),
            capacity,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_integer_with_grouping_and_ocr_prefix() {
        assert_eq!(parse_integer("2 123"), Some(2123));
        assert_eq!(parse_integer("43"), Some(43));
        assert_eq!(parse_integer("A2123"), Some(2123));
        assert_eq!(parse_integer("no digits"), None);
    }

    #[test]
    fn parses_capacity_ratio() {
        assert_eq!(parse_ratio("1050/2000"), Some((1050, 2000)));
        assert_eq!(parse_ratio(" 1050 / 2 000 "), Some((1050, 2000)));
        assert_eq!(parse_ratio("105077000"), None);
        assert_eq!(parse_ratio("1050/"), None);
    }

    #[test]
    fn builds_expected_hud_from_reference_raw_text() {
        let reading = HudReading {
            coins: Some(2123),
            diamonds: Some(43),
            tokens: Some(909),
            level: Some(39),
            capacity_used: Some(1050),
            capacity_total: Some(2000),
            raw: HudRaw {
                coins: Some("2 123".into()),
                diamonds: Some("43".into()),
                tokens: Some("909".into()),
                level: Some("39".into()),
                capacity: Some("1050/2000".into()),
            },
        };
        let json = reading.to_json();
        assert!(json.contains("\"coins\": 2123"));
        assert!(json.contains("\"diamonds\": 43"));
        assert!(json.contains("\"tokens\": 909"));
        assert!(json.contains("\"level\": 39"));
        assert!(json.contains("\"used\": 1050"));
        assert!(json.contains("\"total\": 2000"));
        assert!(json.contains("\"capacity\": \"1050/2000\""));
        assert_eq!(
            reading.summary(),
            "coins=2123 diamonds=43 tokens=909 level=39 capacity=1050/2000"
        );
    }

    #[test]
    fn json_handles_missing_fields_and_escapes() {
        let reading = HudReading {
            coins: None,
            diamonds: None,
            tokens: None,
            level: None,
            capacity_used: None,
            capacity_total: None,
            raw: HudRaw {
                coins: Some("bad \"text\"".into()),
                ..Default::default()
            },
        };
        let json = reading.to_json();
        assert!(json.contains("\"coins\": null"));
        assert!(json.contains("bad \\\"text\\\""));
        assert_eq!(
            reading.summary(),
            "coins=? diamonds=? tokens=? level=? capacity=?"
        );
    }

    #[test]
    fn reference_rois_are_in_bounds() {
        for r in [ROI_COINS, ROI_DIAMONDS, ROI_TOKENS, ROI_LEVEL, ROI_CAPACITY] {
            assert!(r.x0 >= 0.0 && r.y0 >= 0.0);
            assert!(r.x1 <= 1.0 && r.y1 <= 1.0);
            assert!(r.x0 < r.x1 && r.y0 < r.y1);
        }
    }

    fn reading(coins: Option<u32>, diamonds: Option<u32>, level: Option<u32>) -> HudReading {
        HudReading {
            coins,
            diamonds,
            tokens: Some(909),
            level,
            capacity_used: Some(1050),
            capacity_total: Some(2000),
            raw: HudRaw::default(),
        }
    }

    #[test]
    fn plausibility_requires_two_confirmed_fields() {
        let none = HudReading::default();
        assert_eq!(none.confirmed_field_count(), 0);
        assert!(!none.is_plausible());
        let two = reading(None, None, None);
        assert_eq!(two.confirmed_field_count(), 2); // tokens + capacity
        assert!(two.is_plausible());
        let three = reading(Some(2123), None, None);
        assert_eq!(three.confirmed_field_count(), 3); // coins + tokens + capacity
        assert!(three.is_plausible());
        let partial_capacity = HudReading {
            capacity_used: Some(1),
            capacity_total: None,
            ..HudReading::default()
        };
        assert_eq!(partial_capacity.confirmed_field_count(), 0);
    }

    #[test]
    fn compact_json_is_single_line_and_matches_fields() {
        let r = HudReading {
            coins: Some(2123),
            diamonds: Some(43),
            tokens: Some(909),
            level: Some(39),
            capacity_used: Some(1050),
            capacity_total: Some(2000),
            raw: HudRaw {
                coins: Some("2 123".into()),
                ..Default::default()
            },
        };
        let json = r.to_json_compact();
        assert!(!json.contains('\n'));
        assert!(json.contains("\"coins\":2123"));
        assert!(json.contains("\"capacity\":{\"used\":1050,\"total\":2000}"));
        assert!(json.contains("\"raw\":{\"coins\":\"2 123\""));
    }

    #[test]
    fn stabilizer_requires_full_window_agreement_and_resets() {
        let mut stab = HudStabilizer::new(3);
        let a = reading(Some(2123), Some(43), Some(39));
        assert!(!stab.update(&a).coins);
        assert!(!stab.update(&a).coins);
        let agreed = stab.update(&a);
        assert!(agreed.all());
        assert!(agreed.to_json_compact().contains("\"capacity\":true"));

        // A changed value invalidates only that field immediately.
        let b = reading(Some(2124), Some(43), Some(39));
        let changed = stab.update(&b);
        assert!(!changed.coins);
        assert!(changed.diamonds);
        assert!(!changed.all());

        // Missing field is never agreed.
        let missing = reading(Some(2124), Some(43), None);
        assert!(!stab.update(&missing).level);

        stab.reset();
        assert!(!stab.update(&b).coins);
    }
}
