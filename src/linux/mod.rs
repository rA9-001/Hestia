//! A plain X11 window, which also runs on Wayland desktops through XWayland.

mod sensors;

use std::error::Error;
use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

use x11rb::COPY_DEPTH_FROM_PARENT;
use x11rb::connection::Connection;
use x11rb::properties::WmSizeHints;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::*;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use crate::reading::{CELSIUS, HOT_TEMPERATURE, PERCENT, ROWS, Reading, Text, Values};
use sensors::Sensors;

const INTERVAL: Duration = Duration::from_secs(1);
/// Load is measured between two readings; after a pause this is the second one.
const FIRST_INTERVAL: Duration = Duration::from_millis(250);

const WIDTH: u16 = 244;
const HEIGHT: u16 = ROW_HEIGHT * ROWS.len() as u16 + 2 * MARGIN_Y;
const MARGIN_X: i16 = 14;
const MARGIN_Y: u16 = 9;
const ROW_HEIGHT: u16 = 22;
const BAR_LEFT: i16 = 50;
const BAR_WIDTH: u16 = 84;
const BAR_HEIGHT: u16 = 4;
/// Right edge of the load column; the temperature column follows.
const LOAD_RIGHT: i16 = 180;
/// Every glyph of the font every X server has built in is this wide.
const GLYPH_WIDTH: i16 = 6;
/// Values are padded to this many characters, so a shorter one covers a longer one.
const VALUE_LENGTH: usize = 6;

const BACKGROUND: u32 = 0x181513;
const TRACK: u32 = 0x38312c;
const LABEL: u32 = 0xa3988f;
const VALUE: u32 = 0xf0eae4;
const EMBER: u32 = 0xf27d30;
const HOT: u32 = 0xeb4034;

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        WM_PROTOCOLS,
        WM_DELETE_WINDOW,
        WM_STATE,
        _NET_WM_STATE,
        _NET_WM_STATE_ABOVE,
    }
}

pub fn run() {
    if let Err(error) = try_run() {
        eprintln!("hestia: {error}");
        std::process::exit(1);
    }
}

fn try_run() -> Result<(), Box<dyn Error>> {
    let (connection, screen) = x11rb::connect(None)?;
    let atoms = Atoms::new(&connection)?.reply()?;
    let window = create_window(&connection, &connection.setup().roots[screen], &atoms)?;
    let gc = create_gc(&connection, window)?;

    let mut sensors = Sensors::new();
    sensors.restart();
    let mut reading = Reading::default();
    let mut next = Instant::now() + FIRST_INTERVAL;
    let mut minimized = false;
    connection.map_window(window)?;

    loop {
        connection.flush()?;
        while let Some(event) = connection.poll_for_event()? {
            match event {
                Event::Expose(_) => {
                    for row in 0..ROWS.len() {
                        draw(&connection, window, gc, row, &reading)?;
                    }
                }
                Event::PropertyNotify(event) if event.atom == atoms.WM_STATE => {
                    let state = connection
                        .get_property(false, window, atoms.WM_STATE, AtomEnum::ANY, 0, 1)?
                        .reply()?;
                    let was_minimized = minimized;
                    // 3 is IconicState.
                    minimized = state.value32().and_then(|mut v| v.next()) == Some(3);
                    if was_minimized && !minimized {
                        sensors.restart();
                        next = Instant::now() + FIRST_INTERVAL;
                    }
                }
                Event::ClientMessage(event)
                    if event.data.as_data32()[0] == atoms.WM_DELETE_WINDOW =>
                {
                    return Ok(());
                }
                _ => {}
            }
        }

        // Nobody can see a minimized window: sleep until the server has news.
        if !minimized && Instant::now() >= next {
            next = Instant::now() + INTERVAL;
            let old = std::mem::replace(&mut reading, sensors.read());
            for row in (0..ROWS.len()).filter(|&row| old[row] != reading[row]) {
                draw(&connection, window, gc, row, &reading)?;
            }
        }
        connection.flush()?;
        wait(
            &connection,
            (!minimized).then(|| next.saturating_duration_since(Instant::now())),
        );
    }
}

