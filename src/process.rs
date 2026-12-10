//! The Claude Code process a hook runs for: its pid, and when it started.
//!
//! The operating system reuses pids, so a pid alone may name a process that
//! has since exited; with its start time it names one process. Reading the
//! start time costs two file reads on Linux and one system call on macOS, with
//! no child process, as it runs on every hook.

use anyhow::Result;
use jot_proto::StartTime;

/// The Claude Code process a hook runs for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClaudeProcess {
    /// Its pid.
    pub pid: u32,
    /// When it started, or `None` when that could not be read: then no
    /// waiting pointer is set, loaded or dropped.
    pub started: Option<StartTime>,
}

impl ClaudeProcess {
    /// Process `pid`, with its start time read from the operating system.
    #[must_use]
    pub fn of(pid: u32) -> Self {
        Self {
            pid,
            started: start_time(pid).ok(),
        }
    }
}

/// When process `pid` started: clock ticks after boot, and the boot's id,
/// since the ticks start again at every boot.
///
/// # Errors
///
/// When there is no such process, or the start or the boot cannot be read.
#[cfg(target_os = "linux")]
pub fn start_time(pid: u32) -> Result<StartTime> {
    use anyhow::Context;

    /// A random id the kernel picks at each boot.
    const BOOT_ID: &str = "/proc/sys/kernel/random/boot_id";

    let path = format!("/proc/{pid}/stat");
    let stat = std::fs::read_to_string(&path).with_context(|| format!("reading {path}"))?;
    let ticks = linux_start_ticks(&stat).with_context(|| format!("parsing {path}"))?;
    let boot = std::fs::read_to_string(BOOT_ID).with_context(|| format!("reading {BOOT_ID}"))?;
    let boot_id = linux_boot_id(&boot).with_context(|| format!("parsing {BOOT_ID}"))?;
    Ok(StartTime::since_boot(boot_id, ticks))
}

/// When process `pid` started.
///
/// # Errors
///
/// When there is no such process, or the operating system will not say.
#[cfg(target_os = "macos")]
#[expect(
    unsafe_code,
    reason = "proc_pidinfo is a C call; std has no safe way to read another process's start time"
)]
pub fn start_time(pid: u32) -> Result<StartTime> {
    use std::ffi::{c_int, c_void};
    use std::mem::size_of;

    use anyhow::{Context, bail};
    use libc::{PROC_PIDTBSDINFO, proc_bsdinfo, proc_pidinfo};

    const MICROS_PER_SEC: u64 = 1_000_000;

    let os_pid = c_int::try_from(pid).with_context(|| format!("pid {pid} is out of range"))?;
    let size = c_int::try_from(size_of::<proc_bsdinfo>()).context("proc_bsdinfo is too large")?;
    // SAFETY: `proc_bsdinfo` is plain integers and byte arrays, for which all
    // zeroes is a valid value. The pointer to `info` lives only for the call,
    // and is valid for writes of `size` bytes, the size of `proc_bsdinfo`,
    // which is what `PROC_PIDTBSDINFO` writes.
    let (info, written) = unsafe {
        let mut info: proc_bsdinfo = std::mem::zeroed();
        let written = proc_pidinfo(
            os_pid,
            PROC_PIDTBSDINFO,
            0,
            (&raw mut info).cast::<c_void>(),
            size,
        );
        (info, written)
    };
    if written != size {
        bail!(
            "proc_pidinfo found no process {pid}: {}",
            std::io::Error::last_os_error()
        );
    }
    Ok(StartTime::new(
        info.pbi_start_tvsec
            .saturating_mul(MICROS_PER_SEC)
            .saturating_add(info.pbi_start_tvusec),
    ))
}

/// When process `pid` started: never known on a platform `jot` does not
/// support.
///
/// # Errors
///
/// Always.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn start_time(pid: u32) -> Result<StartTime> {
    anyhow::bail!("reading when process {pid} started works only on Linux and macOS")
}

