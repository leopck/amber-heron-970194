//! Frame timing and memory numbers for `--bench-scroll`.

use std::time::Duration;

/// Percentiles of a set of frame durations.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Percentiles {
    pub count: usize,
    pub p50: Duration,
    pub p95: Duration,
    pub p99: Duration,
    pub max: Duration,
}

impl Percentiles {
    /// `None` when there are no samples, since percentiles of nothing are undefined.
    pub fn of(samples: &[Duration]) -> Option<Self> {
        if samples.is_empty() {
            return None;
        }
        let mut sorted = samples.to_vec();
        sorted.sort_unstable();
        let at = |q: f64| sorted[((sorted.len() - 1) as f64 * q).round() as usize];
        Some(Self { count: sorted.len(), p50: at(0.50), p95: at(0.95), p99: at(0.99), max: sorted[sorted.len() - 1] })
    }

    pub fn over_budget(&self, budget: Duration) -> bool {
        self.p99 > budget
    }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

impl std::fmt::Display for Percentiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "n={:>5}  p50 {:>6.2} ms  p95 {:>6.2} ms  p99 {:>6.2} ms  max {:>6.2} ms",
            self.count,
            ms(self.p50),
            ms(self.p95),
            ms(self.p99),
            ms(self.max)
        )
    }
}

/// CPU time the calling thread has used so far. Differences between two calls on the drawing thread are the work it
/// did in between, including presenting, and exclude time spent waiting.
pub fn thread_cpu_time() -> Duration {
    imp::thread_cpu_time()
}

/// Memory the whole process uses: the physical footprint on macOS (what Activity Monitor shows), the private working
/// set on Windows.
pub fn process_memory_bytes() -> u64 {
    imp::process_memory_bytes()
}

/// Bytes the app has allocated on its heap and not freed: the app's own data, without GPU buffers and system
/// libraries' mappings. `None` when the system cannot tell.
pub fn heap_bytes() -> Option<u64> {
    imp::heap_bytes()
}

#[cfg(target_os = "macos")]
mod imp {
    use std::time::Duration;

    pub fn heap_bytes() -> Option<u64> {
        let mut stats = libc::malloc_statistics_t { blocks_in_use: 0, size_in_use: 0, max_size_in_use: 0, size_allocated: 0 };
        // SAFETY: a null zone asks for the sum over all zones; `stats` is a valid out pointer.
        unsafe { libc::malloc_zone_statistics(std::ptr::null_mut(), &mut stats) };
        Some(stats.size_in_use as u64)
    }

    pub fn thread_cpu_time() -> Duration {
        let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: `ts` is a valid out pointer and CLOCK_THREAD_CPUTIME_ID is supported on macOS 10.12+.
        let rc = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) };
        assert_eq!(rc, 0, "clock_gettime(CLOCK_THREAD_CPUTIME_ID) failed");
        Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
    }

    pub fn process_memory_bytes() -> u64 {
        let mut info = std::mem::MaybeUninit::<libc::rusage_info_v2>::zeroed();
        // SAFETY: proc_pid_rusage fills a rusage_info_v2 for flavor RUSAGE_INFO_V2; the pointer is valid.
        let rc = unsafe {
            libc::proc_pid_rusage(
                libc::getpid(),
                libc::RUSAGE_INFO_V2,
                info.as_mut_ptr() as *mut libc::rusage_info_t,
            )
        };
        assert_eq!(rc, 0, "proc_pid_rusage failed");
        // SAFETY: the call above succeeded, so the struct is initialised.
        unsafe { info.assume_init() }.ri_phys_footprint
    }
}

#[cfg(target_os = "windows")]
mod imp {
    use std::time::Duration;
    use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThread};
    use windows_sys::Win32::System::WindowsProgramming::QueryThreadCycleTime;

    /// Rust's allocator on Windows uses the process heap.
    pub fn heap_bytes() -> Option<u64> {
        use windows_sys::Win32::System::Memory::{GetProcessHeap, HEAP_SUMMARY, HeapSummary};
        let mut summary: HEAP_SUMMARY = unsafe { std::mem::zeroed() };
        summary.cb = std::mem::size_of::<HEAP_SUMMARY>() as u32;
        // SAFETY: the process heap handle is always valid and `summary.cb` is set as HeapSummary requires.
        let ok = unsafe { HeapSummary(GetProcessHeap(), 0, &mut summary) };
        (ok != 0).then_some(summary.cbAllocated as u64)
    }

    /// How long the cycle counter is watched against the clock to learn its rate.
    const CALIBRATION: Duration = Duration::from_millis(20);

    fn thread_cycles() -> u64 {
        let mut cycles = 0u64;
        // SAFETY: the out pointer is valid; GetCurrentThread returns a pseudo handle that needs no closing.
        let ok = unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut cycles) };
        assert_ne!(ok, 0, "QueryThreadCycleTime failed");
        cycles
    }

    /// Cycles of the thread's counter per nanosecond, measured once by spinning on the first thread that asks: the
    /// counter runs at a fixed rate on current processors, so cycles spent by a thread convert to its CPU time.
    static CYCLES_PER_NS: std::sync::LazyLock<f64> = std::sync::LazyLock::new(|| {
        let (start, cycles) = (std::time::Instant::now(), thread_cycles());
        while start.elapsed() < CALIBRATION {
            std::hint::spin_loop();
        }
        let spent = thread_cycles() - cycles;
        spent as f64 / start.elapsed().as_nanos() as f64
    });

    /// The thread's CPU time from its cycle count. `GetThreadTimes` only advances in scheduler ticks of 15.6 ms,
    /// far too coarse for 8 ms frames.
    pub fn thread_cpu_time() -> Duration {
        Duration::from_nanos((thread_cycles() as f64 / *CYCLES_PER_NS) as u64)
    }

    pub fn process_memory_bytes() -> u64 {
        let mut counters: PROCESS_MEMORY_COUNTERS_EX = unsafe { std::mem::zeroed() };
        counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        // SAFETY: `counters` is valid and its size is given in `cb`.
        let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut counters as *mut _ as *mut _, counters.cb) };
        assert_ne!(ok, 0, "GetProcessMemoryInfo failed");
        counters.PrivateUsage as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_pick_the_nearest_rank() {
        let samples: Vec<Duration> = (1..=100).map(Duration::from_millis).collect();
        let p = Percentiles::of(&samples).expect("samples");
        assert_eq!(p.p50, Duration::from_millis(51));
        assert_eq!(p.p95, Duration::from_millis(95));
        assert_eq!(p.p99, Duration::from_millis(99));
        assert_eq!(p.max, Duration::from_millis(100));
        assert!(p.over_budget(Duration::from_millis(8)));
    }

    #[test]
    fn percentiles_of_nothing_are_undefined() {
        assert_eq!(Percentiles::of(&[]), None);
    }

    #[test]
    fn thread_cpu_time_advances_with_work() {
        let before = thread_cpu_time();
        let mut x = 0u64;
        for i in 0..5_000_000u64 {
            x = x.wrapping_mul(31).wrapping_add(i);
        }
        std::hint::black_box(x);
        assert!(thread_cpu_time() > before);
        assert!(process_memory_bytes() > 0);
    }
}
