#![no_main]
#[macro_use]
#[path = "../common.rs"]
mod common;
#[path = "../check.rs"]
mod check;
libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    let (control, bytes) = check::split(data);
    if let Ok(text) = std::str::from_utf8(bytes)
        && let Some(info) = check::read(text)
    {
        check::lookups(&info, &control);
    }
});
