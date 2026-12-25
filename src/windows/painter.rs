//! Draws the rows of the window.
//!
//! GDI can draw text but knows nothing of transparency. So it only draws the
//! shapes of the letters, white on black, into an image the size of one row.
//! That image is then turned into the finished row pixel by pixel and copied to
//! the window in one go, which also costs less than drawing there piece by piece.

use core::mem::{size_of, zeroed};
use core::ptr::null_mut;
use core::slice;

use windows_sys::Win32::Foundation::{COLORREF, RECT, SIZE};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DI_NORMAL, DrawIconEx, HICON, IDI_SHIELD, IMAGE_ICON, LR_SHARED, LoadImageW,
};
use windows_sys::w;

use super::look::{Look, Theme, rgb};
use crate::reading::{CELSIUS, HOT_TEMPERATURE, PERCENT, ROWS, Text, Values};

/// Readings in a curve, one per second.
const SAMPLES: usize = 60;
const BAR_HEIGHT: i32 = 4;
const CURVE_HEIGHT: i32 = 16;
const SHIELD_SIZE: i32 = 16;

/// `0xAARRGGBB`, with the colours already multiplied by the alpha.
type Pixel = u32;

const BLACK: Pixel = 0xff00_0000;
const WHITE: Pixel = 0xffff_ffff;
const HOT: Pixel = 0xffeb_4034;

/// Positions in pixels at 100 % scaling.
struct Layout {
    width: i32,
    margin_x: i32,
    margin_y: i32,
    row_height: i32,
    /// The bar or curve; without one, both are the same.
    bar_left: i32,
    bar_right: i32,
    /// Right edge of the load column; the temperature column follows.
    load_right: i32,
    font_size: i32,
    line_height: i32,
    font_weight: FONT_WEIGHT,
}

const WITH_BARS: Layout = Layout {
    width: 244,
    margin_x: 14,
    margin_y: 9,
    row_height: 22,
    bar_left: 50,
    bar_right: 134,
    load_right: 180,
    font_size: 13,
    line_height: 17,
    font_weight: FW_NORMAL,
};
const TEXT_ONLY: Layout = Layout {
    width: 200,
    margin_x: 8,
    margin_y: 5,
    row_height: 25,
    bar_left: 58,
    bar_right: 58,
    load_right: 118,
    font_size: 17,
    line_height: 23,
    font_weight: FW_SEMIBOLD,
};

/// What the temperature column shows.
#[derive(Clone, Copy, PartialEq)]
pub enum Column {
    Temperature,
    Shield,
    Dots,
}

/// The load of the last minute, newest last.
#[derive(Clone, Copy)]
pub struct Curve([u8; SAMPLES]);

/// In place of a load that was not measured.
const UNKNOWN: u8 = u8::MAX;

impl Curve {
    pub const fn new() -> Self {
        Self([UNKNOWN; SAMPLES])
    }

    pub fn push(&mut self, load: Option<u8>) {
        self.0.copy_within(1.., 0);
        self.0[SAMPLES - 1] = load.unwrap_or(UNKNOWN);
    }

    /// Height at `x` of `width`, in 1/256 of a percent.
    fn at(&self, x: i32, width: i32) -> Option<i32> {
        let position = x * (SAMPLES as i32 - 1) * 256 / width.max(1);
        let (index, part) = ((position >> 8) as usize, position & 0xff);
        let value = |index: usize| {
            let load = self.0[index.min(SAMPLES - 1)];
            (load != UNKNOWN).then_some(i32::from(load))
        };
        Some(value(index)? * (256 - part) + value(index + 1)? * part)
    }
}

struct Colors {
    background: Pixel,
    /// Around the letters, so that they can be read on whatever is behind them.
    outline: Pixel,
    /// How strong the outline is, out of 255.
    outlined: u32,
    label: Pixel,
    value: Pixel,
    accent: Pixel,
}

