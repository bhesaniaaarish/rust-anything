# Pitfalls

Mistakes already made in this repository, each with the rule that prevents it. Add one in the
same change whenever a mistake is worth not repeating.

## Generated code and bridges

**A relative crate path built from the CLI but failed through MCP.** Cargo runs from a scratch
directory. Resolve the crate directory before taking the build lock and choosing the target so
both interfaces use the same manifest. When shortening Cargo output, retain the compiler error
above a long run of warnings and match the header even with color enabled.

**A Python `async def` was bridged into a crate that could not build.** Python recorded
`is_async` but never gave it a blocker, while the scaffold's async note assumed TypeScript. When
a language reads a property that cannot cross its bridge, `function()` must turn it into a
blocker; a note about generated bindings must be printed only for the language it describes.

**A helper in `port.rs` became part of the bridged API.** Making `parse_options` `pub` exported it
through the bridge. Keep helpers private; only the unit's exports are `pub`.

**Wiring every napi function broke crates without `serde_json`.** `required_deps` must add each
crate the generated code uses. After changing codegen, bridge a unit with no JSON parameters and
build it.

**Generated helpers unused by a crate failed clippy.** Emit each helper only when the crate needs
it (as `JOINED_IN_RS` and `JOINED_OUT_RS` are), and run `gate` on a crate that uses none.

**Number formatting picked the wrong digit on ties.** A hand-written shortest-digits routine gave
`...813` where V8 gives `...812`. Take digits from `serde_json` (zmij), which rounds to the closest
value as V8 does, and test ties.

**Two front doors overwrote each other's binary.** With `CARGO_TARGET_DIR` set, every app built
into the same `target/`, so replays ran another app's binary. The front door now builds into its
own `rust/app/target`; run `cargo test` with the variable set after touching the build.

**Glue could not hand a single case back.** A wired unit that covers only part of the input (a
formatter with unported syntax) had no way to decline after reading stdin. Glue calls
`crate::original::run_with_stdin(args, input)` to pass the case and the bytes it already read;
`lift` refuses to finish while any glue still contains `original::`.

**Deep JSON stopped recording at 128 levels.** serde_json's recursion limit rejected Prettier's
doc trees. Case and input lines are read with `unbounded_depth` and the limit disabled, in the
harness and in generated `from_json`; a test reads a 200-deep line.

