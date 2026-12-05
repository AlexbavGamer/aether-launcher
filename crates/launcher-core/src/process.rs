//! Process-spawning helpers shared by the crates that launch
//! external programs (the Java probes, the game itself).
//!
//! On Windows, a console program (`java.exe`, and the `java
//! -version` probes) would otherwise flash a `cmd` window on the
//! desktop every time it starts — and, for the game, keep one open
//! while it runs. `CREATE_NO_WINDOW` suppresses that window;
//! stdout/stderr keep flowing through the pipes, so log capture
//! is unaffected. Off Windows there is no console window to hide
//! and the helper is a no-op.

/// `CREATE_NO_WINDOW` (`0x08000000`) for `CreateProcess`: start
/// the process without a console window.
#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Hide the console window of the process `cmd` will spawn, on
/// Windows. No-op on other platforms.
pub fn hide_console_window(cmd: &mut std::process::Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The flag value must match the Win32 constant — a typo here
    /// would silently re-enable the console window.
    #[test]
    #[cfg(windows)]
    fn create_no_window_flag_value() {
        assert_eq!(CREATE_NO_WINDOW, 0x0800_0000);
    }

    /// The helper must not break spawning or output capture: the
    /// program still runs and its output still arrives through the
    /// pipe. (Whether a window appears cannot be asserted from a
    /// headless test; on Windows this runs under the flag.)
    #[test]
    fn hidden_command_still_runs_and_captures_output() {
        #[cfg(windows)]
        let mut cmd = {
            let mut c = std::process::Command::new("cmd");
            c.args(["/C", "echo", "hello"]);
            c
        };
        #[cfg(not(windows))]
        let mut cmd = {
            let mut c = std::process::Command::new("echo");
            c.arg("hello");
            c
        };
        hide_console_window(&mut cmd);
        let output = cmd.output().expect("test program must run");
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "hello");
    }
}
