// SPDX-License-Identifier: Apache-2.0
//! Zero-busywait PSI event listener via `poll(POLLPRI)` on `/proc/pressure/memory`.

use std::ffi::CString;
use std::os::unix::io::RawFd;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PsiWaitResult {
    Fired,
    Timeout,
    Woken,
    Error,
}

pub struct PsiWatcher {
    fd: Option<RawFd>,
}

/// Interruptible sleep using `poll()` on a self-pipe read fd.
/// Returns `true` if woken early via the pipe (e.g. SIGTERM), `false` on timeout.
pub fn poll_sleep(wake_rd_fd: RawFd, timeout: Duration) -> bool {
    let ms = timeout.as_millis().min(i32::MAX as u128) as i32;
    let mut pfd = libc::pollfd {
        fd: wake_rd_fd,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: valid pointer to single pollfd struct.
    let rc = unsafe { libc::poll(&mut pfd, 1, ms) };
    if rc > 0 && (pfd.revents & libc::POLLIN) != 0 {
        drain_fd(wake_rd_fd);
        return true;
    }
    false
}

fn drain_fd(fd: RawFd) {
    let mut buf = [0u8; 32];
    loop {
        // SAFETY: non-blocking read into valid stack buffer.
        let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
        if n <= 0 {
            break;
        }
    }
}

impl PsiWatcher {
    pub fn disabled() -> Self {
        Self { fd: None }
    }

    pub fn open(stall_us: u64, window_us: u64) -> Self {
        let path = CString::new("/proc/pressure/memory").expect("static path");
        // SAFETY: valid C string and POSIX flags.
        let fd = unsafe {
            libc::open(
                path.as_ptr(),
                libc::O_RDWR | libc::O_NONBLOCK | libc::O_CLOEXEC,
            )
        };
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

    /// Wait until a PSI trigger fires, `wake_rd_fd` signals, `timeout` elapses, or error occurs.
    pub fn wait(&self, timeout: Duration, wake_rd_fd: Option<RawFd>) -> PsiWaitResult {
        let ms = timeout.as_millis().min(i32::MAX as u128) as i32;
        match (self.fd, wake_rd_fd) {
            (Some(fd), Some(wfd)) => {
                let mut pfds = [
                    libc::pollfd {
                        fd,
                        events: libc::POLLPRI,
                        revents: 0,
                    },
                    libc::pollfd {
                        fd: wfd,
                        events: libc::POLLIN,
                        revents: 0,
                    },
                ];
                // SAFETY: valid pointer to 2-element pollfd array.
                let rc = unsafe { libc::poll(pfds.as_mut_ptr(), 2, ms) };
                if rc < 0 {
                    return if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                        PsiWaitResult::Woken
                    } else {
                        PsiWaitResult::Error
                    };
                }
                if rc == 0 {
                    return PsiWaitResult::Timeout;
                }
                if (pfds[1].revents & libc::POLLIN) != 0 {
                    drain_fd(wfd);
                    return PsiWaitResult::Woken;
                }
                if (pfds[0].revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)) != 0 {
                    return PsiWaitResult::Error;
                }
                if (pfds[0].revents & libc::POLLPRI) != 0 {
                    PsiWaitResult::Fired
                } else {
                    PsiWaitResult::Timeout
                }
            }
            (Some(fd), None) => {
                let mut pfd = libc::pollfd {
                    fd,
                    events: libc::POLLPRI,
                    revents: 0,
                };
                // SAFETY: valid pointer to single pollfd struct.
                let rc = unsafe { libc::poll(&mut pfd, 1, ms) };
                if rc < 0 {
                    return if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                        PsiWaitResult::Woken
                    } else {
                        PsiWaitResult::Error
                    };
                }
                if rc == 0 {
                    return PsiWaitResult::Timeout;
                }
                if (pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)) != 0 {
                    return PsiWaitResult::Error;
                }
                if (pfd.revents & libc::POLLPRI) != 0 {
                    PsiWaitResult::Fired
                } else {
                    PsiWaitResult::Timeout
                }
            }
            (None, Some(wfd)) => {
                if poll_sleep(wfd, timeout) {
                    PsiWaitResult::Woken
                } else {
                    PsiWaitResult::Timeout
                }
            }
            (None, None) => {
                std::thread::sleep(timeout);
                PsiWaitResult::Timeout
            }
        }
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
