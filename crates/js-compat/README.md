# js-compat

JS semantics for Rust ports of TypeScript and JavaScript, as Node 24 (V8 13.6, ICU 78.3) runs
them. A TS port that touches strings, numbers, regular expressions or dates needs parts of this
before it can port its first function; the [Maskito port](../../demo/real-world/maskito-rs) wrote
about 1,500 lines of it by hand and a V8-exact regex engine (#1883, #1884). This crate is that code,
with its tests and its oracles, so the next port starts from it.

Strings are UTF-16 code units (`Vec<u16>`, `&[u16]`) everywhere, as JS indexes them: a lone
surrogate survives every function. Numbers are `f64`, a `Date` is its time value (`f64`, NaN when
invalid), and errors carry the JS constructor name and V8's message.

## Modules

| Module | What it reproduces | Main items |
| --- | --- | --- |
| `jsre` | `RegExp` without the `v` flag: V8's parser (Annex B included), its errors and messages, backtracking, case folding, `lastIndex`, and the `u` flag (code points, `\p{...}`, `\u{...}`, Unicode case folding); the `String.prototype` methods that take a regex | `RegExp` (`new`, `from_str`, `exec`, `try_exec`, `test`, `last_index`, `flags`, `capture_count`, `group_names`), `Match`, `MatchResult`, `Flags`, `JsError`, `ErrorKind`; `replace`, `replace_fn`, `replace_all`, `replace_all_fn`, `match_`, `match_all`, `search`, `split` (and `try_` forms), `get_substitution`, `replace_str`, `replace_str_fn`, `replace_all_str`, `split_str` |
| `regexp` | a `RegExp` object as a port holds one: shared (`Rc`), compiled once per source and flags (a thread-local cache) | `Rx`, `new`, `exec`, `exec_match`, `test`, `str_match`, `matches`, `replace`, `replace_fn`, `Match`, `Exec`, `Fx` |
| `string` | `String.prototype` on UTF-16: `slice` (with `ToIntegerOrInfinity`), `indexOf`, `lastIndexOf`, `includes`, `padStart`/`padEnd` and `repeat` (with V8's maximum length and `RangeError`s), `split` and `replace`/`replaceAll` with a string pattern (`GetSubstitution`), `trim`, `toLowerCase`, `Array.from(s)` | `S`, `MAX_LENGTH`, `u`, `w!` (a `&'static [u16]` literal made at compile time), `utf16_len`, `utf16`, `cat`, `lossy`, `slice`, `slice_f`, `slice_from`, `at`, `index_of`, `index_of_from`, `last_index_of`, `includes`, `starts_with`, `ends_with`, `pad_start`, `pad_end`, `repeat`, `split`, `join`, `code_points`, `is_high`, `is_low`, `to_lower`, `is_js_space`, `trim`, `replace_str`, `replace_all_str`, `substitute` |
| `number` | `String(n)`, `Number(s)` (`StringToNumber`: hex, octal, binary, `Infinity`, JS whitespace), `BigInt(s)` with V8's `SyntaxError`, number against BigInt comparison, `toLocaleString('en-US', {useGrouping: false})` for `abs(n) >= 1e21` | `to_string`, `to_units`, `string_to_number`, `string_to_bigint`, `big_to_f64`, `Numeric` (`compare`, `lt`, `gt`, `strict_eq`, `truthy`, `to_js_string`), `to_locale_string_no_grouping` |
| `date` | `MakeDay`, `MakeTime`, `MakeDate`, `TimeClip`, `new Date(y, m, d, h, mi, s, ms)` (years 0 to 99 mean 1900 to 1999), the getters, `setFullYear`, `setHours`, `toISOString`, and the parts of an `en-US` `Intl.DateTimeFormat` | `MS_PER_DAY`, `make_day`, `make_time`, `make_date`, `time_clip`, `from_number`, `new_local`, `local`, `utc`, `Fields`, `set_full_year`, `set_hours`, `to_iso_string`, `from_iso_string`, `en_us_parts`; each local-time function also takes a zone (`new_local_in`, `local_in`, `set_full_year_in`, `set_hours_in`, `en_us_parts_in`, `to_local`, `from_local`) |
| `tz` | the local time zone as V8 sees it through ICU: `TZ`, then `/etc/localtime`, then the C library, with ICU 78.3's zone data (tz 2026e); offsets of an instant and of a local time (a gap reads with the offset before it, a repeated hour gives the earlier instant) | `Zone` (`utc`, `named`, `offset`, `offset_from_local`), `current` (found again when `TZ` changes, as Node does on `process.env.TZ = ...`), `at_load` |
| `error` | JS error kinds and the text the bindings rethrow (`TypeError: message`) | `Kind`, `JsError` (`new`, `type_error`, `range`, `syntax`), `JsResult` |
| `json` | the `src/js.rs` that `rust-anything bridge` writes, unchanged (a test in the rust-anything crate keeps the two the same): the JSON markers of the bindings, `Array.prototype.sort`, `Math.round`, shortest number printing | `from_json`, `from_plain_json`, `to_json`, `to_plain_json`, `undefined`, `is_undefined`, `utf16_string`, `string_units`, `number`, `as_number`, `sort`, `number_to_string`, `math_round` |

Known differences from V8 are written at the top of each module: the regex engine's (no `v` flag,
four V8 13.6 bugs with `(?i:...)` it does not copy, where its backtracking stack runs out)
in `src/jsre/mod.rs`; the time zones' (V8's offset cache) in `src/tz.rs`.`json::sort` is a port of V8's TimSort: the oracle test covers comparators that return `NaN` and
comparators that contradict themselves, below and above 64 elements.

`tz` reads the C library's zone names on Unix (`tzset`, `localtime_r`) with `unsafe`; it is the
only `unsafe` in the crate.

## Using it from a port

A port depends on the crate like any other. Inside this repository (the demo ports):

```toml
[dependencies]
js-compat = { path = "../../../crates/js-compat" }
```

From any other project, through git (Cargo finds the package inside the repository). Pin a
release tag that has the crate (5.2.0 does not):

```toml
[dependencies]
js-compat = { git = "https://github.com/erkamyaman/rust-anything", tag = "vX.Y.Z" }
```

`gate` reads a path dependency like the port itself (the same `runtime` checks over its `src/`)
and notes a git one. `bridge` does not add the crate to a new port's `Cargo.toml`: add it by hand.

```rust
use js_compat::{jsre::RegExp, number, string, w};

let mut re = RegExp::from_str(r"(\d{3})(?=\d)", "g").unwrap();
let grouped = js_compat::jsre::replace(w!("1234567"), &mut re, w!("$1 "));
assert_eq!(grouped, string::u("123 456 7"));
assert_eq!(number::to_string(1e21), "1e+21");
```

## Tests and oracles

```sh
cargo test                         # unit tests, and the Node oracle below
```

`tests/node_oracle.rs` runs generated cases through the Node on `PATH` and through the crate and
fails on any difference: the regex engine on `oracle/gen.js`'s `fixed` cases (1,540, every
feature), 1,500 each of `random`, `dense`, `str`, `unicode` and `udense` (the last two with the
`u` flag) and 100 `classes`; and through `oracle/semantics.js` about 9,000 string, number, `sort`
and `Math.round` cases and 2,000 `Date` cases in each of 7 zones. It needs Node 24 and skips with a note without it, unless
`RUST_ANYTHING_REQUIRE` names `node` (CI's `js-compat` job does). `JS_COMPAT_NODE` names another
`node`.

The full runs are longer and are not in CI:

- The regex engine: `oracle/run-all.sh` (657,180 cases and full-BMP case folding, 0 differences on
  Node 24.22.3; its 120,000 `unicode` and `udense` cases, added with the `u` flag, were run on Node
  24.15.0: 0 differences but one known stack-depth case and one case V8 times out on), with `cargo build --release --example oracle` and `JSRE_ORACLE` set to the built
  example; see the top of `src/jsre/mod.rs` and `oracle/diff.js`. `oracle/gen_tables.js` writes
  `src/jsre/unicode_tables.rs` and `oracle/gen_props.js` writes `src/jsre/unicode_props.rs` (the
  `\p{...}` sets and Unicode case folding) from the running V8, which must be Node 24 (Unicode 17).
- The time zones: `scripts/tzdata.py zoneinfo64.txt > src/tzdata.rs` writes the zone data, and
  `scripts/tz-oracle.js` V8's offsets for every zone ID ICU knows, which
  `JS_COMPAT_TZ_ORACLE=oracle.jsonl cargo test --release zone_oracle -- --ignored --test-threads=1`
  compares (1,193,600 probes, 0 differences on Node 24.22.3).
- Speed: `cargo run --release --example speed` and `oracle/bench.js`.
