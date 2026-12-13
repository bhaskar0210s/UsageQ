//! Usage?: Claude usage in the menu bar.
//!
//! The data layer is the `usageq` library; this is the thin AppKit shell around it, reached
//! through the small hand-written bindings in `sys`. Like the library, it runs without Rust's
//! standard library.

#![no_std]
#![no_main]
// Some helpers serve only the development hooks.
#![cfg_attr(not(feature = "dev"), allow(dead_code))]

extern crate alloc;
extern crate usageq;

#[macro_use]
mod sys;
mod card;
mod delegate;
#[cfg(feature = "dev")]
mod dev;
mod draw;

use core::cell::Cell;
use core::ffi::c_char;

/// A value only the main thread touches.
pub struct MainThread<T>(pub T);
unsafe impl<T> Sync for MainThread<T> {}

/// The process arguments, for the development hooks.
pub static ARGS: MainThread<Cell<(i32, *const *const c_char)>> = MainThread(Cell::new((0, core::ptr::null())));

#[unsafe(no_mangle)]
extern "C" fn main(argc: i32, argv: *const *const c_char) -> i32 {
    ARGS.0.set((argc, argv));
    #[cfg(feature = "dev")]
    {
        let _pool = sys::objc::Pool::new();
        if let Some(status) = dev::run_render(argc, argv) {
            return status;
        }
    }
    delegate::run()
}
