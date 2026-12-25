//! CPU and memory load from the kernel, GPU load and temperature from the
//! graphics kernel.
//!
//! The GPU calls are those behind Task Manager's GPU page. They work with every
//! vendor's driver and need no helper process, service or extra DLL.

use core::mem::{size_of, zeroed};

use windows_sys::Wdk::Graphics::Direct3D::*;
use windows_sys::Win32::Foundation::{FILETIME, LUID};
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::GetSystemTimes;

use super::cpu_temperature::CpuTemperature;
use crate::reading::{Counter, Reading, Values};

const MAX_ADAPTERS: usize = 16;
const MAX_ENGINES: usize = 64;
/// Asking for one engine makes the driver ask the GPU, which takes about a
/// millisecond. So only the 3D engine is read every time, the others in turns.
const TURNS: usize = 4;

const RENDER_SUPPORTED: u32 = 1 << 0;
const SOFTWARE_DEVICE: u32 = 1 << 2;

pub struct Sensors {
    cpu: Counter,
    cpu_temperature: Option<CpuTemperature>,
    gpu: Option<Gpu>,
}

impl Sensors {
    pub const fn new() -> Self {
        Self {
            cpu: Counter::new(),
            cpu_temperature: None,
            gpu: None,
        }
    }

    /// Returns whether the CPU temperature is available from now on.
    pub fn open_cpu_temperature(&mut self) -> bool {
        self.cpu_temperature = CpuTemperature::open();
        self.cpu_temperature.is_some()
    }

    /// Forgets the time before now, so that a pause does not count as load.
    pub fn restart(&mut self) {
        cpu_load(&mut self.cpu);
        match &mut self.gpu {
            Some(gpu) => gpu.restart(),
            None => self.gpu = Gpu::open(),
        }
    }

    /// CPU and GPU load are averages since the previous call.
    pub fn read(&mut self) -> Reading {
        let cpu = Values {
            load: cpu_load(&mut self.cpu),
            temperature: self.cpu_temperature.as_ref().and_then(CpuTemperature::read),
        };

        if self.gpu.is_none() {
            self.gpu = Gpu::open();
        }
        let load = self.gpu.as_mut().and_then(Gpu::load);
        if load.is_none() {
            // The driver was updated or restarted: look for the GPU again next time.
            self.gpu = None;
        }
        let gpu = Values {
            load,
            temperature: self.gpu.as_ref().and_then(Gpu::temperature),
        };

        let ram = Values {
            load: memory(),
            temperature: None,
        };
        [cpu, gpu, ram]
    }
}

fn cpu_load(counter: &mut Counter) -> Option<u8> {
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut idle, mut kernel, mut user) = (zero, zero, zero);
    if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
        return None;
    }
    let ticks = |time: FILETIME| (time.dwHighDateTime as u64) << 32 | time.dwLowDateTime as u64;
    // Windows counts idle time as kernel time.
    let total = ticks(kernel) + ticks(user);
    Some(counter.update(total.saturating_sub(ticks(idle)), total))
}

fn memory() -> Option<u8> {
    unsafe {
        let mut status: MEMORYSTATUSEX = zeroed();
        status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        (GlobalMemoryStatusEx(&mut status) != 0).then_some(status.dwMemoryLoad as u8)
    }
}

/// Time in the 100 ns units the graphics kernel counts in.
fn now() -> u64 {
    let (mut ticks, mut per_second) = (0, 1);
    unsafe {
        QueryPerformanceCounter(&mut ticks);
        QueryPerformanceFrequency(&mut per_second);
    }
    (ticks as u128 * 10_000_000 / per_second as u128) as u64
}

struct Gpu {
    handle: u32,
    luid: LUID,
    engine_count: usize,
    engines: [Engine; MAX_ENGINES],
    turn: usize,
}

/// 3D, compute, copy, video decode and so on. The first one is 3D.
#[derive(Clone, Copy)]
struct Engine {
    counter: Counter,
    load: u8,
}

