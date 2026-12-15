//! Optional, read-only metrics for one adapter. Never combine utilization on
//! one GPU with memory on another. Older hosts simply omit these readings.
use std::{
    sync::{mpsc, OnceLock},
    time::Duration,
};

#[derive(Default, Debug)]
pub(super) struct Sample {
    pub percent: Option<u32>,
    pub memory: Option<(u64, u64)>,
    pub shared: bool,
}

impl Sample {
    #[cfg(any(target_os = "linux", windows))]
    fn dedicated(percent: Option<u32>, total: Option<u64>, used: Option<u64>) -> Self {
        Self {
            percent: percent.filter(|v| *v <= 100),
            memory: total.zip(used).filter(|(t, u)| *t > 0 && u <= t),
            shared: false,
        }
    }
}

// A stalled graphics driver must not stall catalog updates or accumulate
// workers. At most one request waits, and timed-out replies are dropped.
pub(super) fn sample() -> Sample {
    type Reply = mpsc::Sender<Sample>;
    static REQUEST: OnceLock<Option<mpsc::SyncSender<Reply>>> = OnceLock::new();
    let worker = REQUEST.get_or_init(|| {
        let (send, receive) = mpsc::sync_channel::<Reply>(1);
        std::thread::Builder::new()
            .name("gpu-metrics".into())
            .spawn(move || {
                while let Ok(reply) = receive.recv() {
                    let _ = reply.send(native());
                }
            })
            .ok()
            .map(|_| send)
    });
    let (reply, result) = mpsc::channel();
    if worker.as_ref().is_some_and(|s| s.try_send(reply).is_ok()) {
        return result
            .recv_timeout(Duration::from_millis(25))
            .unwrap_or_default();
    }
    Sample::default()
}

#[cfg(target_os = "linux")]
fn drm(root: &std::path::Path) -> Option<Sample> {
    for index in 0..16 {
        let card = root.join(format!("card{index}/device"));
        let read = |key| {
            std::fs::read_to_string(card.join(key))
                .ok()?
                .trim()
                .parse::<u64>()
                .ok()
        };
        let data = Sample::dedicated(
            read("gpu_busy_percent").and_then(|v| v.try_into().ok()),
            read("mem_info_vram_total"),
            read("mem_info_vram_used"),
        );
        if data.percent.is_some() || data.memory.is_some() {
            return Some(data);
        }
    }
    None
}

#[cfg(any(target_os = "linux", windows))]
fn native() -> Sample {
    #[cfg(target_os = "linux")]
    if let Some(sample) = drm(std::path::Path::new("/sys/class/drm")) {
        return sample;
    }
    nvidia::read().unwrap_or_default()
}

#[cfg(any(target_os = "linux", windows))]
mod nvidia {
    use super::*;
    use std::ffi::{c_void, CStr};

