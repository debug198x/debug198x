#![no_main]
#[macro_use]
#[path = "../common.rs"]
mod common;
#[path = "../check.rs"]
mod check;
libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    if let Ok(text) = std::str::from_utf8(data) {
        check::read(text);
    }
});