impl Gpu {
    /// Opens the hardware GPU with the most dedicated memory.
    fn open() -> Option<Self> {
        unsafe {
            let mut adapters: [D3DKMT_ADAPTERINFO; MAX_ADAPTERS] = zeroed();
            let mut list = D3DKMT_ENUMADAPTERS2 {
                NumAdapters: MAX_ADAPTERS as u32,
                pAdapters: adapters.as_mut_ptr(),
            };
            if D3DKMTEnumAdapters2(&mut list) < 0 {
                return None;
            }

            let mut best: Option<(u64, D3DKMT_ADAPTERINFO)> = None;
            for adapter in adapters.iter().take(list.NumAdapters as usize) {
                let vram = dedicated_memory(adapter.hAdapter);
                let better = match (vram, &best) {
                    (Some(vram), Some((most, _))) => vram > *most,
                    (Some(_), None) => true,
                    (None, _) => false,
                };
                if !better {
                    close(adapter.hAdapter);
                } else if let Some((_, previous)) = best.replace((vram.unwrap_or(0), *adapter)) {
                    close(previous.hAdapter);
                }
            }

            let (_, adapter) = best?;
            let mut gpu = Self {
                handle: adapter.hAdapter,
                luid: adapter.AdapterLuid,
                engine_count: 0,
                engines: [Engine {
                    counter: Counter::new(),
                    load: 0,
                }; MAX_ENGINES],
                turn: 0,
            };
            let info = gpu.statistics(D3DKMT_QUERYSTATISTICS_ADAPTER, 0)?;
            gpu.engine_count = (info.AdapterInformation.NodeCount as usize).min(MAX_ENGINES);
            gpu.restart();
            Some(gpu)
        }
    }

    fn restart(&mut self) {
        for index in 0..self.engine_count {
            self.read_engine(index);
            self.engines[index].load = 0;
        }
    }

    /// Load of the busiest engine, as in Task Manager.
    fn load(&mut self) -> Option<u8> {
        self.turn = (self.turn + 1) % TURNS;
        for index in 0..self.engine_count {
            if index == 0 || index % TURNS == self.turn {
                self.read_engine(index)?;
            }
        }
        self.engines[..self.engine_count]
            .iter()
            .map(|engine| engine.load)
            .max()
    }

    fn read_engine(&mut self, index: usize) -> Option<()> {
        let node = self.statistics(D3DKMT_QUERYSTATISTICS_NODE, index as u32)?;
        let busy = unsafe { node.NodeInformation.GlobalInformation.RunningTime } as u64;
        let engine = &mut self.engines[index];
        engine.load = engine.counter.update(busy, now());
        Some(())
    }

    fn temperature(&self) -> Option<u8> {
        unsafe {
            let mut data: D3DKMT_ADAPTER_PERFDATA = zeroed();
            query(self.handle, KMTQAITYPE_ADAPTERPERFDATA, &mut data)?;
            // Tenths of a degree; zero means the driver has no sensor.
            let degrees = (data.Temperature + 5) / 10;
            (degrees > 0).then_some(degrees.min(u8::MAX as u32) as u8)
        }
    }

    fn statistics(&self, kind: i32, engine: u32) -> Option<D3DKMT_QUERYSTATISTICS_RESULT> {
        unsafe {
            let mut request: D3DKMT_QUERYSTATISTICS = zeroed();
            request.Type = kind;
            request.AdapterLuid = self.luid;
            request.Anonymous.QueryNode.NodeId = engine;
            // Declared as input only, but the kernel writes the result into it.
            let status = D3DKMTQueryStatistics(&raw mut request);
            (status >= 0).then_some(request.QueryResult)
        }
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        close(self.handle);
    }
}

fn close(handle: u32) {
    unsafe { D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: handle }) };
}

/// Dedicated memory of a hardware GPU, `None` for software and display-only adapters.
fn dedicated_memory(handle: u32) -> Option<u64> {
    unsafe {
        let mut flags = 0u32;
        query(handle, KMTQAITYPE_ADAPTERTYPE, &mut flags)?;
        if flags & RENDER_SUPPORTED == 0 || flags & SOFTWARE_DEVICE != 0 {
            return None;
        }
        let mut size: D3DKMT_SEGMENTSIZEINFO = zeroed();
        query(handle, KMTQAITYPE_GETSEGMENTSIZE, &mut size)?;
        Some(size.DedicatedVideoMemorySize)
    }
}

/// `T` must be the structure that belongs to `kind`.
unsafe fn query<T>(handle: u32, kind: KMTQUERYADAPTERINFOTYPE, data: &mut T) -> Option<()> {
    let mut request = D3DKMT_QUERYADAPTERINFO {
        hAdapter: handle,
        Type: kind,
        pPrivateDriverData: (&raw mut *data).cast(),
        PrivateDriverDataSize: size_of::<T>() as u32,
    };
    (unsafe { D3DKMTQueryAdapterInfo(&mut request) } >= 0).then_some(())
}