    // Load only from system driver directories, never a project or the
    // working directory. Keep a single library reference for process life.
    #[cfg(target_os = "linux")]
    fn load() -> Option<usize> {
        if !std::path::Path::new("/dev/nvidiactl").exists() {
            return None;
        }
        [
            c"/usr/lib/libnvidia-ml.so.1",
            c"/usr/lib64/libnvidia-ml.so.1",
            c"/usr/lib/x86_64-linux-gnu/libnvidia-ml.so.1",
            c"/usr/lib/aarch64-linux-gnu/libnvidia-ml.so.1",
        ]
        .iter()
        .find_map(|path| {
            // SAFETY: static, NUL-terminated absolute path.
            let module = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_LOCAL | libc::RTLD_NOW) };
            (!module.is_null()).then_some(module as usize)
        })
    }

    #[cfg(windows)]
    fn load() -> Option<usize> {
        use windows_sys::Win32::System::LibraryLoader::{
            LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
        };
        let name: Vec<_> = "nvml.dll\0".encode_utf16().collect();
        // SAFETY: NUL-terminated UTF-16, restricted to system32.
        let module = unsafe {
            LoadLibraryExW(
                name.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        (!module.is_null()).then_some(module as usize)
    }

    fn symbol(name: &CStr) -> Option<*mut c_void> {
        static MODULE: OnceLock<Option<usize>> = OnceLock::new();
        let handle = (*MODULE.get_or_init(load))? as *mut c_void;
        // SAFETY: the module remains loaded and the name is NUL-terminated.
        #[cfg(target_os = "linux")]
        let address = unsafe { libc::dlsym(handle, name.as_ptr()) };
        #[cfg(windows)]
        let address = unsafe {
            windows_sys::Win32::System::LibraryLoader::GetProcAddress(handle, name.as_ptr().cast())
        }? as *mut c_void;
        (!address.is_null()).then_some(address)
    }

    pub(super) fn read() -> Option<Sample> {
        type Device = *mut c_void;
        type Init = unsafe extern "C" fn() -> i32;
        type ByIndex = unsafe extern "C" fn(u32, *mut Device) -> i32;
        type Utilization = unsafe extern "C" fn(Device, *mut [u32; 2]) -> i32;
        type Memory = unsafe extern "C" fn(Device, *mut [u64; 3]) -> i32;
        // SAFETY: NVML C ABI. Utilization is {gpu, memory}, the unversioned
        // memory call takes {total, free, used} in bytes. Resolve all symbols
        // before init and pair every successful init with one shutdown.
        unsafe {
            let init = std::mem::transmute::<*mut c_void, Init>(symbol(c"nvmlInit_v2")?);
            let stop = std::mem::transmute::<*mut c_void, Init>(symbol(c"nvmlShutdown")?);
            let device = std::mem::transmute::<*mut c_void, ByIndex>(symbol(
                c"nvmlDeviceGetHandleByIndex_v2",
            )?);
            let usage = std::mem::transmute::<*mut c_void, Utilization>(symbol(
                c"nvmlDeviceGetUtilizationRates",
            )?);
            let memory =
                std::mem::transmute::<*mut c_void, Memory>(symbol(c"nvmlDeviceGetMemoryInfo")?);
            if init() != 0 {
                return None;
            }
            let mut handle = std::ptr::null_mut();
            let result = if device(0, &mut handle) == 0 && !handle.is_null() {
                let mut rates = [0; 2];
                let mut bytes = [0; 3];
                let percent = (usage(handle, &mut rates) == 0).then_some(rates[0]);
                let ok = memory(handle, &mut bytes) == 0;
                Some(Sample::dedicated(
                    percent,
                    ok.then_some(bytes[0]),
                    ok.then_some(bytes[2]),
                ))
            } else {
                None
            };
            stop();
            result
        }
    }
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn native() -> Sample {
    use std::ffi::{c_char, c_void};
    type Ref = *const c_void;
    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOServiceMatching(name: *const c_char) -> Ref;
        fn IOServiceGetMatchingService(port: u32, matching: Ref) -> u32;
        fn IORegistryEntryCreateCFProperty(
            service: u32,
            name: Ref,
            allocator: Ref,
            options: u32,
        ) -> Ref;
        fn IOObjectRelease(service: u32) -> i32;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFStringCreateWithCString(allocator: Ref, text: *const c_char, encoding: u32) -> Ref;
        fn CFRelease(value: Ref);
        fn CFGetTypeID(value: Ref) -> usize;
        fn CFDictionaryGetTypeID() -> usize;
        fn CFNumberGetTypeID() -> usize;
        fn CFDictionaryGetValue(dict: Ref, key: Ref) -> Ref;
        fn CFNumberGetValue(value: Ref, kind: isize, out: *mut i32) -> u8;
    }
    let mut sample = Sample {
        shared: true,
        ..Sample::default()
    };
    // SAFETY: matching consumes the service dictionary. Release the service,
    // both created strings and the retained statistics dictionary. Its child
    // is borrowed and type-checked before reading kCFNumberSInt32Type (3).
    unsafe {
        let matching = IOServiceMatching(c"IOAccelerator".as_ptr());
        if matching.is_null() {
            return sample;
        }
        let service = IOServiceGetMatchingService(0, matching);
        if service == 0 {
            return sample;
        }
        let null = std::ptr::null();
        let label = CFStringCreateWithCString(null, c"PerformanceStatistics".as_ptr(), 0x08000100);
        let key = CFStringCreateWithCString(null, c"Device Utilization %".as_ptr(), 0x08000100);
        if !label.is_null() && !key.is_null() {
            let stats = IORegistryEntryCreateCFProperty(service, label, null, 0);
            if !stats.is_null() {
                if CFGetTypeID(stats) == CFDictionaryGetTypeID() {
                    let value = CFDictionaryGetValue(stats, key);
                    let mut n = 0;
                    if !value.is_null()
                        && CFGetTypeID(value) == CFNumberGetTypeID()
                        && CFNumberGetValue(value, 3, &mut n) != 0
                        && (0..=100).contains(&n)
                    {
                        sample.percent = Some(n as u32);
                    }
                }
                CFRelease(stats);
            }
        }
        for item in [label, key] {
            if !item.is_null() {
                CFRelease(item);
            }
        }
        IOObjectRelease(service);
    }
    sample
}

#[cfg(not(any(
    target_os = "linux",
    windows,
    all(target_os = "macos", target_arch = "aarch64")
)))]
fn native() -> Sample {
    Sample::default()
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    #[test]
    fn one_adapter_keeps_zero_distinct_from_absent_or_invalid_readings() {
        let root = tempfile::tempdir().unwrap();
        let card = root.path().join("card1/device");
        std::fs::create_dir_all(&card).unwrap();
        std::fs::write(card.join("gpu_busy_percent"), "0\n").unwrap();
        std::fs::write(card.join("mem_info_vram_total"), "2048").unwrap();
        std::fs::write(card.join("mem_info_vram_used"), "508").unwrap();
        let sample = drm(root.path()).unwrap();
        assert_eq!(sample.percent, Some(0));
        assert_eq!(sample.memory, Some((2048, 508)));
        std::fs::write(card.join("gpu_busy_percent"), "101").unwrap();
        std::fs::write(card.join("mem_info_vram_used"), "2049").unwrap();
        assert!(drm(root.path()).is_none());
    }
}
