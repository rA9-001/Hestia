//! The window, the tray icon and the one timer that drives them.

mod admin;
mod cpu_temperature;
mod library;
mod sensors;

#[cfg(not(test))]
mod runtime;

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::mem::{ManuallyDrop, size_of, zeroed};
use core::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::*;
use windows_sys::Win32::System::Power::*;
use windows_sys::Win32::System::SystemServices::GUID_SESSION_DISPLAY_STATUS;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Input::Ime::ImmDisableIME;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use windows_sys::core::{BOOL, HRESULT, PCWSTR};
use windows_sys::{s, w};

use crate::reading::{CELSIUS, HOT_TEMPERATURE, PERCENT, ROWS, Reading, Row, Text, Values};
use admin::Start;
use cpu_temperature::CpuTemperature;
use library::Library;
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
const WIDTH: i32 = 244;
const HEIGHT: i32 = ROW_HEIGHT * ROWS.len() as i32 + 2 * MARGIN_Y;
const MARGIN_X: i32 = 14;
const MARGIN_Y: i32 = 9;
const ROW_HEIGHT: i32 = 22;
const BAR_LEFT: i32 = 50;
const BAR_RIGHT: i32 = 134;
const BAR_HEIGHT: i32 = 4;
/// Right edge of the load column; the temperature column follows.
const LOAD_RIGHT: i32 = 180;
const TEXT_HEIGHT: i32 = 15;
const SHIELD_SIZE: i32 = 16;
const SCREEN_GAP: i32 = 16;

/// The row whose temperature may need administrator rights.
const CPU: usize = 0;

const BACKGROUND: COLORREF = rgb(24, 21, 19);
const TRACK: COLORREF = rgb(56, 49, 44);
const LABEL: COLORREF = rgb(163, 152, 143);
const VALUE: COLORREF = rgb(240, 234, 228);
const EMBER: COLORREF = rgb(242, 125, 48);
const HOT: COLORREF = rgb(235, 64, 52);

const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

/// What the temperature column of the CPU shows.
#[derive(Clone, Copy, PartialEq)]
enum CpuColumn {
    Temperature,
    /// The shield that starts Hestia as administrator.
    Button,
    /// Three dots while this process installs the driver.
    Installing(HANDLE),
}

struct App {
    sensors: RefCell<Sensors>,
    reading: Cell<Reading>,
    /// Belongs to the window for good and always has the font selected.
    dc: Cell<HDC>,
    dpi: Cell<i32>,
    font: Cell<HFONT>,
    icon: Cell<HICON>,
    visible: Cell<bool>,
    display_on: Cell<bool>,
    on_top: Cell<bool>,
    /// Current timer interval, zero while nothing is being measured.
    interval: Cell<u32>,
    hover: Cell<u32>,
    taskbar_created: Cell<u32>,
    cpu_column: Cell<CpuColumn>,
    background: Cell<HBRUSH>,
    shield: Cell<HICON>,
    tooltip: Cell<HWND>,
    pressed: Cell<bool>,
}

// SAFETY: only the one thread that owns the window ever touches it.
unsafe impl Sync for App {}

const NO_READING: Reading = [Values {
    load: None,
    temperature: None,
}; ROWS.len()];

static APP: App = App {
    sensors: RefCell::new(Sensors::new()),
    reading: Cell::new(NO_READING),
    dc: Cell::new(null_mut()),
    dpi: Cell::new(96),
    font: Cell::new(null_mut()),
    icon: Cell::new(null_mut()),
    visible: Cell::new(false),
    display_on: Cell::new(true),
    on_top: Cell::new(true),
    interval: Cell::new(0),
    hover: Cell::new(0),
    taskbar_created: Cell::new(0),
    cpu_column: Cell::new(CpuColumn::Temperature),
    background: Cell::new(null_mut()),
    shield: Cell::new(null_mut()),
    tooltip: Cell::new(null_mut()),
    pressed: Cell::new(false),
};

