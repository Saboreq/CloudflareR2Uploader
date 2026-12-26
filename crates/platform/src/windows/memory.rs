//! How much memory the program uses. Only the self test asks for this.

use windows::Win32::System::{
    ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
    Threading::GetCurrentProcess,
};

/// Memory that belongs to this process alone, in bytes.
pub fn private_bytes() -> u64 {
    let size = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    let mut counters = PROCESS_MEMORY_COUNTERS_EX {
        cb: size,
        ..Default::default()
    };
    // SAFETY: the structure outlives the call, and `size` tells which of its two forms it has.
    let result =
        unsafe { GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut counters).cast(), size) };
    // Both fields hold the same number. Only one of them is filled in everywhere.
    result.map_or(0, |()| {
        counters.PrivateUsage.max(counters.PagefileUsage) as u64
    })
}
