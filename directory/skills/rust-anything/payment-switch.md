# Legacy payment switch (Java) to Rust

Read this when the original moves money: a payment switch, gateway or payments app in Java (UPI
XML, card and IMPS legs in ISO 8583, NACH files, CBDC wallet messages), often old code nobody can
fully explain, and the Rust must behave exactly as it does, bugs included. Follow
[SKILL.md](SKILL.md) for the steps and [languages/java.md](languages/java.md) for the language;
this file adds what money and message handling change.

## Ground rules

- **Same behavior, bugs included.** A lost minus sign, a prefix match that hits the wrong tag, an
  entity unescape in the wrong order: port them as they are and list each one for the user with
  its case. Fixing one is a separate, approved change after `gate` passes (SKILL.md step 3).
  Counterparties, reconciliation files and dispute logs all depend on today's output.
- **Money stays decimal.** Never route an amount through `f64`. Paise as `i64` with Java's
  wrapping arithmetic, or arbitrary precision (`num-bigint`) for `BigDecimal` logic. A recording
  compares `BigDecimal` as its `toString()` text, so scale counts: `2.5` and `2.50` differ.
- **No production data in a recording.** `cases.jsonl` is committed. Mask card numbers, account
  numbers, identity numbers, mobile numbers, payment addresses and names before they become
  inputs, and run `python3 scripts/scan-pii.py` on the crate and the inputs before every commit.
- **The user decides**, never the agent: a rounding mode, a response code, a timeout or reversal
  rule, a known difference, a waiver, the cut-over window.

## 1. Map what the switch does

```sh
rust-anything analyze <repo> -o plan.md
```

- List every entry point before porting anything: message handlers (HTTP servlets for XML APIs,
  MQ listeners, TCP sockets for ISO 8583), schedulers (reconciliation, settlement and return
  files), and every database write. `app record` and the front door cover command-line tools and
  HTTP servers; a raw TCP protocol has no front door, so port its handlers unit by unit behind the
  Java socket code.
- For an HTTP endpoint, record the whole app from outside with its side effects, then replay any
  build against it:

```sh
rust-anything app record . --effects http --db-reset "sh scripts/reset-db.sh" --db-dump "sh scripts/dump-db.sh" -- java -jar switch.jar
rust-anything app replay . --build "./switch-rs"
```

- When a domain owner explains a rule ("a reversal reuses the original STAN"), save it at once:
  `rust-anything rules <repo> --add "<the rule, in one sentence>"`.

## 2. Make units portable without changing behavior

`bridge` keeps a method in Java when what crosses would lose meaning. Add a small seam next to the
original instead of rewriting it; the seam calls the original, so recording still runs the old
code.

| Kept in Java because it | Seam |
| --- | --- |
| takes or returns `BigDecimal` or `BigInteger` | `public static String feeText(String amount)` that returns `Fees.fee(new BigDecimal(amount)).toString()`. `toString()` and `new BigDecimal(String)` round-trip value and scale, and callers of the seam are bridged |
| reads a singleton (`getInstance()`) or a static field that is not `final` | a pure method that takes the values it reads as parameters; the Java caller passes them |
| reads the clock or the default locale or time zone | take `epochMillis`, the zone id or the locale as a parameter; keep explicit zones (`ZoneId.of("Asia/Kolkata")`) as they are |
| takes raw message bytes or a parser object | a seam that takes and returns hex or Base64 text |
| is overloaded | one seam per overload, each with its own name |

- **A seam's name must be unique in the whole package.** `bridge` names every export by its bare
  method name, so `FeeSeam.convenienceFee(String)` next to `Fees.convenienceFee(BigDecimal)` is
  refused as "defined twice". Name it `convenienceFeeText`.
- A method that takes `BigDecimal` *and* reads app state stays in Java with the state reason,
  and so does every caller: move the state to parameters first.

## 3. Record: the inputs are the proof

For Java ports `gate` skips its held-out step (fresh inputs it generates itself): the recorded
cases are the only inputs checked. What you do not record is not proven.

```sh
rust-anything record <crate> --inputs inputs.jsonl --messages
```

`--messages` holds the port to the original's exception messages as well as their types: a
switch logs them and often returns them. The inputs must cover:

- **Every real message shape** each counterparty sends: namespaced and plain root elements,
  attributes split across lines, attribute order, entities (`&amp;lt;`), an XML declaration, a
  comment first, a signature block, two signature blocks, non-breaking spaces between tags, and
  truncated messages (cut inside a tag, inside an attribute, after the signature). `gate` names
  any `throw` no case reaches.