/// Field 22 of a `/proc/<pid>/stat` line, `starttime`: clock ticks after boot.
/// Field 2, the command name in parentheses, may hold spaces and `)`, so the
/// fields are counted from the last `)`.
#[cfg(any(target_os = "linux", test))]
fn linux_start_ticks(stat: &str) -> Result<u64> {
    use anyhow::Context;

    /// `starttime` is field 22; field 3, the state, is the first after the
    /// command name.
    const STARTTIME_AFTER_NAME: usize = 22 - 3;

    let (_, after_name) = stat
        .rsplit_once(')')
        .context("no `)` closes the command name")?;
    let ticks = after_name
        .split_whitespace()
        .nth(STARTTIME_AFTER_NAME)
        .context("too few fields")?;
    ticks
        .parse()
        .with_context(|| format!("`{ticks}` is not a start time"))
}

/// The UUID in `/proc/sys/kernel/random/boot_id`, as a number.
#[cfg(any(target_os = "linux", test))]
fn linux_boot_id(text: &str) -> Result<u128> {
    use anyhow::{Context, ensure};

    /// Hex digits in a UUID.
    const UUID_DIGITS: usize = 32;

    let digits: String = text.trim().chars().filter(|c| *c != '-').collect();
    ensure!(
        digits.len() == UUID_DIGITS && digits.chars().all(|c| c.is_ascii_hexdigit()),
        "`{}` is not a UUID",
        text.trim()
    );
    u128::from_str_radix(&digits, 16).with_context(|| format!("`{}` is not a UUID", text.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pid above any pid Linux (at most 2^22) or macOS (at most 99,998)
    /// hands out.
    const NO_SUCH_PID: u32 = 1 << 30;

    /// A `/proc/<pid>/stat` line whose command name holds a space and `) `,
    /// started 8,000,000 ticks after boot.
    const STAT: &str = "4242 (tricky) name) S 1 4242 4242 0 -1 4194560 1234 0 0 0 10 5 0 0 \
                        20 0 12 0 8000000 123456789 4321 18446744073709551615";
    const STAT_START_TICKS: u64 = 8_000_000;

    #[test]
    fn linux_start_ticks_are_field_22_counted_past_the_command_name() {
        assert_eq!(linux_start_ticks(STAT).unwrap(), STAT_START_TICKS);
    }

    #[test]
    fn a_short_or_garbled_stat_line_is_an_error() {
        let (cut, _) = STAT.split_at(STAT.find("8000000").unwrap());
        for garbled in ["", "4242 no name S 1", cut] {
            assert!(linux_start_ticks(garbled).is_err(), "{garbled:?}");
        }
    }

    #[test]
    fn this_process_has_one_start_time() {
        let pid = std::process::id();
        let first = start_time(pid).unwrap();
        assert_eq!(start_time(pid).unwrap(), first, "read twice, the same");
        assert_eq!(ClaudeProcess::of(pid).started, Some(first));
    }

    /// A boot id as the kernel writes it, and the number it stands for.
    const BOOT_ID: &str = "0f3c2b1a-9d8e-4f7a-b6c5-d4e3f2a1b0c9\n";
    const BOOT_ID_NUMBER: u128 = 0x0f3c_2b1a_9d8e_4f7a_b6c5_d4e3_f2a1_b0c9;

    #[test]
    fn linux_boot_id_is_the_uuid_as_a_number() {
        assert_eq!(linux_boot_id(BOOT_ID).unwrap(), BOOT_ID_NUMBER);
        for garbled in [
            "",
            "not-a-uuid",
            "0f3c2b1a-9d8e-4f7a-b6c5",
            "0f3c2b1a-9d8e-4f7a-b6c5-d4e3f2a1b0cz",
        ] {
            assert!(linux_boot_id(garbled).is_err(), "{garbled:?}");
        }
    }

    #[test]
    fn a_process_that_does_not_exist_has_no_start_time() {
        assert!(start_time(NO_SUCH_PID).is_err());
        assert_eq!(ClaudeProcess::of(NO_SUCH_PID).started, None);
    }
}
