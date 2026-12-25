//! The window, the tray icon and the one timer that drives them.

mod admin;
mod cpu_temperature;
mod library;
mod look;
mod painter;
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

use crate::reading::{CELSIUS, PERCENT, ROWS, Reading, Text, Values};
use admin::Start;
use cpu_temperature::CpuTemperature;
use library::Library;
use look::{ACCENTS, BACKGROUNDS, Look, OPACITIES, SIZES, THEMES, Theme, rgb};
use painter::{Column, Curve, Painter};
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
// Each of these is the first of a whole table.
const MENU_THEME: usize = 100;
const MENU_ACCENT: usize = 200;
const MENU_BACKGROUND: usize = 300;
const MENU_OPACITY: usize = 400;
const MENU_SIZE: usize = 500;

/// Distance to the edges of the screen at 100 % scaling.
const SCREEN_GAP: i32 = 16;

/// The row whose temperature may need administrator rights.
const CPU: usize = 0;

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
    /// Belongs to the window for good.
    dc: Cell<HDC>,
    painter: RefCell<Painter>,
    curves: Cell<[Curve; ROWS.len()]>,
    icon: Cell<HICON>,
    visible: Cell<bool>,
    display_on: Cell<bool>,
    on_top: Cell<bool>,
    /// Current timer interval, zero while nothing is being measured.
    interval: Cell<u32>,
    hover: Cell<u32>,
    taskbar_created: Cell<u32>,
    cpu_column: Cell<CpuColumn>,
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
    painter: RefCell::new(Painter::new()),
    curves: Cell::new([Curve::new(); ROWS.len()]),
    icon: Cell::new(null_mut()),
    visible: Cell::new(false),
    display_on: Cell::new(true),
    on_top: Cell::new(true),
    interval: Cell::new(0),
    hover: Cell::new(0),
    taskbar_created: Cell::new(0),
    cpu_column: Cell::new(CpuColumn::Temperature),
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
        set_look(window, Look::load(), GetDpiForWindow(window));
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
            // Everything is drawn over what was there before.
            WM_ERASEBKGND => return 1,
            WM_DPICHANGED => {
                let look = APP.painter.borrow().look();
                set_look(window, look, wparam as u32 & 0xffff);
                let to = &*(lparam as *const RECT);
                let position = POINT {
                    x: to.left,
                    y: to.top,
                };
                place(window, Some(position));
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
        APP.curves.set([Curve::new(); ROWS.len()]);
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
        let mut curves = APP.curves.get();
        for (curve, values) in curves.iter_mut().zip(new) {
            curve.push(values.load);
        }
        APP.curves.set(curves);
        if APP.visible.get() {
            let moving = APP.painter.borrow().look().theme == Theme::History;
            for row in (0..ROWS.len()).filter(|&row| moving || old[row] != new[row]) {
                draw_row(row);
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
        let (size, gap) = {
            let painter = APP.painter.borrow();
            (painter.size(), SCREEN_GAP * painter.dpi() as i32 / 96)
        };
        let POINT { x, y } = position.unwrap_or_else(|| {
            let mut area: RECT = zeroed();
            SystemParametersInfoW(SPI_GETWORKAREA, 0, (&raw mut area).cast(), 0);
            POINT {
                x: area.right - size.cx - gap,
                y: area.bottom - size.cy - gap,
            }
        });
        let flags = SWP_NOZORDER | SWP_NOACTIVATE;
        SetWindowPos(window, null_mut(), x, y, size.cx, size.cy, flags);
        InvalidateRect(window, null(), 0);
    }
}

// Looks

unsafe fn set_look(window: HWND, look: Look, dpi: u32) {
    APP.painter.borrow_mut().set(look, dpi);
    unsafe {
        set_frame(window, &look);
        // The button moved; the next hover creates a new tooltip.
        DestroyWindow(APP.tooltip.replace(null_mut()));
    }
}

/// Applies and remembers what was chosen in the menu.
unsafe fn change_look(window: HWND, look: Look) {
    unsafe {
        let mut old: RECT = zeroed();
        GetWindowRect(window, &mut old);
        let dpi = APP.painter.borrow().dpi();
        set_look(window, look, dpi);
        look.save();

        // Keeps the distance to those edges of the screen that are closest.
        let mut monitor: MONITORINFO = zeroed();
        monitor.cbSize = size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(
            MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST),
            &mut monitor,
        );
        let screen = monitor.rcWork;
        let keep = |start: i32, end: i32, screen: i32, size: i32| {
            if start + end > screen {
                end - size
            } else {
                start
            }
        };
        let size = APP.painter.borrow().size();
        let position = POINT {
            x: keep(old.left, old.right, screen.left + screen.right, size.cx),
            y: keep(old.top, old.bottom, screen.top + screen.bottom, size.cy),
        };
        place(window, Some(position));
        release_memory();
    }
}

