//! Windows process and host probes used by the sampler, `measure` and `n2n`.
//! Talks to the Win32 API directly (`extern "system"`); zbmk does not take a `windows-sys`
//! or `winapi` crate.

use std::os::windows::io::{AsRawHandle, RawHandle};
use std::process::Child;
use std::ptr;
use std::sync::Arc;

use crate::sys::{HostSnapshot, UNKNOWN};

/// A process identifier. Matches `std::process::Child::id`.
pub type Pid = u32;

/// `FILETIME` is a count of 100-nanosecond ticks.
const FILETIME_TICK_NS: u64 = 100;
/// `GetProcessMemoryInfo` / `OpenProcess`: query limited information.
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
/// `GetProcessMemoryInfo` also asks for `PROCESS_VM_READ` on some Windows versions.
const PROCESS_VM_READ: u32 = 0x0010;
/// `SetInformationJobObject` class for `JOBOBJECT_EXTENDED_LIMIT_INFORMATION`.
const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: u32 = 9;
/// Kill every process in the job when the last handle to the job is closed.
const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
/// `SetNamedPipeHandleState` mode: reads return immediately when the pipe is empty.
const PIPE_NOWAIT: u32 = 1;
/// `RtlGetVersion` success status.
const STATUS_SUCCESS: i32 = 0;
/// Windows 11 starts at NT build 22000.
const WINDOWS_11_BUILD: u32 = 22_000;
/// `RegOpenKeyExW` access: read.
const KEY_READ: u32 = 0x20019;
/// Registry path for the first logical processor's marketing name, under `HKEY_LOCAL_MACHINE`.
const CPU_NAME_KEY: &str = r"HARDWARE\DESCRIPTION\System\CentralProcessor\0";
const CPU_NAME_VALUE: &str = "ProcessorNameString";
/// `GetLogicalProcessorInformation`: one physical core.
const RELATION_PROCESSOR_CORE: u32 = 0;
/// `HKEY_LOCAL_MACHINE`.
const HKEY_LOCAL_MACHINE: RawHandle = 0x8000_0002u32 as usize as RawHandle;

type BOOL = i32;
type DWORD = u32;
type WCHAR = u16;
type NTSTATUS = i32;

#[repr(C)]
#[derive(Clone, Copy)]
struct FileTime {
    dw_low_date_time: DWORD,
    dw_high_date_time: DWORD,
}

#[repr(C)]
struct ProcessMemoryCounters {
    cb: DWORD,
    page_fault_count: DWORD,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
}

#[repr(C)]
struct MemoryStatusEx {
    length: DWORD,
    memory_load: DWORD,
    total_phys: u64,
    avail_phys: u64,
    total_page_file: u64,
    avail_page_file: u64,
    total_virtual: u64,
    avail_virtual: u64,
    avail_extended_virtual: u64,
}

#[repr(C)]
struct OsVersionInfoW {
    os_version_info_size: DWORD,
    major_version: DWORD,
    minor_version: DWORD,
    build_number: DWORD,
    platform_id: DWORD,
    csd_version: [WCHAR; 128],
}

/// `JOBOBJECT_BASIC_LIMIT_INFORMATION` on 64-bit Windows (64 bytes).
#[repr(C)]
struct JobObjectBasicLimitInformation {
    per_process_user_time_limit: i64,
    per_job_user_time_limit: i64,
    limit_flags: DWORD,
    _pad_flags: DWORD,
    minimum_working_set_size: usize,
    maximum_working_set_size: usize,
    active_process_limit: DWORD,
    _pad_active: DWORD,
    affinity: usize,
    priority_class: DWORD,
    scheduling_class: DWORD,
}

/// `JOBOBJECT_EXTENDED_LIMIT_INFORMATION` on 64-bit Windows.
#[repr(C)]
struct JobObjectExtendedLimitInformation {
    basic_limit_information: JobObjectBasicLimitInformation,
    io_info: [u64; 6],
    process_memory_limit: usize,
    job_memory_limit: usize,
    peak_process_memory_used: usize,
    peak_job_memory_used: usize,
}

