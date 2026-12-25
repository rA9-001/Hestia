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
use windows_sys::core::PCWSTR;
use windows_sys::w;

use super::glyphs;
use super::look::{Look, Theme, rgb};
use crate::reading::{CELSIUS, HOT_TEMPERATURE, PERCENT, ROWS, Text, Values};

/// Readings in a curve, one per second.
const SAMPLES: usize = 60;
const BAR_HEIGHT: i32 = 4;
const CURVE_HEIGHT: i32 = 16;
const SHIELD_SIZE: i32 = 16;
/// Side of one block in the glyphs.
const BLOCK: i32 = 2;
/// Room for the unit behind the digits of a digital display.
const UNIT_WIDTH: i32 = 16;
/// Distance of the frame to the edges of the window, on top for its title.
const FRAME: i32 = 6;
const FRAME_TOP: i32 = 9;

/// `0xAARRGGBB`, with the colours already multiplied by the alpha.
type Pixel = u32;

const BLACK: Pixel = 0xff00_0000;
const WHITE: Pixel = 0xffff_ffff;
const HOT: Pixel = 0xffeb_4034;

/// How numbers are drawn.
#[derive(PartialEq)]
enum Digits {
    Font,
    Blocks,
    Segments,
}

/// What shows the load beside the number.
enum Meter {
    Bar,
    Curve,
    /// Blocks in a row, each this wide and high and this far from the next.
    Blocks {
        width: i32,
        height: i32,
        pitch: i32,
    },
    /// A curve of dots.
    Dots,
}

/// Positions in pixels at 100 % scaling.
struct Layout {
    width: i32,
    margin_x: i32,
    margin_top: i32,
    margin_bottom: i32,
    row_height: i32,
    /// The meter; without one, both are the same.
    bar_left: i32,
    bar_right: i32,
    /// Right edge of the load column; the temperature column follows.
    load_right: i32,
    font: PCWSTR,
    font_size: i32,
    line_height: i32,
    font_weight: FONT_WEIGHT,
    digits: Digits,
    meter: Meter,
    /// Whether there is a frame with a title around the rows.
    framed: bool,
}

