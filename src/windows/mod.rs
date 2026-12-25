//! The window, the tray icon and the one timer that drives them.

mod sensors;

#[cfg(not(test))]
mod runtime;

use core::cell::{Cell, RefCell};
use core::mem::{size_of, zeroed};
use core::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::{core::PCWSTR, w};

use crate::reading::{ROWS, Reading, Text};
use sensors::Sensors;

const CLASS: PCWSTR = w!("Hestia");

/// Sent by the shell when something happens on the tray icon.
const WM_TRAY: u32 = WM_APP;
/// Sent by a second instance, which then exits.
const WM_SHOW: u32 = WM_APP + 1;

const TIMER: usize = 1;
const INTERVAL: u32 = 1000;
/// Lets Windows bundle our wake-up with others instead of waking the CPU for it.
const TOLERANCE: u32 = 200;
/// GPU load is measured between two readings; after a pause this is the second one.
const FIRST_INTERVAL: u32 = 250;
/// Readings to keep taking after the mouse last moved over the tray icon.
const HOVER_READINGS: u32 = 4;

const MENU_TOGGLE: usize = 1;
const MENU_ON_TOP: usize = 2;
const MENU_QUIT: usize = 3;

// Layout in pixels at 100 % scaling.
const WIDTH: i32 = 208;
const HEIGHT: i32 = ROW_HEIGHT * ROWS.len() as i32 + 2 * MARGIN_Y;
const MARGIN_X: i32 = 14;
const MARGIN_Y: i32 = 9;
const ROW_HEIGHT: i32 = 22;
const BAR_LEFT: i32 = 54;
const BAR_RIGHT: i32 = 144;
const BAR_HEIGHT: i32 = 4;
const TEXT_HEIGHT: i32 = 15;
const SCREEN_GAP: i32 = 16;

const BACKGROUND: COLORREF = rgb(24, 21, 19);
const TRACK: COLORREF = rgb(56, 49, 44);
const LABEL: COLORREF = rgb(163, 152, 143);
const VALUE: COLORREF = rgb(240, 234, 228);
const EMBER: COLORREF = rgb(242, 125, 48);
const HOT: COLORREF = rgb(235, 64, 52);

const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

struct App {
    sensors: RefCell<Sensors>,
    reading: Cell<Reading>,
    dpi: Cell<i32>,
    font: Cell<HFONT>,
    icon: Cell<HICON>,
    visible: Cell<bool>,
    on_top: Cell<bool>,
    /// Current timer interval, zero while nothing is being measured.
    interval: Cell<u32>,
    hover: Cell<u32>,
    taskbar_created: Cell<u32>,
}

// SAFETY: only the one thread that owns the window ever touches it.
unsafe impl Sync for App {}

static APP: App = App {
    sensors: RefCell::new(Sensors::new()),
    reading: Cell::new([None; ROWS.len()]),
    dpi: Cell::new(96),
    font: Cell::new(null_mut()),
    icon: Cell::new(null_mut()),
    visible: Cell::new(false),
    on_top: Cell::new(true),
    interval: Cell::new(0),
    hover: Cell::new(0),
    taskbar_created: Cell::new(0),
};

/// Runs until the user quits and returns the exit code.
pub fn run() -> u32 {
    unsafe {
        let running = FindWindowW(CLASS, null());
        if !running.is_null() {
            PostMessageW(running, WM_SHOW, 0, 0);
            return 0;
        }

        prefer_efficiency();

        let instance = GetModuleHandleW(null());
        let mut class: WNDCLASSEXW = zeroed();
        class.cbSize = size_of::<WNDCLASSEXW>() as u32;
        class.style = CS_DBLCLKS;
        class.lpfnWndProc = Some(window_proc);
        class.hInstance = instance;
        class.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        class.hbrBackground = CreateSolidBrush(BACKGROUND);
        class.lpszClassName = CLASS;
        RegisterClassExW(&class);

        APP.taskbar_created
            .set(RegisterWindowMessageW(w!("TaskbarCreated")));
        let window = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            CLASS,
            CLASS,
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if window.is_null() {
            return 1;
        }

        let corners = DWMWCP_ROUND;
        DwmSetWindowAttribute(
            window,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            (&raw const corners).cast(),
            size_of_val(&corners) as u32,
        );
        set_dpi(GetDpiForWindow(window));
        add_tray_icon(window);
        show(window);

        let mut message: MSG = zeroed();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            DispatchMessageW(&message);
        }
        0
    }
}

