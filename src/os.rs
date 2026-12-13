//! libSystem: the C library calls that the data layer and the command-line tool make. Struct
//! layouts follow the arm64 macOS headers; the asserts below check the fields that are read.

use core::ffi::{c_char, c_void};
use core::mem::{offset_of, size_of};

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Tm {
    pub tm_sec: i32,
    pub tm_min: i32,
    pub tm_hour: i32,
    pub tm_mday: i32,
    pub tm_mon: i32,
    pub tm_year: i32,
    pub tm_wday: i32,
    pub tm_yday: i32,
    pub tm_isdst: i32,
    pub tm_gmtoff: i64,
    pub tm_zone: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Timespec {
    pub tv_sec: i64,
    pub tv_nsec: i64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Stat {
    pub st_dev: i32,
    pub st_mode: u16,
    pub st_nlink: u16,
    pub st_ino: u64,
    pub st_uid: u32,
    pub st_gid: u32,
    pub st_rdev: i32,
    pub st_atimespec: Timespec,
    pub st_mtimespec: Timespec,
    pub st_ctimespec: Timespec,
    pub st_birthtimespec: Timespec,
    pub st_size: i64,
    pub st_blocks: i64,
    pub st_blksize: i32,
    pub st_flags: u32,
    pub st_gen: u32,
    pub st_lspare: i32,
    pub st_qspare: [i64; 2],
}

/// The start of `FTSENT`, up to `fts_statp` (`fts_name` follows).
#[repr(C)]
pub struct FtsEnt {
    pub fts_cycle: *mut FtsEnt,
    pub fts_parent: *mut FtsEnt,
    pub fts_link: *mut FtsEnt,
    pub fts_number: i64,
    pub fts_pointer: *mut c_void,
    pub fts_accpath: *mut c_char,
    pub fts_path: *mut c_char,
    pub fts_errno: i32,
    pub fts_symfd: i32,
    pub fts_pathlen: u16,
    pub fts_namelen: u16,
    pub fts_ino: u64,
    pub fts_dev: i32,
    pub fts_nlink: u16,
    pub fts_level: i16,
    pub fts_info: u16,
    pub fts_flags: u16,
    pub fts_instr: u16,
    pub fts_statp: *mut Stat,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Passwd {
    pub pw_name: *mut c_char,
    pub pw_passwd: *mut c_char,
    pub pw_uid: u32,
    pub pw_gid: u32,
    pub pw_change: i64,
    pub pw_class: *mut c_char,
    pub pw_gecos: *mut c_char,
    pub pw_dir: *mut c_char,
    pub pw_shell: *mut c_char,
    pub pw_expire: i64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PollFd {
    pub fd: i32,
    pub events: i16,
    pub revents: i16,
}

const _: () = {
    assert!(size_of::<Tm>() == 56 && offset_of!(Tm, tm_yday) == 28 && offset_of!(Tm, tm_gmtoff) == 40);
    assert!(size_of::<Stat>() == 144 && offset_of!(Stat, st_ino) == 8 && offset_of!(Stat, st_mtimespec) == 48);
    assert!(offset_of!(Stat, st_size) == 96 && offset_of!(Stat, st_blocks) == 104);
    assert!(offset_of!(FtsEnt, fts_path) == 48 && offset_of!(FtsEnt, fts_pathlen) == 64);
    assert!(offset_of!(FtsEnt, fts_info) == 88 && offset_of!(FtsEnt, fts_statp) == 96);
    assert!(size_of::<Passwd>() == 72 && offset_of!(Passwd, pw_dir) == 48);
    assert!(size_of::<PollFd>() == 8);
};

#[link(name = "System")]
unsafe extern "C" {
    pub fn malloc(size: usize) -> *mut c_void;
    pub fn calloc(count: usize, size: usize) -> *mut c_void;
    pub fn realloc(ptr: *mut c_void, size: usize) -> *mut c_void;
    pub fn free(ptr: *mut c_void);
    pub fn malloc_zone_pressure_relief(zone: *mut c_void, goal: usize) -> usize;
    pub fn posix_memalign(out: *mut *mut c_void, alignment: usize, size: usize) -> i32;
    pub fn abort() -> !;
    pub fn exit(status: i32) -> !;

    pub fn snprintf(buffer: *mut c_char, size: usize, format: *const c_char, ...) -> i32;
    pub fn strtod_l(s: *const c_char, end: *mut *mut c_char, locale: *mut c_void) -> f64;
    pub fn memchr(s: *const c_void, c: i32, n: usize) -> *mut c_void;
    pub fn strcmp(a: *const c_char, b: *const c_char) -> i32;
    pub fn atoi(s: *const c_char) -> i32;
    pub fn atof(s: *const c_char) -> f64;
    pub fn getenv(name: *const c_char) -> *const c_char;
    pub fn getuid() -> u32;
    pub fn getpid() -> i32;
    pub fn getpwuid_r(uid: u32, pw: *mut Passwd, buffer: *mut c_char, size: usize, result: *mut *mut Passwd) -> i32;
    pub fn _NSGetEnviron() -> *mut *const *const c_char;

    pub fn time(t: *mut i64) -> i64;
    pub fn tzset();
    pub fn localtime_r(t: *const i64, tm: *mut Tm) -> *mut Tm;
    pub fn gmtime_r(t: *const i64, tm: *mut Tm) -> *mut Tm;
    pub fn mktime(tm: *mut Tm) -> i64;
    pub fn strftime(buffer: *mut c_char, size: usize, format: *const c_char, tm: *const Tm) -> usize;
    pub fn clock_gettime_nsec_np(clock: u32) -> u64;

    pub fn open(path: *const c_char, flags: i32, ...) -> i32;
    pub fn close(fd: i32) -> i32;
    pub fn read(fd: i32, buffer: *mut c_void, count: usize) -> isize;
    pub fn pread(fd: i32, buffer: *mut c_void, count: usize, offset: i64) -> isize;
    pub fn write(fd: i32, buffer: *const c_void, count: usize) -> isize;
    pub fn fstat(fd: i32, st: *mut Stat) -> i32;
    pub fn stat(path: *const c_char, st: *mut Stat) -> i32;
    pub fn lstat(path: *const c_char, st: *mut Stat) -> i32;
    pub fn fcntl(fd: i32, command: i32, ...) -> i32;
    pub fn pipe(fds: *mut i32) -> i32;
    pub fn poll(fds: *mut PollFd, count: u32, timeout: i32) -> i32;
    pub fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    pub fn kill(pid: i32, signal: i32) -> i32;
    pub fn usleep(microseconds: u32) -> i32;
    pub fn __error() -> *mut i32;

    pub fn fts_open(paths: *const *mut c_char, options: i32, compare: *const c_void) -> *mut c_void;
    pub fn fts_read(fts: *mut c_void) -> *mut FtsEnt;
    pub fn fts_close(fts: *mut c_void) -> i32;

    pub fn posix_spawn(
        pid: *mut i32,
        path: *const c_char,
        actions: *const *mut c_void,
        attributes: *const *mut c_void,
        argv: *const *const c_char,
        envp: *const *const c_char,
    ) -> i32;
    pub fn posix_spawn_file_actions_init(actions: *mut *mut c_void) -> i32;
    pub fn posix_spawn_file_actions_addopen(
        actions: *mut *mut c_void,
        fd: i32,
        path: *const c_char,
        flags: i32,
        mode: u16,
    ) -> i32;
    pub fn posix_spawn_file_actions_adddup2(actions: *mut *mut c_void, fd: i32, new_fd: i32) -> i32;
    pub fn posix_spawn_file_actions_destroy(actions: *mut *mut c_void) -> i32;
    pub fn posix_spawnattr_init(attributes: *mut *mut c_void) -> i32;
    pub fn posix_spawnattr_setflags(attributes: *mut *mut c_void, flags: i16) -> i32;
    pub fn posix_spawnattr_setsigmask(attributes: *mut *mut c_void, mask: *const u32) -> i32;
    pub fn posix_spawnattr_setsigdefault(attributes: *mut *mut c_void, mask: *const u32) -> i32;
    pub fn posix_spawnattr_destroy(attributes: *mut *mut c_void) -> i32;

    pub fn mmap(address: *mut c_void, length: usize, protection: i32, flags: i32, fd: i32, offset: i64) -> *mut c_void;
    pub fn munmap(address: *mut c_void, length: usize) -> i32;

    pub fn floor(x: f64) -> f64;
    pub fn ceil(x: f64) -> f64;
    pub fn round(x: f64) -> f64;
    pub fn lround(x: f64) -> i64;
    pub fn llround(x: f64) -> i64;
    pub fn fabs(x: f64) -> f64;
    pub fn sin(x: f64) -> f64;
    pub fn cos(x: f64) -> f64;
}

pub const O_RDONLY: i32 = 0;
pub const O_WRONLY: i32 = 1;
pub const O_NONBLOCK: i32 = 4;
pub const O_CLOEXEC: i32 = 0x0100_0000;
pub const F_SETFL: i32 = 4;
pub const F_SETNOSIGPIPE: i32 = 73;
pub const EINTR: i32 = 4;
pub const EAGAIN: i32 = 35;
pub const POLLIN: i16 = 1;
pub const POLLOUT: i16 = 4;
pub const WNOHANG: i32 = 1;
pub const SIGKILL: i32 = 9;
pub const SIGPIPE: i32 = 13;
pub const POSIX_SPAWN_SETSIGDEF: i16 = 4;
pub const POSIX_SPAWN_SETSIGMASK: i16 = 8;
pub const POSIX_SPAWN_CLOEXEC_DEFAULT: i16 = 0x4000;
pub const CLOCK_MONOTONIC: u32 = 6;
pub const PROT_READ: i32 = 1;
pub const PROT_WRITE: i32 = 2;
pub const MAP_PRIVATE: i32 = 2;
pub const MAP_ANON: i32 = 0x1000;
pub const MAP_FAILED: *mut c_void = !0usize as *mut c_void;
pub const S_IFMT: u16 = 0o170000;
pub const S_IFDIR: u16 = 0o040000;
pub const FTS_COMFOLLOW: i32 = 1;
pub const FTS_NOCHDIR: i32 = 4;
pub const FTS_PHYSICAL: i32 = 16;
pub const FTS_XDEV: i32 = 64;
pub const FTS_DNR: u16 = 4;
pub const FTS_DP: u16 = 6;
pub const FTS_ERR: u16 = 7;
pub const FTS_F: u16 = 8;
pub const FTS_NS: u16 = 10;

pub fn errno() -> i32 {
    unsafe { *__error() }
}

pub fn is_dir(st: &Stat) -> bool {
    st.st_mode & S_IFMT == S_IFDIR
}

/// A zero-filled C struct.
pub fn zeroed<T: Copy>() -> T {
    unsafe { core::mem::zeroed() }
}

pub fn localtime(t: i64) -> Tm {
    let mut tm: Tm = zeroed();
    unsafe { localtime_r(&t, &mut tm) };
    tm
}

pub fn monotonic_ms() -> i64 {
    (unsafe { clock_gettime_nsec_np(CLOCK_MONOTONIC) } / 1_000_000) as i64
}

/// Writes all of `bytes` to a file descriptor.
pub fn write_all(fd: i32, mut bytes: &[u8]) {
    while !bytes.is_empty() {
        let n = unsafe { write(fd, bytes.as_ptr().cast(), bytes.len()) };
        if n < 0 {
            if errno() == EINTR {
                continue;
            }
            return;
        }
        bytes = &bytes[n as usize..];
    }
}
