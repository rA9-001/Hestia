//! Digits and letters that Hestia draws itself instead of taking them from a font.

/// Every glyph is a square of this many blocks, some leave the right side empty.
pub const SIZE: i32 = 7;

/// One number per line, with the leftmost block in the highest of seven bits.
type Glyph = [u8; SIZE as usize];

#[rustfmt::skip]
const GLYPHS: [(char, Glyph); 21] = [
    ('0', [0b0111110, 0b1100011, 0b1100011, 0b1100011, 0b1100011, 0b1100011, 0b0111110]),
    ('1', [0b0001100, 0b0011100, 0b0111100, 0b0001100, 0b0001100, 0b0001100, 0b0111111]),
    ('2', [0b0111110, 0b1100011, 0b0000011, 0b0011110, 0b0111000, 0b1100000, 0b1111111]),
    ('3', [0b0111110, 0b1100011, 0b0000011, 0b0011110, 0b0000011, 0b1100011, 0b0111110]),
    ('4', [0b0000110, 0b0001110, 0b0011110, 0b0110110, 0b1111111, 0b0000110, 0b0000110]),
    ('5', [0b1111111, 0b1100000, 0b1111110, 0b0000011, 0b0000011, 0b1100011, 0b0111110]),
    ('6', [0b0111110, 0b1100000, 0b1100000, 0b1111110, 0b1100011, 0b1100011, 0b0111110]),
    ('7', [0b1111111, 0b1100011, 0b0000110, 0b0001100, 0b0011000, 0b0011000, 0b0011000]),
    ('8', [0b0111110, 0b1100011, 0b1100011, 0b0111110, 0b1100011, 0b1100011, 0b0111110]),
    ('9', [0b0111110, 0b1100011, 0b1100011, 0b0111111, 0b0000011, 0b0000011, 0b0111110]),
    ('%', [0b1100011, 0b1100110, 0b0001100, 0b0011000, 0b0110000, 0b1100011, 0b1000011]),
    ('°', [0b0110000, 0b1001000, 0b1001000, 0b0110000, 0b0000000, 0b0000000, 0b0000000]),
    ('-', [0b0000000, 0b0000000, 0b0000000, 0b1111110, 0b0000000, 0b0000000, 0b0000000]),
    ('.', [0b0000000, 0b0000000, 0b0000000, 0b0000000, 0b0000000, 0b1100000, 0b1100000]),
    ('A', [0b0011100, 0b0110110, 0b1100011, 0b1100011, 0b1111111, 0b1100011, 0b1100011]),
    ('C', [0b0111110, 0b1100011, 0b1100000, 0b1100000, 0b1100000, 0b1100011, 0b0111110]),
    ('G', [0b0111110, 0b1100000, 0b1100000, 0b1100111, 0b1100011, 0b1100011, 0b0111110]),
    ('M', [0b1100011, 0b1110111, 0b1111111, 0b1101011, 0b1100011, 0b1100011, 0b1100011]),
    ('P', [0b1111110, 0b1100011, 0b1100011, 0b1111110, 0b1100000, 0b1100000, 0b1100000]),
    ('R', [0b1111110, 0b1100011, 0b1100011, 0b1111110, 0b1101100, 0b1100110, 0b1100011]),
    ('U', [0b1100011, 0b1100011, 0b1100011, 0b1100011, 0b1100011, 0b1100011, 0b0111110]),
];

/// The glyph for a UTF-16 unit. There is none for a space, as the glyphs are
/// wide enough to do without.
pub fn glyph(unit: u16) -> Option<&'static Glyph> {
    let found = GLYPHS.iter().find(|(name, _)| *name as u32 == unit.into());
    found.map(|(_, glyph)| glyph)
}

/// How many blocks a glyph takes up, with the empty one that follows it.
pub fn advance(glyph: &Glyph) -> i32 {
    let used = glyph.iter().fold(0, |used, line| used | line);
    SIZE + 1 - used.trailing_zeros() as i32
}

/// Which of its seven segments a digital display lights up for a digit: from
/// the lowest bit on top, clockwise around and the middle last.
pub const SEGMENTS: [u8; 10] = [0x3f, 0x06, 0x5b, 0x4f, 0x66, 0x6d, 0x7d, 0x07, 0x7f, 0x6f];
/// Only the middle one, for a value that is not known.
pub const DASH: u8 = 0x40;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reading::{CELSIUS, PERCENT, ROWS};

    #[test]
    fn there_is_a_glyph_for_everything_shown() {
        let labels = ROWS.iter().flat_map(|row| row.label.encode_utf16());
        let others = "0123456789-.".encode_utf16();
        let units = PERCENT.encode_utf16().chain(CELSIUS.encode_utf16());
        for unit in labels.chain(others).chain(units) {
            assert!(glyph(unit).is_some() || unit == b' '.into(), "{unit}");
        }
    }

    #[test]
    fn narrow_glyphs_take_less_room() {
        let advance = |name: char| advance(glyph(name as u16).unwrap());
        assert_eq!((advance('8'), advance('1')), (8, 8));
        assert_eq!((advance('°'), advance('.')), (5, 3));
    }
}
