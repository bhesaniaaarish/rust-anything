//! JS semantics for Rust ports of TypeScript and JavaScript, as Node 24 (V8 13.6, ICU 78.3) runs
//! them. Every module came out of a port that was checked against recorded Node behaviour
//! (`demo/real-world/maskito-rs`), and the regex engine and the time zones against V8 itself.
//!
//! | Module | JS it reproduces |
//! | --- | --- |
//! | [`jsre`] | `RegExp` without the `v` flag: V8's parser, errors and messages, backtracking, case folding, `lastIndex`, and the `String.prototype` methods that take a regex |
//! | [`regexp`] | a shared, cached `RegExp` object over [`jsre`], as a port holds one |
//! | [`string`] | strings as UTF-16 code units: `slice`, `indexOf`, `padStart`, `repeat`, `split`, `trim`, `toLowerCase`, `replace` with a string pattern and `GetSubstitution` |
//! | [`number`] | `String(n)`, `Number(s)`, `BigInt(s)`, number and BigInt comparison |
//! | [`date`] | `Date` as its time value: `MakeDay`, `MakeTime`, `TimeClip`, local time through [`tz`], `toISOString` |
//! | [`tz`] | the local time zone as V8 sees it through ICU, with ICU's zone data (tz 2026e) |
//! | [`error`] | JS error kinds (`TypeError`, `RangeError`, `SyntaxError`) and their `Kind: message` text |
//! | [`json`] | the `src/js.rs` that `rust-anything bridge` writes: the JSON markers of the bindings, `Array.prototype.sort`, `Math.round` and the shortest number printing |
//!
//! ```
//! use js_compat::{jsre::RegExp, number, string, w};
//!
//! let mut re = RegExp::from_str(r"(\d{3})(?=\d)", "g").unwrap();
//! let grouped = js_compat::jsre::replace(w!("1234567"), &mut re, w!("$1 "));
//! assert_eq!(grouped, string::u("123 456 7"));
//! assert_eq!(number::to_string(1e21), "1e+21");
//! ```

#[allow(clippy::enum_variant_names)]
pub mod jsre;

pub mod date;
pub mod error;
#[rustfmt::skip]
pub mod json;
pub mod number;
pub mod regexp;
pub mod string;
pub mod tz;
#[rustfmt::skip]
mod tzdata;