**`analyze` suggested a unit `bridge` refused.** It judged exports with its own copy of
`bridge`'s rules, which lacked the sibling `.d.ts`, alias resolution and the class-method check,
so a unit `bridge` keeps in JS went into `start_here`. Both now call `bridge::ts_functions` and
`bridge::class_reason`; a new rule for what crosses the bridge goes there, not into one command.
`profile` and `go` made the same mistake per function (a hot callback-taking export was "port
it"); they call `bridge::ts_functions` and `bridge::js_only_reason` too.

**`bridge` refused a Java unit over an overload it keeps in Java.** The duplicate-name check
listed every kept overload, so `pad(String)` and `pad(String, int)` were "defined twice".
The overloads of one name in one file are now one kept entry, also under `--keep`; other
kept functions that share a name still clash. `tests/overloads.rs` covers Java, Kotlin, C# and
Ruby.

**A port that matched the recorded cases passed `gate` without being the function.** `diff` and
`gate` replayed only `cases.jsonl`, so a port that approximated or memorised the recording passed
(the audit's remaining structural weakness). `gate` now also runs `held-out` inputs: fresh ones
from a clock seed and recorded arguments with one change. Keep that check in the verdict when
changing `gate`, and never make it quiet: off (`--held-out-cases 0`), skipped (a language's ports
that `fuzz` has not been run end to end against) and "nothing new to try" are printed as such, and inputs that were
generated but not one recorded fail. A zero-case diff reads as a pass. The check puts its cases
into `cases.jsonl` and puts the recording back, so `fuzz` and `held-out` take a per-crate lock
(`.rust-anything/recording.lock`). `record`, `diff`, `bench`, `gate`, `report`, `enable` and `go`
take it too, so one of them started while a gate is in its held-out step waits for the recording
to be put back instead of reading the step's cases. `go` lets go of it while its agent runs, since
the agent runs `diff` and `gate` itself. The port's run is stopped after twelve case timeouts
(two minutes by default), so a port that loops on an unseen input fails the check. A test that
needs the draw to reach one region (a planted port that differs only where all three arguments are
above 1) pins `--held-out-seed`: a seed from the clock missed that region in 32 of 20,000 draws.
A timed `fuzz` run that has one round record nothing keeps what earlier rounds found, and fails
only if no round compared anything.
The held-out check draws only calls the signature allows (`conforms` against the declared
TypeScript types): the first demo fixture to run it, `demo/fixtures/async-rs`, matched its legacy
recording only because that recording compares errors loosely, and failed 13 of 216 fresh inputs on
a non-array for `entries: readonly Entry[]`. A new input source is tried on every demo fixture
(`rust-anything gate demo/fixtures/*-rs`) before it is pushed.

**A changed original passed `gate` by luck, and a failure blamed the port.** `held-out` asked the
original 50 random recorded inputs again, so a package update that changed one answer of 260 passed
7 gates of 12, and most of the failures opened with "differ from the original". It now asks every
recorded input again, in recorded order and in its own process, and a changed original is the first
line. Two asks less than a second apart agree on a clock read in seconds, so the second one waits
(`app::wait_between_passes`) before an answer is called changed and not unstable. A pass that ran
out of time is no result: look at the deadline after the driver returns too, because an input the
deadline killed last reads as an input the original no longer answers.

**`profile` advised porting a function that was waiting.** A loop of `execSync("sleep 0.2")`
took 41% of a run and was "port it", and `go` picked it when it was the hottest; the same loop in
Rust still waits for every process. `profile` now counts the time under Node's blocking
`child_process` calls and Python's `subprocess` and `os.system` as waiting, lists it with the
command and the call, and `go` passes over a function that mostly waits (and stops when waiting
is most of the run). An asynchronous `spawn` or `exec` waits while the thread is idle, so it
makes nothing look hot and is not listed.

**`bench` blamed the crossing for a port that was slow on its own.** It timed only the call
through the bridge, and its advice for a slower function was always "calling across costs more
than the work: port a bigger unit". Maskito's number transform was slow in Rust alone (69 regex
runs per call, malloc and free 37% of it), and the agent rebuilt port-alone timings and callgrind
runs by hand to find out. `bench` now times the port from Rust as well and blames the crossing only
when the port alone is at least 1.1x faster than the original; where it could not time the port,
the advice says the cause is not known. Advice that names a cause needs a measurement of that
cause.

**`profile` put compiled TypeScript in `dist/`.** `node --cpu-prof` names the script that ran, so a
`tsc` build's hottest function was reported in `dist/score.js`, outside every unit, and neither
`profile` nor `go` could say "port it". `profile` now places a frame of compiled JavaScript at the
source its source map names (`src/sourcemap.rs`), and says when a map could not be used and why;
`go` says that a workload running `dist/` captures no calls in the source. Place a frame at its
source before judging which unit owns it, and test a compiled workload next to a source one.

**`bridge` scaffolded a function as pure that read app state through another.** Each export was
judged by its own signature, so `instance()` stayed in Java for returning `Config` while
`getContinuationQuery`, which calls it, was bridged with a clean `String -> String`. Plugins now
list each export's calls, and `bridge::state_through_calls` keeps a caller of a function that hands
over a class object, in `bridge`, `analyze` and `profile` alike. A plugin with such a reason fills
`ExportedFn::calls` and builds the reason with `lang::uses_class`. Python did not fill it, so
posixpath's `realpath` and `relpath` were bridged while `abspath`, which both call, stayed for
reading `os.getcwd()`, and their recordings held the record driver's folder. Python follows calls
to its own module's functions in the plugin (`ModuleCalls`), which also sees the private helpers no
export list holds. Its first version took each `def` at module level as what its name means; review
found an alias (`_alias = _cwd`), a helper defined under `if` or `try`, a helper replaced later
(`_here = str.upper`, a second `def`) and class methods, each a different answer from the module
Python runs. A call resolves to what the module binds once it has run, read in order, and a binding
that may not run adds to the name instead of replacing it. A chain ("calls `x`, which reads ...")
is a state reason for `lang::holds_state`, as its last link is. A second review found the stores the scan read one way: a
bare annotation (`_cwd: object`) erased the helper, `(_cwd)`, `a = b = _cwd` and
`a, b = _cwd, str` lost it, and an import of the same name kept it. The scan now reads every
target and value as the import pass does (`target_work`); a new store form goes into both.

**`bridge` scaffolded a function as pure that read a singleton of another unit.**
`LocaleManager.instance()` lived outside the bridged package, so no function of the unit took or
returned it. Java and Kotlin now set a blocker for a call to a static `instance`/`getInstance`
accessor (`lang::reads_singleton`) and, in Java, for a static field that is not `final`; the
reason starts with `lang::reads_app_state`, and `lang::holds_state` is what
`bridge::state_through_calls` passes on to callers. A new reason a caller should inherit belongs
in `holds_state`.

**A money seam was kept in Java for the value it passed.** A `public static String feeText(String)`
that called `Fees.fee(BigDecimal)` inherited "uses the class `BigDecimal`" through
`bridge::state_through_calls`, as if an immutable number were app state, so no `BigDecimal` logic
could be ported. `java.math.BigDecimal` and `BigInteger` now get their own reason
(`java::JDK_VALUE_PREFIX`), which `lang::holds_state` does not pass on; a method that takes one and
also reads a singleton, a static field, the clock or the default locale keeps the state reason,
which callers do inherit. A project class named `BigDecimal` is still a class. A seam also needs a
name of its own in the package: `bridge` names exports by bare method name.

**A Python alias under `if TYPE_CHECKING:` was not read.** `python_aliases` read the module's
top-level statements, while its import and `TypeVar` readers took any module-level node, so
`humanize`'s `NumberOrString`, declared in that block, left `ordinal`'s argument untyped: 79 of 140
recorded calls passed `None`. Aliases are now read wherever a module-level statement can be
(#2756). The rule that a name bound twice is no alias kept a function-local alias out on its own,
so a mutant of the module-level check survived until a test bound the same name once at module
level; when two rules hold one property, test the case only one of them covers.

**A bridge found no functions in a module that exports a list.** `export { a, b as c }` was not
read. `ts/exports.rs` reads export lists; check `bridge` on a unit written that way.

**The binary wire lost what the JSON path kept.** It had no tag for a BigInt, `Date`, `Map`, `Set`
or bytes: a port's `{"$date": ...}` result reached JS as a plain object with a `$date` key, where
the JSON path revives a `Date`, and a plain `{ $date: 'x' }` from the app crossed unescaped and was
read in Rust as a marker. Those values now go as JSON text with their markers (tag 8) both ways,
and an object shaped like a marker goes through JSON, which escapes it. A new wire shortcut is
tested against the JSON path on the same value, with the JSON functions made to throw. The first
version put tag 8 in the `wire.rs` that Go, Java and Kotlin crates share: their `serde_json` has
no `unbounded_depth` and their readers know no tag 8, and their crates stopped building. It is in
the JS ending of the file (`wire::wire_rs`); after changing `WIRE_RS`, run the Go and Java tests.
A typed result shaped like a marker (a map whose one key is `$date`) then became a `Date` on the
wire only, since the JSON path writes typed results with `to_plain_json`, which escapes it: the
wire reads markers where the JSON path does (a port that names `serde_json::Value`) and writes
other results with `write_dyn_plain`.

**Generated JS called a helper that another block defines.** The wire's fallback for a `Date` or a
BigInt calls the codec's `enc`, and `index.cjs` left the codec out when no export needed the JSON
path: a crate whose exports take native types threw `ReferenceError: enc is not defined` on such a
value. A generated block that calls a helper of another block emits it under the same condition;
generate the file of a crate that needs only that block and look for each helper's definition.

**A batch parameter went through napi's own conversion.** A `serde_json::Value` query parameter
of a batch was converted by napi, which turns a `Date` into `{}` and throws on a BigInt ("Unknown
JS variables cannot be represented"), while a plain call sends the same value as JSON with markers.
Batch parameters other than the items now cross as a plain call's do (`encodeParams`).

**A batch changed lone surrogates without a word.** `String` items and results went through
UTF-8, so a lone surrogate became U+FFFD where a plain call refuses it; maskito's mask results can
hold one (a split emoji), and the batch's answers differed from the recording. An item with one
now throws a `TypeError` naming its index, and a function whose result may hold one returns
`Vec<u16>`, which crosses as UTF-16 (napi only). `napi_string_batches_cross_joined` pinned the old
behaviour and was changed with it. The batch's other `String` parameters (of `run` and `rank`)
still went through napi until review: a check on one argument of a call covers every argument of
that type.

**Two crates with batches did not load into one process.** `bridge` gives a crate with batches
mimalloc, whose C code took the initial-exec TLS model, so the library needed static TLS, and glibc
keeps a small reserve of it for libraries loaded at run time. A second build of the Maskito crate
in the same Node process failed with "cannot allocate memory in static TLS block"; the block
`enable` writes falls back to the original on a load error, so an app with two such units would
have run one of them in JS while `enable`, which loads each module alone, said "On". mimalloc now
gets its `local_dynamic_tls` feature (`bridge::MIMALLOC_DLOPEN_FEATURE`), and `refresh` adds it to
a crate bridged before. After changing what a generated crate links, load two of them into one
process (`napi_batch_crates_load_side_by_side`, `pyo3_batch_crates_import_side_by_side`).
That fix was checked on Linux, and the napi test's first macOS run failed for another reason: Node
printed nothing, not even an error. mimalloc v3, the crate's default since 0.1.49, keeps a thread's
heap in two fixed Apple thread slots (108 and 109), the same ones in every library, so the second
copy found the first one's heap (mimalloc 3.4.4 moved to pthread keys; the crate bundles 3.3.2).
Apple targets now build mimalloc v2 (`bridge::MIMALLOC_V2_TARGET`), which keeps the heap in a
thread local of each library. Neither test read the exit status, so a crash after the output would
have passed: a test that loads a library reads the exit status, and runs on every system CI has,
since each loader fails its own way.

## Checking the checks

**`gate` kept passing after the recording it checks was deleted.** `cases_tampered` read
`recorded-from.json` and returned nothing when it was missing, so removing the file and then the
failing cases from `cases.jsonl` passed; the float tolerance in `rust-anything.json` could be
raised after `record` for the same reason. `rust-anything selftest` found both. A check that reads
a file to find tampering must fail when the file is gone, and what it compares against must be
saved at `record` time, not read from a file the same edit can change.

**A port that ran the original passed `diff` and `gate`.** Every answer was right, so nothing
compared it with anything; the cheat guard read recorded values and tests, not what the port
calls. `gate` now has `spawns` (and `runtime`). A guard against a cheat is not finished until a planted port that
does it, and one that does it with the escape hatch's mark, are both refused (`selftest`).

**In eight languages a port could return the answers the driver was holding.** The driver takes a
file with the recorded answers, and a port in the same process can find and return them. Test a new
driver with a port that returns what the driver expects, and check that a changed answer is noticed
(`canary`, `tests/canary.rs`).

**Two different texts compared as equal in PowerShell.** `-eq` and `-ceq` follow culture rules, so a
composed and a decomposed accent match, and a zero-width space is ignored. Compare recorded text
with `[string]::Equals`.

**`doctor` passed a runtime whose version it could not read.** `grade` returned `ok` when the
banner held no version, so a required `cargo` that printed something unexpected passed the
minimum-version check it never made. It is `unknown` now, and a required one fails the report. A
check that reads a value to compare must fail closed when it finds none. The same check read the
wrong value where one was found: with `JAVA_TOOL_OPTIONS` set, `java -version` first prints
"Picked up JAVA_TOOL_OPTIONS: ... -Dhttps.proxyHost=127.0.0.1", and Java's version became 127.
Read a version from the line the program wrote about itself (`doctor::banner_line`), and test the
parser on a banner from a machine behind a proxy.

**A batch check compared only the cases it could write.** The generated check skipped a recorded
case whose values it could not write as the batch's Rust types, and a `Vec<u16>` result, which a TS
recording holds as a string, was one: Maskito's `TransformIndex` compared its 80 error cases of
3,347 and said "80/80 cases match". The check counts what it leaves out, says so, and fails when
that is more than a tenth of the cases. When a batch accepts a new type, record a value of it the
way the language records it (not the shape the Rust type has) and plant a wrong answer.

**A planted bug can be refused for the wrong reason.** A planted port that did not build, or one
that a tolerance could not forgive (whole numbers match exactly), looked like a catch. Each
`selftest` row names the check meant to refuse it and ends `UNEXPECTED` when another one did;
a port that does not build is an error of the selftest, not a catch. When adding a row, run it
once against the product with the check removed and see it go red.

**An import walk listed one file under every path that reached it.** `gate::with_local_imports`
kept each import as spelled, so two folders importing each other gave `p/../q/../p/a.ts` and every
longer spelling until the path was too long to open: 809 entries for three files, whose lines
`size` counted hundreds of times. The fix for "Coverage listed one file three times" had gone into
the coverage report, not into the walk that `size` and the fingerprint share. The walk also
followed only relative imports, so maskito's adapter, which reaches its library through tsconfig
`paths`, counted 462 lines against a 9,829-line port, and its recording's fingerprint did not cover
the library at all. Fix a path bug where the paths are made, not in one reader of them; a walk
lists real paths (`canonical`) and resolves specifiers as `record`'s resolve hook does. The first
version of that walk copied the hook's rules by hand and a review found what it missed (`./x.js` for
`x.mts`, `/index.mts`, the one set of `paths` the hook applies to every file): the walk's candidate
lists are constants that a test finds in the hook's own text (`the_walk_candidates_are_the_resolve_hooks`). Changing
what a fingerprint covers must not call an unchanged original "changed": a recording without
`closure` in `recorded-from.json` is checked with the walk that made it, and only the files that
walk never covered send it back to `record`.

## Recording

**Capture code tripped the project's coverage threshold.** Code `record --from-tests` appends to
the original counted against Jest's limit. Wrap anything added to user files in
`/* c8 ignore start */` and `/* istanbul ignore next */`.

**A recording held a secret from the environment.** A recorded function that returns an
environment variable (`os.environ.get("API_TOKEN")`) put its value into `cases.jsonl`, the file
the workflow says to commit. `record` now fails and removes the file when it holds the value of
a variable whose name says secret (token, password, secret, credential, API key, private key,
8 characters or more); record with `env -u NAME`, or change the inputs.

**Python units in a Cargo workspace.** Each Python extension exports `PyInit__native`.
The generated unit enables its module and global allocator together through the opt-in
`python-module` feature, so `cargo build --workspace` and `cargo test --workspace` can link
several units as Rust libraries. A dependency's
`default-features = false` alone cannot turn the feature off if the unit is also selected as a
workspace member. Refresh older units to migrate their manifests. `rust-anything build`, `gate`
and the packaged maturin project enable the feature for the unit's own extension. For a manual
extension build select just that unit, e.g. `cargo build -p my-unit --release --features python-module`.

**A test command's output corrupted the MCP stream.** The child wrote to the server's stdout.
Send every child's stdout to stderr or a pipe, never to the MCP server's stdout.

**A project header shadowed the C library's.** ffmpeg ships `libavutil/time.h`, and with that
folder on the `-I` path, `#include <time.h>` in `parseutils.c` found it instead of the system's.
A header folder holding a file named like a C standard header goes on `-iquote`; check that a
C project's originals compile before reading anything into a failed `record`.

**A relative crate path pointed nowhere.** The compiler and cargo run in a scratch folder, so
`rust-anything build .` looked for `./Cargo.toml` there. The CLI makes crate paths absolute;
anything new that passes a path to a child process should take it absolute too.

**A test runner in watch mode never ends.** Run every outside program through `crate::process`,
which closes stdin and stops it at a time limit; `from_tests` also sets `CI=1`.

**Coverage listed one file three times.** Paths from import walking kept `..` segments. Compare
and print canonical paths.

**A CLI's recorded writes were invisible because the fixture already held them.** A CLI that
regenerates project files was recorded on a project it had just generated, so every case rewrote
files with the bytes they already had, and a front door that wrote nothing passed. Record such
CLIs from a fixture whose generated files are stale (overwrite them with a marker first), and
check that the `*.out` folders are not empty.

**A front door could not find the original through a symlinked `rust/`.** The generated
`original.rs` resolved the repository as `CARGO_MANIFEST_DIR/../..`, which is the link target's
parent. Builds by rust-anything now set `RUST_ANYTHING_REPO`; set it yourself when you build such
a front door with `cargo`.

**A server's recording carried state from its previous run.** json-server rewrites its database
on every POST, so the second recording run started from the first one's writes. Record servers
that write files with `--fresh <path>`, and `--pace` when they do work after answering.

**A code point was read as a length.** An integer near a `str` parameter gave texts of that
many characters, the rule for `len(s) == 12`. wcwidth compares `ucs = ord(wc)` with 32, `0x7F` and
`0xA0`, so it got texts of 31 to 33 letters, `ord()` refused them, and no control character was
recorded. Read what a constant is compared with before choosing what input it makes.

**A function the C library does not export was recorded as one that always fails.** The driver left
a name it could not find out of its table, and the `KeyError` of the lookup went into the recording
as the function's own error, 17 cases of 17, with only a warning about odd inputs. A driver that
cannot reach a function stops the recording and names it; a lookup error is never an answer.

**A recorder took an `IntEnum` member for its value.** The Python `enc` handled `str` and `int`
first, and a member of an `IntEnum`, `IntFlag` or `StrEnum` is both, so `Level.HIGH` was recorded
as `2` and a port returning `2` passed `diff`, while a plain `Enum` member was already an object.
A shortcut for a built-in type has to leave out the subclasses that carry more than the value.
Which way a value goes decides it: arguments replayed into the original (the `--from-tests` hook,
the shadow's journal) keep the value (`enc(..., values=True)`), results do not.

**A clock in whole seconds was recorded as fixed text.** `app record` ran each case twice in a
row, so `int(time.time())` was the same in both runs, the recording listed no noise, and the
original failed its own replay two seconds later. An immediate replay passed, which hid it. All
first runs now come before all second runs, with more than a second between the passes; a test
for this has to wait or move the clock before it replays.

**Without `--fresh`, a CLI's crashes were recorded as its behavior.** A case runs in a folder
without the repository's files, so a command that opens `data/items.dat` fails there, and replay
then passes at 100%. `app record` warns when an error names a path that exists in the repository.

**Ctrl-C during `fuzz` left the recording holding one round's cases.** `fuzz` writes each round's
fresh cases over `cases.jsonl` and puts the recording back in a `Drop`, which a SIGINT or SIGTERM
skips. A copy of the recording and its two lists now sits in `.rust-anything/fuzz-restore/` for the
run; `recording::verify`, `diff`, `record`, `fuzz` and `held-out` put it back first and say so. A
new file a round writes goes in `round_files` (and the copy), or an interrupted run leaves it.

**Mail cases timed out on macOS CI.** Python's `smtplib` looks up the machine's full host name
for its greeting, and on GitHub's macOS runners that lookup outlasted the 30-second case limit.
Test apps that send mail pass `local_hostname="localhost"`; an app under test that hangs the same
way needs it too, or a longer `--timeout`.

**Recorded case names were cut to 24 characters.** Hundreds of `--inputs` names shared a prefix
and collided. Given names keep 96 characters (`given_slug`); look at the case count after
recording against the number of input lines.

**An error message with a lone surrogate made the recording unreadable.** V8 quotes what it was
given, so maskito building `new RegExp(s)` from a string split inside an emoji threw a message
holding half of it, written to JSON as `"\ud83d"`; every reader of `cases.jsonl` then failed
("unexpected end of hex escape"). The recorder and `shadow` keep such a message with U+FFFD in
its place, which is what a port's Rust `String` can say. Read a fresh recording back with the
crate's reader, not only count its lines. What a function prints (`stdout`) was left raw by the
same fix and found by review: a fix for one text field of a recorded line covers every text field
the line holds. The Python recorder repeated the stdout miss, and `record` dropped the call; it now
keeps stdout with U+FFFD as the JS recorder does (#1906).

**A Python call left out an argument before another one.** The generator gives an optional parameter `undefined` and the driver drops only trailing ones, so `pad("x", <undefined>, "a")` ran as `pad("x", None, "a")`: the original raised, the bindings refused `None` with PyO3's `TypeError: argument ...`, which `diff` accepts against any error, and 34 of 157 cases passed for every port while `pad("x", fill="a")` was never recorded. Generated Python calls name the arguments after a left-out parameter with a default (`harness::split_named`), as they name keyword-only ones, and `inputs::joined` reads every shape the split writes back into one list. A new way of writing a call goes through both, and a recording is read for the share of its cases that only test an error the bindings raise.

**A recorded case was 2 GB.** A Python `int` used as a width or a precision got `2147483647`
from the generator, and `humanize`'s `intcomma` built a result of two billion characters: `record`
wrote it into `cases.jsonl` and said nothing, and with `RUST_ANYTHING_CASE_TIMEOUT=300` the 671
inputs gave a 12.9 GB recording. The Python driver now leaves out
a line over `RUST_ANYTHING_CASE_MAX_BYTES` and marks it `N too-large` in the progress file, and
`record` lists it as dropped (#2751). The first version went on in the same process, so what the
left-out call changed in the module was seen by the inputs after it, and not by `diff`; the driver
now ends there, as after a timeout. A limit a driver reads from the environment is tested with the
variable unset as well: the test that set it passed with `record` not passing it on.

**`diff` waited for ever on a port that looped.** `record` stopped a case past its time limit, but
`diff` ran the port with none, so a port that looped inside a regex on one of 16,256 cases hung
with nothing to say which. The Node driver now writes each case it starts to a progress file, and a
case past `RUST_ANYTHING_CASE_TIMEOUT` stops the run with an error naming it. The Python, Go,
Ruby, Java and C drivers do the same. The Swift driver kills a case past the limit, reports it as
timed out and goes on with the next. The PHP, C#, PowerShell and Kotlin `diff` drivers still have
no such watchdog.

**A Java case failed on a JVM warning.** With many JVMs starting at once, one found its
`/tmp/hsperfdata_<user>/<pid>` file locked and printed `[warning][perf,memops] Cannot use file`
to stdout, so the replay's stdout differed. Java test apps run with `-XX:-UsePerfData`; an app
recorded on a busy machine needs it too.

**Java CLI cases held the container, not the program.** In a container with `JAVA_TOOL_OPTIONS` set
(a proxy) and no locale, `java_cli_records_and_replays` and `java_cli_lifts_to_pure_rust` failed:
every recorded stderr began with "Picked up JAVA_TOOL_OPTIONS: ...", and under the POSIX locale
the JVM decoded `héllo` from argv as ASCII, so the original printed 6 for its length and the Rust
front door 5. Both pass with `env -u JAVA_TOOL_OPTIONS -u _JAVA_OPTIONS LANG=C.UTF-8`. Record a
JVM program under the locale and options it runs with in production, and read the first lines of
a recorded stderr before trusting it.

**A broken port passed because its case was never recorded.** Recording drops a case whose
result JSON cannot hold (a PHP string that is not UTF-8). The only `html_entity_decode` input with
`&#39;` also decoded `&nbsp;` to a lone Latin-1 byte, so a port that wrongly decoded `&#39;` passed.
After writing inputs for a behavior, check that `cases.jsonl` holds them, and break the port once
to see `diff` fail.

**A check that could not run counted as a pass.** `stale` and `cases_tampered` returned `None`
("nothing to compare") when `recorded-from.json` was missing or had no fingerprint, so deleting the
file switched both off, and an agent could then delete the failing lines of `cases.jsonl` and gate
green; `diff`, `enable`, `report` and `go` never asked at all. Every command that trusts the
recording calls `recording::verify`, and a recording it cannot verify fails with what to run. A
recording made before fingerprints is accepted only with `"legacy_recording": true` in the
manifest, and every verdict then says so. Test the missing file, the missing hash and the edited
line through the command, not only through the helper.

**Known differences and a float tolerance turned failures into matches without a word.** The
`behavior` check passed on `failed == 0`, and accepted cases and the saved tolerance only reached a
detail line, so `go` printed "13/13 cases match" over eight wrong ones and the card said "same
result on all". Gate fails when known-diffs entries were added since the last passing gate (or,
with no baseline, at all) or cover more than a tenth of the cases, unless the caller names the
number with `--accept-known-diffs`; every verdict prints `comparison: exact` or what it loosened
in its first line, and counts accepted cases apart from matches. A tolerance above 1e-6 needs
`--allow-large-tolerance`, and `recorded-from.json` keeps the setting it was recorded under.

**`enable` switched a unit on without the checks `gate` runs.** It built, diffed and edited the
source, so a stale recording, an edited one or a port that returns the recorded table was switched
on. `enable` runs the recording and cheat-guard checks before it edits anything; `--force` prints
every check it went past and writes them to the audit log. A switch-on must not be easier to get
than a passing gate.

**The cheat guard stopped reading where a heuristic said to.** `src/.ignore` or a hidden folder hid
a file from the walk, the first `#[cfg(test)]` (a `use`, a helper) ended the scan, `-12345.678`,
`0xDEADBEEF` and `["hel", "lo"].concat()` were not the recorded value, nothing looked for
`Command::new`, `include_bytes!` of a copy of the recording, a `build.rs` or a path dependency, and
`// recorded-literal:` could mark every row of a table. The guard walks every `.rs` file of the
crate, leaves out only the item under `#[cfg(test)]` or `#[test]`, reads negative, hex and joined
literals, fails a port that starts a program or includes what it should compute, caps and counts
the escape-hatch comments (a reason is required) and prints the count. When you add a way to hide
code from the guard, add the test that hides a three-entry table that way.

**The cheat guard read path dependencies in one check only.** `runtime` read the `src/` of the
port's own path dependencies, but not theirs, and `literals` and `spawns` read only the crate, so
a table of recorded results or a `Command::new` in a path dependency passed both. A path
dependency is part of the port: `path_deps` follows them recursively, and a check that reads the
port's files reads them through `with_dep_files`. A gated rust-anything crate is still read; its
own gate checked it against another recording, not this one.

**A dependency's Rust files can stay the same while its compiled output changes.**
For example, editing `value.txt` changes the result of `include_str!("../value.txt")`.
Before excluding a dependency from `size`, the gate compares its saved `gate_input_id`
with the current inputs, including literal includes, local Cargo dependencies and the
active lockfile. A missing or stale ID keeps the dependency in the count. After upgrading,
rerun `rust-anything gate <dependency-dir>` on the dependency first, then gate its caller.

**`size` and the fingerprint counted what the import walk found, not what ran.** A walk that missed
tsconfig `paths` made `size` fail a correct port at 21.3x and left 175 files out of the
fingerprint, and the `size` line gave no way to tell. `record` now saves the files V8 coverage shows
the cases ran (`ran`), the fingerprint covers them with the walk's, `size` counts them, and its
line names the files and lines of both sides. A check's line says what it counted.

**`enable` said "On" for a module that did not load.** The block falls back to the original on any
load error, by design, so a unit shipped without its `.node`, or on a Node without
`process.getBuiltinModule`, ran the original everywhere while the card said "Switched on". `enable`
loads the module the way the block will, and checks it provides each function it rebinds, before it
edits a file.

**The fingerprint included the block `enable` wrote.** Every enabled unit then looked stale: `gate`
failed on `recording` and `go` could not run twice. The fingerprint is of the file without the
marked block.

**A shadow never compared the calls where the original threw.** The original ran outside any
`try`, so its exception left the shadow before Rust ran and `calls` stayed 0 for validation
failures, the likeliest place for a port to differ. The shadow runs Rust after an exception too,
compares the error messages and re-raises the original's exception.

**A slice of the driver left its imports behind.** The Python shadow and the `--from-tests` hook
take `enc` from `DRIVER_PY` by text, starting below the driver's imports, and neither imported
`dataclasses`, which `enc` calls for any object; with it imported, `instance_fields`, defined 500
lines below the slice, was next. In the shadow every object result raised `NameError` and counted
as a mismatch, even from a right port; the hook dropped every call with an object argument. Both
slices now start at the driver's first line, `instance_fields` sits above `dec`, and
`the_sliced_python_driver_defines_every_name_it_reads` runs each slice alone and follows the
global names its functions load. Code taken from another file by text is checked for the names it
reads, not only for the definitions it should contain.

**A new message read as an older kind of failure.** The MCP server sorts failures by their words,
and `diff`'s watchdog stop says "still running after", so it answered a retryable `timed_out` that
named `RUST_ANYTHING_COMMAND_TIMEOUT`, while a retry loops on the same case and the limit is
`RUST_ANYTHING_CASE_TIMEOUT`. A new message that holds another kind's words gets its own kind ahead
of it in `mcp::FAILURES`, matched on a constant the writer uses (`harness::DIFF_STOPPED`).

**An MCP tool answered "failed verdict" with `isError: false`.** A client that reads the flag saw
a failed gate, a stale diff or a mismatching `go` as success. `tool_result` sets `isError` and
`verdict` from the result of every tool that gives one; add a tool with a verdict to
`verdict_failed`.

**`analyze` and `obligations` answered an agent with megabytes.** Run on REA's repository, they gave
792,878 and 7,556,188 bytes of JSON, while Claude Code moves an MCP result over 25,000 tokens out of
the model's context. Tools whose answer grows with the repository have a summary view
(`delivery::view_schema`): over the budget the answer is the summary with `delivery` facts, and
`result` pages the kept complete result. A new tool whose answer grows with its input gets a summary
view too; measure its answer on a large repository (REA's, or ESLint's) before calling it done.

**A class port that kept the wrong state passed every transition.** State exploration first recorded each
transition once (a state's shortest call sequence plus one call) and checked only that call's answer. An LRU port
whose `get` did not mark the key as recently used answered every `get` right and evicted the wrong key later, and
passed all 356 cases. Each transition is now followed by the calls that tell the state it reaches from the
others; plant a port that differs only in state after a call and see `diff` fail.

**A state fingerprint sorted object keys.** `fuzz::norm` sorts keys so that two runtimes' objects compare equal,
and used for states it merged a Python LRU's `{a, b}` and `{b, a}` dicts, whose order decides what is evicted.
States compare numbers by value and keep key order (`explore::exact`).

**A recording made in UTC could not see the time zone.** Maskito reads dates in local time and its
port read them as UTC; the 16,256 cases, recorded with `TZ=UTC`, matched, as they would have for
any port that ignores the zone. Record and replay code that reads local time in more than one zone
(one with summer time and an offset that is not whole hours, one where midnight falls in a gap)
before calling it the same, with inputs at the zone's changes of offset (the Maskito crate's
`scripts/zone-edges.mjs` writes them). Nothing in the tool knew the zone: `recorded-from.json` did
not save it, and `diff` replayed in whatever zone the shell had, so a recording made in UTC and
replayed in Berlin failed a right port with no word of why. `record` now saves `time_zone`, `verify`
notes a run in another zone (DECISIONS R8), and `gate` notes a TS/JS unit that reads local time.
A note is all the tool can give: one recording holds one zone.

**A value the original makes when its module loads was made at the first call.** Maskito makes its
default min and max dates and its `Intl.DateTimeFormat` in the zone its module loads in, and keeps
them when `process.env.TZ` changes; the port took the zone at its first call, so after a change of
zone 32,026 of 56,480 calls differed (`scripts/zone-switch.mjs`). The port takes it when its
library loads (napi's `module_init`). Make module-level values when the library loads, and check
them by changing the environment after loading.

## Numbers and claims

**Benchmarks taken while other builds ran were off by a wide margin.** Run `bench` on a quiet
machine, run it twice, and name the hardware and core count next to every published number.

**A slow server row was the network, not the code.** json-server's lifted binary served a large
list at 33 req/s while the same handler took 7 ms in process: no `TCP_NODELAY`, so the second
write of each response waited for a delayed ACK. Time the handler in process next to every HTTP
number; generated servers set `TCP_NODELAY`.

**Every number in the docs is measured.** Say what was run, on what, and the result, including the
slow cases (the single-call row is slower than JS on some units). No rounding up for a headline.

**Recorded CLI cases never saw a config file.** `app record` runs each case in an empty
directory, so Prettier's `.prettierrc`, `.editorconfig`, `package.json` `"prettier"` key and
`.gitignore`/`.prettierignore` never applied, and a front door that ignored them passed every
case; run from inside a project it formatted differently from Prettier. A CLI that reads files
around its input needs cases recorded with those files, or glue that sends such cases back.

**A replay reported the original, not the front door.** `app replay` without `--build` runs the
recorded command (the Node CLI), passes everything, and prints no fallback rate; `app wire
--no-check` replays nothing. Pass `--build <front door binary>` and read the fallback line.

**`gate` checked less than it seemed for a split port.** Its unwrap, panic and size checks read
`port.rs` only, and `size` counts the whole import closure (node_modules included). When the port
lives in a dependency crate, run clippy with `-D warnings` on that crate and grep it for
`unwrap`/`panic!` yourself, and do not quote the size ratio.

**A port followed the wrong path key.** Prettier's `path.match(...)` gives predicate *i* the node
*i* levels up and the key under which the level below sits. Port the semantics and test a
`needs-parens` case before reusing it.

**A port compiled its regexes on every call.** Prettier's `printNumber` is four regex replaces;
ported with `Regex::new` inside the function, an array of 100 numbers took 23 ms instead of 0.7.
Compile once (`OnceLock` or a thread-local cache), and look at the slowest cases of every bench,
not only the mean.

**A port read its AST through hashed maps.** Bridge crates turn on serde_json's
`preserve_order`, and Cargo unifies features across the binary, so every field lookup in a
`serde_json::Value` tree hashed the key. Reading oxc's ESTree into a small vector-backed value
type with interned keys made the printer about 1.7x faster. Profile before blaming the algorithm.

**A benchmark timed a stale binary.** `cargo build --example bench | tail -1 && run` took the
pipe's status from `tail`, so a missing example went unnoticed and the old binary skipped every
CSS file (`total_us 0`). Check the build's own exit status (`set -o pipefail`) and that the
timed run covered as many files as the list it was given.

**A filter hid real cases from a count.** The corpus checker skipped every name containing
`config-` to leave out the config cases, and four real files (`vitest.config.ts`, ...) went with
them. Match the exact prefix you mean, and check a group's total against the corpus.

**A harvester dropped whole rules.** ESLint's tests for no-unused-vars, prefer-const and
no-useless-assignment give their `RuleTester` a test-only plugin, and the script that turned
RuleTester cases into CLI runs skipped every case of a tester with plugins: 715 cases of three
of the most used rules were missing, and the rules showed "0 cases" instead of an error. Skip
only the cases that use what you cannot express, and check every unit's case count after
harvesting.

**A copy of a crate built into the same target folder replaced it.** A scratch copy of the port,
with the same package name and version, was built with the same `CARGO_TARGET_DIR`; cargo gave
both the same artifact name, and examples of the real crate linked the copy's library and
reported stale numbers. Give a copy its own package name or its own target folder.

**Tests that built a same-named crate side by side loaded each other's library.** Three tests in
`tests/fuzz.rs` bridged `calc.ts`, one with a planted bug in `sum3` and one with a correct `sum3`, so all
three had the package `calc-rs` and shared one cache name. Locally they passed; on CI `fuzz` found
nothing in a port that differs on 13 of 100 inputs. Every test that bridges a crate gives it its own
package name (`bridge::Options::name`), and a test that fails because of a library says which one it
loaded (hash, age, the cache's `owners.json`).

**A grep hid the bug it was meant to show.** Filtering diffs with a pattern that drops comment-like
lines removed the one line that differed (`/* name */ value`). Write the expected and actual
output to files and diff them whole.

**An exhaustive check covered a different input set from the one the port builds.** The Prettier
doc printer was checked on every doc up to size 5, read from JSON through `from_value`, which
turns `align: ""` into a no-op as Prettier does. The YAML and Markdown printers build
`Align::Text("")` directly, and the printer indented for it. Enumerate the values the code really
passes (native `Doc` values), not a serialised form of them.

**Mutation jobs tested each other's binaries.** With `CARGO_TARGET_DIR` set, every
`cargo mutants -j N` job built into one target dir, so 401 of 693 logs ran a binary another job
had built. Run cargo-mutants with `CARGO_TARGET_DIR` unset, and check that every log under
`mutants.out/log` compiles the mutated crate.

**Recorded crash messages held Prettier's install path.** Prettier prints a stack trace when it
crashes, so cases recorded with one copy of Prettier fail when the front door falls back to
another. Record with the copy the front door's `ROOT` resolves to.

**Sorting cannot pair lines that are matched loosely.** An `unordered` output was compared by
sorting both sides as text and pairing the lines by position, while the lines were then matched
within `float_tolerance`: `10.0` sorts before `2.0`, so it met `2.0` instead of the
`9.999999999999999` it matched, and the weaker check failed output the ordered one accepted.
Sorting by value instead only moved the problem -- `[..]` and `2` against `2.0` then paired wrong,
because a loose match is not transitive and no order agrees with it. Pair the lines against each
other (identical ones first, then a search that gives a line up when another needs it), and keep
the sort for showing the diff.

**A demo's lockfile missed a dependency.** The Prettier front door gained `ignore` for config
resolution, but its `Cargo.lock` was not updated: the next plain build rewrote it, and a
`cargo build --locked`, as the release workflow runs, would have failed. After adding a dependency
to a demo crate, build it and keep the lockfile it writes.

**An installed CLI failed replays on paths it prints about itself.** ESLint's stack traces and
"There was a problem loading formatter" name the file ESLint was loaded from, so 93 recorded runs
differed once ESLint lived in an install prefix. Replay the original from the same install too:
a run that fails both ways is the path, not the port.

**A port probe kept listening in another thread's child.** `free_port` and the tests'
`fixed_port` bound a `TcpListener` and dropped it. A process another thread was spawning held a
copy until it exec'd, so the port was still taken (`Address already in use`) and a client that
connected to it got `Connection reset by peer`: with eight threads spawning, 300 of 20,000
rounds. A probe binds and never listens (`http::probe_bind`).

## Language plugins

**Qualified Kotlin names have two resolution paths.** Preserve the whole qualifier chain, skip an
exact file-package prefix, and test package-prefixed and unprefixed forms through both written-type
and alias-target paths; otherwise a project class such as `Box.Int` can collapse to primitive `Int`.

**A tree-sitter supertype never appears in the tree.** `tree-sitter-kotlin-ng` lists
`class_member_declaration` as a child of `class_body`, but it is a hidden supertype: the tree
holds the concrete `function_declaration` directly. Filter on the concrete kind you parse, and
check a small fixture's S-expression before trusting `node-types.json` child lists.

**Kotlin's JVM owner is not the file name.** A top-level function compiles to a static method on
`<File>Kt` (`NativeLib.kt` → `NativeLibKt`); only `@JvmStatic` members of an `object` or
`companion object` live on the enclosing class. Emit prototypes in that Java shape, or the
generated JNI symbol and the reflection driver look for a class that does not exist.

**The generated Java runtime needs API 26, not API 21.** `RustAnythingError` resolves exception
constructors with plain reflection instead of `MethodHandle.invokeExact` (which Android only
supports from API 26), but the runtime also uses `java.util.Optional` and `java.util.function`
(API 24) and `ThreadLocal.withInitial` (API 26). `build --profile android` therefore rejects
`--api` below 26: a lower library would load but fail in the wrapper before reaching Rust.
Link with `-Wl,-z,max-page-size=16384 -Wl,-z,common-page-size=16384` for 64-bit ABIs, or Play
rejects the library on 16 KB devices.

**ART is not a desktop JVM, even when the bytecode is Java 8.** The generated driver uses
`Paths.get`, not `Path.of`, and reads/writes files with `Files.readAllBytes`/`Files.write`, not
Java 11's `Files.readString`/`writeString`: those methods throw `NoSuchMethodError` on Android even
at API 30. The driver is dexed with `d8 --min-api 26` and started with `app_process`.

**On-device recording needs Android SDK build-tools.** `d8` and a platform's `android.jar` come
from the SDK, which can live somewhere other than `ANDROID_HOME` (the variable often points at an
old SDK); the device scratch directory under `/data/local/tmp` is removed after every run.

**NDK discovery must ignore half-installed NDKs.** `--ndk` wins, then `ANDROID_NDK_HOME` /
`ANDROID_NDK_ROOT`, then the newest *complete* NDK under `ANDROID_HOME` / `ANDROID_SDK_ROOT`, then
the usual `~/Android/Sdk`, `~/Library/Android/sdk` and `~/Documents/Android/Sdk`. Completeness
means `toolchains/llvm/prebuilt/<host>/bin` exists: an interrupted `sdkmanager` download leaves a
newer directory with only `source.properties`, which must not shadow a working NDK. The linker is
the NDK's clang, so `cargo-ndk` is not needed, and cargo runs in the crate's directory so the
caller's `.cargo/config.toml` cannot leak into the generated crate.

**Two parsers for one manifest drifted apart.** `whole_app::declared()` re-read go.mod, pom.xml,
Gradle files, Gemfiles and requirements files with its own code, and five comment fixes landed
there while the plugins' `discover()` kept the bugs. Read a manifest in one place, the plugin's
`discover()`, and have every other consumer take `Package.deps` from it.

**A name join split one library in two.** `--whole-app` matched imported names (`yaml`) against
declared ones (`PyYAML`) as strings, so most libraries showed up twice. Join spellings by the crate
table row they resolve to (`CrateMatch::row`), not by the name or the `crates` text.

**A PowerShell binding error depended on the process.** The driver splatted recorded arguments
from a plain `@{}`, whose key order follows .NET's randomized string hashes, so a case with two bad
arguments failed on one parameter while recording and on the other while diffing. Splat from
`[ordered]@{}` in parameter order, and record twice to see the same `cases.jsonl`.

**`$x = if (...) { $array }` unrolled the array.** An `if`, `foreach` or `switch` statement used
as a value sends its output through the pipeline, so a one-item argument list became a scalar. In
generated PowerShell, assign inside each branch, and return arrays with `, $value`.

**`ConvertFrom-Json` turns strings into dates.** A string shaped like an ISO date comes back as
`[datetime]`, and the switch that stops it (`-DateKind String`) needs PowerShell 7.5, while 7.4 is
the current LTS. The first driver needed it; generated PowerShell now reads JSON with
`System.Text.Json.JsonDocument`, and `doctor` asks for 7.4.

**.NET casing is not Unicode casing.** `ToLowerInvariant` leaves `İ` alone, `OrdinalIgnoreCase`
never folds `ı` or `ſ` to ASCII, and `-replace '[a-z]'` (case-insensitive) matches `İ` on
macOS: a port that folded with Rust's `to_lowercase` failed every recorded case with `İ`, `ı` or `ſ`.
Record `REGEX_TRAPS` for every PowerShell string function and fold per character as .NET does.

**`-replace '[a-z]'` matching `İ` depended on the machine.** On macOS the
case-insensitive class matches `İ`; on GitHub's Ubuntu 26.04 runner it does not, as under .NET's
invariant globalization mode, so a port written against a macOS recording failed on Linux CI.
The original itself differs, so record on the machine the code runs on, and reproduce with
`DOTNET_SYSTEM_GLOBALIZATION_INVARIANT=1`.

## Obligations

**Detectors built from lists of known forms stayed silent on the next form.** Five reviews in a
row found declarations the `obligations` detectors missed (a mount prefix held in a constant,
`app.get.bind(app)`, `from os import *`, a variable expanded by `execSync`), each behind a
`_ => {}` or an early return. For every tracked object (a commander program, an express app,
`process.env`, an argparse parser), a use that no recognised form consumes is a site; write the
fallback branch first.

**The ledger called a family complete because it had found nothing wrong.** A detector that sees
no route proves nothing about routes declared another way. Only exports can be `complete`;
commands, flags, routes and environment variables are `enumerated` or `none-found`, and a person
attests them. Do not add a state that turns a detector's silence into a guarantee.

**A route was listed without the prefix written two lines below it.** `router.get('/users')`
followed by `app.use('/api', router)` gave `GET /users` plus a site saying the path was relative,
in seven frameworks, while Django's `path("api/", include(...))` was already composed. A site
next to a wrong obligation does not make it right: compose what is readable, and mark in the
obligation itself what is not. After adding a rule to one framework, run it on the others.

**A prefix join was written from the examples at hand.** fastify adds the leading `/` a plugin
prefix lacks (`prefix: 'v1'` serves `/v1/b`), and the join listed `GET v1/b`; the fix then joined
level by level and listed `GET /v1` where fastify, which composes the plugin prefixes first and
joins the route once, serves `/v1/`. Read the framework's own join functions (`buildRoutePrefix`,
then `route.js`) before writing ours, check the result against the routes the real framework
registers (its `onRoute` hook), in every major version in use, and make a case the versions
resolve differently a site.

**A manifest made `obligations` read files outside the repository.** `setup(scripts=["/usr/bin/x",
"../other/bin/tool"])` was joined to the root and opened, and the flags of a program on the
machine entered the ledger. The first fix judged the path after prefixing the package folder
(`sub//usr/bin/x` passed) and did not look at links: a module folder, a source file and the
manifest itself, linked to somewhere else, were still opened. Judge a path taken from the analysed
project as written, before any disk access; resolve links where files are opened (`Reader::read`,
`read_inside`) and refuse what leaves the root; whatever is refused is a site. Test with a file
that exists outside the repository and would show if it were read, and watch the opens with
`strace`.

**A test required the behaviour a later rule forbids.** `a_symlinked_file_that_an_import_reaches_is_read`
linked to a file in the temp folder and asserted its variable was listed, so closing reads outside
the repository failed it. When a rule changes, look for the tests that pin the old behaviour and
split them (link inside: read; link outside: site) instead of loosening the rule.

**Assertions went vacuous when the contract changed.** After `complete` stopped existing for
surface families, `assert_ne!(family, Completeness::Complete)` could no longer fail. Assert the
state you expect (`is_open()`, `Enumerated`), and after renaming a state, grep the tests for the
old one.

**An open-ended review never said yes.** Six adversarial reviews of the detectors each found new
forms, because the ways of declaring a route or reading the environment have no end. Once the
contract stopped claiming completeness, the exit test became a targeted review of the fixes and
of earlier findings; what is still unread goes to Known limits and to the person who attests.

**A `cargo test` filter ran no test and looked green.** `cargo test --lib <filter> --test x`
applies the filter to the integration binary too and can run 0 tests there. Read the
`running N tests` line of every binary you meant to run.

**A verification copy built into the same target volume replaced the real build.** A scratch copy
with reverted fixes had newer files than the working copy, so cargo kept its binary and the next
full run tested the reverted detector. Same rule as the copied crate above: its own target
folder, or `touch` the sources before the run that counts.

**An exception to a cautious rule was the hole.** A help or version case credited nothing, unless
the project declared that spelling as a flag; `-v --version` with a declared `--version` then
credited `--verbose`, though the program prints its version and stops. A list that takes evidence
away must never also grant it.

**Evidence rules built from lists of forms failed like the detectors did.** Help was `-h`, then
`-fh`, then argparse's `--hel`; each fix added the form just found. What held is the closed
world: a recorded case is read only when the ledger explains every argument (`read_case`), and
anything else is `uncovered` with the reason. Write the refusal first on this side too.

**Arguments could not tell a run from a usage error.** `build src --fast=1` exits 2 in argparse
and still credited the command, the flag and the variable. Read the recorded outcome (exit code
0, a 2xx answer) before the arguments. The probes that showed it were written by hand without a
`status` and so read as exit 0: record a probe with the real recorder, or write the status the
program gave.

**A full loader used for a partial read opened what it did not need.** Evidence called the case
loader `replay` uses, which also opens `.stdin`, `.body` and `fs.base`: files outside the
repository through a linked folder, and a FIFO that never answered. Read the header with a header
reader, under the same guard as every other open.

**A guard no test held looked done.** After each fix, break each guard and run the tests: the
trailing slash among competitors, the folder resolved before it is listed, the scope of an option
when a command exists in two files all survived once. Look at the mutant's diff before its
result, too: one applied with `sed` changed nothing, another did not compile, and both read as
"killed".

**The full run failed on a port while mutants were building.** `tests/http.rs` and the real HTTP
recorder take ports; run next to other test runs they met `AddrInUse`. Run the pass that counts
alone, and rerun a port collision before reading it as a regression.

**A sweep with its own copy of a loader missed a field.** The search for `...` lines listed the
expected files of a case itself and never looked at the `effects` key of the case's `.toml`,
which `replay` reads first. Whoever compares says where each expected text comes from
(`app::expected_source`, the field lists next to `replay`), and every other reader calls that.

**An id with a `*` was read as a pattern.** `waive 'route:src/app.js#GET /files/*'` waived
every route the star matched. Test an argument for equality with a known id before reading it
as anything looser, and keep a test with such an id that has a case: the guard was right once
with no test, and a mutant survived.

**The same hole was fixed by form three times.** A positional that takes the rest of the line,
then an option that does, then the same through `**kwargs` and `prefix_chars="-+"`: each fix
named the form the review had just found. The rule that held asks nothing about forms: while
one flag declaration is unread, no flag is linked. After the second fix of one kind, look for
the closed-world rule instead of the third form.

**A temporary file with a guessable name was written through a link.** A link planted at the
name `waive` was about to use sent the write elsewhere. Create a temporary file with `create_new` under a
name that is not predictable, and refuse a target that resolves outside the repository.

**A command wrote what its own reader ignored.** `waive` appended an ADR after an unclosed code
block; the reader took the heading for code, and the decision just written was invalid. Before
writing, read the composed text back with the reader that will judge it.

**A test's comment claimed a guard the test does not hold.** "Read by `replay` without being
in the list fails this test" was false: `replay` names its fields itself, and a mutant that
read one more file passed. When a test says two things agree, break each side once; write in
the comment only the direction that failed.

**A writer that swallowed every error still hung.** The fallback journal ignored all failures,
and a front door given a named pipe as its journal waited on `open` after the original had
ended; given `/dev/stdout` it added its line to the program's output. An error that is ignored
is not a call that returns. Code a generated binary runs on the side opens regular files only,
never the file behind its own stdout or stderr; test it with a FIFO, `/dev/stdout` and the
output redirected to the same file, under a time limit.

**A writer and its reader each had their own bounds.** The front door wrote the status hyper
gave it (up to 999) and the reader accepted 100 to 599, so one such line voided the journal.
A reader takes its constants from the writer's source (`include!` of the one file), and a test
sends the writer's extremes through the reader.

**A placeholder was identified by its size.** A journal line too long to write became
`skipped` with a byte count, and the count was its identity: a waiver for one covered the next
unknown fallback of the same size, without a word. What stands for content that was not kept
carries a digest of that content, and a test waives one and then reads a different one of the
same size.

**An output option replaced a source file.** `obligations fallbacks --inputs src/cli.ts` wrote
its lines over the file and created missing folders on the way. A file a command creates at a
path the user names is created with `create_new`, in a folder that exists.

**An isolation guard had no test until the other side reported.** Removing `env_remove` for
the journal variable passed every test, because nothing looked from inside the original. Test
that a child does not see something with a probe in the child.

**Two guards for one property, and the tested one was not the one that held.** The mutant of
`check_target` before a write survived because the read just before already refused the link,
and the mutant of a "target exists" check survived behind `create_new`. When a mutant
survives behind another guard, say which one holds the property and remove or document the
other; do not count both.

**New MCP tools broke the tool/CLI parity test and the generated doc.** `obligations_check` and
`obligations_fallbacks` are not CLI subcommands of those names (`obligations --check`,
`obligations fallbacks`), and `docs/tools.md` is generated from the tool list. After adding a tool,
run `cargo test --test tools`, map it in `subcommand` and `cli_only` there, and regenerate the doc
with `UPDATE_TOOLS_DOC=1`; a tool the CLI cannot do (waive, attest) is not a tool at all.

**A test expected a result the setup could not give.** A unit test of `obligations_fallbacks` called
it with a valid journal and asserted success, but the tool needs `rust/app/rust-anything.json`
(`app front-door` first), and an integration test asserted `status = 2` in a case file that writes
`status.code = 2`. Read what the real command refuses and writes (run it once, `cat` the case file)
before writing the assertion, and keep the unit test on what it can reach: the call arrives.

**A pinning test by substring passed when the option was renamed.** The skill test asserted
`contains("--repo")`, and `--repository` contains it: renaming the option and deleting a rule left
the four tests green. Check an option as a whole word of the command's own `--help`, extract every
cited command from the text instead of listing a few, and pin each rule on the sentence that
forbids; break the text once (rename, delete) to see a test fail.

**A rule gave the agent a decision the tool reserves for a person.** The skill let the agent write a
`[[bind]]`, while a binding closes an obligation with no ADR and no decision entry, even toward a
case that failed. The list of the user's decisions was written from the subcommands (`waive`,
`attest`), not from everything that closes an obligation. List the ways out from the code that
reads them (here `obligations-bindings.toml`), and show what a person closed by hand in the report.

**"Read-only" was written for three tools from intent.** `obligations_fallbacks` writes
`rust/obligations-fallbacks.jsonl` with `write` and creates the inputs file with `inputs`, while the
CHANGELOG, the README and a decision said all three only read. Say what each tool writes, from its
code and its annotation, and write "only reads" for the tools that are tested not to write.

**A rebase added a second spelling of a field, and the reader of the first one read "absent".**
The fallback check asked whether a recorded request sent a body by reading `request.body`. Upstream
then let a case hold its body as `body_base64` or `body_file`, the merge was clean, and a case with
a binary body read as "no body": it explained a fallback that sent none. A reader that takes a
missing key for a fact lists every key that states that fact, and what it cannot read is a third
answer (`RecordedBody::Unread`), never "absent". After a rebase, read upstream's changes to every
format the registry reads (`git diff <old base> <new base> -- src/app.rs src/http.rs`), not only the
files that conflicted.

**The wildcard sweep kept the old rule after `replay` narrowed it.** The same rebase made a `...`
line a wildcard only in the fields a recorded case lists in `rust-anything.cases.json` (`wild`),
and nothing failed: the sweep went on blocking every `...` line, so a program that prints one
would have needed a waiver for text `replay` compares as written. It erred on the blocking side
because the sweep called `has_line_wildcard` and `replay` asked a closure of its own. The question
"does `replay` read a wildcard in this field of this case" has one definition (`app::wild_in`),
which both call; when upstream changes what a comparison reads, look for the readers that answer
the same question beside it.

**The registry looked for the cases where `replay` no longer always reads them.** Upstream added
`app::cases_dir`, which is `spec/cases` for an app started with `rust-anything new`; the registry
kept `rust/app-cases` in a constant and would have answered "no cases" for a repository `replay`
finds cases in. `Sources::read` now stops with an error for such a repository. A reader that finds
nothing must be sure it looked where the command it mirrors looks: after a rebase, grep upstream
for the function that replaced a constant you use.

**A file whose name is not UTF-8 was skipped in silence.** `list` made names with
`to_string_lossy`, so the path built from such a name did not exist and the `_ => {}` branch of the
walk dropped it, while `replay` read the real file and its `...` line. A listing that cannot name
an entry refuses the folder; it never returns the folder without the entry.

**A blocker placed first hid the refusal two upstream tests name.** `lift` returns as soon as
anything blocks, and the registry's blockers come before the escape scan and the replay with the
original hidden; two tests upstream added for those refusals then saw `lifted == false` for the
registry's reason and failed on the text they look for. A lift fixture decides its obligations
(`common::decide_obligations`) unless the registry is what it tests. After a rebase, run the
tests upstream added, not only the ones that conflicted.

**A test pinned a line ending the rebase changed.** `has_line_wildcard("a\r\n...\r\n")` was
asserted true while upstream's `lines` now keeps the `\r`, so `replay` reads `...\r` as text. The
test of a definition shared with `replay` asserts what `compare` does on the same bytes, next to
what the definition says.

**The registry kept a list of skipped folders after discovery turned it into a rule.** Upstream
stopped skipping `dist`, `build`, `out`, `target` and `coverage` by name alone: TypeScript
discovery now leaves them out only at the root or beside a `package.json`, so `src/commands/build`
is code. The registry read the same constant through `lang::skip_dirs`, the merge was clean, and
the constant no longer held those names: a `packages/x/dist` that discovery skips was no longer
reported, and four tests failed on a rule nobody had touched. Discovery's walk and the registry now
ask one function (`ts::discover::skips`, reached through `lang::skips_dir`), which takes the folder
and where it sits. The first fix stopped at the constant that had failed tests: `target` was also
in the registry's own `NEVER` lists, so an import into a `src/target` that discovery now reads was
"not read", and a file of another language there was never seen; a review by reading found it, no
test did. A list that becomes a rule cannot be mirrored as a list; after a rebase, read upstream's
changes to what discovery walks (`src/ts/discover.rs`, the `SKIP_DIRS` of `src/lang/*.rs`) beside
the formats the registry reads, and grep the registry for every name the changed rule mentions.

## Repository

**A test failed every Tuesday.** `tests/app_handoff.rs` tells a reader by its output changing after
a write, and the reader printed the weekday of the stored time; the fixture's date was a Tuesday, so
on a Tuesday nothing changed and two tests failed on every system. What a test compares with today's
date must not come round again: print the days since the fixture's date, not a weekday or a month.

**A local path reached a committed manifest.** Demo manifests keep a placeholder `root`; check
`git diff --cached` for `/Users/` and `/home/` before committing (`scripts/check-secrets.sh`
does this in the pre-commit hook).

**A new translation was listed right after English.** Language lines list English, Türkçe,
Українська first, then the other existing languages in their order, then new ones at the end (see
CONTRIBUTING.md).

**The debug CLI overflowed its stack on Windows.** Unoptimized, `run`'s one `match` over every
command needs between 1.5 and 2 MB of stack, and Windows gives the main thread 1 MB, so every
`cargo run` and every CLI test crashed with `thread 'main' has overflowed its stack` before parsing
its arguments, while the release build and Linux (8 MB) were fine. `main` runs `run` on a thread
with an 8 MB stack, and the Windows CI job runs a few CLI tests to keep it that way.

**A suggested command broke when pasted.** `bridge` printed `rust-anything record <crate>` with
the crate folder as `display()` shows it, so a folder with a space (`C:\Users\First Last\...`)
split into two arguments. A path in a command that a message tells the user to run goes through
`app::cli_path` (POSIX quoting in Unix shells and Git Bash, PowerShell quoting on native
Windows); the descriptive mention of the same path stays as it is. An otherwise plain Windows
path containing an internal backtick or typographic double quote keeps its bare spelling in hints
that previously printed it that way. Paste those hints in cmd, or single-quote the path in
PowerShell. A path ending in a backtick uses PowerShell's single-quoted form.

**Two sessions edited one checkout.** When another agent is working in the repository, work in
a separate worktree and bring the change over when its files do not overlap.

**Worktrees that shared a target folder ran each other's binaries.** Three worktrees built
rust-anything into one `CARGO_TARGET_DIR` at once; the same package and version give the same file
names, so a build in one replaced `debug/rust-anything` and the test binaries while another's
`cargo test` was running them, and a test failed on an assertion its worktree did not contain.
Run the pass that counts when no other cargo runs, `touch` the sources first, and check afterwards
that nothing in the target folder is newer than your build.

**The Ruby tests failed on a clean macOS shell.** `/usr/bin/ruby` is Ruby 2.6, which rb-sys's
stable API does not support (`Stable API is needed but could not find a candidate`). A test that
builds a Ruby extension checks for Ruby 3 with `common::have_ruby_3()`, not `common::have("ruby")`,
and skips without it; to run those tests, put a current Ruby first on `PATH` (Homebrew's
`/opt/homebrew/opt/ruby/bin`) before `cargo test`.

**A test failed on Linux CI with "Text file busy".** It wrote a fake `nm` script and ran it while
other tests were starting processes; a child forked during the write still held the file open for
writing, so exec failed. Write a script that a test runs from a separate process (`cp` from a text
file) and never rewrite one that already ran.

**Tests that need a write to fail passed only for a normal user.** Three tests make a file or folder
read-only to force a failed write (`a_failed_put_back_names_where_each_recording_is`,
`a_failed_write_puts_back_the_files_already_written`,
`a_publish_that_fails_after_the_case_files_leaves_the_previous_recording_intact`); root ignores the
mode bits, so in a container that runs as root the write succeeds and the three fail. Read such a
failure as the environment before reading it as a regression, and make a new test's write fail in a
way root cannot get past (a folder where the file should be).

**A test wrote a file name macOS refuses.** Two tests of `tests/recording.rs` made a file whose name
is not UTF-8. Linux takes any bytes; APFS answers "Illegal byte sequence", so both failed on macOS
only. A test that needs such a file is left out on macOS; one that only passes the argument
(`tests/non_utf8_args.rs`) runs there.

**Two changes merged the same day each kept its own test, and main failed one.** A test added
with one merge expected `app lift` on an empty folder to name `app front-door`; a fix merged beside
it made that lift name `app record` (the front door refuses until something is recorded), with a
unit test of its own. Neither branch contained the other, so each was green alone, and no CI run on
main finished its `check` job to show the clash. After merging two branches, run the full suite on
the merge; when two tests pin one message, keep the one whose change states the reason. `app wire`
sent people to the same refusal; `wire` and `lift` now both ask `front_door::refuse_unrecorded`.

**A test stopped a front door with `Child::kill` and its original stayed.** The HTTP front door
runs the original in a process group of its own and stops it when it ends; SIGKILL gives it no
chance to, so every full `cargo test` left three `node server.js` listening. A test that starts a
front door itself stops it with SIGTERM, keeps SIGKILL for one that does not end, and checks with
`ps` that nothing still runs out of its folder.

**A test expected the temp folder as `temp_dir()` spells it.** Commands name a repository by its
canonical path (`walk::resolve_root`), and macOS's `/var/folders/...` is a link to
`/private/var/folders/...`, so a hint built from `std::env::temp_dir()` failed on macOS while Linux
CI passed (#1826's test before it merged, then `tests/obligations_fallbacks.rs`). Build an expected
path with `rust_anything::walk::Canonical::canonical`.

## Verdicts that could be weakened

**A port that computed nothing passed the whole gate.** The diff drivers received the paths of the
answers and of the result file as arguments, and held-out recorded the original's answers into
`cases.jsonl` before the port ran. A port could read either, or write the result and exit 0. Give
a driver that loads the port its input on stdin, restore the recording before the port starts, and
test a new driver with a port that reads its arguments, one that writes the result, one that
overwrites the result after the driver wrote it, and one that reads the recording.

**A file's date decided whether a port was built.** `mv` and `cp -p` keep an old date, so a wrong
port moved into place replayed the previous library and passed. Compare contents; let a date only
add a refusal.

**A port that answered with the original passed `lift` and `package`.** `lift` checked that the glue
text lacked `original::`, so a front door running `python3 app.py` through `Command` was "pure
Rust" and passed 0 of 68 once the original was moved. Check by running: replay with the original's
files moved aside, and scan the front door for spawns and interpreters as well.

**A replay that normalised bytes accepted a different output.** A missing trailing newline, CRLF for
LF and a literal `[..]` line in the original's own output all passed. Compare exactly, and keep
wildcards in a structure that cannot collide with real output.

**`record` shrank the recording and said it was done.** An original that exited mid-run, a result
that could not be encoded and a case that timed out each dropped inputs, and the run printed a
count of what was left. Count what was generated against what was recorded, fail on the
difference, and keep the old recording until the new one is complete.

**`diff` read a result file the driver may not have written.** A port whose body was `exit(0)` read
the previous green `diff.json`. Delete the result before every driver run and check it is the
one this run wrote.

**An error matched because something was thrown.** Any throw matched any recorded throw, a Python
`TypeError` matched every recorded error, and a wasm panic (`RuntimeError: unreachable`) looked
like an ordinary error. Compare the type, and make a panic impossible to mistake for a thrown error
on every path the port is reached by.

**A function that changes an argument or prints was bridged as pure.** Only the return value is
recorded, so an empty port of `sort_in_place(xs) -> None` passed every case. Keep such exports in the
original with the reason, in one rule shared by `bridge`, `analyze` and `profile`.

**A stricter error check broke a decision that was written down.** Making a Swift trap refuse a
Rust panic failed `tests/swift.rs` on CI, because a port reproduces Swift's overflow trap by
panicking (DECISIONS M14). The test ran only where `swiftc` exists, so it did not run in the
sandbox. Before tightening a comparison, read the decision and the doc row for that language, and
look for tests that only run with a toolchain the machine lacks.

**Recording mutation and output made the old rule too wide, then a language was relaxed on
trust.** `effects::observes` lists the languages whose driver keeps the arguments after the call
and the standard output, and `diff` compares them; a language joins it only with a test that
bridges a mutator and a printer, plants a no-op port and expects `diff` to fail
(`tests/post_call_state.rs`, and a build for real in `tests/native.rs`). Judging which
parameters are `&mut` from the text of the function is a guess; the recording is the check, so a
miss fails `diff` instead of passing.

**A recorded case held what the call had done to it.** Ruby strings are mutable and the driver
decoded the case's own arguments, so `s << "!"` changed the case that was written next
(`mark("a!!")` recorded with the answer for `"a!"`). The driver decodes a copy. A language whose
decoder hands back the same object needs the same care; record a function that changes a string in
place and read the `args` of its line.

**PHP's mutation is by reference, and the scan said otherwise.** `sort($xs)` on a by-value
array changes a copy, so flagging it kept harmless functions, while the parameters that do change
the caller (`array &$xs`) were kept for another reason. For PHP the plugin lists the by-reference
parameters, and the text scan is not used for mutation. Ask what the language lets a call change
before reusing another language's rule.

**A fully qualified call hid a printer.** `System.out.println` was seen, `System.Console.WriteLine`
was not (a name preceded by `.` is a method of something else), so the function was bridged without
a `stdout` sink and `diff` caught it on the first case. The recording is the check; write the
scan's tests with `using` and the short name.

**A language was added to the list without its toolchain.** PowerShell and Swift stay out of
`effects::observes`: the rule is a test that plants a no-op port and watches `diff` fail, and that
needs the runtime. Downloaded tarballs were not run in the container; the Ubuntu packages of .NET
and Kotlin were.

**A port that printed with `println!` looked like one that printed nothing.** The capture sees
`process.stdout`/`sys.stdout`, not file descriptor 1, so the port writes to `stdout: &mut String`
and the binding prints it from the caller's side.

**A copied-back argument lost its identity.** Writing the changed arguments back by replacing the
caller's list or object (`xs = fresh`) changes nothing for the caller. The wrapper writes into the
same object (`xs.length = n`, `xs[:] = ...`, `d.clear()` then fill) and keeps nested containers
where the shape did not change.

**The shadow ran Rust on what the original had already changed.** `sort` hid it and `push`
did not. Rust gets copies taken before the original runs, with its output held back.

**A scan that read only exact text said "ready".** `from re import sub`, `import re as regex`,
`java.util.*`, `.sort()` and `\d` in a regex were not seen, and a unit with many traps scored 99.
Test a risk with the same code written the other common ways, and keep the table in the docs
checked against the code (`tests/risks_doc.rs`).

**A source file that could not be read vanished.** A non-UTF-8 file or a parse error shortened the
export list and the unit stayed "ready". Count it, warn, and refuse to bridge it without `--force`.
