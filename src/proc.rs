//! Short-lived helper processes (/usr/bin/security, /usr/bin/curl).

use alloc::vec::Vec;
use core::ffi::{CStr, c_char, c_void};
use core::ptr;

use crate::os::*;

pub struct ProcResult {
    pub status: i32, // exit code, -1 if it could not run or was killed
    pub timed_out: bool,
    pub out: Vec<u8>, // captured stdout (stderr is discarded)
}

fn close_fd(fd: &mut i32) {
    if *fd >= 0 {
        unsafe { close(*fd) };
    }
    *fd = -1;
}

/// Runs `path` with `args` (args[0] is the program name), feeds `input` on stdin and captures
/// stdout. The child is killed once `timeout_ms` elapses.
pub fn run_process(path: &CStr, args: &[&CStr], input: &[u8], timeout_ms: i32, max_output: usize) -> ProcResult {
    let mut r = ProcResult { status: -1, timed_out: false, out: Vec::new() };
    let mut in_pipe = [-1i32; 2];
    let mut out_pipe = [-1i32; 2];
    unsafe {
        if pipe(in_pipe.as_mut_ptr()) != 0 {
            return r;
        }
        if pipe(out_pipe.as_mut_ptr()) != 0 {
            close_fd(&mut in_pipe[0]);
            close_fd(&mut in_pipe[1]);
            return r;
        }

        let mut actions: *mut c_void = ptr::null_mut();
        posix_spawn_file_actions_init(&mut actions);
        posix_spawn_file_actions_adddup2(&mut actions, in_pipe[0], 0);
        posix_spawn_file_actions_adddup2(&mut actions, out_pipe[1], 1);
        posix_spawn_file_actions_addopen(&mut actions, 2, c"/dev/null".as_ptr(), O_WRONLY, 0);

        let mut attr: *mut c_void = ptr::null_mut();
        posix_spawnattr_init(&mut attr);
        // CLOEXEC_DEFAULT: the child inherits only the three descriptors set up above.
        posix_spawnattr_setflags(&mut attr, POSIX_SPAWN_CLOEXEC_DEFAULT | POSIX_SPAWN_SETSIGDEF | POSIX_SPAWN_SETSIGMASK);
        let no_signals: u32 = 0;
        posix_spawnattr_setsigmask(&mut attr, &no_signals);
        let defaults: u32 = 1 << (SIGPIPE - 1);
        posix_spawnattr_setsigdefault(&mut attr, &defaults);

        let mut argv: Vec<*const c_char> = args.iter().map(|a| a.as_ptr()).collect();
        argv.push(ptr::null());

        let mut pid = -1;
        let rc = posix_spawn(&mut pid, path.as_ptr(), &actions, &attr, argv.as_ptr(), *_NSGetEnviron());
        posix_spawn_file_actions_destroy(&mut actions);
        posix_spawnattr_destroy(&mut attr);
        close_fd(&mut in_pipe[0]);
        close_fd(&mut out_pipe[1]);
        let mut in_fd = in_pipe[1];
        let mut out_fd = out_pipe[0];
        if rc != 0 {
            close_fd(&mut in_fd);
            close_fd(&mut out_fd);
            return r;
        }

        fcntl(in_fd, F_SETNOSIGPIPE, 1); // a child that exits early must not SIGPIPE us
        fcntl(in_fd, F_SETFL, O_NONBLOCK);
        fcntl(out_fd, F_SETFL, O_NONBLOCK);
        if input.is_empty() {
            close_fd(&mut in_fd);
        }

        let deadline = monotonic_ms() + timeout_ms as i64;
        let mut written = 0;
        let mut buf = [0u8; 16384];
        while out_fd >= 0 {
            let left = deadline - monotonic_ms();
            if left <= 0 {
                r.timed_out = true;
                break;
            }
            let mut fds = [PollFd { fd: out_fd, events: POLLIN, revents: 0 }, PollFd { fd: in_fd, events: POLLOUT, revents: 0 }];
            let n = if in_fd >= 0 { 2 } else { 1 };
            if poll(fds.as_mut_ptr(), n, left as i32) < 0 {
                if errno() == EINTR {
                    continue;
                }
                break;
            }
            if in_fd >= 0 && fds[1].revents != 0 {
                let w = write(in_fd, input.as_ptr().add(written).cast(), input.len() - written);
                if w > 0 {
                    written += w as usize;
                }
                if (w < 0 && errno() != EAGAIN && errno() != EINTR) || written >= input.len() {
                    close_fd(&mut in_fd);
                }
            }
            if fds[0].revents != 0 {
                let got = read(out_fd, buf.as_mut_ptr().cast(), buf.len());
                if got > 0 {
                    let keep = (got as usize).min(max_output - max_output.min(r.out.len()));
                    r.out.extend_from_slice(&buf[..keep]);
                } else if got == 0 || (errno() != EAGAIN && errno() != EINTR) {
                    close_fd(&mut out_fd);
                }
            }
        }
        close_fd(&mut in_fd);
        close_fd(&mut out_fd);

        if r.timed_out {
            kill(pid, SIGKILL);
        }
        let mut status = 0;
        let mut reaped = false;
        loop {
            let w = waitpid(pid, &mut status, WNOHANG);
            if w == pid {
                reaped = true;
                break;
            }
            if w < 0 {
                if errno() == EINTR {
                    continue;
                }
                break;
            }
            if !r.timed_out && monotonic_ms() >= deadline {
                r.timed_out = true;
                kill(pid, SIGKILL);
            }
            usleep(2000);
        }
        let exited = status & 0o177 == 0;
        r.status = if reaped && !r.timed_out && exited { (status >> 8) & 0xff } else { -1 };
    }
    r
}