const EMBER: Layout = Layout {
    width: 244,
    margin_x: 14,
    margin_top: 9,
    margin_bottom: 9,
    row_height: 22,
    bar_left: 50,
    bar_right: 134,
    load_right: 180,
    font: w!("Segoe UI"),
    font_size: 13,
    line_height: 17,
    font_weight: FW_NORMAL,
    digits: Digits::Font,
    meter: Meter::Bar,
    framed: false,
};
const HISTORY: Layout = Layout {
    meter: Meter::Curve,
    ..EMBER
};
const FLOATING: Layout = Layout {
    width: 200,
    margin_x: 8,
    margin_top: 5,
    margin_bottom: 5,
    row_height: 25,
    bar_left: 58,
    bar_right: 58,
    load_right: 118,
    font_size: 17,
    line_height: 23,
    font_weight: FW_SEMIBOLD,
    ..EMBER
};
const PIXEL: Layout = Layout {
    width: 316,
    row_height: 24,
    bar_left: 72,
    bar_right: 144,
    load_right: 218,
    digits: Digits::Blocks,
    meter: Meter::Blocks {
        width: 6,
        height: 14,
        pitch: 8,
    },
    ..EMBER
};
const DIGITAL: Layout = Layout {
    width: 266,
    margin_top: 8,
    margin_bottom: 8,
    row_height: 26,
    bar_left: 52,
    bar_right: 124,
    load_right: 191,
    font_size: 11,
    line_height: 15,
    font_weight: FW_SEMIBOLD,
    digits: Digits::Segments,
    meter: Meter::Blocks {
        width: 3,
        height: 13,
        pitch: 4,
    },
    ..EMBER
};
const TERMINAL: Layout = Layout {
    width: 262,
    margin_x: 15,
    margin_top: 17,
    margin_bottom: 11,
    row_height: 19,
    bar_left: 49,
    bar_right: 133,
    load_right: 178,
    font: w!("Consolas"),
    font_size: 14,
    line_height: 16,
    meter: Meter::Dots,
    framed: true,
    ..EMBER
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
    /// Whether it is a shadow to the lower right instead.
    shadow: bool,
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
                shadow: false,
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
            Theme::Ember | Theme::Glass => &EMBER,
            Theme::Floating => &FLOATING,
            Theme::History => &HISTORY,
            Theme::Pixel => &PIXEL,
            Theme::Digital => &DIGITAL,
            Theme::Terminal => &TERMINAL,
        }
    }

    /// Whether every row changes with every reading.
    pub fn moves(&self) -> bool {
        matches!(self.layout().meter, Meter::Curve | Meter::Dots)
    }

    fn scale(&self, pixels: i32) -> i32 {
        (pixels * self.dpi * self.look.size as i32 + 4800) / 9600
    }

    /// Size of the whole window.
    pub fn size(&self) -> SIZE {
        let layout = self.layout();
        let rows = layout.row_height * ROWS.len() as i32;
        SIZE {
            cx: self.scale(layout.width),
            cy: self.scale(layout.margin_top + rows + layout.margin_bottom),
        }
    }

    fn row_rect(&self, row: usize) -> RECT {
        let layout = self.layout();
        let top = layout.margin_top + layout.row_height * row as i32;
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
                layout.font,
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
        let (top, bottom) = (self.row_rect(0).top, self.row_rect(ROWS.len() - 1).bottom);
        let bottom_height = self.size().cy - bottom;
        let (framed, background) = (self.layout().framed, self.colors.background);
        self.pixels().fill(0);
        if framed {
            let mut title = Text::new();
            title.push(TITLE);
            let center = 2 * self.scale(FRAME_TOP) + 1;
            self.draw_text(TITLE_LEFT, TA_LEFT, center, &title);
        }
        self.blend_text(&[(self.width, self.colors.accent)]);
        if framed {
            self.draw_frame(0, top);
        }
        self.copy(window, 0, top);

        self.pixels().fill(background);
        if framed {
            self.draw_frame(bottom, bottom_height);
        }
        self.copy(window, bottom, bottom_height);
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
        let has_temperature = column == Column::Temperature && ROWS[row].has_temperature;
        let (load_right, right) = (layout.load_right, layout.width - layout.margin_x);
        let segments = layout.digits == Digits::Segments;

        self.pixels().fill(0);
        let mut text = Text::new();
        text.push(ROWS[row].label);
        self.draw_text(layout.margin_x, TA_LEFT, height, &text);

        let mut text = Text::new();
        if segments {
            text.push("%");
        } else {
            text.push_value(values.load, PERCENT);
        }
        self.draw_text(load_right, TA_RIGHT, height, &text);

        let mut text = Text::new();
        if column == Column::Dots {
            text.push("...");
        } else if has_temperature && segments {
            text.push("°C");
        } else if has_temperature {
            text.push_value(values.temperature, CELSIUS);
        }
        self.draw_text(right, TA_RIGHT, height, &text);

        if segments {
            unsafe { GdiFlush() };
            self.draw_segments(load_right - UNIT_WIDTH, values.load, 3, height);
            if has_temperature {
                self.draw_segments(right - UNIT_WIDTH, values.temperature, 2, height);
            }
        }

        let Colors {
            label,
            value,
            accent,
            ..
        } = self.colors;
        let hot = values
            .temperature
            .is_some_and(|degrees| degrees >= HOT_TEMPERATURE);
        let normal = if segments { accent } else { value };
        let temperature = if hot { HOT } else { normal };
        let columns = [
            (self.scale(layout.bar_left), label),
            (self.scale(load_right - UNIT_WIDTH), normal),
            // The units of a digital display are printed beside it.
            (
                self.scale(load_right),
                if segments { label } else { normal },
            ),
            (self.scale(right - UNIT_WIDTH), temperature),
            (self.width, if segments { label } else { temperature }),
        ];
        self.blend_text(&columns);

        let load = values.load.unwrap_or(0);
        let hot = load >= ROWS[row].hot_load;
        match layout.meter {
            Meter::Bar => self.draw_bar(load, hot, height),
            Meter::Curve => self.draw_curve(curve, height),
            Meter::Blocks {
                width,
                height: block_height,
                pitch,
            } => self.draw_blocks(load, hot, height, (width, block_height, pitch)),
            Meter::Dots => self.draw_dots(curve, height),
        }
        if layout.framed {
            self.draw_frame(area.top, height);
        }
        if column == Column::Shield {
            self.draw_shield(height);
        }
        self.copy(window, area.top, height);
    }

    /// Draws the shapes of the letters: how much of a pixel they cover is its
    /// brightness.
    fn draw_text(&mut self, x: i32, align: TEXT_ALIGN_OPTIONS, height: i32, text: &Text) {
        let layout = self.layout();
        let units = text.units();
        let x = self.scale(x);
        if layout.digits == Digits::Blocks {
            return self.draw_glyphs(x, align, height, units);
        }
        let y = (height - self.scale(layout.line_height)) / 2;
        unsafe {
            SetTextAlign(self.dc, align);
            TextOutW(self.dc, x, y, units.as_ptr(), units.len() as i32);
        }
    }

    /// The same with the glyphs that are made of blocks.
    fn draw_glyphs(&mut self, x: i32, align: TEXT_ALIGN_OPTIONS, height: i32, units: &[u16]) {
        // From here on in 1/256 of a pixel, so that any size looks even.
        let block = BLOCK * self.dpi * self.look.size as i32 * 256 / 9600;
        let glyphs = units.iter().filter_map(|&unit| glyphs::glyph(unit));
        let mut left = x * 256;
        if align == TA_RIGHT {
            let blocks: i32 = glyphs.clone().map(glyphs::advance).sum();
            left -= (blocks - 1) * block;
        }
        left &= !0xff;
        let top = ((height * 256 - glyphs::SIZE * block) / 2) & !0xff;
        for glyph in glyphs {
            for (y, line) in (0..).zip(glyph) {
                for x in (0..glyphs::SIZE).filter(|x| line << x & 0x40 != 0) {
                    let (x, y) = (left + x * block, top + y * block);
                    self.add_shape((x, y, x + block, y + block), 0x100);
                }
            }
            left += glyphs::advance(glyph) * block;
        }
    }

    /// Draws a number with seven segments per digit. Those of the first
    /// `places` digits from the right glow a little even when they are off.
    fn draw_segments(&mut self, right: i32, value: Option<u8>, places: i32, height: i32) {
        let [width, digit_height, thick, gap] = [11, 19, 3, 1].map(|pixels| self.scale(pixels));
        let pitch = self.scale(15);
        let top = (height - digit_height) / 2;
        let middle = (digit_height - thick) / 2;
        let half = (thick - gap) / 2;
        let (upper, lower) = (
            (gap, middle + half),
            (middle + thick - half, digit_height - gap),
        );
        let (near, far) = ((0, thick), (width - thick, width));
        let between = (thick, width - thick);
        let shapes = [
            (between, (0, thick)),
            (far, upper),
            (far, lower),
            (between, (digit_height - thick, digit_height)),
            (near, lower),
            (near, upper),
            (between, (middle, middle + thick)),
        ];

        let mut left = self.scale(right) - width;
        let mut rest = value;
        for place in 0..3 {
            let lit = match rest {
                Some(0) if place > 0 => 0,
                Some(number) => glyphs::SEGMENTS[usize::from(number % 10)],
                None if place == 0 => glyphs::DASH,
                None => 0,
            };
            rest = rest.map(|number| number / 10);
            for (segment, (x, y)) in shapes.into_iter().enumerate() {
                let strength = match lit >> segment & 1 {
                    1 => 0x100,
                    _ if place < places => UNLIT,
                    _ => continue,
                };
                let area = (left + x.0, top + y.0, left + x.1, top + y.1);
                let (x0, y0, x1, y1) = area;
                self.add_shape((x0 << 8, y0 << 8, x1 << 8, y1 << 8), strength);
            }
            left -= pitch;
        }
    }

    /// Adds a rectangle to the shapes. Its edges (left, top, right, bottom) are
    /// in 1/256 of a pixel, and a strength of 256 is solid.
    fn add_shape(&mut self, (left, top, right, bottom): (i32, i32, i32, i32), strength: i32) {
        let width = self.width;
        let pixels = self.pixels();
        for y in top >> 8..(bottom + 0xff) >> 8 {
            for x in left >> 8..(right + 0xff) >> 8 {
                let covered = (overlap(x, left, right) * overlap(y, top, bottom)) >> 8;
                if let Some(pixel) = pixels.get_mut((y * width + x) as usize) {
                    let shape = (*pixel & 0xff) + ((covered * strength) >> 8) as u32;
                    *pixel = shape.min(0xff) * 0x01_0101;
                }
            }
        }
    }

    /// Adds an outline in the red part of the image: the letters, but wider.
    /// Drawing them in all directions with GDI would take many times as long.
    fn add_outline(&mut self) {
        let steps = if self.colors.shadow {
            let block = self.scale(BLOCK);
            block..=block
        } else {
            let reach = self.scale(1).max(1);
            -reach..=reach
        };
        let width = self.width;
        let pixels = self.pixels();
        for index in 0..pixels.len() {
            let letter = pixels[index] & 0xff00;
            if letter == 0 {
                continue;
            }
            for y in steps.clone() {
                for x in steps.clone() {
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
    /// `columns` are the colours from left to right with where they end.
    fn blend_text(&mut self, columns: &[(i32, Pixel)]) {
        unsafe { GdiFlush() };
        if self.colors.outlined > 0 {
            self.add_outline();
        }
        let Colors {
            background,
            outline,
            outlined,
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
                let column = columns.iter().find(|&&(end, _)| x < end);
                let color = column.map_or(value, |&(_, color)| color);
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

    /// Puts a colour over a rectangle (left, top, right, bottom).
    fn fill(&mut self, (left, top, right, bottom): (i32, i32, i32, i32), color: Pixel, by: u32) {
        let width = self.width;
        let pixels = self.pixels();
        for y in top..bottom {
            for x in left..right {
                if let Some(pixel) = pixels.get_mut((y * width + x) as usize) {
                    *pixel = mix(*pixel, color, all(by));
                }
            }
        }
    }

    /// The colour of a block or dot at this height: the tip is red, as on the
    /// level meter of an amplifier.
    fn level(&self, percent: i32) -> Pixel {
        if percent > 80 {
            HOT
        } else {
            self.colors.accent
        }
    }

    fn draw_bar(&mut self, load: u8, hot: bool, height: i32) {
        let layout = self.layout();
        let (left, right) = (self.scale(layout.bar_left), self.scale(layout.bar_right));
        let split = left + (right - left) * i32::from(load.min(100)) / 100;
        let top = (height - self.scale(BAR_HEIGHT)) / 2 + self.scale(1);
        let bottom = top + self.scale(BAR_HEIGHT);
        let color = if hot { HOT } else { self.colors.accent };
        self.fill((left, top, split, bottom), color, 255);
        self.fill((split, top, right, bottom), self.colors.value, TRACK);
    }

    fn draw_blocks(&mut self, load: u8, hot: bool, height: i32, block: (i32, i32, i32)) {
        let layout = self.layout();
        let (left, right) = (self.scale(layout.bar_left), self.scale(layout.bar_right));
        let (width, pitch) = (self.scale(block.0), self.scale(block.2).max(2));
        let top = (height - self.scale(block.1)) / 2;
        let bottom = top + self.scale(block.1);
        let count = (right - left) / pitch;
        let lit = (count * i32::from(load) + 50) / 100;
        for index in 0..count {
            let x = left + index * pitch;
            let (color, by) = match index {
                _ if index >= lit => (self.colors.value, TRACK),
                _ if hot => (HOT, 255),
                _ => (self.level((index + 1) * 100 / count), 255),
            };
            self.fill((x, top, x + width, bottom), color, by);
        }
    }

    /// One column of dots per second.
    fn draw_dots(&mut self, curve: &Curve, height: i32) {
        let layout = self.layout();
        let (left, right) = (self.scale(layout.bar_left), self.scale(layout.bar_right));
        let pitch = self.scale(3).max(2);
        let size = pitch - self.scale(1).max(1);
        let lines = self.scale(CURVE_HEIGHT) / pitch;
        let bottom = (height + lines * pitch) / 2;
        let columns = (right - left) / pitch;
        for (column, load) in (0..columns).rev().zip(curve.0.iter().rev()) {
            let lit = match *load {
                UNKNOWN => 0,
                load => ((lines * i32::from(load) + 50) / 100).max(1),
            };
            for line in 0..lines {
                let (x, y) = (left + column * pitch, bottom - (line + 1) * pitch);
                let (color, by) = if line < lit {
                    (self.level((line + 1) * 100 / lines), 255)
                } else {
                    (self.colors.value, TRACK * 2 / 3)
                };
                self.fill((x, y, x + size, y + size), color, by);
            }
        }
    }

    /// Draws what of the frame lies in the `height` lines of the window from
    /// `top` on, with a gap for the title.
    fn draw_frame(&mut self, top: i32, height: i32) {
        let size = self.size();
        // In 1/16 of a pixel. The line runs along the edges of a box that is
        // given by its centre and half of its size.
        let fine = |pixels: i32| self.scale(pixels) * 16;
        let (radius, half_line) = (fine(5), fine(1).max(16) / 2);
        let edges = (fine(FRAME), size.cx * 16 - fine(FRAME));
        let lines = (fine(FRAME_TOP), size.cy * 16 - fine(FRAME));
        let distance = |at: i32, (start, end): (i32, i32)| {
            (at * 16 + 8 - (start + end) / 2).abs() - (end - start) / 2 + half_line + radius
        };
        let title = self.scale(TITLE_LEFT - 5)..self.scale(TITLE_RIGHT + 5);
        let (width, color) = (self.width, self.colors.value);
        let pixels = self.pixels();
        for y in 0..height {
            let from_top = distance(top + y, lines);
            for x in 0..width {
                let from_side = distance(x, edges);
                let from_line = match (from_side, from_top) {
                    // Far inside, where most pixels are.
                    (..0, ..0) => continue,
                    (0.., 0..) => (from_side * from_side + from_top * from_top).isqrt(),
                    _ => from_side.max(from_top),
                } - radius;
                let covered = (half_line + 8 - from_line.abs()).clamp(0, 16) as u32;
                if top == 0 && title.contains(&x) {
                    continue;
                }
                if let Some(pixel) = pixels.get_mut((y * width + x) as usize) {
                    *pixel = mix(*pixel, color, all(covered * 6));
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
                let covered = |(start, end)| overlap(y, start, end).min(255) as u32;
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

/// How strong the unfilled part of a meter is, out of 255.
const TRACK: u32 = 36;
/// How strong segments are that are off, out of 256.
const UNLIT: i32 = 26;

const TITLE: &str = "hestia";
const TITLE_LEFT: i32 = 22;
const TITLE_RIGHT: i32 = 68;

fn colors(look: &Look) -> Colors {
    let solid = opaque(look.background);
    let [blue, green, red, _] = solid.to_le_bytes().map(u32::from);
    let (value, outline) = if red * 3 + green * 6 + blue < 1400 {
        (opaque(rgb(240, 234, 228)), BLACK)
    } else {
        (opaque(rgb(36, 31, 27)), WHITE)
    };
    let accent = opaque(look.accent);
    let label = match look.theme {
        Theme::Floating | Theme::Pixel => accent,
        Theme::Terminal => value,
        // Labels step back, but less so the more there is to see behind them.
        _ => mix(solid, value, all(160 + (100 - look.opacity) * 9 / 10)),
    };
    // Just for the looks, so it makes way when the letters need an outline.
    let shadow = look.theme == Theme::Pixel && look.opacity == 100;
    let outline = if shadow {
        mix(solid, accent, all(96))
    } else {
        outline
    };
    // The less background there is, the more the letters need an outline.
    let see_through = ((100 - look.opacity) * 3).min(255);
    let (surface, outlined) = match look.theme {
        Theme::Glass => (mix(solid, WHITE, all(100)), see_through),
        Theme::Floating => (solid, 255),
        Theme::Pixel if look.opacity == 100 => (solid, 255),
        _ => (solid, see_through),
    };
    Colors {
        background: mix(0, surface, all(look.opacity * 255 / 100)),
        outline,
        outlined,
        shadow,
        label,
        value,
        accent,
    }
}

/// How much of a pixel lies between two positions, all in 1/256 of a pixel.
fn overlap(pixel: i32, start: i32, end: i32) -> i32 {
    (end.min((pixel + 1) * 256) - start.max(pixel * 256)).clamp(0, 256)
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