/// Runs until the user quits and returns the exit code.
pub fn run() -> u32 {
    unsafe {
        // Hestia can run as administrator, so never load a DLL from its own folder.
        SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);

        let started = admin::start();
        let mut position = None;
        let running = FindWindowW(CLASS, null());
        if !running.is_null() {
            if started == Start::Normal {
                PostMessageW(running, WM_SHOW, 0, 0);
                return 0;
            }
            position = Some(replace(running));
        }

        save_resources();

        let instance = GetModuleHandleW(null());
        let mut class: WNDCLASSEXW = zeroed();
        class.cbSize = size_of::<WNDCLASSEXW>() as u32;
        class.style = CS_DBLCLKS | CS_OWNDC;
        class.lpfnWndProc = Some(window_proc);
        class.hInstance = instance;
        class.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        APP.background.set(CreateSolidBrush(BACKGROUND));
        class.hbrBackground = APP.background.get();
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

        // Explorer and a second instance may have fewer rights than this one.
        for message in [WM_TRAY, WM_SHOW, APP.taskbar_created.get()] {
            ChangeWindowMessageFilterEx(window, message, MSGFLT_ALLOW, null_mut());
        }

        let display = &GUID_SESSION_DISPLAY_STATUS;
        RegisterPowerSettingNotification(window, display, DEVICE_NOTIFY_WINDOW_HANDLE);

        APP.dc.set(GetDC(window));
        round_corners(window);
        set_dpi(GetDpiForWindow(window));
        place(window, position);
        add_tray_icon(window);
        if CpuTemperature::supported() && !APP.sensors.borrow_mut().open_cpu_temperature() {
            APP.cpu_column.set(CpuColumn::Button);
        }
        show(window);
        let locked = APP.cpu_column.get() == CpuColumn::Button;
        if locked && started == Start::ReplaceAndInstall && admin::is_admin() {
            install_driver(window);
        }

        let mut message: MSG = zeroed();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            DispatchMessageW(&message);
        }
        0
    }
}

/// Closes the instance this one takes over from and returns where it was.
unsafe fn replace(running: HWND) -> POINT {
    unsafe {
        let mut area: RECT = zeroed();
        GetWindowRect(running, &mut area);
        PostMessageW(running, WM_CLOSE, 0, 0);
        for _ in 0..200 {
            if FindWindowW(CLASS, null()).is_null() {
                break;
            }
            Sleep(10);
        }
        POINT {
            x: area.left,
            y: area.top,
        }
    }
}

unsafe fn round_corners(window: HWND) {
    type SetAttribute = unsafe extern "system" fn(HWND, u32, *const c_void, u32) -> HRESULT;
    let dwm = Library::load(w!("dwmapi.dll"));
    unsafe {
        let function: Option<SetAttribute> = dwm.function(s!("DwmSetWindowAttribute"));
        if let Some(set_attribute) = function {
            let corners = DWMWCP_ROUND;
            set_attribute(
                window,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                (&raw const corners).cast(),
                size_of_val(&corners) as u32,
            );
        }
    }
}

/// Asks Windows to run Hestia at low clock speeds and on efficiency cores, and
/// to keep out what other programs load into every process with a window.
unsafe fn save_resources() {
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
    };
    // The one bit of PROCESS_MITIGATION_EXTENSION_POINT_DISABLE_POLICY.
    let disable_extension_points = 1u32;
    unsafe {
        SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            (&raw const state).cast(),
            size_of_val(&state) as u32,
        );
        SetProcessMitigationPolicy(
            ProcessExtensionPointDisablePolicy,
            (&raw const disable_extension_points).cast(),
            size_of_val(&disable_extension_points),
        );
        // There is nothing to type into.
        ImmDisableIME(u32::MAX);
    }
}

