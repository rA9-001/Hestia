//! CPU and memory load from the kernel, GPU load and temperature from the
//! graphics kernel.
//!
//! The GPU calls are those behind Task Manager's GPU page. They work with every
//! vendor's driver and need no helper process, service or extra DLL.

use core::mem::{size_of, zeroed};

use windows_sys::Wdk::Graphics::Direct3D::*;
use windows_sys::Wdk::System::SystemInformation::{
    NtQuerySystemInformation, SystemPerformanceInformation,
};
use windows_sys::Win32::Foundation::LUID;
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{ALL_PROCESSOR_GROUPS, GetActiveProcessorCount};
use windows_sys::Win32::System::WindowsProgramming::QueryUnbiasedInterruptTimePrecise;

use super::cpu_temperature::CpuTemperature;
use crate::reading::{Counter, Reading, Values, percent};

const MAX_ADAPTERS: usize = 16;
const MAX_ENGINES: usize = 32;
const PAGE_SIZE: u64 = 4096;

const RENDER_SUPPORTED: u32 = 1 << 0;
const SOFTWARE_DEVICE: u32 = 1 << 2;

pub struct Sensors {
    system: System,
    cpu_temperature: Option<CpuTemperature>,
    gpu: Option<Gpu>,
}

impl Sensors {
    pub const fn new() -> Self {
        Self {
            system: System::new(),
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
        self.system.restart();
        match &mut self.gpu {
            Some(gpu) => gpu.restart(),
            None => self.gpu = Gpu::open(),
        }
    }

    /// CPU and GPU load are averages since the previous call.
    pub fn read(&mut self) -> Reading {
        let (cpu, ram) = self.system.read().unzip();
        let cpu = Values {
            load: cpu,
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
            load: ram,
            temperature: None,
        };
        [cpu, gpu, ram]
    }
}

/// The start of what Windows calls SYSTEM_PERFORMANCE_INFORMATION. It answers
/// for all processors and the memory at once, at a quarter of the price of
/// GetSystemTimes and GlobalMemoryStatusEx.
#[repr(C)]
struct Performance {
    /// Of all processors together, in units of 100 ns.
    idle_time: u64,
    io: [u32; 9],
    available_pages: u32,
    rest: [u32; 66],
}

struct System {
    cpu: Counter,
    processors: u64,
    pages: u64,
}

impl System {
    const fn new() -> Self {
        Self {
            cpu: Counter::new(),
            processors: 0,
            pages: 0,
        }
    }

    fn restart(&mut self) {
        unsafe {
            self.processors = GetActiveProcessorCount(ALL_PROCESSOR_GROUPS).into();
            let mut memory: MEMORYSTATUSEX = zeroed();
            memory.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
            GlobalMemoryStatusEx(&mut memory);
            self.pages = memory.ullTotalPhys / PAGE_SIZE;
        }
        self.read();
    }

    /// Load of the CPU since the previous call, and of the memory right now.
    fn read(&mut self) -> Option<(u8, u8)> {
        let info = unsafe {
            let mut info: Performance = zeroed();
            let status = NtQuerySystemInformation(
                SystemPerformanceInformation,
                (&raw mut info).cast(),
                size_of::<Performance>() as u32,
                &mut 0,
            );
            (status >= 0).then_some(info)?
        };
        let total = now() * self.processors;
        let cpu = self.cpu.update(total.wrapping_sub(info.idle_time), total);
        let used = self.pages.saturating_sub(info.available_pages.into());
        Some((cpu, percent(used, self.pages)))
    }
}

/// Time the PC was awake since it started, in units of 100 ns.
fn now() -> u64 {
    let mut time = 0;
    unsafe { QueryUnbiasedInterruptTimePrecise(&mut time) };
    time
}

struct Gpu {
    handle: u32,
    luid: LUID,
    engine_count: usize,
    engines: [Engine; MAX_ENGINES],
    /// The engines that were last read besides 3D: one that is in use, and one
    /// that has not done anything since the PC started.
    turn: usize,
    idle_turn: usize,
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
                idle_turn: 0,
            };
            let info = gpu.statistics(D3DKMT_QUERYSTATISTICS_ADAPTER, 0)?;
            gpu.engine_count = (info.AdapterInformation.NodeCount as usize).min(MAX_ENGINES);
            for index in 0..gpu.engine_count {
                gpu.read_engine(index)?;
                gpu.engines[index].load = 0;
            }
            Some(gpu)
        }
    }

    fn restart(&mut self) {
        for index in 0..self.engine_count {
            if self.engines[index].counter.moved() {
                self.read_engine(index);
            }
            self.engines[index].load = 0;
        }
    }

    /// Load of the busiest engine, as in Task Manager.
    ///
    /// Asking for one engine can make the driver ask the GPU, which takes half a
    /// millisecond and is most of what Hestia costs. So besides 3D only one
    /// other engine is read each time.
    fn load(&mut self) -> Option<u8> {
        self.read_engine(0)?;
        let next = self.next_engine();
        if next != 0 {
            self.read_engine(next)?;
        }
        self.engines[..self.engine_count]
            .iter()
            .map(|engine| engine.load)
            .max()
    }

    /// Goes round the engines in use, with one unused engine after each round.
    fn next_engine(&mut self) -> usize {
        let after = |index: usize, moved: bool| {
            (index + 1..self.engine_count).find(|&i| self.engines[i].counter.moved() == moved)
        };
        if let Some(next) = after(self.turn, true) {
            self.turn = next;
            return next;
        }
        self.turn = 0;
        let next = after(self.idle_turn, false).or_else(|| after(0, false));
        self.idle_turn = next.unwrap_or(0);
        self.idle_turn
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

#[cfg(test)]
mod tests {
    use super::*;

    fn gpu(engine_count: usize, used: &[usize]) -> Gpu {
        let engine = Engine {
            counter: Counter::new(),
            load: 0,
        };
        let mut gpu = Gpu {
            handle: 0,
            luid: unsafe { zeroed() },
            engine_count,
            engines: [engine; MAX_ENGINES],
            turn: 0,
            idle_turn: 0,
        };
        for &index in used {
            gpu.engines[index].counter.update(1, 1);
        }
        gpu
    }

    #[test]
    fn engines_in_use_take_turns_and_unused_ones_follow_now_and_then() {
        let mut gpu = gpu(6, &[0, 2, 5]);
        let turns: Vec<_> = (0..12).map(|_| gpu.next_engine()).collect();
        assert_eq!(turns, [2, 5, 1, 2, 5, 3, 2, 5, 4, 2, 5, 1]);
    }

    #[test]
    fn a_gpu_with_one_engine_has_no_other_to_read() {
        let mut gpu = gpu(1, &[0]);
        assert_eq!([gpu.next_engine(), gpu.next_engine()], [0, 0]);
    }

    #[test]
    fn cpu_and_memory_are_measured() {
        let mut system = System::new();
        system.restart();
        std::thread::sleep(std::time::Duration::from_millis(50));
        let (cpu, ram) = system.read().unwrap();
        assert!(cpu <= 100);
        assert!((1..100).contains(&ram));
    }
}
