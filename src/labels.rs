//! Optional user-defined Criminal Profile event hash labels (`event_labels.ini`).
//!
//! Format (one mapping per line):
//! ```ini
//! # Comments start with # or ;
//! 0xCF74E262 = Civilian Killed
//! 48776DB2 = Witness Eliminated
//! ```

use std::collections::HashMap;
use std::fs;
use std::path::Path;

/// Maximum UTF-8 character count kept for any label so oversized lines cannot stretch the HUD card.
pub const MAX_LABEL_CHARS: usize = 36;

/// Parsed map of 32-bit event IDs to human-readable labels.
#[derive(Debug, Default, Clone)]
pub struct EventLabels {
    map: HashMap<u32, String>,
}

impl EventLabels {
    pub fn load_from_path(path: &Path) -> Self {
        let Ok(text) = fs::read_to_string(path) else {
            return Self::default();
        };
        Self::parse(&text)
    }

    pub fn parse(text: &str) -> Self {
        let mut map = HashMap::new();
        for raw_line in text.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            let Some((lhs, rhs)) = line.split_once('=') else {
                continue;
            };
            let key_str = lhs.trim();
            let hex = key_str
                .strip_prefix("0x")
                .or_else(|| key_str.strip_prefix("0X"))
                .unwrap_or(key_str);
            if hex.is_empty() || hex.len() > 8 {
                continue;
            }
            let Ok(id) = u32::from_str_radix(hex, 16) else {
                continue;
            };
            let value = sanitize_label(rhs);
            if !value.is_empty() {
                map.insert(id, value);
            }
        }
        Self { map }
    }

    pub fn get(&self, event_id: u32) -> Option<&str> {
        self.map.get(&event_id).map(String::as_str)
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

fn sanitize_label(raw: &str) -> String {
    let trimmed = raw.trim();
    let cleaned: String = trimmed
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    for (idx, ch) in collapsed.chars().enumerate() {
        if idx >= MAX_LABEL_CHARS {
            break;
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_with_and_without_prefix() {
        let src = r#"
            # comment line
            ; another comment
            0xCF74E262 = Civilian Killed
            0X48776db2=Witness Eliminated
            2EAA200A = Robbery Bonus
            not_hex = Ignored
            0x123456789 = Too Long
            0x11111111 =
            missing_equals
        "#;
        let labels = EventLabels::parse(src);
        assert_eq!(labels.len(), 3);
        assert_eq!(labels.get(0xCF74_E262), Some("Civilian Killed"));
        assert_eq!(labels.get(0x4877_6DB2), Some("Witness Eliminated"));
        assert_eq!(labels.get(0x2EAA_200A), Some("Robbery Bonus"));
        assert_eq!(labels.get(0x1111_1111), None);
    }

    #[test]
    fn sanitizes_control_chars_and_truncates() {
        let long = "0xABCDEF01 =   This\tlabel\x07has   way too many characters to fit neatly on a small HUD card  ";
        let labels = EventLabels::parse(long);
        let got = labels.get(0xABCD_EF01).expect("label parsed");
        assert!(got.chars().count() <= MAX_LABEL_CHARS);
        assert!(!got.contains('\t'));
        assert!(!got.contains('\x07'));
        assert!(got.starts_with("This label has way"));
    }

    #[test]
    fn later_duplicate_key_wins() {
        let labels = EventLabels::parse("0x00000010 = First\n0x00000010 = Second\n");
        assert_eq!(labels.get(0x10), Some("Second"));
    }
}
