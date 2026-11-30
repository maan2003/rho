//! The thread that draws frames, on a big core at a high clock. On a
//! machine with cores of two sizes (the user's M2: four efficiency cores,
//! four performance cores), the scheduler sees the window's thread run a
//! few milliseconds per key and keeps it on a small core at a low clock,
//! where a frame painted in 7 ms instead of under 1. The thread asks for a
//! big core's full capacity while it runs (Linux's utilization clamp), so
//! the scheduler places and clocks a frame as heavy work; asleep it asks
//! nothing, so an idle window costs what it did. Pinning the thread to the
//! big cores instead left it at a low clock (3.5 ms frames while
//! swiping), and threads it starts would inherit the pin.

/// Asks that the calling thread, the one that draws frames, run as fast
/// as a big core allows. Threads it starts later do not inherit it. A
/// kernel without the utilization clamp, or a system other than Linux,
/// leaves the thread as it was.
#[cfg(target_os = "linux")]
pub fn favor_this_thread() {
    /// `struct sched_attr` from <linux/sched/types.h>, up to the clamps.
    #[repr(C)]
    #[derive(Default)]
    struct SchedAttr {
        size: u32,
        policy: u32,
        flags: u64,
        nice: i32,
        priority: u32,
        runtime: u64,
        deadline: u64,
        period: u64,
        util_min: u32,
        util_max: u32,
    }
    const SCHED_FLAG_RESET_ON_FORK: u64 = 0x01;
    const SCHED_FLAG_KEEP_PARAMS: u64 = 0x10;
    const SCHED_FLAG_UTIL_CLAMP_MIN: u64 = 0x20;
    /// A big core's capacity at its top clock, the scheduler's unit.
    const SCHED_CAPACITY_SCALE: u32 = 1024;
    let attr = SchedAttr {
        size: std::mem::size_of::<SchedAttr>() as u32,
        policy: libc::SCHED_OTHER as u32,
        // The thread keeps its nice. Resetting on fork keeps the clamp
        // off the threads it starts: the runtime's, the text shapers'.
        flags: SCHED_FLAG_RESET_ON_FORK | SCHED_FLAG_KEEP_PARAMS | SCHED_FLAG_UTIL_CLAMP_MIN,
        util_min: SCHED_CAPACITY_SCALE,
        ..SchedAttr::default()
    };
    // SAFETY: `attr` is a sched_attr of the size it states, and pid 0 is
    // the calling thread.
    let set = unsafe { libc::syscall(libc::SYS_sched_setattr, 0, &raw const attr, 0) };
    if set != 0 {
        let error = std::io::Error::last_os_error();
        tracing::info!(%error, "frames are drawn on whichever core the scheduler picks");
    }
}

#[cfg(not(target_os = "linux"))]
pub fn favor_this_thread() {}