/// `SYSTEM_LOGICAL_PROCESSOR_INFORMATION` (the `Relationship` field is what we read).
#[repr(C)]
#[derive(Clone, Copy)]
struct SystemLogicalProcessorInformation {
    processor_mask: usize,
    relationship: DWORD,
    _pad: DWORD,
    _rest: [u64; 2],
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CloseHandle(handle: RawHandle) -> BOOL;
    fn GetCurrentProcess() -> RawHandle;
    fn OpenProcess(desired_access: DWORD, inherit: BOOL, process_id: DWORD) -> RawHandle;
    fn GetProcessTimes(
        process: RawHandle,
        creation: *mut FileTime,
        exit: *mut FileTime,
        kernel: *mut FileTime,
        user: *mut FileTime,
    ) -> BOOL;
    fn CreateJobObjectW(attributes: *mut core::ffi::c_void, name: *const WCHAR) -> RawHandle;
    fn AssignProcessToJobObject(job: RawHandle, process: RawHandle) -> BOOL;
    fn TerminateJobObject(job: RawHandle, exit_code: u32) -> BOOL;
    fn SetInformationJobObject(
        job: RawHandle,
        info_class: i32,
        info: *const core::ffi::c_void,
        length: DWORD,
    ) -> BOOL;
    fn SetNamedPipeHandleState(
        pipe: RawHandle,
        mode: *const DWORD,
        max_collection: *const DWORD,
        collect_timeout: *const DWORD,
    ) -> BOOL;
    fn GlobalMemoryStatusEx(status: *mut MemoryStatusEx) -> BOOL;
    fn GetLogicalProcessorInformation(
        buffer: *mut SystemLogicalProcessorInformation,
        returned_length: *mut DWORD,
    ) -> BOOL;
}

#[link(name = "psapi")]
unsafe extern "system" {
    fn GetProcessMemoryInfo(
        process: RawHandle,
        counters: *mut ProcessMemoryCounters,
        size: DWORD,
    ) -> BOOL;
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn RtlGetVersion(info: *mut OsVersionInfoW) -> NTSTATUS;
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegOpenKeyExW(
        key: RawHandle,
        sub_key: *const WCHAR,
        options: DWORD,
        desired: DWORD,
        result: *mut RawHandle,
    ) -> i32;
    fn RegQueryValueExW(
        key: RawHandle,
        value_name: *const WCHAR,
        reserved: *mut DWORD,
        value_type: *mut DWORD,
        data: *mut u8,
        data_size: *mut DWORD,
    ) -> i32;
    fn RegCloseKey(key: RawHandle) -> i32;
}

fn is_invalid(handle: RawHandle) -> bool {
    handle.is_null() || handle == (-1isize as RawHandle)
}

fn filetime_ns(time: FileTime) -> u64 {
    let ticks = (u64::from(time.dw_high_date_time) << 32) | u64::from(time.dw_low_date_time);
    ticks.saturating_mul(FILETIME_TICK_NS)
}

fn wide(text: &str) -> Vec<WCHAR> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A job object that holds the measured process and its children, so a timeout can kill
/// the whole tree (the Windows equivalent of a process group).
pub struct Job {
    handle: RawHandle,
}

// SAFETY: the handle is owned uniquely until it is wrapped in `Arc`; `TerminateJobObject`
// and `CloseHandle` are thread-safe on a given job handle.
unsafe impl Send for Job {}
// SAFETY: same as `Send`: the Win32 job APIs accept a handle from any thread.
unsafe impl Sync for Job {}

impl Job {
    /// Creates an empty job with "kill on close" so dropping the last handle tears down
    /// the tree if the caller did not already terminate it.
    pub fn new() -> std::io::Result<Arc<Self>> {
        // SAFETY: a null name and null attributes create an anonymous job; a non-null
        // return is an owned handle that this type closes.
        let handle = unsafe { CreateJobObjectW(ptr::null_mut(), ptr::null()) };
        if is_invalid(handle) {
            return Err(std::io::Error::last_os_error());
        }
        let job = Arc::new(Self { handle });
        job.apply_kill_on_close();
        Ok(job)
    }

    fn apply_kill_on_close(&self) {
        let mut info = unsafe { std::mem::zeroed::<JobObjectExtendedLimitInformation>() };
        info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let size = DWORD::try_from(std::mem::size_of_val(&info)).unwrap_or(0);
        // SAFETY: `info` is a valid extended-limit structure; failure only means we
        // must terminate the job explicitly, which `terminate` already does.
        let _ = unsafe {
            SetInformationJobObject(
                self.handle,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION as i32,
                ptr::from_ref(&info).cast(),
                size,
            )
        };
    }