pub struct Painter {
    look: Look,
    dpi: i32,
    colors: Colors,
    dc: HDC,
    /// The pixels of the bitmap selected into `dc`, row by row.
    pixels: *mut Pixel,
    width: i32,
    height: i32,
    shield: HICON,
}

impl Painter {
    pub const fn new() -> Self {
        Self {
            look: Look::DEFAULT,
            dpi: 96,
            colors: Colors {
                background: 0,
                outline: 0,
                outlined: 0,
                label: 0,
                value: 0,
                accent: 0,
            },
            dc: null_mut(),
            pixels: null_mut(),
            width: 0,
            height: 0,
            shield: null_mut(),
        }
    }

    pub fn look(&self) -> Look {
        self.look
    }

    pub fn dpi(&self) -> u32 {
        self.dpi as u32
    }

    fn layout(&self) -> &'static Layout {
        match self.look.theme {
            Theme::Floating => &TEXT_ONLY,
            _ => &WITH_BARS,
        }
    }

    fn scale(&self, pixels: i32) -> i32 {
        (pixels * self.dpi * self.look.size as i32 + 4800) / 9600
    }

    /// Size of the whole window.
    pub fn size(&self) -> SIZE {
        let layout = self.layout();
        SIZE {
            cx: self.scale(layout.width),
            cy: self.scale(layout.row_height * ROWS.len() as i32 + 2 * layout.margin_y),
        }
    }

    fn row_rect(&self, row: usize) -> RECT {
        let layout = self.layout();
        let top = layout.margin_y + layout.row_height * row as i32;
        RECT {
            left: 0,
            top: self.scale(top),
            right: self.width,
            bottom: self.scale(top + layout.row_height),
        }
    }

    /// The temperature column of a row.
    pub fn temperature_rect(&self, row: usize) -> RECT {
        RECT {
            left: self.scale(self.layout().load_right),
            ..self.row_rect(row)
        }
    }

    pub fn set(&mut self, look: Look, dpi: u32) {
        self.look = look;
        self.dpi = dpi as i32;
        self.colors = colors(&look);
        // Loaded again in the new size when it is next drawn.
        self.shield = null_mut();

        let layout = self.layout();
        self.width = self.scale(layout.width);
        // Rounding can make some rows one pixel higher than others.
        self.height = self.scale(layout.row_height) + 1;
        // ClearType mixes colours at the edges of letters, which only works when
        // the background is known.
        let quality = if look.opacity == 100 && self.colors.outlined == 0 {
            CLEARTYPE_QUALITY
        } else {
            ANTIALIASED_QUALITY
        };
        unsafe {
            if self.dc.is_null() {
                self.dc = CreateCompatibleDC(null_mut());
                SetBkMode(self.dc, TRANSPARENT as i32);
                SetTextColor(self.dc, rgb(255, 255, 255));
            }

            let mut info: BITMAPINFO = zeroed();
            info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = self.width;
            // Negative means that the first row is the top one.
            info.bmiHeader.biHeight = -self.height;
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            let mut pixels = null_mut();
            let bitmap = CreateDIBSection(
                null_mut(),
                &info,
                DIB_RGB_COLORS,
                &mut pixels,
                null_mut(),
                0,
            );
            self.pixels = pixels.cast();
            DeleteObject(SelectObject(self.dc, bitmap));

            let font = CreateFontW(
                -self.scale(layout.font_size),
                0,
                0,
                0,
                layout.font_weight as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                quality as u32,
                DEFAULT_PITCH as u32,
                w!("Segoe UI"),
            );
            DeleteObject(SelectObject(self.dc, font));
        }
    }

    fn pixels(&mut self) -> &mut [Pixel] {
        if self.pixels.is_null() {
            return &mut [];
        }
        // SAFETY: `set` made the bitmap exactly this large, and GDI is done with
        // it, as everyone who draws text calls GdiFlush before coming here.
        unsafe { slice::from_raw_parts_mut(self.pixels, (self.width * self.height) as usize) }
    }

    /// Draws what is above the first and below the last row.
    pub fn draw_margins(&mut self, window: HDC) {
        let background = self.colors.background;
        self.pixels().fill(background);
        let (top, bottom) = (self.row_rect(0).top, self.row_rect(ROWS.len() - 1).bottom);
        self.copy(window, 0, top);
        self.copy(window, bottom, self.size().cy - bottom);
    }

    fn copy(&self, window: HDC, top: i32, height: i32) {
        unsafe { BitBlt(window, 0, top, self.width, height, self.dc, 0, 0, SRCCOPY) };
    }

    pub fn draw_row(
        &mut self,
        window: HDC,
        row: usize,
        values: Values,
        curve: &Curve,
        column: Column,
    ) {
        let layout = self.layout();
        let area = self.row_rect(row);
        let height = area.bottom - area.top;

        self.pixels().fill(0);
        let mut text = Text::new();
        text.push(ROWS[row].label);
        self.draw_text(layout.margin_x, TA_LEFT, height, &text);

        let mut text = Text::new();
        text.push_value(values.load, PERCENT);
        self.draw_text(layout.load_right, TA_RIGHT, height, &text);

        let mut text = Text::new();
        match column {
            Column::Temperature if ROWS[row].has_temperature => {
                text.push_value(values.temperature, CELSIUS)
            }
            Column::Dots => text.push("..."),
            _ => {}
        }
        self.draw_text(layout.width - layout.margin_x, TA_RIGHT, height, &text);
        unsafe { GdiFlush() };
        if self.colors.outlined > 0 {
            self.add_outline();
        }

        let hot = values
            .temperature
            .is_some_and(|degrees| degrees >= HOT_TEMPERATURE);
        let temperature = if hot { HOT } else { self.colors.value };
        self.blend_text(temperature);
        if self.look.theme == Theme::History {
            self.draw_curve(curve, height);
        } else {
            self.draw_bar(values.load.unwrap_or(0), ROWS[row].hot_load, height);
        }
        if column == Column::Shield {
            self.draw_shield(height);
        }
        self.copy(window, area.top, height);
    }

    /// Draws the shapes of the letters: how much of a pixel they cover is its
    /// brightness.
    fn draw_text(&self, x: i32, align: TEXT_ALIGN_OPTIONS, height: i32, text: &Text) {
        let units = text.units();
        let (x, y) = (
            self.scale(x),
            (height - self.scale(self.layout().line_height)) / 2,
        );
        unsafe {
            SetTextAlign(self.dc, align);
            TextOutW(self.dc, x, y, units.as_ptr(), units.len() as i32);
        }
    }

    /// Adds an outline in the red part of the image: the letters, but wider.
    /// Drawing them in all directions with GDI would take many times as long.
    fn add_outline(&mut self) {
        let reach = self.scale(1).max(1);
        let width = self.width;
        let pixels = self.pixels();
        for index in 0..pixels.len() {
            let letter = pixels[index] & 0xff00;
            if letter == 0 {
                continue;
            }
            for y in -reach..=reach {
                for x in -reach..=reach {
                    let near = index as i32 + y * width + x;
                    if let Some(pixel) = pixels.get_mut(near as usize)
                        && *pixel & 0xff_0000 < letter << 8
                    {
                        *pixel = *pixel & 0xffff | letter << 8;
                    }
                }
            }
        }
    }

    /// Turns the shapes of the letters into coloured text on the background.
    fn blend_text(&mut self, temperature: Pixel) {
        let layout = self.layout();
        let label_end = self.scale(layout.bar_left);
        let load_end = self.scale(layout.load_right);
        let Colors {
            background,
            outline,
            outlined,
            label,
            value,
            ..
        } = self.colors;
        let width = self.width as usize;
        for line in self.pixels().chunks_exact_mut(width) {
            for (x, pixel) in (0..).zip(line) {
                let shape = *pixel;
                *pixel = background;
                if shape == 0 {
                    continue;
                }
                let color = match x {
                    _ if x < label_end => label,
                    _ if x < load_end => value,
                    _ => temperature,
                };
                let letters = shape >> 8 & 0xff;
                *pixel = if outlined > 0 {
                    let around = (shape >> 16 & 0xff) * outlined / 255;
                    mix(mix(background, outline, all(around)), color, all(letters))
                } else {
                    // ClearType covers red, green and blue differently.
                    mix(background, color, shape | letters << 24)
                };
            }
        }
    }

    fn draw_bar(&mut self, load: u8, hot_load: u8, height: i32) {
        let layout = self.layout();
        let (left, right) = (self.scale(layout.bar_left), self.scale(layout.bar_right));
        let split = left + (right - left) * i32::from(load.min(100)) / 100;
        let bar_height = self.scale(BAR_HEIGHT);
        let top = (height - bar_height) / 2 + self.scale(1);
        let filled = if load >= hot_load {
            HOT
        } else {
            self.colors.accent
        };
        let track = self.colors.value;
        let width = self.width;
        let pixels = self.pixels();
        for y in top..top + bar_height {
            for x in left..right {
                if let Some(pixel) = pixels.get_mut((y * width + x) as usize) {
                    *pixel = if x < split {
                        filled
                    } else {
                        mix(*pixel, track, all(TRACK))
                    };
                }
            }
        }
    }

    fn draw_curve(&mut self, curve: &Curve, height: i32) {
        let layout = self.layout();
        let (left, right) = (self.scale(layout.bar_left), self.scale(layout.bar_right));
        let curve_height = self.scale(CURVE_HEIGHT);
        let top = (height - curve_height) / 2;
        // Vertical positions are in 1/256 of a pixel, from the top of the curve.
        let half_line = self.scale(3).max(3) * 256 / 4;
        let room = curve_height * 256 - 2 * half_line;
        let y_at = |x: i32| {
            let load = curve.at(x, right - left)?;
            Some(half_line + room - room / 100 * load / 256)
        };
        let accent = self.colors.accent;
        let width = self.width;
        let pixels = self.pixels();
        for x in 0..right - left {
            let (Some(from), Some(to)) = (y_at(x), y_at(x + 1)) else {
                continue;
            };
            let line = (from.min(to) - half_line, from.max(to) + half_line);
            let area = ((from + to) / 2, curve_height * 256);
            for y in 0..curve_height {
                // How much of this pixel lies between two positions, up to 255.
                let covered = |(start, end): (i32, i32)| {
                    (end.min((y + 1) * 256) - start.max(y * 256)).clamp(0, 255) as u32
                };
                let index = (top + y) * width + left + x;
                if let Some(pixel) = pixels.get_mut(index as usize) {
                    *pixel = mix(*pixel, accent, all(covered(line).max(covered(area) / 4)));
                }
            }
        }
    }

    fn draw_shield(&mut self, height: i32) {
        let layout = self.layout();
        let size = self.scale(SHIELD_SIZE);
        let x = self.scale(layout.width - layout.margin_x) - size;
        let y = (height - size) / 2;
        unsafe {
            if self.shield.is_null() {
                // SHGetStockIconInfo would do the same for almost 2 MB of memory.
                let flags = LR_SHARED;
                self.shield = LoadImageW(null_mut(), IDI_SHIELD, IMAGE_ICON, size, size, flags);
            }
            let (dc, shield) = (self.dc, self.shield);
            DrawIconEx(dc, x, y, shield, size, size, 0, null_mut(), DI_NORMAL);
        }
    }
}