/// Sleeps until the server sends something or the time is up.
fn wait(connection: &RustConnection, time: Option<Duration>) {
    let mut socket = libc::pollfd {
        fd: connection.stream().as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let timeout = time.map_or(-1, |time| time.as_millis() as i32 + 1);
    unsafe { libc::poll(&mut socket, 1, timeout) };
}

fn create_window(
    connection: &RustConnection,
    screen: &Screen,
    atoms: &Atoms,
) -> Result<Window, Box<dyn Error>> {
    let window = connection.generate_id()?;
    connection.create_window(
        COPY_DEPTH_FROM_PARENT,
        window,
        screen.root,
        0,
        0,
        WIDTH,
        HEIGHT,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new()
            .background_pixel(BACKGROUND)
            .event_mask(EventMask::EXPOSURE | EventMask::PROPERTY_CHANGE),
    )?;

    let (string, atom, replace) = (AtomEnum::STRING, AtomEnum::ATOM, PropMode::REPLACE);
    connection.change_property8(replace, window, AtomEnum::WM_NAME, string, b"Hestia")?;
    connection.change_property8(
        replace,
        window,
        AtomEnum::WM_CLASS,
        string,
        b"hestia\0Hestia\0",
    )?;
    let protocols = [atoms.WM_DELETE_WINDOW];
    connection.change_property32(replace, window, atoms.WM_PROTOCOLS, atom, &protocols)?;
    let state = [atoms._NET_WM_STATE_ABOVE];
    connection.change_property32(replace, window, atoms._NET_WM_STATE, atom, &state)?;

    let size = Some((WIDTH.into(), HEIGHT.into()));
    let hints = WmSizeHints {
        min_size: size,
        max_size: size,
        ..WmSizeHints::new()
    };
    hints.set_normal_hints(connection, window)?;
    Ok(window)
}

fn create_gc(connection: &RustConnection, window: Window) -> Result<Gcontext, Box<dyn Error>> {
    let font = connection.generate_id()?;
    connection.open_font(font, b"fixed")?.check()?;
    let gc = connection.generate_id()?;
    connection.create_gc(
        gc,
        window,
        &CreateGCAux::new().font(font).background(BACKGROUND),
    )?;
    Ok(gc)
}

fn draw(
    connection: &RustConnection,
    window: Window,
    gc: Gcontext,
    row: usize,
    reading: &Reading,
) -> Result<(), Box<dyn Error>> {
    let info = &ROWS[row];
    let Values { load, temperature } = reading[row];
    let top = (MARGIN_Y + ROW_HEIGHT * row as u16) as i16;

    let write = |text: &[u8], left: i16, color: u32| -> Result<(), Box<dyn Error>> {
        connection.change_gc(gc, &ChangeGCAux::new().foreground(color))?;
        connection.image_text8(window, gc, left, top + 15, text)?;
        Ok(())
    };
    let write_value = |value, unit, right: i16, color| {
        let mut text = Text::new();
        text.push_value(value, unit);
        let mut cell = [b' '; VALUE_LENGTH];
        let start = VALUE_LENGTH.saturating_sub(text.units().len());
        for (glyph, &unit) in cell[start..].iter_mut().zip(text.units()) {
            *glyph = unit as u8;
        }
        write(&cell, right - GLYPH_WIDTH * VALUE_LENGTH as i16, color)
    };

    write(info.label.as_bytes(), MARGIN_X, LABEL)?;
    write_value(load, PERCENT, LOAD_RIGHT, VALUE)?;
    if info.has_temperature {
        let hot = temperature.is_some_and(|degrees| degrees >= HOT_TEMPERATURE);
        let color = if hot { HOT } else { VALUE };
        write_value(temperature, CELSIUS, WIDTH as i16 - MARGIN_X, color)?;
    }

    let level = load.unwrap_or(0);
    let filled = BAR_WIDTH * u16::from(level.min(100)) / 100;
    let y = top + (ROW_HEIGHT - BAR_HEIGHT) as i16 / 2 + 1;
    let bar = |x, width| {
        [Rectangle {
            x,
            y,
            width,
            height: BAR_HEIGHT,
        }]
    };
    let color = |color| connection.change_gc(gc, &ChangeGCAux::new().foreground(color));
    color(if level >= info.hot_load { HOT } else { EMBER })?;
    connection.poly_fill_rectangle(window, gc, &bar(BAR_LEFT, filled))?;
    color(TRACK)?;
    let rest = bar(BAR_LEFT + filled as i16, BAR_WIDTH - filled);
    connection.poly_fill_rectangle(window, gc, &rest)?;
    Ok(())
}
