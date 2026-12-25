//! The temperature sensor inside Intel CPUs, read through the PawnIO driver.
//!
//! Only kernel code may read this sensor. PawnIO is a signed driver that does
//! so for administrators, and only runs modules signed by its author. The
//! module used here can read a fixed list of CPU registers and write none.

use core::mem::size_of_val;
use core::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE,
    INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::core::PCWSTR;
use windows_sys::w;

/// See res/pawnio/README.md for its origin and license.
static MODULE: &[u8] = include_bytes!("../../res/pawnio/IntelMSR.bin");

const DEVICE: PCWSTR = w!(r"\\?\GLOBALROOT\Device\PawnIO");
const LOAD_MODULE: u32 = 0xA1B2_2084;
const CALL_FUNCTION: u32 = 0xA1B2_2104;

const TEMPERATURE_TARGET: u64 = 0x1A2;
const PACKAGE_THERM_STATUS: u64 = 0x1B1;

pub struct CpuTemperature {
    device: HANDLE,
    /// The temperature at which the CPU throttles; the sensor counts down from it.
    limit: u8,
}

impl CpuTemperature {
    /// Whether this is an Intel CPU with a sensor for the whole package.
    #[cfg(target_arch = "x86_64")]
    pub fn supported() -> bool {
        use core::arch::x86_64::__cpuid;
        let vendor = __cpuid(0);
        let intel = [vendor.ebx, vendor.edx, vendor.ecx].map(u32::to_le_bytes)
            == [*b"Genu", *b"ineI", *b"ntel"];
        intel && vendor.eax >= 6 && __cpuid(6).eax & (1 << 6) != 0
    }

    #[cfg(not(target_arch = "x86_64"))]
    pub fn supported() -> bool {
        false
    }

    /// Fails without administrator rights or without the driver.
    pub fn open() -> Option<Self> {
        let mut sensor = Self {
            device: open_device()?,
            limit: 0,
        };
        let loaded = unsafe {
            DeviceIoControl(
                sensor.device,
                LOAD_MODULE,
                MODULE.as_ptr().cast(),
                MODULE.len() as u32,
                null_mut(),
                0,
                &mut 0,
                null_mut(),
            )
        };
        if loaded == 0 {
            return None;
        }
        sensor.limit = limit(sensor.register(TEMPERATURE_TARGET)?)?;
        Some(sensor)
    }

    pub fn read(&self) -> Option<u8> {
        let status = self.register(PACKAGE_THERM_STATUS)?;
        Some(degrees(self.limit, status))
    }

    fn register(&self, number: u64) -> Option<u64> {
        #[repr(C)]
        struct Call {
            function: [u8; 32],
            argument: u64,
        }
        let mut call = Call {
            function: [0; 32],
            argument: number,
        };
        let name = b"ioctl_read_msr";
        call.function[..name.len()].copy_from_slice(name);

        let mut value = 0u64;
        let done = unsafe {
            DeviceIoControl(
                self.device,
                CALL_FUNCTION,
                (&raw const call).cast(),
                size_of_val(&call) as u32,
                (&raw mut value).cast(),
                size_of_val(&value) as u32,
                &mut 0,
                null_mut(),
            )
        };
        (done != 0).then_some(value)
    }
}

impl Drop for CpuTemperature {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.device) };
    }
}

/// Without administrator rights the driver refuses access, but that it answers
/// at all shows that it is there.
pub fn driver_installed() -> bool {
    match open_device() {
        Some(device) => {
            unsafe { CloseHandle(device) };
            true
        }
        None => unsafe { GetLastError() == ERROR_ACCESS_DENIED },
    }
}

fn open_device() -> Option<HANDLE> {
    let device = unsafe {
        CreateFileW(
            DEVICE,
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            null(),
            OPEN_EXISTING,
            0,
            null_mut(),
        )
    };
    (device != INVALID_HANDLE_VALUE).then_some(device)
}

fn limit(target: u64) -> Option<u8> {
    let limit = (target >> 16) as u8;
    (limit > 0).then_some(limit)
}

fn degrees(limit: u8, status: u64) -> u8 {
    limit.saturating_sub((status >> 16) as u8 & 0x7f)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_become_degrees() {
        // A limit of 100 °C, and a package 55 °C below it.
        assert_eq!(limit(0x0064_0000), Some(100));
        assert_eq!(degrees(100, 0x8837_0000), 45);
        // The status bits around the reading must not leak into it.
        assert_eq!(degrees(100, 0xFF80_FFFF), 100);
        assert_eq!(limit(0), None);
    }
}