/// How strong the unfilled part of a bar is, out of 255.
const TRACK: u32 = 36;

fn colors(look: &Look) -> Colors {
    let solid = opaque(look.background);
    let [blue, green, red, _] = solid.to_le_bytes().map(u32::from);
    let (value, outline) = if red * 3 + green * 6 + blue < 1400 {
        (opaque(rgb(240, 234, 228)), BLACK)
    } else {
        (opaque(rgb(36, 31, 27)), WHITE)
    };
    let accent = opaque(look.accent);
    let label = if look.theme == Theme::Floating {
        accent
    } else {
        // Labels step back, but less so the more there is to see behind them.
        mix(solid, value, all(160 + (100 - look.opacity) * 9 / 10))
    };
    // The less background there is, the more the letters need an outline.
    let see_through = ((100 - look.opacity) * 3).min(255);
    let (surface, outlined) = match look.theme {
        Theme::Glass => (mix(solid, WHITE, all(100)), see_through),
        Theme::Floating => (solid, 255),
        _ => (solid, see_through),
    };
    Colors {
        background: mix(0, surface, all(look.opacity * 255 / 100)),
        outline,
        outlined,
        label,
        value,
        accent,
    }
}

fn opaque(color: COLORREF) -> Pixel {
    let [red, green, blue, _] = color.to_le_bytes();
    Pixel::from_le_bytes([blue, green, red, 0xff])
}

