//! Starting as administrator and installing the PawnIO driver. Both only ever
//! happen after a click on the shield.

use core::mem::{forget, size_of, zeroed};
use core::ptr::{null, null_mut};
use core::slice;

use windows_sys::Win32::Foundation::{HANDLE, HWND};
use windows_sys::Win32::System::Environment::GetCommandLineW;
use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_DOENVSUBST, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNORMAL};
use windows_sys::core::{BOOL, PCWSTR};
use windows_sys::{s, w};

use super::library::Library;

/// How this instance was started.
#[derive(Clone, Copy, PartialEq)]
pub enum Start {
    /// By the user.
    Normal,
    /// By an instance without administrator rights, to take its place.
    Replace,
    /// The same, and the driver has yet to be installed.
    ReplaceAndInstall,
}

pub fn start() -> Start {
    let line = unsafe {
        let line = GetCommandLineW();
        let length = (0..).take_while(|&i| *line.add(i) != 0).count();
        slice::from_raw_parts(line, length)
    };
    if ends_with(line, " /replace") {
        Start::Replace
    } else if ends_with(line, " /install") {
        Start::ReplaceAndInstall
    } else {
        Start::Normal
    }
}

/// Ignores trailing spaces, which some programs add when starting another.
fn ends_with(line: &[u16], end: &str) -> bool {
    let spaces = line.iter().rev().take_while(|&&unit| unit == 0x20).count();
    let line = &line[..line.len() - spaces];
    line.len() >= end.len()
        && line[line.len() - end.len()..]
            .iter()
            .zip(end.bytes())
            .all(|(&unit, byte)| unit == byte.into())
}

pub fn is_admin() -> bool {
    type IsUserAnAdmin = unsafe extern "system" fn() -> BOOL;
    let shell = Library::load(w!("shell32.dll"));
    unsafe {
        let function: Option<IsUserAnAdmin> = shell.function(s!("IsUserAnAdmin"));
        function.is_some_and(|is_user_an_admin| is_user_an_admin() != 0)
    }
}

/// Asks for administrator rights and, if granted, starts a second instance,
/// which then closes this one.
pub fn restart(window: HWND, install: bool) {
    let mut path = [0; 520];
    let length = unsafe { GetModuleFileNameW(null_mut(), path.as_mut_ptr(), path.len() as u32) };
    if (1..path.len()).contains(&(length as usize)) {
        let mode = if install {
            w!("/install")
        } else {
            w!("/replace")
        };
        launch(window, w!("runas"), path.as_ptr(), mode, SW_SHOWNORMAL);
    }
}

/// Has winget, which is part of Windows, download, check and install the driver.
pub fn install_driver(window: HWND) -> Option<HANDLE> {
    launch(
        window,
        null(),
        w!(r"%LOCALAPPDATA%\Microsoft\WindowsApps\winget.exe"),
        w!(
            "install --exact --id namazso.PawnIO --source winget --silent --disable-interactivity --accept-source-agreements --accept-package-agreements"
        ),
        SW_HIDE,
    )
}

/// Goes through Explorer, so that the browser does not run as administrator.
pub fn open_driver_page(window: HWND) {
    launch(
        window,
        null(),
        w!(r"%SystemRoot%\explorer.exe"),
        w!("https://pawnio.eu/"),
        SW_SHOWNORMAL,
    );
}

fn launch(
    window: HWND,
    verb: PCWSTR,
    file: PCWSTR,
    parameters: PCWSTR,
    show: i32,
) -> Option<HANDLE> {
    type ShellExecuteEx = unsafe extern "system" fn(*mut SHELLEXECUTEINFOW) -> BOOL;
    let shell = Library::load(w!("shell32.dll"));
    unsafe {
        let execute: ShellExecuteEx = shell.function(s!("ShellExecuteExW"))?;
        // The call may leave threads behind that still run code of the DLL.
        forget(shell);

        let mut info: SHELLEXECUTEINFOW = zeroed();
        info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI;
        if *file == u16::from(b'%') {
            info.fMask |= SEE_MASK_DOENVSUBST;
        }
        info.hwnd = window;
        info.lpVerb = verb;
        info.lpFile = file;
        info.lpParameters = parameters;
        info.nShow = show;
        (execute(&mut info) != 0).then_some(info.hProcess)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};

    #[test]
    fn only_the_last_argument_counts() {
        let line = |text: &str| text.encode_utf16().collect::<Vec<_>>();
        assert!(ends_with(
            &line(r#""C:\a b\hestia.exe" /replace"#),
            " /replace"
        ));
        assert!(!ends_with(&line(r#""C:/replace/hestia.exe""#), " /replace"));
        assert!(ends_with(&line("hestia.exe /replace  "), " /replace"));
        assert!(!ends_with(&line("x"), " /replace"));
        assert!(!ends_with(&line("  "), " /replace"));
    }

    #[test]
    fn programs_start_from_paths_with_variables() {
        let file = w!(r"%SystemRoot%\System32\cmd.exe");
        let process = launch(null_mut(), null(), file, w!("/c exit 7"), SW_HIDE).unwrap();
        let mut code = 0;
        unsafe {
            WaitForSingleObject(process, 10_000);
            GetExitCodeProcess(process, &mut code);
        }
        assert_eq!(code, 7);
    }
}