- **Amounts**: whole, one and two decimals, a trailing dot (`12.`), a leading dot (`.5`), signs
  (`-1.50`, `+5`), exponents (`1E+3`), Unicode digits (`１２`, `١٠٠`), the largest values and the
  first that overflows.
- **Rounding ties, for every rounding step**: inputs that land exactly on the half, preceded by
  an even and by an odd digit, above any minimum or cap that would hide the result. In the test
  that shaped this file, a fee rounded `HALF_UP` and taxed `HALF_EVEN` with a 1.00 minimum: a port
  with the wrong mode matched 4,088 of 4,088 cases until amounts 62 (fee 1.085), 70 (1.225) and
  71.43 (tax tie) were recorded.
- **Every threshold** at the limit and one paisa either side; **dates** at IST midnight, the end
  of a year, 29 February and, if old dates can reach the code, before 1945 (Asia/Kolkata was
  +5:21:10 and +6:30 at times).
- **Hash routing**: `"polygenelubricants".hashCode()` is `Integer.MIN_VALUE`, so
  `Math.abs(hash) % n` is negative for it.

## 4. Port: where Java and Rust disagree

Take tables from the JVM that runs in production and parsers from the JDK's own source (the
JDK's `lib/src.zip`, or the OpenJDK repository for that version), not from memory. A ten-line
Java program prints `Character.digit` and `Character.isWhitespace` for every `char`, and
`ZoneId.of(zone).getRules().getTransitions()`.

| Java | Rust trap | Port it as |
| --- | --- | --- |
| `indexOf`, `substring`, `length` count UTF-16 units | byte or `char` offsets | work on `encode_utf16()` |
| `Long.parseLong`, `Integer.parseInt`, `Character.digit` take any Unicode decimal digit | `to_digit(10)` is ASCII only | a digit table from the JVM |
| `new BigDecimal(String)`: a different message above 18 characters, and a `NumberFormatException` without a message for `""` and for a string ending in `e` | a parser's own errors | port the JDK constructor and `parseExp` line by line |
| `String.trim()` drops chars up to U+0020 | `str::trim` drops Unicode whitespace | `trim_matches(\|c\| c <= ' ')` |
| regex `\s` and `Character.isWhitespace` leave out U+00A0 | `char::is_whitespace` includes it | ASCII class, or the JVM's table; a signing canonicaliser that differs here breaks every signature |
| `split("\\.")` drops trailing empty strings; `"."` gives an empty array | `str::split` keeps them | pop trailing empties; index 0 of nothing is `ArrayIndexOutOfBoundsException` |
| `Math.abs(Integer.MIN_VALUE)` stays negative; `MIN_VALUE % -1` is 0 | `abs` panics in debug builds and `MIN % -1` in every build | `wrapping_abs`, `wrapping_rem` |
| `long` and `int` arithmetic wraps | overflow panics in debug | `wrapping_mul`, `wrapping_add` at the declared width |
| `setScale(2, RoundingMode.HALF_UP)`, `HALF_EVEN` | `f64::round` is half away from zero on binary values | integer quotient and remainder on the unscaled value |
| `toUpperCase(Locale.ROOT)` | same mapping, but check characters new in Rust's Unicode | `to_uppercase`, with recorded non-ASCII cases |

## 5. Prove it, then try to break it

```sh
rust-anything build <crate>
rust-anything diff <crate>          # N/N
rust-anything gate <crate>
```

Then plant the fixes a reviewer would be tempted to make, one at a time, and check that `diff`
fails each: restore the lost sign, use Unicode whitespace, match a tag on a word boundary, switch
`HALF_UP` and `HALF_EVEN`, accept only ASCII digits. A plant that still passes means an input is
missing: add it with `--inputs`, record again, and put the port back. Report each plant and its
count to the user.

## 6. Ship behind the original

```sh
rust-anything shadow <crate>
```

Run the shadow in a test environment with mirrored traffic: `RUST_ANYTHING_MODE=shadow` returns
Java's result and reports every Rust mismatch, `new` switches to Rust, `old` turns Rust off and is
the rollback. The user picks when each unit switches, never inside a settlement or
reconciliation window.

## Report

Besides SKILL.md's report: the bugs kept on purpose with a case for each, the input families
recorded (message shapes, amounts, ties, thresholds, dates, errors), the planted fixes and the
count of cases each one broke, and what stayed in Java with its reason.
