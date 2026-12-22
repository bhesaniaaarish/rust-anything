# Contributing to rust-anything

Thanks for helping. Bug reports, fixes, new language support and write-ups of real ports are all
welcome, and you don't need to ask before opening a pull request for a bug fix.

## Before you start

- **A bug:** open an [issue](https://github.com/erkamyaman/rust-anything/issues/new/choose) with
  the command you ran, its output, your platform and the rust-anything version
  (`rust-anything --version`). A tiny repro project helps most.
- **A bigger change** (a new language, a new command, a change to what a unit or a recording is):
  open an issue first so we can agree on the shape before you write it. The reasons behind past
  choices are in [DECISIONS.md](./DECISIONS.md).
- **A security problem:** don't open a public issue; see [SECURITY.md](./SECURITY.md).

## Set up

You need Rust (stable, 1.97 or newer). The tests also run the language each part handles, and
skip a part whose runtime is missing, so install the ones you touch:

| For | Install |
| --- | --- |
| TypeScript/JavaScript | Node 24 (22.6+ works except for `profile`) |
| Python | Python 3.9+ |
| C | a C compiler (`cc`) and Python 3.9+ (the recorder calls the library through ctypes) |
| Go | Go 1.22+ |
| Ruby | Ruby 3.x |
| Java | a JDK (17+) |
| Kotlin | the Kotlin compiler (`kotlinc`) and a JDK 17+ |
| PHP | PHP 8 |
| C# | the .NET SDK |
| PowerShell | PowerShell 7.4+ (`pwsh`) |
| Swift | Xcode or a Swift 5.9+ toolchain (`swiftc`) |
| wasm bridges | `rustup target add wasm32-unknown-unknown` and the matching `wasm-bindgen-cli` |

```sh
git clone https://github.com/erkamyaman/rust-anything
cd rust-anything
git config core.hooksPath .githooks
cargo test
```

With [mise](https://mise.jdx.dev), `mise install` gets the same Rust, Node, Python, Go, Ruby and
Java versions CI uses, and installs the [hk](https://hk.jdx.dev) hooks in `hk.pkl` (the secrets
check above, plus `cargo fmt` and `cargo clippy` before each commit). Use it instead of the
`core.hooksPath` line.

`cargo run -- doctor` lists which of these runtimes you have, their versions, and the command
that installs or updates each one. To make a missing runtime fail its tests instead of skipping
them (CI does this), name it in `RUST_ANYTHING_REQUIRE`, e.g.
`RUST_ANYTHING_REQUIRE=node,python3,go,ruby,java cargo test`.

The hook runs `scripts/check-secrets.sh`, which refuses keys, tokens and personal home-folder
paths in what you commit. CI runs it on every file.

## A fast loop

A full `cargo test` builds and runs every language's suites: about 20 minutes on a 4-core
container. While you work, and when a port you are making needs a fix in rust-anything:

- **Build in debug.** `cargo build`, then run `target/debug/rust-anything` (or
  `cargo run -- <command>`). The generated glue, drivers and templates are compiled into the
  binary, so a debug build checks a fix against a real port as well as a release build does, and
  builds in a fraction of the time. A port's own crate is built with `--release` either way.
- **Test one area.** `scripts/test-area.sh <area>` runs the suites of one area (`ts`, `python`,
  `record`, `gate`, `app`, `docs`, ...; with no area it lists them), and `cargo test --lib
  <module>::` runs one module's unit tests. Run the whole `cargo test` once before the pull
  request.
- **Know which failures are the machine's.** These fail or skip for reasons outside your change:
  - Run as root (a container): the three tests that need a read-only file to refuse a write skip
    and say so.
  - `JAVA_TOOL_OPTIONS` or `_JAVA_OPTIONS` set (Claude Code's cloud containers set them):
    `java_cli_records_and_replays` and `java_cli_lifts_to_pure_rust` fail, because the JVM's
    "Picked up ..." line is recorded as the program's stderr. Unset both.
  - A POSIX locale (`LANG` unset or `C`): `java_cli_lifts_to_pure_rust` also fails, as the JVM
    reads `héllo` as 6 characters. Run with `LANG=C.UTF-8`.
  - A missing runtime: its tests skip, and say so in the log, unless `RUST_ANYTHING_REQUIRE`
    names it.
  - A loaded machine: the Java CLI tests can time out, and pass when run alone.

  When a failure looks unrelated, run the same test on the base commit (a separate worktree)
  before changing anything for it. `docs/STATUS.md` ("Where the tests run") says what CI covers.

## Make the change

- **Every fix comes with a test that fails without it.** Run the test against the old code once to
  be sure it does.
- **Where tests go:**
  - `tests/analyze.rs`: language detection, units, risks, dependencies, `--whole-app`, and the
    warnings for a folder whose source is missing or excluded by ignore rules.
  - `tests/analyze_sarif.rs`: `analyze --sarif`, code-scanning locations, redaction and CLI
    conflicts.
  - `tests/crate_table.rs`: what `analyze` says about crate fits and the `js::` helpers.
  - `tests/ts_ignore.rs`: the port of npm `ignore` in `demo/fixtures`, and a case-sensitive version of
    it that has to fail.
  - `tests/loop.rs`: bridge, record, diff and shadow per language, with stand-ins instead of builds.
  - `tests/native.rs`: bridges built for real, then loaded and replayed.
  - `tests/end_state.rs`: `bridge --end-state` kept in the manifest, and no end state without the
    flag.
  - `tests/export_gaps.rs`: every export of the original is ported, kept or named as left out, and
    CommonJS exports go through `record`, `diff`, `enable` and `shadow`.
  - `tests/state_through_calls.rs`: a function that reaches app state through another stays in the
    original, while the pure rest is bridged.
  - `tests/shadow_replay.rs` checks replay, adapter failures and native HTTP behavior.
  - `tests/app_capture.rs` covers HTTP forwarding, capture choices and redaction.
  - `tests/app.rs` and `tests/http.rs`: whole-app record, replay, front door and lift, for CLIs and
    servers.
  - `tests/app_fresh.rs`: `app record --fresh`, where each case starts from a snapshot of a project
    folder.
  - `tests/app_dumped.rs`: `app record --dumped`, a SQLite file compared by its contents.
  - `tests/app_handoff.rs`: `app handoff`, each version reading the files the other one wrote.
  - `tests/app_gate.rs`: `gate` on a port translated by hand: the Rust checks, `app replay` of the
    recorded cases against `--build` or the saved build, and `obligations --check`.
  - `tests/app_recording.rs`: what `app record` notices: a clock in whole seconds, state shared
    between cases, and files it could not open because `--fresh` was not given.
  - `tests/app_stale.rs`: re-recording replaces the case set; a hand-written case is kept and
    named.
  - `tests/library.rs`: whole-library ports.
  - `tests/effects.rs`: side effects (mail sent, rows written) that make a replay fail even when
    the output matches.
  - `tests/mime.rs`: mail headers and parts decoded for recording, in windows-1252, Latin-1 and
    the common charsets, with an unknown label kept as its bytes.
  - `tests/fuzz.rs`: `fuzz` and `record --pin-clock`.
  - `tests/explore.rs`: `record`'s state exploration of TS and Python classes, a port that keeps
    the wrong state failing `diff`, and `explore`'s text, JSON and DOT output.
  - `tests/guard.rs`: `gate --base` in a Git repository: a branch that deletes tests, records less
    and narrows the domain passes plain `gate` on a fresh clone and fails against its base.
  - `tests/audit.rs`: the audit log (`rust/audit.jsonl`) that `enable`/`disable` append to, and
    what `log` and the MCP `log` tool read back from it.
  - `tests/sandbox.rs`: `record --sandbox` and `app record --sandbox` (no network, read-only
    source tree); skipped where bubblewrap or sandbox-exec cannot run.
  - `tests/profile.rs`: `profile` on real Python (cProfile) and Node (`--cpu-prof`) workloads, and
    the hints `go` and `profile` give for a workload they cannot run.
  - `tests/projects.rs`: `projects` on folders of small projects (nested, unreadable, linked), with
    saved `worth-it --json` answers, and that it runs and writes nothing.
  - `tests/profile_nesting.rs`: which functions `profile` says can run inside which, on real Python
    workloads that nest, that do not, and that it must call unknown.
  - `tests/profile_hotpath.rs`: `profile --hotpath` builds an instrumented copy of a crate and
    replays its recorded cases through hotpath.
  - `tests/js_compat.rs`: `crates/js-compat/src/json.rs` is the generated `src/js.rs`
    (`UPDATE_JS_COMPAT=1` copies it).
  - `tests/switch.rs`: `enable` and `disable` on real source files.
  - `tests/package.rs`: `package` layouts and an installed napi port.
  - `tests/doctor.rs`: `doctor --json` and its exit code.
  - `tests/report.rs`: what the plan says about units you cannot start with.
  - `tests/card.rs`: `report` (`card::report`) end to end on a built N-API crate.
  - `tests/port_map.rs`: the port map, upstream changes, unreadable manifests and `--write` in a
    folder with nothing to map, and in one whose only source is ignored.
  - `tests/overloads.rs`: Java, C# and Kotlin overloads kept in the original while the rest is
    bridged.
  - `tests/error_resolution.rs`: C# and PHP exception class resolution (qualified, nested,
    fallback).
  - `tests/tools.rs`: the MCP tools and the CLI expose the same options, and `docs/tools.md`
    matches the tool list.
  - `tests/delivery.rs`: answers over the delivery budget come as a summary with `delivery` facts,
    and `result` reads the kept rest by pointer, `--match` and pages.
  - `tests/cli_help.rs`: `website/content/cli-help.json` (the site's CLI reference) matches every
    command's `--help`. `UPDATE_CLI_HELP=1 cargo test --test cli_help` rewrites it.
  - `tests/types_doc.rs`: every row of `docs/types.md` matches what the type mappings give. Update
    the table there when a mapping changes.
  - `tests/app_error_text.rs`: a case that fails only on the wording of its error says which exit
    code or status matched, and `app record --stderr status-only` / `--error-bodies status-only`
    saves the looser comparison.
  - `tests/error_classes_jvm_php_ruby_cs.rs`: a port whose errors behave like the original's passes
    `diff --messages` in Java, PHP, Ruby, C# and PowerShell, including checked exceptions and
    classes the ported file declares.
  - `tests/js_error_classes.rs`: a JS port's errors arrive as the original's — a thrown class
    constructor, an `AggregateError` prefix, and a returned built-in class.
  - `tests/plugin.rs`: the plugin ships the same skill and MCP server, at the crate version.
    [Raúl Jiménez](https://github.com/Elecash) added [SkillUnit](https://skillunit.dev)
    to keep CLI and MCP guidance in sync with the implementation. Edit marked paragraphs
    in `scripts/skillunit/targets.mjs` and their checks in `scripts/skillunit/checks.mjs`.
    Edit the surrounding prose directly in `skills/rust-anything/`. From `scripts/skillunit/`
    with Node 24.11 or later, run `npm ci --ignore-scripts` once, then `npm run proof:write`
    to refresh the blocks and both mirrors. Run `npm run proof` to verify the result.
    The offline check `node --test scripts/skillunit/cli-proof.test.mjs` runs from the repo
    root without an npm install. `cargo test --test cli_help` checks the CLI snapshot itself.
    The library test `review_skills_when_mcp_inputs_change` names tools whose input contract
    changed. Check affected examples and helper calls before running
    `UPDATE_MCP_INPUTS=1 cargo test --lib review_skills_when_mcp_inputs_change`.
    Review the diff in `tests/fixtures/mcp-inputs.json` alongside the guidance.
  - `tests/skill.rs`: every command the skill names exists in the CLI, and this guide names every
    file in `tests/`.
  - `tests/rust_guide.rs`: the Rust error-code explanation works in the CLI and MCP prompts, including caller-domain context, project rules, and invalid arguments.
  - `tests/rules.rs`: `rules --add` appends to `rust/RULES.md` once per rule, a crate folder stands
    for its original's repository, and the agent prompt `go` writes carries the rules.
  - `tests/recording.rs`, `tests/record_cwd.rs` and `tests/record_timeout.rs`: `record` flags a
    stale recording, leaves the working directory alone, and stops a case that never returns.
  - `tests/non_utf8_args.rs`: an argument that is not UTF-8 reaches the parser, which refuses it
    where a command reads text, instead of the CLI panicking.
  - `tests/reach.rs`: `record` searches for inputs that reach the original's rare conditions, and
    names the ones nothing reached.
  - `tests/float_files.rs`: float files compared within the tolerance.
  - `tests/audit2_effects.rs` and `tests/java_exports.rs` cover JVM property and static
    initialization, imported calls and static methods in additional Java declaration forms.
  - `tests/audit2_python.rs` covers class attributes, keyword arguments and factory returns.
  - `tests/go_structs.rs` and `tests/audit2_go_c.rs` check Go package selection, defined
    types, JSON tags and field collisions.
  - `tests/c_pointers.rs` and `tests/c_structs.rs`: C buffers and out-pointers, and structs passed
    or returned by value.
  - `tests/c_self.rs`: a C function named after a Rust keyword (`self`) is exported under its C
    name, and a C caller linked against the crate reaches the port.
  - `tests/c_hidden.rs`: a C function the library does not export (hidden visibility) stays in C or
    stops `record`.
  - `tests/go_internal_packages.rs`, `tests/go_mod_directives.rs`, `tests/go_module_paths.rs` and
    `tests/go_record_cgo.rs`: recording Go modules (internal packages, `go.mod` directives,
    versioned paths with spaces, cgo).
  - `tests/go_maps.rs`: nil and empty Go maps reach the port as empty maps.
  - `tests/go_unsigned.rs`: Go `uint64`, `uint` and `uintptr` keep their range in the port.
  - `tests/go_names.rs`: Go functions whose names are not ASCII build and reach the port.
  - `tests/java_package_declaration.rs` and `tests/java_replay.rs`: Java recording with comments in
    the package declaration, and replay that tells `null` from a rejected argument.
  - `tests/java_lone_surrogate.rs`: Java strings holding a lone UTF-16 surrogate, recorded and
    replayed as `{"$utf16": [...]}`.
  - `tests/ruby_recording.rs`: Ruby results that cannot be encoded.
  - `tests/php_record_autoload.rs`: a PHP unit whose functions use the project's other classes is recorded with the same class map `diff` uses;
  - `tests/powershell.rs`: a PowerShell module bridged, recorded, diffed, gated and enabled;
    skipped without `pwsh` 7.4+.
  - `tests/swift.rs`: a SwiftPM target bridged, recorded (an overflow trap and thrown errors
    included), diffed and gated, with two wrong ports that must fail `diff`; skipped without
    `swiftc`.
  - `tests/untyped_js_types.rs`: types for untyped JavaScript from JSDoc or a sibling declaration
    file.
  - `tests/android_device.rs`: on-device recording over adb; skipped without a device.
  - `tests/diff_before_build.rs`: `diff`, `bench` and `fuzz` on an unbuilt crate stop before starting
    node, python or go, with "no built library ... (run `rust-anything build <crate>` first)".
  - `tests/diff_missing_folder.rs` and `tests/missing_crate.rs`: commands run on a crate folder
    that is missing (e.g. `diff` not suggesting `record` when the crate folder has no manifest,
    and every crate command on a non-existent or empty crate folder naming it and suggesting
    `bridge` first).
  - `tests/error_messages.rs`: recorded exception messages and the comparison verdict.
  - `tests/go_shadow.rs`: the Go shadow wrapper running a port once per call.
  - `tests/built_from.rs` checks that a library is bound to its sources by content, not by date.
  - `tests/equiv.rs`: a port compared with a reference port, and inputs that tell a surviving mutant apart.
  - `tests/bench_sealed.rs`: a port that writes its own bench timings is refused.
  - `tests/confidence.rs` checks saved evidence and next-step diagnosis.
  - `tests/one_status.rs` checks that `map`, `next`, `confidence` and `report` agree on one port, and that a suggested command settles what it is suggested for.
  - `tests/canary.rs`: ports that read the recorded answers or write their own result, per language.
  - `tests/held_out.rs`: fresh gate inputs and ports that only match their recordings.
  - `tests/ask_again.rs`: `drift`, and a `gate` whose original no longer gives the recorded answers.
  - `tests/known_failures.rs`: `known-failures.txt` in `diff` and `gate`, the ratchet when a listed
    case starts passing, and `gate`'s progress.
  - `tests/gate_junit.rs`: conversion of validated gate JSON reports into JUnit XML, including
    malformed or contradictory reports and replay-summary consistency.
  - `tests/go_contract.rs` checks agent isolation, retry limits and independent contract replay.
  - `tests/json_output.rs`: the CLI's JSON schemas, metadata and errors.
  - `tests/obligations.rs`: the obligation ledger built from the original's source, and
    `--write` in a folder with nothing to list, and in one whose only source is ignored.
  - `tests/obligations_blocking.rs`: open obligations, attestations and waivers that control lift,
    a folder with no source and no case that cannot be attested, waived or checked, and a
    decision that waits for the lock while the source changes.
  - `tests/obligations_core_closure.rs`: import resolution, aliases and package closure.
  - `tests/obligations_core_packages.rs`: unclassified packages and linked source files.
  - `tests/obligations_core_stack.rs`: deep source trees and their diagnostic messages.
  - `tests/obligations_evidence.rs`: which recorded cases exercise each obligation.
  - `tests/obligations_fail_closed.rs`: what the ledger can enumerate and the gaps it reports.
  - `tests/obligations_fallbacks.rs`: fallback journals, stored decisions and the lift check.
  - `tests/obligations_fallbacks_door.rs`: journals from a built front door.
  - `tests/obligations_python.rs`: Python commands, flags, routes and environment variables.
  - `tests/obligations_python_entries.rs`: entry points declared in Python manifests.
  - `tests/obligations_python_leaks.rs`: Python tracked objects that cross file boundaries.
  - `tests/obligations_reach.rs`: the files and directories the ledger reads.
  - `tests/obligations_source.rs`: `rust/obligations-source.toml`, for an original the repository
    keeps out of sight, and the commands and flags no detector can see.
  - `tests/obligations_scope.rs`: the ledger covers the code `analyze` plans, and `--package`,
    `--include` and `--exclude` (or the same keys in `rust/obligations-source.toml`) scope it.
  - `tests/obligations_surface.rs`: surface detection across modules and routing styles.
  - `tests/obligations_ts.rs`: TypeScript and JavaScript commands, flags, routes and environment
    variables.
  - `tests/obligations_ts_leaks.rs`: TypeScript and JavaScript tracked objects that cross file
    boundaries.
  - `tests/obligations_undocumented.rs`: unrecorded options and routes that block lift.
  - `tests/post_call_state.rs`: recorded argument mutation and stdout across languages.
  - `tests/printers_doc.rs`: the guide's list of captured stdout calls matched against the code.
  - `tests/pyo3_name.rs`: PyO3 crates whose name matches one of their exports.
  - `tests/personal_data.rs`: the warning about likely personal data and keys in supplied inputs, and
    that no value reaches the output, a case's file name or `report`.
  - `tests/recording_races.rs`: concurrent recording and the state left after a failed record.
  - `tests/risks_doc.rs`: risk titles and severities in the guide matched against the code.
  - `tests/ruby_unsigned.rs`: Ruby results above the signed 64-bit range.
  - `tests/security_regressions.rs`: regression checks for generated code and validation.
  - `tests/selftest.rs`: the planted wrong-port cases each check is expected to catch.
  - `tests/silent_skips.rs`: unreadable source surfaced by analyze and bridge.
  - `tests/spec.rs`: approval and replay of cases for new apps.
  - `tests/unobserved_effects.rs`: exports kept in the original when record cannot observe an
    effect.
  - `tests/waiver_code.rs`: a waiver that opens again when its function changes, and holds when only
    the formatting does.
  - Unit tests live next to the code.
  - `tests/rust_guide.rs`: `explain` with a compiler code and a caller domain answers the same on the terminal and in both MCP prompts, and a Rust build keeps the original error.
- **Fixtures** are small apps under `tests/fixtures/`. The CLI and HTTP fixtures implement the same
  commands and routes in every language (`tcli upper|len|div|words|copy|now`, `/hello`, `/upper`,
  `/div/{a}/{b}`, `/now`), so keep a new one identical in behavior to the others.
- **Generated code** (the bridges, drivers and front doors rust-anything writes) has to pass
  `clippy -D warnings` too, since `gate` runs it on users' crates.
- **Style:** match the code around you. Keep comments for what the code can't say on its own, and
  put the reasoning for a change in the pull request instead.

## Add a crate mapping

`analyze` names the Rust crate for each library the code imports from `src/crates.toml`. To add
one, append an entry under its language: `names` (exact package names) or `prefixes` (the start of
a name, for Java and C#), `crates`, `fit` (`good`, `partial` or `none`) and a `note` when the fit
needs explaining. The first matching entry wins, so put specific ones before broad prefixes. A
library missing from the table is reported as `unknown`; never guess a crate.

When the crate answers an input differently from the library, say so in the `note`, with an input
you ran on both sides. `demo/fixtures/ts-ignore-rs` is an example of a port that handles such
differences: its `inputs.jsonl` holds the inputs, and `tests/ts_ignore.rs` checks that a port
without the fix fails.

## Add a language

PHP and C# were added in two commits worth reading first:
[e8ac243](https://github.com/erkamyaman/rust-anything/commit/e8ac243) (PHP) and
[caea59a](https://github.com/erkamyaman/rust-anything/commit/caea59a) (C#). A new language starts
the same way:

1. A plugin in `src/lang/<name>.rs`: discovery, scan (imports and risks), resolve and exports,
   plus its libraries' crates as `[[<name>]]` entries in `src/crates.toml`.
2. Detection and dispatch in `src/lang/mod.rs`.
3. Whole-app support in `src/whole_app.rs`: entry points, servers, declared dependencies.
4. The CLI and HTTP fixtures, a library fixture, and tests in `tests/analyze.rs`, `tests/app.rs`
   and `tests/http.rs`.
5. `bridge` refuses the language's units until a bridge exists, with a clear message.

## Translate the README

Translations are welcome and community-maintained. Say which language you are taking in
[#425](https://github.com/erkamyaman/rust-anything/issues/425) so two people don't do the same one. A new one:

1. Lives in `docs/README_<CODE>.md` (for example `docs/README_PT.md`); the root `README.md` stays
   English and is never renamed or replaced.
2. Uses paths that work from `docs/`: `assets/logo.png`, `../LICENSE-MIT`, `../README.md`.
3. Starts with the same language line as the other translations, with its own language as plain
   text, followed by the note that it is community-maintained and may lag behind the English
   README (copy it from `docs/README_DE.md` and translate it).
4. Goes at the **end** of the language line, in `README.md` and in every translation. The line
   always starts English, Türkçe, Українська; the order of the languages already listed does not
   change.

## Ideas from other projects

`.github/upstreams.json` lists the projects whose ideas rust-anything rebuilt, each with the commit
that was read. Every Monday the `upstream` workflow compares each one with its latest commit and,
when it has moved, opens or updates an issue "Upstream changed: <repo>": features, fixes and other
changes first (60 at most), then a count of the refactor, test, docs and chore commits (`sh
scripts/upstream.sh` prints the same without opening anything). Today it watches everystate and
REA. Bring over what applies, then
set `commit` to the one the issue names. Add an entry when a change rebuilds another project's idea.

## Open the pull request

Before you push:

```sh
cargo fmt
cargo clippy --all-targets -- -D warnings
cargo test
```

- Say what was wrong, how to reproduce it, and how the change fixes it.
- Link the issue (`Fixes #123`).
- Note anything you couldn't test (another OS, a runtime you don't have).
- Keep it to one change: two fixes are easier to review as two pull requests.

CI runs on Ubuntu, macOS and Windows. The Ubuntu `check` job has Node and cargo
(`RUST_ANYTHING_REQUIRE=node,cargo`); macOS also requires Python, Go, Ruby, Java, `cc`, `pwsh`,
`swiftc`, PHP, .NET and Kotlin, and installs the wasm-bindgen CLI for the demo gate.
Windows runs only `cargo test --lib app::tests::shell_words`, the `analyze`, `diff_missing_folder` and
`doctor` suites (the debug CLI on Windows' 1 MB main-thread stack) and the `native` bridge suite; the
rest of `cargo test` runs only on Ubuntu and macOS, so check a change to CLI code on Windows yourself
if you can. The `powershell` job runs the PowerShell tests on
Ubuntu and Windows, and the Ubuntu and macOS images have `pwsh` too. PHP, .NET and Kotlin are installed only on macOS, so their
tests run there and skip on Ubuntu and Windows
(`docs/STATUS.md`, "Where the tests run", has the same split). For a first-time contributor, GitHub
waits for a maintainer to approve the CI run, so expect a short delay before the checks start.

Pull requests are merged with their commits kept, so your history stays yours. If a change needs
small adjustments, a maintainer may add a commit on top rather than ask for another round.

## License of your contribution

rust-anything is licensed under [MIT](LICENSE-MIT). Unless you explicitly state otherwise, any
contribution you intentionally submit for inclusion in rust-anything is licensed under MIT, without
any additional terms or conditions.

## Share a real port

Ports of real projects are the best evidence of what works and what breaks. If you used
rust-anything on something real, an issue or a pull request adding it to
[docs/real-world.md](./docs/real-world.md) is very welcome. Include the project, the commands you
ran, the case counts, and anything that surprised you.

## Code of conduct

Everyone taking part is expected to follow the [code of conduct](./CODE_OF_CONDUCT.md).