/// Tells the window manager which parts of the window to draw: see-through
/// background, edge, round corners and shadow.
unsafe fn set_frame(window: HWND, look: &Look) {
    type SetAttribute = unsafe extern "system" fn(HWND, u32, *const c_void, u32) -> HRESULT;
    type BlurBehind = unsafe extern "system" fn(HWND, *const DWM_BLURBEHIND) -> HRESULT;
    let dwm = Library::load(w!("dwmapi.dll"));
    unsafe {
        let function: Option<SetAttribute> = dwm.function(s!("DwmSetWindowAttribute"));
        if let Some(set_attribute) = function {
            let corners = if look.opacity > 0 {
                DWMWCP_ROUND
            } else {
                DWMWCP_DONOTROUND
            };
            let edge = if look.theme == Theme::Glass {
                rgb(190, 190, 190)
            } else {
                DWMWA_COLOR_DEFAULT
            };
            for (attribute, value) in [
                (DWMWA_WINDOW_CORNER_PREFERENCE, corners as u32),
                (DWMWA_BORDER_COLOR, edge),
            ] {
                let size = size_of_val(&value) as u32;
                set_attribute(window, attribute as u32, (&raw const value).cast(), size);
            }
        }

        let function: Option<BlurBehind> = dwm.function(s!("DwmEnableBlurBehindWindow"));
        if let Some(blur_behind) = function {
            // Since Windows 8 this no longer blurs, but still makes the window
            // see-through. The empty region is what switches off the rest.
            let region = CreateRectRgn(0, 0, -1, -1);
            let blur = DWM_BLURBEHIND {
                dwFlags: DWM_BB_ENABLE | DWM_BB_BLURREGION,
                fEnable: (look.opacity < 100).into(),
                hRgnBlur: region,
                fTransitionOnMaximized: 0,
            };
            blur_behind(window, &blur);
            DeleteObject(region);
        }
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
        let look = APP.painter.borrow().look();
        add_table(menu, w!("Theme"), MENU_THEME, &THEMES, &look.theme, false);
        add_table(
            menu,
            w!("Accent colour"),
            MENU_ACCENT,
            &ACCENTS,
            &look.accent,
            true,
        );
        add_table(
            menu,
            w!("Background"),
            MENU_BACKGROUND,
            &BACKGROUNDS,
            &look.background,
            true,
        );
        add_table(
            menu,
            w!("Background opacity"),
            MENU_OPACITY,
            &OPACITIES,
            &look.opacity,
            false,
        );
        add_table(menu, w!("Size"), MENU_SIZE, &SIZES, &look.size, false);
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
            choice => {
                if let Some(new) = chosen_look(window, look, choice) {
                    change_look(window, new);
                }
            }
        }
    }
}

/// Adds a submenu with everything in `table`, and with a dialog for any other
/// colour if there is a `custom` choice.
unsafe fn add_table<T: PartialEq>(
    menu: HMENU,
    title: PCWSTR,
    first: usize,
    table: &[(PCWSTR, T)],
    current: &T,
    custom: bool,
) {
    let custom = custom.then_some((w!("Custom..."), None));
    let known = table.iter().any(|(_, value)| value == current);
    unsafe {
        let submenu = CreatePopupMenu();
        let entries = table.iter().map(|(name, value)| (*name, Some(value)));
        for (index, (name, value)) in entries.chain(custom).enumerate() {
            let checked = value.map_or(!known, |value| value == current);
            let flags = if checked { MF_CHECKED } else { MF_UNCHECKED };
            AppendMenuW(submenu, MF_STRING | flags, first + index, name);
        }
        AppendMenuW(menu, MF_POPUP, submenu as usize, title);
    }
}

/// `look` with the one thing changed that was chosen in the menu.
fn chosen_look(window: HWND, look: Look, choice: usize) -> Option<Look> {
    let index = choice % 100;
    let color = |table: &[(PCWSTR, COLORREF)], current| match table.get(index) {
        Some(&(_, color)) => Some(color),
        None => look::pick_color(window, current),
    };
    Some(match choice - index {
        MENU_THEME => look.with_theme(THEMES.get(index)?.1),
        MENU_ACCENT => Look {
            accent: color(&ACCENTS, look.accent)?,
            ..look
        },
        MENU_BACKGROUND => Look {
            background: color(&BACKGROUNDS, look.background)?,
            ..look
        },
        MENU_OPACITY => Look {
            opacity: OPACITIES.get(index)?.1,
            ..look
        },
        MENU_SIZE => Look {
            size: SIZES.get(index)?.1,
            ..look
        },
        _ => return None,
    })
}

// CPU temperature

/// The CPU's temperature column, which is also the top right corner.
fn button_rect() -> RECT {
    APP.painter.borrow().temperature_rect(CPU)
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
    unsafe { InvalidateRect(window, &button_rect(), 0) };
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

/// Draws everything, which is rarely needed: [`tick`] only draws what changed.
unsafe fn paint(window: HWND) {
    unsafe {
        let mut state: PAINTSTRUCT = zeroed();
        BeginPaint(window, &mut state);
        APP.painter.borrow_mut().draw_margins(APP.dc.get());
        for row in 0..ROWS.len() {
            draw_row(row);
        }
        EndPaint(window, &state);
    }
}

fn draw_row(row: usize) {
    let column = match APP.cpu_column.get() {
        CpuColumn::Button if row == CPU => Column::Shield,
        CpuColumn::Installing(_) if row == CPU => Column::Dots,
        _ => Column::Temperature,
    };
    let (values, curve) = (APP.reading.get()[row], &APP.curves.get()[row]);
    let mut painter = APP.painter.borrow_mut();
    painter.draw_row(APP.dc.get(), row, values, curve, column);
}
