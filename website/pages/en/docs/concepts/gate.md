---
title: Gate
description: gate is the definition of done for a port. Every check it runs, and how to fix a failing one.
---

# Gate

```sh
rust-anything gate <crate>
```

Done means `gate` passes. It checks:

- `cargo fmt`, clippy with `-D warnings`, and cargo tests;
- `unsafe` only with `// SAFETY:` comments, and nothing `unimplemented!`;
- `anneal`: for a crate that keeps `unsafe`, what [Anneal](#anneal) proved about it, a warning unless `gate-settings.json` sets `"anneal": "require"`;
- a recorded failing case for every place the original fails on purpose (`throw`, `raise`, an `error` result). Add one with `record --inputs` when gate names it;
- no `unwrap`, `expect` or `panic!` in a function whose original returns an error. Return `Err`; for a state the original also treats as impossible, a `// INFALLIBLE: <why>` comment;
- the port at most 3x the original's lines (plus 50 lines for imports and signatures), unless the user allowed the unit more with a `[[size]]` decision and its ADR;
- the module builds, and every export is present;
- every recorded case matches, [known diffs](/docs/concepts/diff#known-diffs) included, and the recording is not [stale](/docs/concepts/diff#stale-recordings);
- `batch`: a custom `<Fn>Index` in `port.rs` must match the recorded cases through its `run` and `rank` ([batches](/docs/concepts/batches)), so a gate can fail with every case matching;
- `held-out`: fresh inputs from a new seed, and recorded ones with one change, must match the original (TS/JS napi and Python PyO3 ports; `--held-out-cases 0` turns it off);
- `literals`: no recorded values hard-coded in the port;
- `spawns` and `runtime`: the port does not run the original, start another program, or read the recording;
- `tests`: no tests or assertions removed since the last passing gate. If `.rust-anything/tests.json` is gone although the last gate in that folder passed, `tests baseline` fails; `--accept-missing-baseline "<reason>"` passes it and writes the reason into the verdict and the audit log;
- `known failures`: a case listed in `known-failures.txt` that now passes, or entries added since the last passing gate (until `--accept-known-failures N`). With no tests baseline, as on a fresh clone or in CI, every listed entry counts as new and the check fails closed until explicitly accepted;
- `budgets`: the performance budgets in `gate-settings.json`, checked against the last `bench` of the same port version;
- `stdlib copies`: hand-written copies of standard-library routines the original calls, listed as notes, or failing with `"block_stdlib_copies": true` in `gate-settings.json`;
- a recorded case for every export, or a waiver ([coverage](/docs/concepts/coverage)); the line count next to it is information only;
- `lifted`: after [`app lift`](/docs/whole-apps/lift) the unit has no bindings, so `build`, `api` and `behavior` do not run and gate lists what it ran instead. `app replay` checks the behavior. The check fails while `rust/app` can still hand cases to the original;
- `lockfile` and `advisories` (warnings only): reported in gate output without failing the gate.

Each failed check carries a `fix`: run that first.

## Known failures and progress

`known-failures.txt` lists the recorded cases the port does not match yet ([Diff](/docs/concepts/diff#known-failures)). A listed case that fails does not fail `behavior`, whose line says how many known failures it set aside. Entries added since the last passing gate fail until accepted with `--accept-known-failures N`. If `.rust-anything/tests.json` is absent, as on a fresh clone or in CI, there is no trusted comparison: every listed entry is treated as new, so the `known failures` check fails and prints the exact acceptance count. Review the list before using that flag; for example, five intentional entries require `--accept-known-failures 5`. A listed case that now passes still fails the check until its line is removed. Every gate prints `progress`, passing, known-failing and failing cases of the total, and appends it with the time and the commit to `.rust-anything/progress.jsonl` (the last 100 runs):

```sh
rust-anything gate <crate> --history          # the counts of the last runs, without running the gate
```

## Budgets

`gate-settings.json` in the crate sets how slow the port may be, per function or class, or for every function and class (`*`):

```json
{ "budgets": { "slugify": { "max_times_original": 1.5, "max_ms": 0.05 }, "*": { "max_times_original": 2 } } }
```

`max_times_original` is the port's time over the original's and `max_ms` the port's time per call in milliseconds, both with the bridge included. `bench` saves its rows in `.rust-anything/last-bench.json`, and `gate` checks the budgets against them when they were timed on the same port version. Gate never runs `bench` itself: without a current run it says the budgets were not checked. A class is checked against its `class <Name>` row, which TS/JS and Python benches write; a class `bench` did not time reads as not checked. Only TS/JS and Python units have classes: in another language a class budget fails, as a misspelled field or a budget for a function the unit does not port does.

## Standard-library copies

A port that splits a file name on the last `.` by hand usually differs from the original's `path.extname` or `File.extname` on `..png` or `.bashrc`. When the original calls such a routine (file extension or basename, path joining, whitespace trimming, case-insensitive compare, URL encoding, integer parsing with a radix) and the port has a hand-written version, `gate` names the port's file and line, the original's call and the inputs where they usually part. Add those inputs with `record --inputs`, or use a crate that does the same as the original's routine. `"block_stdlib_copies": true` in `gate-settings.json` makes the findings fail the gate.

## Anneal

Gate checks that a port matches the original program. [Anneal](https://github.com/google/anneal) proves Rust code against a spec written in Lean 4, for example that an `unsafe` block is free of undefined behavior for every input the spec allows. A port that keeps `unsafe` for speed or FFI can have both.

When a crate has `unsafe` (with its `// SAFETY:` comments), `cargo anneal` is installed, the machine is x86-64 Linux, and the crate has `anneal/request.json` with its `Spec.lean` and `Proof.lean`, gate runs:

```sh
cargo anneal verify --request anneal/request.json --receipt-out .rust-anything/anneal-receipt.json
```

and prints its result on an `anneal` line after `unsafe`:

```text
pass  unsafe      1 unsafe use, with a `// SAFETY:` comment
pass  anneal      warning: not supported for this code: port::double: body mixes reference and raw-pointer locals, ...
```

The line says `verified`, `not supported for this code` (Anneal refused a construct, listed with its function), `failed` with the first errors, or `could not run`. Anneal is alpha: it verifies a scalar subset of Rust today, with an experimental profile for slices and raw pointers, and runs on x86-64 Linux only. So the line is a warning and never fails the gate, unless the crate's `gate-settings.json` says so:

```json
{ "anneal": "require" }
```

Then anything but `verified` fails `anneal`, and so does a missing Anneal or `anneal/request.json`. `"anneal": "off"` hides the line and the note. Without Anneal, gate adds a note that suggests it. Anneal runs under the same time limit as cargo (`RUST_ANYTHING_COMMAND_TIMEOUT` raises it). `RUST_ANYTHING_ANNEAL` names a program to run in place of `cargo-anneal`, for example a script that runs it in a Linux container from macOS; gate then skips its platform check.

Start the proof files with `cargo anneal init --proof-dir anneal` in the crate, and see `cargo anneal skill --example` for a whole `request.json`. The `--manifest-path` form of `cargo anneal verify` refuses a crate with dependencies, a `[profile]` or a `[lints]` table, which bridged crates usually have, so the request names the port's own files.

## Then report, and wait

When the gate passes, the workflow skill has the agent report what changed (files, functions, bridge, batches), the gate output, diff counts and bench numbers, behavior differences or risks left, and what is left in the plan, and wait for the go-ahead before the next unit.
