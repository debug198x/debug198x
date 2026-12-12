//! Shared probing helpers for the fuzz targets.
//!
//! `probe!(expr)` evaluates `expr` and formats the result with `{:?}`, so that
//! a panic in a `Debug` impl is found too. [`display`] does the same for the
//! one type with a `Display` impl, `ReadError`. Output goes to a bounded sink,
//! never to memory: formatting stops after a megabyte, which the largest
//! inputs' tables reach.
#![allow(dead_code, unused_macros)]

use std::fmt::{self, Debug, Display, Write};

/// A `fmt::Write` sink that discards its input and stops after a size cap.
struct Sink(usize);

impl Write for Sink {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.0 += s.len();
        if self.0 > (1 << 20) {
            Err(fmt::Error)
        } else {
            Ok(())
        }
    }
}

/// Formats `value` with `{:?}` into the bounded sink.
pub fn debug<T: Debug + ?Sized>(value: &T) {
    let _ = write!(Sink(0), "{value:?}");
}

/// Formats `value` with `{}` into the bounded sink.
pub fn display<T: Display + ?Sized>(value: &T) {
    let _ = write!(Sink(0), "{value}");
}

/// Evaluates the expression, formats the value, and hands it back.
macro_rules! probe {
    ($e:expr) => {{
        let value = $e;
        $crate::common::debug(&value);
        value
    }};
}
