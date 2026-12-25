//! System DLLs that are only needed for a moment. Loading them by hand keeps
//! them out of memory the rest of the time, and never picks up a file of the
//! same name that lies next to the program.

use core::mem::transmute_copy;
use core::ptr::null_mut;

use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_sys::core::{PCSTR, PCWSTR};

/// Unloaded again when dropped.
pub struct Library(HMODULE);

impl Library {
    pub fn load(name: PCWSTR) -> Self {
        Self(unsafe { LoadLibraryExW(name, null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) })
    }

    /// `F` must be the type of the function called `name`.
    pub unsafe fn function<F>(&self, name: PCSTR) -> Option<F> {
        unsafe { GetProcAddress(self.0, name).map(|function| transmute_copy(&function)) }
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        unsafe { FreeLibrary(self.0) };
    }
}
