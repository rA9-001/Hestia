//! What is shown, independent of how it is measured or drawn.

/// One entry per row of the window, in the order of [`ROWS`].
pub type Reading = [Values; ROWS.len()];

/// `None` when the system does not report a value.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Values {
    /// In percent.
    pub load: Option<u8>,
    /// In degrees Celsius.
    pub temperature: Option<u8>,
}

pub struct Row {
    pub label: &'static str,
    pub has_temperature: bool,
    /// From this load on, the bar turns red.
    pub hot_load: u8,
}

/// A processor at 100 % is doing its job, so only full memory is worth a warning.
pub const ROWS: [Row; 3] = [
    Row {
        label: "CPU",
        has_temperature: true,
        hot_load: u8::MAX,
    },
    Row {
        label: "GPU",
        has_temperature: true,
        hot_load: u8::MAX,
    },
    Row {
        label: "RAM",
        has_temperature: false,
        hot_load: 90,
    },
];

/// From this temperature on, the number turns red.
pub const HOT_TEMPERATURE: u8 = 85;

pub const PERCENT: &str = " %";
pub const CELSIUS: &str = " °C";

/// Turns two counters that only ever grow into the load between two readings.
#[derive(Clone, Copy)]
pub struct Counter {
    busy: u64,
    total: u64,
}

impl Counter {
    pub const fn new() -> Self {
        Self { busy: 0, total: 0 }
    }

    /// Whether there was ever anything to count.
    #[cfg(windows)]
    pub fn moved(&self) -> bool {
        self.busy != 0
    }

    /// Returns the load since the previous call.
    pub fn update(&mut self, busy: u64, total: u64) -> u8 {
        let load = percent(
            busy.saturating_sub(self.busy),
            total.saturating_sub(self.total),
        );
        *self = Self { busy, total };
        load
    }
}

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
    fn counter_reports_only_the_time_since_the_last_update() {
        let mut counter = Counter::new();
        counter.update(500, 1000);
        assert_eq!(counter.update(525, 1100), 25);
        assert_eq!(counter.update(525, 1200), 0);
        // A counter that went backwards must not turn into a huge load.
        assert_eq!(counter.update(0, 1300), 0);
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
