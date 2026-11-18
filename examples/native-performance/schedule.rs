#![no_std]

use core::ffi::c_int;

unsafe extern "C" {
    fn bench_clock_error() -> !;
    fn bench_work_error() -> !;
}

#[unsafe(no_mangle)]
pub extern "C" fn bench_schedule(mut ticks: u64, period: u64, stop: *const c_int, total: &mut u64) {
    let mut simulation = 0u64;
    // The shared host installs a signal handler before passing its stop latch.
    while unsafe { stop.read_volatile() } == 0 && ticks != 0 {
        ticks -= 1;
        simulation = match simulation.checked_add(period) {
            Some(next) => next,
            None => unsafe { bench_clock_error() },
        };
        if cfg!(populated) {
            *total = match total.checked_add(1) {
                Some(next) => next,
                None => unsafe { bench_work_error() },
            };
        }
    }
}