/// Asks Windows to run us at low clock speeds and on efficiency cores.
unsafe fn prefer_efficiency() {
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
    };
    unsafe {
        SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            (&raw const state).cast(),
            size_of_val(&state) as u32,
        );
    }
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match message {
            WM_TIMER => tick(window),
            WM_PAINT => paint(window),
            // The whole window is a title bar, so Windows handles dragging.
            WM_NCHITTEST => return HTCAPTION as LRESULT,
            WM_NCLBUTTONDBLCLK => hide(window),
            WM_CONTEXTMENU => menu(window),
            WM_TRAY => match lparam as u32 {
                WM_LBUTTONUP => toggle(window),
                WM_RBUTTONUP => menu(window),
                WM_MOUSEMOVE => {
                    APP.hover.set(HOVER_READINGS);
                    if APP.interval.get() == 0 {
                        start(window);
                    }
                }
                _ => {}
            },
            WM_SHOW => show(window),
            WM_DPICHANGED => {
                set_dpi(wparam as u32 & 0xffff);
                let to = &*(lparam as *const RECT);
                let (width, height) = (to.right - to.left, to.bottom - to.top);
                let flags = SWP_NOZORDER | SWP_NOACTIVATE;
                SetWindowPos(window, null_mut(), to.left, to.top, width, height, flags);
                InvalidateRect(window, null(), 1);
            }
            WM_DESTROY => {
                Shell_NotifyIconW(NIM_DELETE, &tray_data(window));
                PostQuitMessage(0);
            }
            // Explorer restarted and forgot every tray icon.
            _ if message == APP.taskbar_created.get() => add_tray_icon(window),
            _ => return DefWindowProcW(window, message, wparam, lparam),
        }
        0
    }
}

// Measuring

unsafe fn set_timer(window: HWND, interval: u32) {
    APP.interval.set(interval);
    unsafe { SetCoalescableTimer(window, TIMER, interval, None, TOLERANCE) };
}

/// Begins measuring after a pause.
unsafe fn start(window: HWND) {
    APP.sensors.borrow_mut().restart();
    unsafe { set_timer(window, FIRST_INTERVAL) };
}

unsafe fn tick(window: HWND) {
    unsafe {
        let hovering = APP.hover.get() > 0;
        if !hovering && !APP.visible.get() {
            // Nobody is looking: stop completely.
            KillTimer(window, TIMER);
            APP.interval.set(0);
            return;
        }

        let new = APP.sensors.borrow_mut().read();
        let old = APP.reading.replace(new);
        if APP.visible.get() {
            for row in (0..ROWS.len()).filter(|&row| old[row] != new[row]) {
                InvalidateRect(window, &row_rect(row), 0);
            }
        }
        if hovering {
            APP.hover.set(APP.hover.get() - 1);
            Shell_NotifyIconW(NIM_MODIFY, &tray_data(window));
        }
        if APP.interval.get() != INTERVAL {
            set_timer(window, INTERVAL);
        }
    }
}

// Window

unsafe fn show(window: HWND) {
    unsafe {
        // Also covers a monitor that was unplugged while the window was hidden.
        if MonitorFromWindow(window, MONITOR_DEFAULTTONULL).is_null() || !APP.visible.get() {
            place(window);
        }
        if !APP.visible.replace(true) {
            start(window);
        }
        ShowWindow(window, SW_SHOWNOACTIVATE);
    }
}

unsafe fn hide(window: HWND) {
    APP.visible.set(false);
    unsafe { ShowWindow(window, SW_HIDE) };
}

unsafe fn toggle(window: HWND) {
    unsafe {
        if APP.visible.get() {
            hide(window)
        } else {
            show(window)
        }
    }
}

/// Puts the window in the bottom right corner, above the tray.
unsafe fn place(window: HWND) {
    unsafe {
        let mut area: RECT = zeroed();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, (&raw mut area).cast(), 0);
        let (width, height, gap) = (scale(WIDTH), scale(HEIGHT), scale(SCREEN_GAP));
        let (x, y) = (area.right - width - gap, area.bottom - height - gap);
        SetWindowPos(
            window,
            null_mut(),
            x,
            y,
            width,
            height,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

unsafe fn menu(window: HWND) {
    unsafe {
        let menu = CreatePopupMenu();
        let toggle_text = if APP.visible.get() {
            w!("Hide")
        } else {
            w!("Show")
        };
        let on_top = if APP.on_top.get() {
            MF_CHECKED
        } else {
            MF_UNCHECKED
        };
        AppendMenuW(menu, MF_STRING, MENU_TOGGLE, toggle_text);
        AppendMenuW(menu, MF_STRING | on_top, MENU_ON_TOP, w!("Always on top"));
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, MF_STRING, MENU_QUIT, w!("Quit"));

        let mut at: POINT = zeroed();
        GetCursorPos(&mut at);
        // Without this the menu would not close when the user clicks elsewhere.
        SetForegroundWindow(window);
        let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON;
        let choice = TrackPopupMenu(menu, flags, at.x, at.y, 0, window, null());
        DestroyMenu(menu);

        match choice as usize {
            MENU_TOGGLE => toggle(window),
            MENU_ON_TOP => {
                let on_top = !APP.on_top.get();
                APP.on_top.set(on_top);
                let after = if on_top { HWND_TOPMOST } else { HWND_NOTOPMOST };
                let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
                SetWindowPos(window, after, 0, 0, 0, 0, flags);
            }
            MENU_QUIT => {
                DestroyWindow(window);
            }
            _ => {}
        }
    }
}

// Tray

unsafe fn add_tray_icon(window: HWND) {
    unsafe {
        if APP.icon.get().is_null() {
            let size = GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem());
            let instance = GetModuleHandleW(null());
            // 1 is the resource ID given in build.rs.
            let icon = LoadImageW(
                instance,
                1 as PCWSTR,
                IMAGE_ICON,
                size,
                size,
                LR_DEFAULTCOLOR,
            );
            APP.icon.set(icon);
        }
        Shell_NotifyIconW(NIM_ADD, &tray_data(window));
    }
}

