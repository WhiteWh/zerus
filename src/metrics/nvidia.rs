//! Windows GPU telemetry from the NVIDIA driver installed in System32.
use super::{FileExt, Path, Write, fs};
use serde::{Deserialize, Serialize};
use std::ffi::{CStr, c_char, c_void};
use windows_sys::Win32::{
    Foundation::{FARPROC, FreeLibrary, HMODULE},
    System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
};
use zerus_client_core::machine::GpuMetrics;

const MAX_GPUS: u32 = 16;
const CACHE_SECONDS: f64 = 5.;
const CONTENDED_CACHE_SECONDS: f64 = 2. * CACHE_SECONDS;
const CACHE_MAX_BYTES: u64 = 8_192;

struct Library(HMODULE);

impl Library {
    fn open() -> Option<Self> {
        // Load the installed driver library, never one from the working directory.
        let name: Vec<u16> = "nvml.dll\0".encode_utf16().collect();
        let module = unsafe {
            LoadLibraryExW(
                name.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        (!module.is_null()).then(|| Self(module))
    }

    fn symbol(&self, name: &CStr) -> FARPROC {
        unsafe { GetProcAddress(self.0, name.as_ptr().cast()) }
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        unsafe { FreeLibrary(self.0) };
    }
}

type Status = i32;
type Device = *mut c_void;
type Lifecycle = unsafe extern "C" fn() -> Status;
type DeviceCount = unsafe extern "C" fn(*mut u32) -> Status;
type DeviceByIndex = unsafe extern "C" fn(u32, *mut Device) -> Status;
type DeviceName = unsafe extern "C" fn(Device, *mut c_char, u32) -> Status;
type DeviceUtilization = unsafe extern "C" fn(Device, *mut Utilization) -> Status;
type DeviceMemory = unsafe extern "C" fn(Device, *mut Memory) -> Status;

#[repr(C)]
#[derive(Default)]
struct Utilization {
    gpu: u32,
    memory: u32,
}

#[repr(C)]
#[derive(Default)]
struct Memory {
    total: u64,
    free: u64,
    used: u64,
}

struct Shutdown(Lifecycle);

impl Drop for Shutdown {
    fn drop(&mut self) {
        unsafe { (self.0)() };
    }
}

fn sample() -> Option<Vec<GpuMetrics>> {
    let library = Library::open()?;
    macro_rules! function {
        ($name:expr, $signature:ty) => {{
            let address = library.symbol($name)?;
            // Each type matches the corresponding exported NVML C signature.
            unsafe { std::mem::transmute::<_, $signature>(address) }
        }};
    }
    let initialize = function!(c"nvmlInit_v2", Lifecycle);
    let shutdown = function!(c"nvmlShutdown", Lifecycle);
    let count_devices = function!(c"nvmlDeviceGetCount_v2", DeviceCount);
    let device_at = function!(c"nvmlDeviceGetHandleByIndex_v2", DeviceByIndex);
    let read_name = function!(c"nvmlDeviceGetName", DeviceName);
    let read_utilization = function!(c"nvmlDeviceGetUtilizationRates", DeviceUtilization);
    let read_memory = function!(c"nvmlDeviceGetMemoryInfo", DeviceMemory);
    if unsafe { initialize() } != 0 {
        return None;
    }
    // The shutdown guard is dropped before unloading the library.
    let _shutdown = Shutdown(shutdown);
    let mut count = 0;
    if unsafe { count_devices(&mut count) } != 0 {
        return None;
    }

    let mut gpus = Vec::new();
    for index in 0..count.min(MAX_GPUS) {
        let mut device = std::ptr::null_mut();
        if unsafe { device_at(index, &mut device) } != 0 || device.is_null() {
            continue;
        }
        let mut name = [0; 96];
        if unsafe { read_name(device, name.as_mut_ptr().cast(), name.len() as u32) } != 0 {
            continue;
        }
        let Ok(name) = CStr::from_bytes_until_nul(&name) else {
            continue;
        };
        let name = name.to_string_lossy();
        let name = name.trim();
        if name.is_empty() || name.chars().any(char::is_control) {
            continue;
        }

        let mut utilization = Utilization::default();
        let utilization_percent = (unsafe { read_utilization(device, &mut utilization) } == 0
            && utilization.gpu <= 100)
            .then_some(f64::from(utilization.gpu));
        let mut memory = Memory::default();
        let memory_available = unsafe { read_memory(device, &mut memory) } == 0
            && memory.total > 0
            && memory.used <= memory.total;
        if utilization_percent.is_some() || memory_available {
            gpus.push(GpuMetrics {
                name: name.to_owned(),
                utilization_percent,
                memory_used_bytes: memory_available.then_some(memory.used),
                memory_total_bytes: memory_available.then_some(memory.total),
            });
        }
    }

    Some(gpus)
}

#[derive(Deserialize, Serialize)]
struct GpuSample {
    uptime: f64,
    gpus: Vec<GpuMetrics>,
}

fn read_cache(path: &Path) -> Option<GpuSample> {
    use std::io::Read;
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(CACHE_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= CACHE_MAX_BYTES)
        .then(|| serde_json::from_slice(&bytes).ok())
        .flatten()
}

fn refresh(root: &Path, uptime: f64) -> std::io::Result<Vec<GpuMetrics>> {
    let directory = root.join("telemetry");
    crate::platform::private_dir(&directory)?;
    let path = directory.join("gpu.json");
    let is_fresh = |sample: &GpuSample| (0.0..CACHE_SECONDS).contains(&(uptime - sample.uptime));
    if let Some(previous) = read_cache(&path).filter(is_fresh) {
        return Ok(previous.gpus);
    }

    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(directory.join("gpu.lock"))?;
    if let Err(error) = lock.try_lock_exclusive() {
        // A concurrent sampler is refreshing the five-second cache. Reuse a
        // recent sample so a listing does not temporarily lose its GPU cards.
        if crate::platform::lock_contended(&error) {
            return Ok(read_cache(&path)
                .filter(|sample| {
                    (0.0..CONTENDED_CACHE_SECONDS).contains(&(uptime - sample.uptime))
                })
                .map(|sample| sample.gpus)
                .unwrap_or_default());
        }
        return Err(error);
    }
    let _lock = crate::platform::FileLock::held(lock);
    if let Some(previous) = read_cache(&path).filter(is_fresh) {
        return Ok(previous.gpus);
    }

    // Cache missing/unsupported drivers too so that polling does not repeatedly load them.
    let current = GpuSample {
        uptime,
        gpus: sample().unwrap_or_default(),
    };
    let mut file = tempfile::NamedTempFile::new_in(&directory)?;
    file.write_all(&serde_json::to_vec(&current)?)?;
    crate::platform::persist(file, path).map_err(|error| error.error)?;
    Ok(current.gpus)
}

pub(super) fn cached(root: &Path, uptime: f64) -> Vec<GpuMetrics> {
    refresh(root, uptime).unwrap_or_default()
}
