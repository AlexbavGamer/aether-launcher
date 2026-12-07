// Prevent a console window on Windows in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// Report allocation failures: stable Rust has no
// allocation-error hook API, so a thin global-allocator
// wrapper over `System` writes the `alloc-error-<millis>.log`
// report when an allocation fails (see
// `launcher_core::crash_log::ReportingAllocator`). Successful
// allocations behave exactly as before; only a failed one
// writes a report, and the process still aborts through the
// usual path afterwards. The log directory is recorded by
// `install_alloc_error_hook` at startup.
#[global_allocator]
static GLOBAL: launcher_core::crash_log::ReportingAllocator =
    launcher_core::crash_log::ReportingAllocator;

fn main() {
    stratus_launcher_desktop_lib::run();
}