unsafe fn tray_data(window: HWND) -> NOTIFYICONDATAW {
    let mut tip = Text::new();
    if APP.reading.get() == [None; ROWS.len()] {
        // Windows keeps the first text as the icon's name, so it must not be a reading.
        tip.push("Hestia");
    } else {
        for (index, (row, value)) in ROWS.iter().zip(APP.reading.get()).enumerate() {
            if index > 0 {
                tip.push("\n");
            }
            tip.push(row.label);
            tip.push(" ");
            tip.push_value(value, row.unit);
        }
    }

    let mut data: NOTIFYICONDATAW = unsafe { zeroed() };
    data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = window;
    data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    data.uCallbackMessage = WM_TRAY;
    data.hIcon = APP.icon.get();
    data.szTip[..tip.units().len()].copy_from_slice(tip.units());
    data
}

// Drawing

fn scale(pixels: i32) -> i32 {
    (pixels * APP.dpi.get() + 48) / 96
}

unsafe fn set_dpi(dpi: u32) {
    APP.dpi.set(dpi as i32);
    unsafe {
        let font = CreateFontW(
            -scale(TEXT_HEIGHT - 2),
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            CLEARTYPE_QUALITY as u32,
            DEFAULT_PITCH as u32,
            w!("Segoe UI"),
        );
        let previous = APP.font.replace(font);
        if !previous.is_null() {
            DeleteObject(previous);
        }
    }
}

fn row_rect(row: usize) -> RECT {
    let top = MARGIN_Y + ROW_HEIGHT * row as i32;
    RECT {
        left: 0,
        top: scale(top),
        right: scale(WIDTH),
        bottom: scale(top + ROW_HEIGHT),
    }
}

/// Draws straight to the window. Every pixel that changes is written exactly
/// once, so nothing flickers and no back buffer is needed.
unsafe fn paint(window: HWND) {
    unsafe {
        let mut state: PAINTSTRUCT = zeroed();
        let dc = BeginPaint(window, &mut state);
        let previous = SelectObject(dc, APP.font.get());
        let reading = APP.reading.get();
        for (index, row) in ROWS.iter().enumerate() {
            let area = row_rect(index);
            if area.bottom <= state.rcPaint.top || area.top >= state.rcPaint.bottom {
                continue;
            }

            let mut text = Text::new();
            text.push(row.label);
            let label = RECT {
                left: scale(MARGIN_X),
                right: scale(BAR_LEFT),
                ..area
            };
            draw_text(dc, &label, label.left, TA_LEFT, LABEL, &text);

            let mut text = Text::new();
            text.push_value(reading[index], row.unit);
            let value = RECT {
                left: scale(BAR_RIGHT),
                right: scale(WIDTH - MARGIN_X),
                ..area
            };
            draw_text(dc, &value, value.right, TA_RIGHT, VALUE, &text);

            let level = reading[index].unwrap_or(0);
            let (left, right) = (scale(BAR_LEFT), scale(BAR_RIGHT));
            let split = left + (right - left) * level.min(100) as i32 / 100;
            let height = scale(BAR_HEIGHT);
            let top = (area.top + area.bottom - height) / 2 + scale(1);
            let bar = RECT {
                left,
                top,
                right,
                bottom: top + height,
            };
            let color = if level >= row.hot { HOT } else { EMBER };
            fill(
                dc,
                &RECT {
                    right: split,
                    ..bar
                },
                color,
            );
            fill(dc, &RECT { left: split, ..bar }, TRACK);
        }
        SelectObject(dc, previous);
        EndPaint(window, &state);
    }
}

unsafe fn draw_text(dc: HDC, area: &RECT, x: i32, align: u32, color: COLORREF, text: &Text) {
    let units = text.units();
    let y = (area.top + area.bottom - scale(TEXT_HEIGHT + 2)) / 2;
    unsafe {
        SetTextAlign(dc, align);
        SetTextColor(dc, color);
        SetBkColor(dc, BACKGROUND);
        ExtTextOutW(
            dc,
            x,
            y,
            ETO_OPAQUE,
            area,
            units.as_ptr(),
            units.len() as u32,
            null(),
        );
    }
}

unsafe fn fill(dc: HDC, area: &RECT, color: COLORREF) {
    unsafe {
        SetBkColor(dc, color);
        ExtTextOutW(dc, 0, 0, ETO_OPAQUE, area, null(), 0, null());
    }
}
