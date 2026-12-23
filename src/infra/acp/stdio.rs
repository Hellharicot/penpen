//! The pipes of the client. They are taken away from the process: whatever prints, PenPen or
//! what it starts, cannot write into the protocol, and nothing else reads it.
use anyhow::{Context, Result};

use std::fs::File;

#[cfg(unix)]
#[expect(unsafe_code, reason = "redirects stdin/stdout via libc::dup2")]
pub fn take() -> Result<(File, File)> {
    use std::os::fd::AsFd;

    // The copies are not inherited by what PenPen starts.
    let input = std::io::stdin().as_fd().try_clone_to_owned()?;
    let output = std::io::stdout().as_fd().try_clone_to_owned()?;
    let null = File::options().read(true).write(true).open("/dev/null")?;
    for standard in [libc::STDIN_FILENO, libc::STDOUT_FILENO] {
        use std::os::fd::AsRawFd;
        // SAFETY: both descriptors are open, and Rust keeps no state of 0 and 1.
        if unsafe { libc::dup2(null.as_raw_fd(), standard) } == -1 {
            return Err(std::io::Error::last_os_error()).context("Unable to set the pipes apart");
        }
    }
    Ok((input.into(), output.into()))
}

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "redirects stdin/stdout via kernel32 SetStdHandle"
)]
pub fn take() -> Result<(File, File)> {
    use std::os::windows::io::{AsHandle, IntoRawHandle, RawHandle};

    const STD_INPUT_HANDLE: u32 = -10i32 as u32;
    const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetStdHandle(which: u32, handle: RawHandle) -> i32;
    }

    // The copies are not inherited by what PenPen starts.
    let input = std::io::stdin().as_handle().try_clone_to_owned()?;
    let output = std::io::stdout().as_handle().try_clone_to_owned()?;
    for standard in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE] {
        let null = File::options().read(true).write(true).open("NUL")?;
        // SAFETY: the handle is open, and is given away for as long as the process lives.
        if unsafe { SetStdHandle(standard, null.into_raw_handle()) } == 0 {
            return Err(std::io::Error::last_os_error()).context("Unable to set the pipes apart");
        }
    }
    Ok((input.into(), output.into()))
}