/// Gives back all memory that was only needed to start or to open a menu. What
/// is still in use comes back by itself, which is about a tenth.
unsafe fn release_memory() {
    unsafe { SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX) };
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
            // All but the button is a title bar, so Windows handles dragging.
            WM_NCHITTEST if on_button(window, lparam) => return HTCLIENT as LRESULT,
            WM_NCHITTEST => return HTCAPTION as LRESULT,
            // Only the button gets these.
            WM_MOUSEMOVE => add_tooltip(window),
            WM_LBUTTONDOWN => APP.pressed.set(true),
            WM_LBUTTONUP if APP.pressed.replace(false) => unlock(window),
            WM_NCLBUTTONDBLCLK => hide(window),
            WM_CONTEXTMENU => menu(window),
            WM_TRAY => match lparam as u32 {
                WM_LBUTTONUP => toggle(window),
                WM_RBUTTONUP => menu(window),
                WM_MOUSEMOVE => {
                    APP.hover.set(HOVER_READINGS);
                    resume(window);
                }
                _ => {}
            },
            WM_SHOW => show(window),
            WM_POWERBROADCAST if wparam as u32 == PBT_POWERSETTINGCHANGE => {
                let setting = &*(lparam as *const POWERBROADCAST_SETTING);
                APP.display_on.set(setting.Data[0] != 0);
                resume(window);
            }
            WM_DPICHANGED => {
                set_dpi(wparam as u32 & 0xffff);
                let to = &*(lparam as *const RECT);
                let (width, height) = (to.right - to.left, to.bottom - to.top);
                let flags = SWP_NOZORDER | SWP_NOACTIVATE;
                SetWindowPos(window, null_mut(), to.left, to.top, width, height, flags);
                InvalidateRect(window, null(), 1);
                // The button moved; the next hover creates a new tooltip.
                DestroyWindow(APP.tooltip.replace(null_mut()));
            }
            WM_DESTROY => {
                notify(NIM_DELETE, window);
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

/// Whether anybody can see the values right now.
fn watched() -> bool {
    APP.hover.get() > 0 || APP.visible.get() && APP.display_on.get()
}

/// Begins measuring again if that is needed. [`tick`] is what stops it.
unsafe fn resume(window: HWND) {
    if watched() && APP.interval.get() == 0 {
        APP.sensors.borrow_mut().restart();
        unsafe { set_timer(window, FIRST_INTERVAL) };
    }
}

unsafe fn tick(window: HWND) {
    unsafe {
        if !watched() {
            KillTimer(window, TIMER);
            APP.interval.set(0);
            release_memory();
            return;
        }

        if let CpuColumn::Installing(installer) = APP.cpu_column.get() {
            check_installer(window, installer);
        }

        let new = APP.sensors.borrow_mut().read();
        let old = APP.reading.replace(new);
        if APP.visible.get() {
            for row in 0..ROWS.len() {
                if old[row].load != new[row].load {
                    draw_load(row);
                }
                if old[row].temperature != new[row].temperature {
                    draw_temperature(row);
                }
            }
        }
        if let Some(left) = APP.hover.get().checked_sub(1) {
            APP.hover.set(left);
            notify(NIM_MODIFY, window);
        }
        if APP.interval.get() != INTERVAL {
            set_timer(window, INTERVAL);
            release_memory();
        }
    }
}

// Window

unsafe fn show(window: HWND) {
    unsafe {
        // The monitor may have been unplugged while the window was hidden.
        if MonitorFromWindow(window, MONITOR_DEFAULTTONULL).is_null() {
            place(window, None);
        }
        APP.visible.set(true);
        resume(window);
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

/// Puts the window at `position`, by default in the bottom right corner above the tray.
unsafe fn place(window: HWND, position: Option<POINT>) {
    unsafe {
        let (width, height, gap) = (scale(WIDTH), scale(HEIGHT), scale(SCREEN_GAP));
        let POINT { x, y } = position.unwrap_or_else(|| {
            let mut area: RECT = zeroed();
            SystemParametersInfoW(SPI_GETWORKAREA, 0, (&raw mut area).cast(), 0);
            POINT {
                x: area.right - width - gap,
                y: area.bottom - height - gap,
            }
        });
        let flags = SWP_NOZORDER | SWP_NOACTIVATE;
        SetWindowPos(window, null_mut(), x, y, width, height, flags);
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

// CPU temperature

/// The CPU's temperature column, which is also the top right corner.
fn button_rect() -> RECT {
    RECT {
        left: scale(LOAD_RIGHT),
        ..row_rect(CPU)
    }
}

unsafe fn on_button(window: HWND, position: LPARAM) -> bool {
    let mut point = POINT {
        x: position as i16 as i32,
        y: (position >> 16) as i16 as i32,
    };
    unsafe {
        ScreenToClient(window, &mut point);
        APP.cpu_column.get() == CpuColumn::Button && PtInRect(&button_rect(), point) != 0
    }
}

unsafe fn set_cpu_column(window: HWND, column: CpuColumn) {
    APP.cpu_column.set(column);
    unsafe { InvalidateRect(window, &button_rect(), 1) };
}

/// Created on the first hover, so that nobody else pays for it.
unsafe fn add_tooltip(window: HWND) {
    type Init = unsafe extern "system" fn(*const INITCOMMONCONTROLSEX) -> BOOL;
    unsafe {
        if !APP.tooltip.get().is_null() {
            return;
        }
        // Stays loaded, as the tooltip needs it.
        let controls = ManuallyDrop::new(Library::load(w!("comctl32.dll")));
        let Some(init) = controls.function::<Init>(s!("InitCommonControlsEx")) else {
            return;
        };
        init(&INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_BAR_CLASSES,
        });

        let tooltip = CreateWindowExW(
            WS_EX_TOPMOST,
            TOOLTIPS_CLASSW,
            null(),
            WS_POPUP | TTS_ALWAYSTIP,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            window,
            null_mut(),
            null_mut(),
            null(),
        );
        let mut tool: TTTOOLINFOW = zeroed();
        tool.cbSize = size_of::<TTTOOLINFOW>() as u32;
        tool.uFlags = TTF_SUBCLASS;
        tool.hwnd = window;
        tool.rect = button_rect();
        tool.lpszText = w!("Start as administrator to show the CPU temperature").cast_mut();
        SendMessageW(tooltip, TTM_ADDTOOLW, 0, (&raw const tool) as LPARAM);
        APP.tooltip.set(tooltip);
    }
}

/// Does whatever is still missing for the CPU temperature.
unsafe fn unlock(window: HWND) {
    unsafe {
        let installed = cpu_temperature::driver_installed();
        if !installed {
            let answer = MessageBoxW(
                window,
                w!(
                    "Windows only lets a driver read the CPU temperature. Hestia uses PawnIO for this, a small signed open-source driver, which is not installed yet.\n\nInstall it now? Windows downloads it and asks for administrator rights once."
                ),
                CLASS,
                MB_YESNO | MB_ICONQUESTION,
            );
            if answer != IDYES {
                return;
            }
        }

        if !admin::is_admin() {
            admin::restart(window, !installed);
        } else if !installed {
            install_driver(window);
        } else if APP.sensors.borrow_mut().open_cpu_temperature() {
            set_cpu_column(window, CpuColumn::Temperature);
        } else {
            report_no_access(window);
        }
    }
}

unsafe fn install_driver(window: HWND) {
    unsafe {
        match admin::install_driver(window) {
            Some(installer) => set_cpu_column(window, CpuColumn::Installing(installer)),
            None => suggest_download(window),
        }
    }
}

unsafe fn check_installer(window: HWND, installer: HANDLE) {
    unsafe {
        let finished = WaitForSingleObject(installer, 0) == WAIT_OBJECT_0;
        let available = APP.sensors.borrow_mut().open_cpu_temperature();
        if available || finished {
            CloseHandle(installer);
            let column = if available {
                CpuColumn::Temperature
            } else {
                CpuColumn::Button
            };
            set_cpu_column(window, column);
        }
        if finished && !available {
            if cpu_temperature::driver_installed() {
                report_no_access(window);
            } else {
                suggest_download(window);
            }
        }
    }
}

unsafe fn report_no_access(window: HWND) {
    let text = w!("PawnIO is installed but did not give access to the CPU temperature.");
    unsafe { MessageBoxW(window, text, CLASS, MB_OK | MB_ICONWARNING) };
}

unsafe fn suggest_download(window: HWND) {
    unsafe {
        let answer = MessageBoxW(
            window,
            w!(
                "PawnIO could not be installed automatically.\n\nOpen its download page? After installing it, click the shield again."
            ),
            CLASS,
            MB_YESNO | MB_ICONWARNING,
        );
        if answer == IDYES {
            admin::open_driver_page(window);
        }
    }
}

unsafe fn draw_shield() {
    unsafe {
        let row = row_rect(CPU);
        let size = scale(SHIELD_SIZE);
        if APP.shield.get().is_null() {
            // SHGetStockIconInfo would do the same for almost 2 MB of memory.
            let flags = LR_SHARED;
            let shield = LoadImageW(null_mut(), IDI_SHIELD, IMAGE_ICON, size, size, flags);
            APP.shield.set(shield);
        }
        let (x, y) = (
            scale(WIDTH - MARGIN_X) - size,
            (row.top + row.bottom - size) / 2,
        );
        // With a brush, icon and background are drawn in one step.
        let brush = APP.background.get();
        let (dc, shield) = (APP.dc.get(), APP.shield.get());
        DrawIconEx(dc, x, y, shield, size, size, 0, brush, DI_NORMAL);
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
        notify(NIM_ADD, window);
    }
}

unsafe fn notify(action: NOTIFY_ICON_MESSAGE, window: HWND) {
    type NotifyIcon =
        unsafe extern "system" fn(NOTIFY_ICON_MESSAGE, *const NOTIFYICONDATAW) -> BOOL;
    let shell = Library::load(w!("shell32.dll"));
    unsafe {
        if let Some(notify_icon) = shell.function::<NotifyIcon>(s!("Shell_NotifyIconW")) {
            notify_icon(action, &tray_data(window));
        }
    }
}

unsafe fn tray_data(window: HWND) -> NOTIFYICONDATAW {
    let mut tip = Text::new();
    if APP.reading.get() == NO_READING {
        // Windows keeps the first text as the icon's name, so it must not be a reading.
        tip.push("Hestia");
    } else {
        for (index, (row, values)) in ROWS.iter().zip(APP.reading.get()).enumerate() {
            if index > 0 {
                tip.push("\n");
            }
            tip.push(row.label);
            tip.push(" ");
            tip.push_value(values.load, PERCENT);
            if values.temperature.is_some() {
                tip.push(" ");
                tip.push_value(values.temperature, CELSIUS);
            }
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
    // Loaded again in the new size when it is next drawn.
    APP.shield.set(null_mut());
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
        SelectObject(APP.dc.get(), font);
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

// Everything below draws straight to the window. Every pixel that changes is
// written exactly once, so nothing flickers and no back buffer is needed.

/// Draws everything, which is rarely needed: [`tick`] only draws what changed.
unsafe fn paint(window: HWND) {
    unsafe {
        let mut state: PAINTSTRUCT = zeroed();
        BeginPaint(window, &mut state);
        for (row, Row { label, .. }) in ROWS.iter().enumerate() {
            let mut text = Text::new();
            text.push(label);
            draw_text(row, MARGIN_X, BAR_LEFT, TA_LEFT, LABEL, &text);
            draw_load(row);
            draw_temperature(row);
        }
        EndPaint(window, &state);
    }
}

unsafe fn draw_load(row: usize) {
    let load = APP.reading.get()[row].load;
    let mut text = Text::new();
    text.push_value(load, PERCENT);

    let level = load.unwrap_or(0);
    let (left, right) = (scale(BAR_LEFT), scale(BAR_RIGHT));
    let split = left + (right - left) * level.min(100) as i32 / 100;
    let area = row_rect(row);
    let height = scale(BAR_HEIGHT);
    let top = (area.top + area.bottom - height) / 2 + scale(1);
    let bar = RECT {
        left,
        top,
        right,
        bottom: top + height,
    };
    let hot = level >= ROWS[row].hot_load;
    let filled = RECT {
        right: split,
        ..bar
    };
    let track = RECT { left: split, ..bar };
    unsafe {
        draw_text(row, BAR_RIGHT, LOAD_RIGHT, TA_RIGHT, VALUE, &text);
        fill(&filled, if hot { HOT } else { EMBER });
        fill(&track, TRACK);
    }
}

unsafe fn draw_temperature(row: usize) {
    let temperature = APP.reading.get()[row].temperature;
    let mut text = Text::new();
    match APP.cpu_column.get() {
        CpuColumn::Button if row == CPU => return unsafe { draw_shield() },
        CpuColumn::Installing(_) if row == CPU => text.push("..."),
        _ if ROWS[row].has_temperature => text.push_value(temperature, CELSIUS),
        _ => return,
    }
    let hot = temperature.is_some_and(|degrees| degrees >= HOT_TEMPERATURE);
    let color = if hot { HOT } else { VALUE };
    unsafe { draw_text(row, LOAD_RIGHT, WIDTH - MARGIN_X, TA_RIGHT, color, &text) };
}

/// Fills the row from `left` to `right`, both unscaled, with text on background.
unsafe fn draw_text(row: usize, left: i32, right: i32, align: u32, color: COLORREF, text: &Text) {
    let area = RECT {
        left: scale(left),
        right: scale(right),
        ..row_rect(row)
    };
    let x = if align == TA_RIGHT {
        area.right
    } else {
        area.left
    };
    let y = (area.top + area.bottom - scale(TEXT_HEIGHT + 2)) / 2;
    let units = text.units();
    let (dc, count) = (APP.dc.get(), units.len() as u32);
    unsafe {
        SetTextAlign(dc, align);
        SetTextColor(dc, color);
        SetBkColor(dc, BACKGROUND);
        ExtTextOutW(dc, x, y, ETO_OPAQUE, &area, units.as_ptr(), count, null());
    }
}

unsafe fn fill(area: &RECT, color: COLORREF) {
    let dc = APP.dc.get();
    unsafe {
        SetBkColor(dc, color);
        ExtTextOutW(dc, 0, 0, ETO_OPAQUE, area, null(), 0, null());
    }
}