    /// Assigns `child` to this job. Call immediately after `spawn`.
    pub fn assign(&self, child: &Child) -> std::io::Result<()> {
        // SAFETY: `child` is a live process we own; `AsRawHandle` is its process handle.
        let ok = unsafe { AssignProcessToJobObject(self.handle, child.as_raw_handle()) };
        if ok == 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    /// Terminates every process in the job. Safe to call more than once.
    pub fn terminate(&self) {
        // SAFETY: `self.handle` is a valid job; a second call after the job is empty is fine.
        unsafe {
            let _ = TerminateJobObject(self.handle, 1);
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        if !is_invalid(self.handle) {
            // SAFETY: we own the handle and close it exactly once.
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

/// User and kernel CPU time plus the OS-reported peak working set, in bytes.
#[derive(Debug, Clone, Copy, Default)]
pub struct ProcessResources {
    pub user_cpu_ns: u64,
    pub sys_cpu_ns: u64,
    pub peak_rss_bytes: u64,
}

/// CPU and peak RSS for `child`. Works after the process has exited, as long as the
/// `Child` handle is still open.
pub fn process_resources(child: &Child) -> ProcessResources {
    process_resources_handle(child.as_raw_handle())
}

fn process_resources_handle(handle: RawHandle) -> ProcessResources {
    let mut creation = FileTime {
        dw_low_date_time: 0,
        dw_high_date_time: 0,
    };
    let mut exit = FileTime {
        dw_low_date_time: 0,
        dw_high_date_time: 0,
    };
    let mut kernel = FileTime {
        dw_low_date_time: 0,
        dw_high_date_time: 0,
    };
    let mut user = FileTime {
        dw_low_date_time: 0,
        dw_high_date_time: 0,
    };
    // SAFETY: all four out-pointers are valid `FILETIME`s; the handle is a process we own.
    let times_ok =
        unsafe { GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) };
    let mut counters = unsafe { std::mem::zeroed::<ProcessMemoryCounters>() };
    counters.cb = DWORD::try_from(std::mem::size_of::<ProcessMemoryCounters>()).unwrap_or(0);
    // SAFETY: `counters` is sized in `cb`; the handle is a process we own or have opened.
    let mem_ok = unsafe { GetProcessMemoryInfo(handle, &mut counters, counters.cb) };
    ProcessResources {
        user_cpu_ns: if times_ok != 0 { filetime_ns(user) } else { 0 },
        sys_cpu_ns: if times_ok != 0 {
            filetime_ns(kernel)
        } else {
            0
        },
        peak_rss_bytes: if mem_ok != 0 {
            u64::try_from(counters.peak_working_set_size).unwrap_or(0)
        } else {
            0
        },
    }
}

/// Current working set of `pid`, in bytes.
pub fn process_rss_bytes(pid: Pid) -> Option<u64> {
    let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ;
    // SAFETY: `OpenProcess` returns an owned handle or null/invalid; we close it below.
    let handle = unsafe { OpenProcess(access, 0, pid) };
    if is_invalid(handle) {
        return None;
    }
    let mut counters = unsafe { std::mem::zeroed::<ProcessMemoryCounters>() };
    counters.cb = DWORD::try_from(std::mem::size_of::<ProcessMemoryCounters>()).unwrap_or(0);
    // SAFETY: `handle` is a process we just opened; `counters` is correctly sized.
    let ok = unsafe { GetProcessMemoryInfo(handle, &mut counters, counters.cb) };
    unsafe {
        let _ = CloseHandle(handle);
    }
    if ok == 0 {
        None
    } else {
        Some(u64::try_from(counters.working_set_size).unwrap_or(0))
    }
}

/// Current process RSS via the pseudo-handle (no `OpenProcess`).
pub fn current_process_rss_bytes() -> Option<u64> {
    // SAFETY: `GetCurrentProcess` is a pseudo-handle and must not be closed.
    let handle = unsafe { GetCurrentProcess() };
    let mut counters = unsafe { std::mem::zeroed::<ProcessMemoryCounters>() };
    counters.cb = DWORD::try_from(std::mem::size_of::<ProcessMemoryCounters>()).unwrap_or(0);
    let ok = unsafe { GetProcessMemoryInfo(handle, &mut counters, counters.cb) };
    if ok == 0 {
        None
    } else {
        Some(u64::try_from(counters.working_set_size).unwrap_or(0))
    }
}

/// Host OS, kernel, CPU and memory for a Windows machine.
pub fn host_snapshot() -> HostSnapshot {
    let (major, minor, build) = rtl_version().unwrap_or((0, 0, 0));
    let kernel = if major == 0 && minor == 0 && build == 0 {
        UNKNOWN.to_owned()
    } else {
        format!("{major}.{minor}.{build}")
    };
    let os_version = if build >= WINDOWS_11_BUILD {
        format!("Windows 11 ({kernel})")
    } else if major > 0 {
        format!("Windows {major} ({kernel})")
    } else {
        "Windows".to_owned()
    };
    HostSnapshot {
        os: "Windows".to_owned(),
        os_version,
        kernel,
        arch: std::env::consts::ARCH.to_owned(),
        cpu_brand: cpu_brand().unwrap_or_else(|| UNKNOWN.to_owned()),
        physical_cores: physical_cores(),
        logical_cores: std::thread::available_parallelism().ok().map(usize::from),
        total_memory_bytes: total_memory().unwrap_or(0),
    }
}

fn rtl_version() -> Option<(u32, u32, u32)> {
    let mut info = unsafe { std::mem::zeroed::<OsVersionInfoW>() };
    info.os_version_info_size = DWORD::try_from(std::mem::size_of::<OsVersionInfoW>()).ok()?;
    // SAFETY: `info` is a valid `OSVERSIONINFOW` with the size field set.
    let status = unsafe { RtlGetVersion(&mut info) };
    if status == STATUS_SUCCESS {
        Some((info.major_version, info.minor_version, info.build_number))
    } else {
        None
    }
}

fn total_memory() -> Option<u64> {
    let mut status = unsafe { std::mem::zeroed::<MemoryStatusEx>() };
    status.length = DWORD::try_from(std::mem::size_of::<MemoryStatusEx>()).ok()?;
    // SAFETY: `status` is a valid `MEMORYSTATUSEX` with `length` set.
    let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
    if ok == 0 {
        None
    } else {
        Some(status.total_phys)
    }
}

fn cpu_brand() -> Option<String> {
    let sub_key = wide(CPU_NAME_KEY);
    let value = wide(CPU_NAME_VALUE);
    let mut key = ptr::null_mut();
    // SAFETY: `sub_key` is a nul-terminated UTF-16 path; `key` receives an owned handle.
    let status =
        unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, sub_key.as_ptr(), 0, KEY_READ, &mut key) };
    if status != 0 || is_invalid(key) {
        return None;
    }
    let mut size: DWORD = 0;
    // SAFETY: a null data pointer with a valid size out-parameter queries the needed length.
    let _ = unsafe {
        RegQueryValueExW(
            key,
            value.as_ptr(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut size,
        )
    };
    let mut buf = vec![0_u8; size as usize];
    let mut len = size;
    let status = unsafe {
        RegQueryValueExW(
            key,
            value.as_ptr(),
            ptr::null_mut(),
            ptr::null_mut(),
            buf.as_mut_ptr(),
            &mut len,
        )
    };
    unsafe {
        let _ = RegCloseKey(key);
    }
    if status != 0 {
        return None;
    }
    buf.truncate(len as usize);
    // REG_SZ is UTF-16, optionally nul-terminated.
    if buf.len() % 2 != 0 {
        return None;
    }
    let units: Vec<u16> = buf
        .chunks_exact(2)
        .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]))
        .take_while(|unit| *unit != 0)
        .collect();
    let text = String::from_utf16(&units).ok()?;
    let text = text.trim();
    if text.is_empty() {
        None
    } else {
        Some(text.to_owned())
    }
}

