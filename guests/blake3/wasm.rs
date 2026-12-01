//! Wasm entry point for the blake3 guest. Built with
//! `rustc --target wasm32-unknown-unknown` (see the Justfile). No imports, so it
//! runs on runtimes without WASI (kwa).
#![no_std]
#![no_main]

mod hash;

#[cfg(target_arch = "wasm32")]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}

/// Hashes a 1 KiB pattern buffer 1000 times and returns the first 8 bytes of the
/// last digest as a little-endian i64.
#[no_mangle]
pub extern "C" fn blake3_1kib_x1000() -> i64 {
    hash::guest_result()
}
