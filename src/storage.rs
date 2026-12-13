//! Disk used by Claude Code.

use core::ffi::c_char;
use core::ptr;

use crate::os::*;
use crate::util::{U64Map, c_path, home_dir};

#[derive(Clone, Copy, Default)]
pub struct StorageInfo {
    pub valid: bool,
    pub total: u64,
}

/// Disk used by Claude Code: ~/.claude (logs, history, plugins...), ~/.claude.json, the installed
/// CLI versions and its caches. Allocated bytes, like `du`.
pub fn measure_storage() -> StorageInfo {
    let mut info = StorageInfo::default();
    let home = home_dir();
    let roots = [
        "/.claude",
        "/.claude.json",
        "/.local/share/claude",
        "/.local/state/claude",
        "/.config/claude",
        "/.cache/claude",
        "/Library/Caches/claude-cli-nodejs",
    ];
    let mut hard_links: U64Map<()> = U64Map::new(); // count multiply-linked files once
    for root in roots {
        let mut path = home.clone();
        path.push_str(root);
        let path = c_path(&path);
        unsafe {
            let mut st: Stat = zeroed();
            if lstat(path.as_ptr().cast(), &mut st) != 0 {
                continue;
            }
            info.valid = true;
            if !is_dir(&st) {
                info.total += st.st_blocks as u64 * 512;
                continue;
            }
            let paths = [path.as_ptr() as *mut c_char, ptr::null_mut()];
            let fts = fts_open(paths.as_ptr(), FTS_PHYSICAL | FTS_NOCHDIR | FTS_XDEV, ptr::null());
            if fts.is_null() {
                continue;
            }
            loop {
                let e = fts_read(fts);
                if e.is_null() {
                    break;
                }
                let kind = (*e).fts_info;
                if kind == FTS_DP || kind == FTS_DNR || kind == FTS_ERR || kind == FTS_NS {
                    continue;
                }
                let s = &*(*e).fts_statp;
                if s.st_nlink > 1 && !is_dir(s) && !hard_links.entry(((s.st_dev as i64 as u64) << 40) ^ s.st_ino).1 {
                    continue;
                }
                info.total += s.st_blocks as u64 * 512;
            }
            fts_close(fts);
        }
    }
    info
}
