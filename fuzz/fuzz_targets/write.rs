#![no_main]
#[macro_use]
#[path = "../common.rs"]
mod common;
#[path = "../check.rs"]
mod check;
#[path = "../shape.rs"]
mod shape;
libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    let input = shape::decode(data);
    check::round_trip(&input.info, shape::in_contract(&input.info));
    check::failing_writer(&input.info, input.fail_after);
    check::lookups(&input.info, &input.control);
});