fn physical_cores() -> Option<usize> {
    let mut bytes: DWORD = 0;
    // SAFETY: a first call with a null buffer writes the required size and fails.
    unsafe {
        GetLogicalProcessorInformation(ptr::null_mut(), &mut bytes);
    }
    if bytes == 0 {
        return None;
    }
    let size = std::mem::size_of::<SystemLogicalProcessorInformation>();
    let count = (bytes as usize).div_ceil(size);
    let mut buf = vec![
        SystemLogicalProcessorInformation {
            processor_mask: 0,
            relationship: 0,
            _pad: 0,
            _rest: [0, 0],
        };
        count
    ];
    let mut len = bytes;
    // SAFETY: `buf` is large enough for `len` bytes of processor records.
    let ok = unsafe { GetLogicalProcessorInformation(buf.as_mut_ptr(), &mut len) };
    if ok == 0 {
        return None;
    }
    let used = (len as usize) / size;
    let cores = buf
        .iter()
        .take(used)
        .filter(|record| record.relationship == RELATION_PROCESSOR_CORE)
        .count();
    if cores == 0 { None } else { Some(cores) }
}

/// Makes a pipe end non-blocking so `n2n` can poll it with a deadline.
pub fn set_pipe_nonblocking(pipe: &impl AsRawHandle) -> Result<(), String> {
    let mode = PIPE_NOWAIT;
    // SAFETY: `pipe` is a live anonymous pipe we own; `PIPE_NOWAIT` is a valid mode.
    let ok =
        unsafe { SetNamedPipeHandleState(pipe.as_raw_handle(), &mode, ptr::null(), ptr::null()) };
    if ok == 0 {
        Err(format!(
            "SetNamedPipeHandleState: {}",
            std::io::Error::last_os_error()
        ))
    } else {
        Ok(())
    }
}
