//! usageq: the menu bar app's data as text or JSON, for terminals and coding agents.

#![no_std]
#![no_main]

use core::ffi::{CStr, c_char};

use usageq::engine::{Engine, snapshot_json, snapshot_text};
use usageq::os::write_all;
use usageq::util::now_seconds;

const USAGE: &str = "usage: usageq [--json]\n\
\n\
Claude usage from the same sources as the UsageQ menu bar app:\n\
\x20 limits   session and weekly limits (Claude Code's login, read-only)\n\
\x20 cost     estimated from local Claude Code logs at API list prices\n\
\x20 storage  disk used by Claude Code\n\
\n\
\x20 --json     machine-readable output (for scripts and agents)\n\
\x20 --version  print the version\n";

#[unsafe(no_mangle)]
extern "C" fn main(argc: i32, argv: *const *const c_char) -> i32 {
    let mut json = false;
    for i in 1..argc as usize {
        let arg = unsafe { CStr::from_ptr(*argv.add(i)) }.to_bytes();
        match arg {
            b"--json" | b"-j" => json = true,
            b"--version" => {
                write_all(1, b"usageq ");
                write_all(1, usageq::VERSION.as_bytes());
                write_all(1, b"\n");
                return 0;
            }
            b"--help" | b"-h" => {
                write_all(1, USAGE.as_bytes());
                return 0;
            }
            _ => {
                write_all(2, b"usageq: unknown option ");
                write_all(2, arg);
                write_all(2, b"\n");
                write_all(1, USAGE.as_bytes());
                return 2;
            }
        }
    }
    let mut engine = Engine::default();
    let now = now_seconds();
    engine.refresh(now, true);
    let s = engine.snapshot();
    let out = if json { snapshot_json(s, now) } else { snapshot_text(s, now) };
    write_all(1, out.as_bytes());
    if s.windows.is_empty() && !s.cost.valid { 1 } else { 0 }
}
