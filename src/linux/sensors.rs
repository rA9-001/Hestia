//! Memory from /proc, GPU from sysfs (amdgpu) or NVIDIA's own library.

use std::ffi::{CStr, c_int, c_uint, c_void};
use std::fs::{self, File};
use std::os::unix::fs::FileExt;
use std::path::Path;

use crate::reading::{Reading, percent};

pub struct Sensors {
    meminfo: Option<File>,
    gpu: Option<Gpu>,
}

/// Files stay open and are read again from the start on every tick.
enum Gpu {
    Nvidia(Nvidia),
    Amd {
        load: File,
        temperature: Option<File>,
    },
}

impl Sensors {
    pub fn new() -> Self {
        let gpu = Nvidia::open().map(Gpu::Nvidia).or_else(open_amd);
        Self {
            meminfo: File::open("/proc/meminfo").ok(),
            gpu,
        }
    }

    pub fn read(&self) -> Reading {
        let mut buffer = [0; 512];
        let memory = self
            .meminfo
            .as_ref()
            .and_then(|file| memory(read(file, &mut buffer)?));
        let (load, temperature) = match &self.gpu {
            None => (None, None),
            Some(Gpu::Nvidia(nvidia)) => (nvidia.load(), nvidia.temperature()),
            Some(Gpu::Amd { load, temperature }) => {
                // The hwmon interface reports thousandths of a degree.
                let degrees = temperature
                    .as_ref()
                    .and_then(number)
                    .map(|t| (t + 500) / 1000);
                (
                    number(load).map(|load| percent(load, 100)),
                    degrees.map(|t| t.min(255) as u8),
                )
            }
        };
        [memory, load, temperature]
    }
}

fn read<'a>(file: &File, buffer: &'a mut [u8]) -> Option<&'a str> {
    let length = file.read_at(buffer, 0).ok()?;
    std::str::from_utf8(&buffer[..length]).ok()
}

fn number(file: &File) -> Option<u64> {
    read(file, &mut [0; 24])?.trim().parse().ok()
}

fn memory(meminfo: &str) -> Option<u8> {
    let field = |name| {
        let line = meminfo.lines().find_map(|line| line.strip_prefix(name))?;
        line.split_whitespace().next()?.parse::<u64>().ok()
    };
    let total = field("MemTotal:")?;
    Some(percent(
        total.saturating_sub(field("MemAvailable:")?),
        total,
    ))
}

/// Picks the amdgpu card with the most video memory.
fn open_amd() -> Option<Gpu> {
    let cards = fs::read_dir("/sys/class/drm").ok()?.flatten();
    let devices = cards.map(|card| card.path().join("device"));
    let device = devices
        .filter(|device| device.join("gpu_busy_percent").exists())
        .max_by_key(|device| {
            File::open(device.join("mem_info_vram_total"))
                .ok()
                .as_ref()
                .and_then(number)
        })?;
    Some(Gpu::Amd {
        load: File::open(device.join("gpu_busy_percent")).ok()?,
        temperature: open_temperature(&device),
    })
}

fn open_temperature(device: &Path) -> Option<File> {
    let sensors = fs::read_dir(device.join("hwmon")).ok()?.flatten();
    sensors
        .into_iter()
        .find_map(|sensor| File::open(sensor.path().join("temp1_input")).ok())
}

#[repr(C)]
#[derive(Default)]
struct Utilization {
    gpu: c_uint,
    memory: c_uint,
}

type Init = unsafe extern "C" fn() -> c_int;
type GetHandle = unsafe extern "C" fn(c_uint, *mut *mut c_void) -> c_int;
type GetUtilization = unsafe extern "C" fn(*mut c_void, *mut Utilization) -> c_int;
type GetTemperature = unsafe extern "C" fn(*mut c_void, c_int, *mut c_uint) -> c_int;

/// The first NVIDIA GPU, through the library that ships with the driver.
struct Nvidia {
    device: *mut c_void,
    utilization: GetUtilization,
    temperature: GetTemperature,
}

impl Nvidia {
    fn open() -> Option<Self> {
        unsafe {
            let library = libc::dlopen(c"libnvidia-ml.so.1".as_ptr(), libc::RTLD_LAZY);
            if library.is_null() {
                return None;
            }
            let symbol = |name: &CStr| {
                let address = libc::dlsym(library, name.as_ptr());
                (!address.is_null()).then_some(address)
            };
            // SAFETY: the signatures are those in NVIDIA's nvml.h.
            let init: Init = std::mem::transmute(symbol(c"nvmlInit_v2")?);
            let get_handle: GetHandle =
                std::mem::transmute(symbol(c"nvmlDeviceGetHandleByIndex_v2")?);
            let utilization: GetUtilization =
                std::mem::transmute(symbol(c"nvmlDeviceGetUtilizationRates")?);
            let temperature: GetTemperature =
                std::mem::transmute(symbol(c"nvmlDeviceGetTemperature")?);

            let mut device = std::ptr::null_mut();
            if init() != 0 || get_handle(0, &mut device) != 0 {
                return None;
            }
            Some(Self {
                device,
                utilization,
                temperature,
            })
        }
    }

    fn load(&self) -> Option<u8> {
        let mut rates = Utilization::default();
        let status = unsafe { (self.utilization)(self.device, &mut rates) };
        (status == 0).then(|| percent(rates.gpu.into(), 100))
    }

    fn temperature(&self) -> Option<u8> {
        let mut degrees = 0;
        // 0 is the sensor on the GPU itself.
        let status = unsafe { (self.temperature)(self.device, 0, &mut degrees) };
        (status == 0).then(|| degrees.min(255) as u8)
    }
}

#[cfg(test)]
mod tests {
    use super::memory;

    #[test]
    fn memory_counts_reclaimable_cache_as_free() {
        let meminfo = "MemTotal:       1000 kB\nMemFree:         100 kB\nMemAvailable:    600 kB\n";
        assert_eq!(memory(meminfo), Some(40));
        assert_eq!(memory("MemTotal: 1000 kB\n"), None);
    }
}