/// The same coverage for red, green, blue and alpha.
fn all(coverage: u32) -> u32 {
    coverage * 0x0101_0101
}

/// Puts `above` over `below` where it covers it, separately for each of the
/// four parts of a pixel. 255 means covered completely.
fn mix(below: Pixel, above: Pixel, coverage: u32) -> Pixel {
    if coverage == 0 {
        return below;
    }
    let mut mixed = 0;
    for shift in [0, 8, 16, 24] {
        let part = |pixel: u32| pixel >> shift & 0xff;
        let covered = part(coverage);
        let sum = part(below) * (255 - covered) + part(above) * covered;
        mixed |= ((sum + 127) / 255) << shift;
    }
    mixed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixing_keeps_both_ends_and_the_middle() {
        assert_eq!(mix(0x1234_5678, 0xffab_cdef, 0), 0x1234_5678);
        assert_eq!(mix(0x1234_5678, 0xffab_cdef, all(255)), 0xffab_cdef);
        assert_eq!(mix(0, 0xffff_ffff, all(51)), 0x3333_3333);
        // Each part on its own, as ClearType needs it.
        assert_eq!(mix(BLACK, 0xffff_ffff, 0xff00_ff00), 0xff00_ff00);
    }

    #[test]
    fn a_transparent_background_has_no_colour_left() {
        let look = Look::DEFAULT.with_theme(Theme::Floating);
        assert_eq!(colors(&look).background, 0);
        assert_eq!(colors(&Look::DEFAULT).background, 0xff18_1513);
    }

    #[test]
    fn text_is_dark_on_a_light_background() {
        let look = Look {
            background: rgb(255, 255, 255),
            ..Look::DEFAULT
        };
        assert_eq!(colors(&look).value, 0xff24_1f1b);
    }

    #[test]
    fn a_curve_moves_left_and_connects_its_points() {
        let mut curve = Curve::new();
        assert_eq!(curve.at(59, 59), None);
        curve.push(Some(100));
        assert_eq!(curve.at(59, 59), Some(100 * 256));
        assert_eq!(curve.at(58, 59), None);
        curve.push(Some(50));
        assert_eq!(curve.at(58, 59), Some(100 * 256));
        assert_eq!(curve.at(117, 118), Some(75 * 256));
    }

    #[test]
    fn sizes_follow_display_and_look() {
        let mut painter = Painter::new();
        assert_eq!((painter.size().cx, painter.size().cy), (244, 84));
        painter.dpi = 144;
        painter.look.size = 200;
        assert_eq!((painter.size().cx, painter.size().cy), (732, 252));
    }
}
