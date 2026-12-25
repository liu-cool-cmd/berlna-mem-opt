// SPDX-License-Identifier: Apache-2.0
//! Zero-busywait PSI event listener via `poll(POLLPRI)` on `/proc/pressure/memory`.

use std::ffi::CString;
use std::os::unix::io::RawFd;
use std::time::Duration;

pub struct PsiWatcher {
    fd: Option<RawFd>,
}

impl PsiWatcher {
    pub fn open(stall_us: u64, window_us: u64) -> Self {
        let path = CString::new("/proc/pressure/memory").expect("static path");
        // SAFETY: valid C string and POSIX flags.
        let fd = unsafe { libc::open(path.as_ptr(), libc::O_RDWR | libc::O_NONBLOCK) };
        if fd < 0 {
            return Self { fd: None };
        }
        let trig = format!("some {stall_us} {window_us}\0");
        // SAFETY: fd is open and trig buffer is valid for its length.
        let written = unsafe {
            libc::write(fd, trig.as_ptr() as *const libc::c_void, trig.len())
        };
        if written < 0 {
            unsafe { libc::close(fd) };
            return Self { fd: None };
        }
        Self { fd: Some(fd) }
    }

    pub fn is_active(&self) -> bool {
        self.fd.is_some()
    }

    /// Wait until a PSI trigger fires or `timeout` elapses. Returns `true` if PSI fired.
    pub fn wait(&self, timeout: Duration) -> bool {
        let ms = timeout.as_millis().min(i32::MAX as u128) as i32;
        if let Some(fd) = self.fd {
            let mut pfd = libc::pollfd {
                fd,
                events: libc::POLLPRI,
                revents: 0,
            };
            // SAFETY: valid pointer to single pollfd struct.
            let rc = unsafe { libc::poll(&mut pfd, 1, ms) };
            return rc > 0 && (pfd.revents & libc::POLLPRI) != 0;
        }
        std::thread::sleep(timeout);
        false
    }
}

impl Drop for PsiWatcher {
    fn drop(&mut self) {
        if let Some(fd) = self.fd.take() {
            // SAFETY: owned valid file descriptor.
            unsafe { libc::close(fd) };
        }
    }
}
