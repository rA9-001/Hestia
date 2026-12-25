//! What is shown, independent of how it is measured or drawn.

/// One value per entry in [`ROWS`]; `None` when the system does not report it.
pub type Reading = [Option<u8>; ROWS.len()];

pub struct Row {
    pub label: &'static str,
    pub unit: &'static str,
    /// From this value on, the bar turns red.
    pub hot: u8,
}

/// A GPU at 100 % is doing its job, so only memory and temperature can run hot.
pub const ROWS: [Row; 3] = [
    Row {
        label: "RAM",
        unit: " %",
        hot: 90,
    },
    Row {
        label: "GPU",
        unit: " %",
        hot: u8::MAX,
    },
    Row {
        label: "Temp",
        unit: " °C",
        hot: 85,
    },
];

/// `part` of `whole` in percent, rounded and capped at 100.
pub fn percent(part: u64, whole: u64) -> u8 {
    if whole == 0 {
        return 0;
    }
    ((part.saturating_mul(100).saturating_add(whole / 2)) / whole).min(100) as u8
}

/// A short text on the stack. Holds UTF-16, which for the characters used here
/// is also Latin-1.
pub struct Text {
    units: [u16; 48],
    len: usize,
}

impl Text {
    pub const fn new() -> Self {
        Self {
            units: [0; 48],
            len: 0,
        }
    }

    pub fn push(&mut self, text: &str) {
        for unit in text.encode_utf16() {
            // The last unit stays zero, so the text is always terminated.
            if self.len + 1 < self.units.len() {
                self.units[self.len] = unit;
                self.len += 1;
            }
        }
    }

    pub fn push_value(&mut self, value: Option<u8>, unit: &str) {
        let Some(value) = value else {
            return self.push("-");
        };
        let digits = [
            b'0' + value / 100,
            b'0' + value / 10 % 10,
            b'0' + value % 10,
        ];
        let skip = if value >= 100 {
            0
        } else if value >= 10 {
            1
        } else {
            2
        };
        self.push(core::str::from_utf8(&digits[skip..]).unwrap_or("-"));
        self.push(unit);
    }

    pub fn units(&self) -> &[u16] {
        &self.units[..self.len]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(value: Option<u8>, unit: &str) -> String {
        let mut text = Text::new();
        text.push_value(value, unit);
        String::from_utf16(text.units()).unwrap()
    }

    #[test]
    fn percent_rounds_caps_and_survives_zero() {
        assert_eq!(percent(1, 3), 33);
        assert_eq!(percent(2, 3), 67);
        assert_eq!(percent(7, 5), 100);
        assert_eq!(percent(5, 0), 0);
        assert_eq!(percent(u64::MAX, u64::MAX), 1);
    }

    #[test]
    fn values_have_no_leading_zeros() {
        assert_eq!(shown(Some(0), " %"), "0 %");
        assert_eq!(shown(Some(7), " %"), "7 %");
        assert_eq!(shown(Some(40), " °C"), "40 °C");
        assert_eq!(shown(Some(100), " %"), "100 %");
        assert_eq!(shown(Some(205), " °C"), "205 °C");
        assert_eq!(shown(None, " %"), "-");
    }

    #[test]
    fn text_is_cut_off_and_stays_terminated() {
        let mut text = Text::new();
        text.push(&"x".repeat(100));
        assert_eq!(text.units().len(), 47);
        assert_eq!(text.units[47], 0);
    }
}
