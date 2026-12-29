//! Limits this process gives itself.

use windows::{
    Win32::System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        },
        Threading::GetCurrentProcess,
    },
    core::{PCWSTR, Result},
};

/// Windows refuses this process more memory than this from now on. It cannot be undone.
pub fn limit_memory(bytes: usize) -> Result<()> {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_PROCESS_MEMORY;
    limits.ProcessMemoryLimit = bytes;
    // SAFETY: the structure outlives the call and its size is right. The handle stays open on purpose: the
    // job lasts as long as the process.
    unsafe {
        let job = CreateJobObjectW(None, PCWSTR::null())?;
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        )?;
        AssignProcessToJobObject(job, GetCurrentProcess())
    }
}
