//! CPU and memory load from /proc, CPU temperature from hwmon, GPU from sysfs
//! (amdgpu) or NVIDIA's own library.

use std::ffi::{CStr, c_int, c_uint, c_void};
use std::fs::{self, File};
use std::os::unix::fs::FileExt;
use std::path::Path;

use crate::reading::{Counter, Reading, Values, percent};

/// Files stay open and are read again from the start on every tick.
pub struct Sensors {
    stat: Option<File>,
    cpu: Counter,
    cpu_temperature: Option<File>,
    meminfo: Option<File>,
    gpu: Option<Gpu>,
}

enum Gpu {
    Nvidia(Nvidia),
    Amd {
        load: File,
        temperature: Option<File>,
    },
}

impl Sensors {
    pub fn new() -> Self {
        Self {
            stat: File::open("/proc/stat").ok(),
            cpu: Counter::new(),
            cpu_temperature: open_cpu_temperature(),
            meminfo: File::open("/proc/meminfo").ok(),
            gpu: Nvidia::open().map(Gpu::Nvidia).or_else(open_amd),
        }
    }

    /// Forgets the time before now, so that a pause does not count as load.
    pub fn restart(&mut self) {
        self.cpu_load();
    }

    /// CPU load is the average since the previous call.
    pub fn read(&mut self) -> Reading {
        let cpu = Values {
            load: self.cpu_load(),
            temperature: self.cpu_temperature.as_ref().and_then(degrees),
        };
        let gpu = match &self.gpu {
            None => Values::default(),
            Some(Gpu::Nvidia(nvidia)) => Values {
                load: nvidia.load(),
                temperature: nvidia.temperature(),
            },
            Some(Gpu::Amd { load, temperature }) => Values {
                load: number(load).map(|load| percent(load, 100)),
                temperature: temperature.as_ref().and_then(degrees),
            },
        };
        let mut buffer = [0; 512];
        let meminfo = self.meminfo.as_ref();
        let ram = Values {
            load: meminfo.and_then(|file| memory(read(file, &mut buffer)?)),
            temperature: None,
        };
        [cpu, gpu, ram]
    }

    fn cpu_load(&mut self) -> Option<u8> {
        let (busy, total) = cpu_times(read(self.stat.as_ref()?, &mut [0; 256])?)?;
        Some(self.cpu.update(busy, total))
    }
}

fn read<'a>(file: &File, buffer: &'a mut [u8]) -> Option<&'a str> {
    let length = file.read_at(buffer, 0).ok()?;
    std::str::from_utf8(&buffer[..length]).ok()
}

fn number(file: &File) -> Option<u64> {
    read(file, &mut [0; 24])?.trim().parse().ok()
}

/// The hwmon interface reports thousandths of a degree.
fn degrees(file: &File) -> Option<u8> {
    number(file).map(|value| ((value + 500) / 1000).min(255) as u8)
}

/// Busy and total time of all cores together, from the first line of /proc/stat.
fn cpu_times(stat: &str) -> Option<(u64, u64)> {
    let fields = stat.lines().next()?.strip_prefix("cpu ")?;
    // user, nice, system, idle, iowait, irq, softirq, steal. The guest times
    // that follow are already part of user and nice.
    let mut times = [0u64; 8];
    for (time, field) in times.iter_mut().zip(fields.split_whitespace()) {
        *time = field.parse().ok()?;
    }
    let total = times.iter().sum::<u64>();
    Some((total.saturating_sub(times[3] + times[4]), total))
}

/// The sensor of the whole package on Intel (coretemp) and AMD (k10temp).
fn open_cpu_temperature() -> Option<File> {
    let mut sensors = fs::read_dir("/sys/class/hwmon").ok()?.flatten();
    sensors.find_map(|sensor| {
        let name = fs::read_to_string(sensor.path().join("name")).ok()?;
        matches!(name.trim(), "coretemp" | "k10temp" | "zenpower")
            .then(|| File::open(sensor.path().join("temp1_input")).ok())?
    })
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
    use super::{cpu_times, memory};

    #[test]
    fn cpu_times_leave_out_idle_and_guest_time() {
        let stat = "cpu  10 20 30 400 50 1 2 3 7 0\ncpu0 1 1 1 1 1 1 1 1 1 1\n";
        assert_eq!(cpu_times(stat), Some((66, 516)));
        assert_eq!(cpu_times("intr 1 2 3\n"), None);
    }

    #[test]
    fn memory_counts_reclaimable_cache_as_free() {
        let meminfo = "MemTotal:       1000 kB\nMemFree:         100 kB\nMemAvailable:    600 kB\n";
        assert_eq!(memory(meminfo), Some(40));
        assert_eq!(memory("MemTotal: 1000 kB\n"), None);
    }
}
