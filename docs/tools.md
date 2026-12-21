# Tools

Generated from the MCP server's tool list by `tests/tools.rs`; do not edit by hand (`UPDATE_TOOLS_DOC=1 cargo test --test tools` rewrites it). Every tool is also a CLI command with the same options.

## Analyze repository

Tool `analyze` · CLI `rust-anything analyze`

Map a repository (TypeScript/JavaScript, Python, C, Go, Ruby, Java, Kotlin, PHP, C#, PowerShell or Swift): units, port order (waves), risks with file:line, bridge per unit, dependency-to-crate fit, `start_here` in dependency order and `next[].plan` with evidence for recording, reviewing or deferring each candidate.

Read-only.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `root` | string | yes | Repository root. |
| `lang` | string |  | Source language; detected from the repository when omitted. |
| `whole_app` | boolean |  | Plan a whole-app port: entry points and shape (cli, server, library), every dependency imported or declared with its crate and fit, pieces in port order (units that import each other together), and numbered decisions with a recommended answer for the grilling round. |
| `package` | string[] |  | Plan only these packages (name or folder). Without `package` or `include`, the plan covers the published code: packages not marked private, from their entry files (package.json exports/main/bin, tsconfig paths), leaving out demo, docs and example folders and tool configs; `scope` says what was left out. |
| `include` | string[] |  | Plan only files matching these gitignore-style patterns. `**` plans everything. |
| `exclude` | string[] |  | Leave out files matching these gitignore-style patterns. |
| `detail` | string |  | How much to give. `auto` (the default): the complete result when its JSON fits the delivery budget (32,768 bytes, about 11,000 tokens; RUST_ANYTHING_RESULT_BUDGET_BYTES sets it), otherwise its summary view with `delivery` facts, the complete result being kept for the `result` tool. `summary`: the summary view whatever the size. `complete`: everything in one answer whatever the size. |

## Scaffold unit crate

Tool `bridge` · CLI `rust-anything bridge`

Scaffold a Rust crate with stubs to port in src/port.rs. Generates napi-rs or wasm-bindgen bindings for TS/JS (with UTF-16 helpers for string offsets), PyO3 for Python, the C ABI for C, cgo for Go, a magnus extension for Ruby, JNI for Java and Kotlin, and a JSON dispatcher with wrappers for PHP, C#, PowerShell, and Swift. Never overwrites an existing folder. `kept` lists the exports that stay in the original, each with its file, line and reason, and `left_out` the other exports this crate does not have (constants, and names defined only under a condition; TS/JS and Python): tell the user which stayed and why. Read the repository's port rules (`rules`) before writing the port.

Runs rustfmt and gofmt on the generated code.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `root` | string | yes | Repository root. |
| `unit` | string | yes | Unit id from analyze, or a source file inside a unit to bridge on its own. |
| `kind` | string |  | TS/JS units only; defaults to the plan's bridge. Other languages have their own bridge. |
| `out` | string |  | Crate folder; defaults to `<root>/rust/<name>`. |
| `name` | string |  | Crate name; defaults to `<unit>-rs`. |
| `force` | boolean |  | Bridge a unit the plan marks blocked or keep. Only the user decides this: refused unless they started the server with `--allow-loosening`. |
| `keep` | string[] |  | Exports to keep in the source language: `name` or `name: reason`. |
| `batch` | string[] |  | Batch classes, `function:param`: the function runs over many `param` values kept in Rust, on all cores, in one call. A `<Function>Index` struct in port.rs replaces the default per-item loop. |
| `as_json` | string[] |  | TS/JS units: bridge type parameters the app only fills with data (`T` in `paginate<T>(items: T[])`) as JSON values instead of keeping the export in TS. |
| `allocator` | string |  | Global allocator of the crate. mimalloc (default) is C and leaves wasm alone; rusty_alloc is pure Rust (no C compiler) and also serves wasm. |
| `end_state` | string |  | What the bindings are for once the port is done; ask the user before bridging. replace: the original is deleted after cut-over. bindings: callers keep importing it for good, so the bindings are public API. scaffold: the bindings are deleted at cut-over. |

## Regenerate bindings

Tool `refresh` · CLI `rust-anything refresh`

Regenerate a crate's bindings and its language wrapper (the JS loader, the Python package or the generated wrapper file) from the signatures in src/port.rs, after changing them, adding any new batch classes. Never touches port.rs.

Runs rustfmt and gofmt on the generated code.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `crate` | string | yes | Folder of the generated crate (holds rust-anything.json). |
| `batch` | string[] |  | Batch classes to add, `function:param`: the function runs over many `param` values kept in Rust, on all cores, in one call. A `<Function>Index` struct in port.rs replaces the default per-item loop. Pass `[]` to drop every batch of the crate and regenerate without them. |
| `no_batch` | string[] |  | Batch classes to drop, `function` (all of its batches) or `function:param`, e.g. after a signature change the batch cannot serve. Not with batch. |

## Record original behavior

Tool `record` · CLI `rust-anything record`

Run the original functions on generated edge-case inputs (non-ASCII, emoji, -0, NaN, ...), for TS/JS and Python also inputs around the constants in the source and inputs searched for conditions no other input reached, plus optional extra inputs, and save the results as cases.jsonl: the behavior the port must match. `reach` lists the conditions of the original that no recorded input reached (TS/JS and Python): the port is not compared there. `personal_data` appears when the supplied inputs hold what looks like an email address, card number, private key or access key (kinds and counts, never values): tell the user. Its absence proves nothing.

Runs the original's code or commands.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `crate` | string | yes | Folder of the generated crate (holds rust-anything.json). |
| `count` | integer |  | Generated cases per function (default 200). |
| `inputs` | string |  | JSONL file of extra cases: {"fn": name, "args": [...]}, plus "kwargs": {...} for Python and Ruby arguments passed by keyword. |
| `module` | string |  | JS only: import the original from this JS module instead of the TS source. |
| `resolve_from` | string |  | Resolve npm packages from this folder's node_modules. |
| `float_tolerance` | number |  | Numeric code: floats match when they differ by at most this times the larger magnitude (absolute below 1), e.g. 1e-9. Saved with the crate for diff and gate; 0 removes it. Above 1e-6 needs allow_large_tolerance: it forgives differences that are not rounding. |
| `allow_large_tolerance` | boolean |  | Allow a float_tolerance above 1e-6. |
| `ignore_key_order` | boolean |  | Compare objects regardless of key order, now and in every later diff, gate, enable and report; false saves the opposite. |
| `messages` | boolean |  | Compare error messages as well as error classes, now and in every later diff and gate. Off by default: a thrown error matches on its class only, except in Go, C and Swift, whose errors match on their text. false saves the opposite, and in Go also lets an error match any error (a recorded sentinel still has to agree) and in Swift compares the type and enum case only: ask the user before setting it to false. |
| `node_args` | string[] |  | Extra arguments for node, e.g. ["--import=tsx"]. |
| `test_command` | string[] |  | TS/JS, Python, Ruby or Go: also record every call the original's own test suite makes to the unit's functions, e.g. ["npx", "jest"], ["pytest"], ["bundle", "exec", "rspec"] or ["go", "test", "./..."]. Runs in the original's folder. |
| `profile` | string |  | Record on this machine (default) or on a connected Android device (JVM crates). |
| `device` | string |  | Android device serial; picked automatically when only one is connected. |
| `pin_clock` | boolean |  | TS/JS (napi) and Python: true pins the clock and random numbers while recording and diffing (`Date.now()`, `new Date()`, `Math.random`; `time.time`, `datetime.now`, `random`) to the values in pinned.json, and writes src/port/pinned.rs for the port to read them (`mod pinned;` in port.rs). Kept for later runs; false stops pinning. |
| `sandbox` | boolean |  | Run the original with no network, its repository read-only and a CPU limit and, on Linux only, a memory limit: bubblewrap on Linux, sandbox-exec on macOS. Fails when the tool is missing rather than recording unsandboxed. Not with test_command or profile android. |
| `allow_dropped` | integer |  | Let record leave out up to this many generated inputs it could not record (the original's result could not be encoded, or it ended the run). Default 0: record fails and keeps the old recording. gate then needs accept_dropped for the ones left out. |
| `explore_states` | integer |  | TS/JS and Python classes: explore up to this many distinct states of each class (default 100; 0 explores nothing). Every method is called in every state reached, and each transition is recorded followed by the calls that tell the state it reaches from every other state, so a port that answers right but lands in the wrong state fails diff. The result's `explored` lists states, transitions and scenarios per class. |
| `explore_depth` | integer |  | The longest call sequence state exploration follows (default 8). |

## Explore a class's states

Tool `explore` · CLI `rust-anything explore`

Explore every state a class of the original reaches (TS/JS and Python), breadth first: from the constructor, call every method on small shared arguments in every state found. A state is the instance's own fields and what each call answers there. Returns each class's states (by the shortest call sequence that reaches them, with their fields), transitions, per-method coverage and which bound stopped the search, and the number of scenarios `record` adds for them. Reads `explore.json` in the crate for chosen arguments and bounds; leaves the recording as it was.

Runs the original's code or commands.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `crate` | string | yes | Folder of the generated crate (holds rust-anything.json). |
| `class` | string |  | Only this class. |
| `states` | integer |  | Stop after this many distinct states of a class (default 100). |
| `depth` | integer |  | The longest call sequence to follow (default 8). |
| `dot` | string |  | Also write the state graph as Graphviz DOT to this new file, in a folder that exists (an existing file is refused). |
| `resolve_from` | string |  | Resolve npm packages the original imports from this folder's node_modules. |
| `sandbox` | boolean |  | Run the original as record's sandbox does: no network, its repository read-only and a CPU limit and, on Linux only, a memory limit. |
| `node_args` | string[] |  | Extra arguments for node, e.g. ["--import=tsx"]. |

## Build crate

Tool `build` · CLI `rust-anything build`

Build the crate: the napi-rs .node, wasm-bindgen output, Python extension or shared library. With `profile: "android"`, build the JNI library for Android ABIs into `jniLibs/` (needs the NDK and the Rust Android targets; returned as {ndk, api, libraries} instead of {artifact}).

Runs cargo.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `crate` | string | yes | Folder of the generated crate (holds rust-anything.json). |
| `profile` | string |  | Build for this machine (default) or for Android. |
| `abi` | string[] |  | Android ABIs; defaults to arm64-v8a, armeabi-v7a and x86_64. |
| `api` | integer |  | Android API level (at least 26; default 26). |
| `ndk` | string |  | Android NDK root; found from ANDROID_NDK_HOME or the SDK when omitted. |
| `jni_libs` | string |  | Where to install the Android libraries; defaults to `<crate>/jniLibs`. |

## Diff port against recording

Tool `diff` · CLI `rust-anything diff`

Replay cases.jsonl against the built Rust module and list mismatches. `comparison` says what was loosened (float tolerance, key order, known differences) and `recording` whether the recording can be trusted (changed original, edited cases, no fingerprint, dropped cases); a failed verdict sets isError and `verdict: "fail"`. With `profile: "android"`, replay on the device against the .so built for its ABI.

Runs the built port against recorded cases.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `crate` | string | yes | Folder of the generated crate (holds rust-anything.json). |
| `profile` | string |  | Diff on this machine (default) or on a connected Android device (JVM crates). |
| `device` | string |  | Android device serial; picked automatically when only one is connected. |
| `jni_libs` | string |  | Android libraries folder to diff; defaults to `<crate>/jniLibs`. |
| `ignore_key_order` | boolean |  | Compare objects regardless of key order. |
| `module` | string |  | Test this JS module instead of the crate's `index.cjs`. |
| `node_args` | string[] |  | Extra arguments for node, e.g. ["--import=tsx"]. |
| `float_tolerance` | number |  | Floats match within this tolerance for this run (the one saved by record otherwise). Above 1e-6 needs allow_large_tolerance. |
| `allow_large_tolerance` | boolean |  | Allow a float_tolerance above 1e-6. |
| `redact` | boolean |  | Mismatches as shapes only: where they differ, types, lengths and hashes, never values or arguments. The hashes are unsalted, so a short or guessable value can be found by trying candidates: read it before you paste it anywhere public. |
| `fn` | string[] |  | Compare only the recorded cases of these functions or classes; `left_out` counts the rest. Leaves last-diff.json alone. |
| `group` | string |  | Return the mismatches of one distinct difference, by the id in `groups`. |
| `show` | integer |  | How many mismatches of `group` to return (default 5). |
| `all` | boolean |  | Return every mismatch, not only the first 20 (`groups` always count them all, each with its likely cause and one example). |
| `write_known_failures` | boolean |  | List every case that fails now in known-failures.txt, replacing it, so diff and gate count those as known failures (`progress.known_failing`) while the port is under way. |
| `prune_known_failures` | boolean |  | Delete the entries of known-failures.txt that no longer fail. |

## Profile workload

Tool `profile` · CLI `rust-anything profile`

Run a real workload (a command: node or python3 script, `go test -bench`, java, ruby) under the language's profiler and rank the repository's hot functions by inclusive time, with their callers, call counts and advice: what to port together, and which loops to batch (`bridge` with `batch`). For Python, `nesting` says whether the run proves which functions can run inside which, and `above` lists them per function: add two shares only when `nesting.status` is `complete` and neither function is in the other's `above`. Compiled JavaScript whose script names a source map (`//# sourceMappingURL=`, tsc's `sourceMap`) is reported at the TypeScript source and line the map gives; `source_maps` lists each such script with its sources, why one could not be used, and sources edited since the build. With `pprof`, import a local symbolized CPU profile exported by Pyroscope or Go (protobuf, optionally gzip) instead of running a workload. Profile before porting: leaf functions called one at a time are slower in Rust.

Runs the original's code or commands.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `root` | string | yes | Repository root. |
| `command` | string[] |  | The workload, run in root: ["node", "bench.mjs"]. Required unless `pprof` is given. |
| `lang` | string |  | Detected from the repository when omitted. Live workloads support ts, python, go, java and ruby. Profile files support all listed languages. |
| `pprof` | string |  | Path to a regular file containing a symbolized pprof CPU profile (protobuf, optionally gzip). MCP uses stdin for JSON-RPC. Use the CLI to import from stdin. |
| `strip_prefix` | string |  | Map this profile source directory (for example `/app`) to the repository root. Only with `pprof`. |

## Is Rust worth it?

Tool `worth_it` · CLI `rust-anything worth-it`

Is a Rust port worth it for this project? Runs a real workload once under the profiler and answers from the ceiling: the most the whole run could speed up if a function took no time at all (a real port lands below it). `class` is `recommended` (worth trying one port), `experimental`, `unsuitable` or `not-measured`, and `why` has the number behind it. `candidates` lists every function `go` would accept, highest ceiling first, each with its own class; `profile` is the whole `profile` answer of the same run. Save the answer as a file and pass it to `projects` as `results`. Ask the user before running a command you found in the project: it runs their code.

Runs the original's code or commands.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `root` | string | yes | Repository root. |
| `command` | string[] | yes | The workload, run in root: ["python3", "bench.py"]. |
| `target` | number |  | How much faster the whole run has to get to be worth it: above 1, at most 100 (default 1.3). |
| `lang` | string |  | Detected from the command and the repository when omitted. |

## List projects

Tool `projects` · CLI `rust-anything projects`

List the projects in one or more folders, to see where to look first. Reads only: it runs no project code, writes nothing and sends nothing. A project is a folder with `.git` or a project file (package.json, pyproject.toml, go.mod...). Each has its language, commit, unit counts from `analyze`, the number of units ported, a `class` with its `why`, `commands` found in its files (suggestions: ask the user before you run one) and the `next` step. Without a measured run a project is `not-measured`, or `unsuitable` when none of its code can be ported: the scan says nothing about speed. Pass saved `worth_it` answers as `results` for the measured classes; one counts only while the source is the one that was measured. `skipped` names what could not be read, and why. The list holds local paths: keep it on the user's machine.

Read-only.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `folder` | string[] | yes | Folders to look in. |
| `depth` | integer |  | How many folders deep to look (default 3). |
| `results` | string[] |  | Files saved from `worth_it` or `rust-anything worth-it --json`. |
| `target` | number |  | How much faster the whole run has to get to be worth it: above 1, at most 100 (default 1.3). |

## Port the hot path end to end

Tool `go` · CLI `rust-anything go`

The hot-path loop in one call: profile the workload, pick the top portable function (the outermost loop; batched where profile says so), bridge it into `rust/<function>-rs`, record generated cases plus the calls the workload makes, write TASK.md, hand the port to `agent` (claude, codex, or a command reading the prompt on stdin), then build, diff and gate, and switch the unit on with `enable` only when every case matches, gate passes and `bench` shows it is not slower as its callers call it. Without `agent` it stops at `waiting_for_port`: port src/port.rs as TASK.md says and call go again; finished steps are kept. Returns the stage (waiting_for_port, thin, mismatch, gate_failed, slower, setup, on, passed): `thin` means too few recorded cases to trust a port against; `setup` means the build needs a tool this machine lacks or has in another version (the wasm-bindgen CLI, the wasm target, a C linker), checked before the port is handed out for wasm, and `next` names the install command: the port is not at fault and no agent turn is spent on it; cases accepted through known-diffs.jsonl stop it at `mismatch`; `slower` means it matches but `bench` times it slower than the original as its callers call it, so it stays off; `on` means everything passed and the unit is switched on; `passed` means everything passed, but the caller still has to switch the unit with the shadow module (`next` says how) because this language is switched that way rather than by `enable`. Also returns the speedup, the pick, the steps and what to do next. TASK.md includes the repository's port rules (`rules`).

May overwrite files, runs the original's code or commands.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `root` | string | yes | Repository root. |
| `command` | string[] | yes | The workload, run in root: ["python3", "app.py"]. |
| `agent` | string |  | claude, codex, or a command that reads a prompt on stdin. Omit to port it yourself. |
| `function` | string |  | Port this hot function instead of the profile's pick. |
| `lang` | string |  | Detected from the repository when omitted. |
| `count` | integer |  | Generated cases per function (default 200); fewer come out for untyped parameters, and the outcome says how many were generated and how many captured. |
| `stop_on_repeat` | boolean |  | Stop on two identical complete replay failures with the same port and binary. Requires agent. |
| `rounds` | integer |  | Agent turns: the port, then one per failing diff or gate (default 3). |
| `min_cases` | integer |  | Recorded cases that did not throw in the original, at least, before the port goes to the agent or is switched on (default 20); the stage is `thin` below it. |

## Switch a unit on

Tool `enable` · CLI `rust-anything enable`

Switch a ported TS/JS, Python or PowerShell unit on: one marked block in each original source file rebinds the unit's functions to the built Rust module, for every caller, with no import changed. `RUST_ANYTHING_MODE=old` or `RUST_ANYTHING_UNIT_<NAME>=original` runs the original for one run. Refuses while recorded cases differ unless `force`, `partial`, or `only` names functions that match, and, as `gate` does, while the recording is stale, edited, empty or missing cases for an export, or the port runs the original or holds recorded values; also when the last `gate` of this port failed on `behavior`, `batch`, `canary` or `held-out` (a note with `only` or `partial`). `force` goes past those too and says so in the result `notes` and the audit log. While the unit is on, edits to the original functions have no effect.

May overwrite files, runs cargo and the built module.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `crate` | string | yes | Folder of the generated crate (holds rust-anything.json). |
| `only` | string[] |  | Switch on only these exported functions. |
| `partial` | boolean |  | Switch on only the functions whose recorded cases all match; leave the rest in the original. |
| `force` | boolean |  | Switch it on even when recorded cases differ. Only the user decides this: refused unless they started the server with `--allow-loosening`. |

## Switch a unit off

Tool `disable` · CLI `rust-anything disable`

Switch a unit off: removes exactly the lines enable added, leaving the source files byte for byte as they were. Refuses, without changing a file, when the block was edited or lost a marker line, and names the line.

May overwrite files.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `crate` | string | yes | Folder of the generated crate (holds rust-anything.json). |

## Write a report card

Tool `report` · CLI `rust-anything report`

Write `<crate>/report/REPORT.md` and `card.svg` for a pull request or README: the unit, recorded cases matched (diff), speedup call included (bench), fallback rate, on or off, and the machine with its core count. Accepted differences are named by hash and line in known-diffs.jsonl, not by input. What was checked and what is not known come from the last `gate` of this version of the port; without one the page says so, and this tool does not run it. Builds first; every number comes from this run.

Runs the original's code or commands.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `crate` | string | yes | Folder of the generated crate (holds rust-anything.json). |
| `out` | string |  | Output folder; defaults to `<crate>/report`. |
| `min_ms` | integer |  | Minimum measured time per function and side, in milliseconds (default 200). |
| `node_args` | string[] |  | Extra arguments for node, e.g. ["--import=tsx"]. |
| `resolve_from` | string |  | Resolve npm packages the original imports from this folder's node_modules. |

## Benchmark port

Tool `bench` · CLI `rust-anything bench`

Time the recorded cases on the original and on the built Rust module, bridge included; speedup below 1 means the port is slower as its callers call it. Each row also has the port timed alone from Rust (`port_ns`) and the crossing (`crossing_ns`), so a slow port is told from a costly crossing. Returns the rows, the machine (load average and cores; for TS/JS the Node version against the project's engines.node, with `busy` and `node_matches`), notes, and a verdict with advice: ship, keep the slower functions, speed up the port, or port a bigger unit.

Runs the original's code or commands.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `crate` | string | yes | Folder of the generated crate (holds rust-anything.json). |
| `resolve_from` | string |  | Resolve npm packages the original imports from this folder's node_modules. |
| `min_ms` | integer |  | Minimum measured time per function and side, in milliseconds (default 200). |
| `node_args` | string[] |  | Extra arguments for node, e.g. ["--import=tsx"]. |
| `explain` | boolean |  | Say per function which dominates (the original, the port alone or the crossing) and what to do about it. |
| `counts` | boolean |  | Count the port's heap allocations per call and, for TS/JS, the original's calls into regex, Date, JSON, Intl and locale functions per call. |
| `instructions` | boolean |  | Count the port's instructions per call with valgrind's callgrind (Linux). |
| `batch_sweep` | string |  | For one JS/TS N-API export with a generated batch, time the recording across sizes. Returns paired trials and the smallest sustained win, or null. Separate from ordinary bench options and activation. |
| `batch_sizes` | string |  | Up to 16 comma-separated sizes for batch_sweep, such as 1,2,5,10. Default steps through 1/2/5 multiples to the recording size. |
| `baseline` | boolean |  | Time the original alone, before there is a port (TS/JS; nothing is built). |

## Fuzz port against original

Tool `fuzz` · CLI `rust-anything fuzz`

Live differential test: generate fresh inputs from a new seed (the record generator, without the cases already recorded; for TS/JS and Python also inputs around the constants in the source and the port), run them through the original and the built port, and report mismatches the recording missed. Returns the seed to replay, counts and the first mismatches; `keep` appends mismatching (or all) fresh cases to cases.jsonl so the next diff and gate check them. Works wherever record and diff do on this machine (TS/JS, Python, C, Go, Ruby, Java, Kotlin, PHP, C#, PowerShell, Swift).

Runs the original's code or commands.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `crate` | string | yes | Folder of the generated crate (holds rust-anything.json). |
| `cases` | integer |  | Fresh cases per function (and scenarios per class) in each round (default 200). |
| `seed` | integer |  | Seed of the first round; random when omitted (returned as `seed`). Later rounds count up from it. |
| `time` | number |  | Keep running new rounds until this many seconds have passed; one round when omitted. |
| `keep` | string |  | Append the mismatching fresh cases, or all of them, to cases.jsonl. |
| `resolve_from` | string |  | Resolve npm packages the original imports from this folder's node_modules. |
| `sandbox` | boolean |  | Run the original in every round as record's sandbox does: no network, its repository read-only and a CPU limit and, on Linux only, a memory limit. Fails when bubblewrap (Linux) or sandbox-exec (macOS) is missing rather than fuzzing unsandboxed. |
| `generator` | string |  | Command that prints each round's inputs in record's --inputs format ({"fn": .., "args": [..]}, kwargs and class lines), in place of the built-in generator; it runs with RUST_ANYTHING_SEED and RUST_ANYTHING_CASES set, so a seed replays it. A non-zero exit or a bad line fails the run. |
| `explore_states` | integer |  | TS/JS and Python classes: in every round, explore up to this many distinct states of each class as record does, with argument values drawn from the round's seed (default 100; 0 explores nothing). Every transition is run followed by the calls that tell the state it reaches from every other state. The result's `explored` counts the fresh cases that came from it. |
| `explore_depth` | integer |  | The longest call sequence state exploration follows (default 8). |
| `journal` | string |  | A shadow module's mismatch journal (the file RUST_ANYTHING_SHADOW_JOURNAL named): replay its calls in place of generated inputs (no generator, seed or time with it). Each call runs twice through the original and is compared only when both answers agree; `keep` appends the ones the port still gets wrong. The result's `journal` counts the lines, the new calls, and those not compared because the original answered differently twice. |
| `node_args` | string[] |  | Extra arguments for node, e.g. ["--import=tsx"]. |

## Generate shadow module

Tool `shadow` · CLI `rust-anything shadow`

Generate a drop-in shadow (a TS or Python module, Go package, Ruby file, Java classes or C file) that runs the original and the Rust port side by side and reports mismatches. TS, Python, Go and Ruby read RUST_ANYTHING_MODE=old|shadow|new at runtime; Java and Kotlin read the JVM property -Drust-anything.mode=old|shadow|new; a C shadow has no switch and always returns the original's result. RUST_ANYTHING_UNIT_<NAME>=original sends one unit to the original, in every shadow but C. TS/JS and Python shadows append each mismatching function call to the file RUST_ANYTHING_SHADOW_JOURNAL names, which fuzz's `journal` turns into cases; a class method or constructor mismatch is reported but not journaled. While a TS/JS or Python unit is on (`enable`), its original runs Rust itself: those calls are not compared, and `notes` says so. `disable` it first.

Runs gofmt for generated Go modules.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `crate` | string | yes | Folder of the generated crate (holds rust-anything.json). |
| `out` | string |  | Where to write the module. The default depends on the language: `<crate>/shadow/<name>.shadow.ts` (TypeScript), `<crate>/shadow/<name>_shadow.py` (Python), `<crate>/shadow/<name>_shadow.c` (C), `<crate>/go/shadow/<pkg>.go` (Go), `<crate>/ruby/<lib>_shadow.rb` (Ruby), and a folder, `<crate>/java/`, for Java and Kotlin. PHP, C#, PowerShell and Swift have no shadow module yet and stop with an error. |
| `sample` | number |  | TS/JS and Python: compare this share of calls (above 0, at most 1); the rest run the original alone. Every call when omitted. |
| `until` | string |  | TS/JS and Python: compare until the end of this UTC day (YYYY-MM-DD); after it the original runs alone. |
| `side_effects` | string[] |  | TS/JS and Python: exports or classes with side effects (writes, sends, charges). The original runs alone for them and the port is never called. |

## Check unit drift

Tool `drift` · CLI `rust-anything drift`

Whether the original still gives the recorded answers: asks it every recorded input of one unit again and lists each answer that is different now in `cases`, with the input, `was`, `now` and `port` (`old`, `new` or `neither`: which of the two the built port gives; `port_not_checked` says why when it was not asked). Finds what a file check cannot: a package update, another runtime version, a data file. `drifted` is true when an answer changed; `unstable` counts inputs the original answers differently from one run to the next, which is not a change. Writes no file of the recording, so one that is out of date stays so (`recording_problems`): `record` again to follow the original. No change found means no recorded answer changed, not that the original is the same. For a whole CLI or server use `app_drift`.

Runs the original's code or commands.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `crate` | string | yes | Folder of the generated crate (holds rust-anything.json). |
| `resolve_from` | string |  | Resolve npm packages the original imports from this folder's node_modules. |
| `sandbox` | boolean |  | Run the original as record's sandbox does: no network, its repository read-only and a CPU limit and, on Linux only, a memory limit. |
| `all` | boolean |  | List every case, not only the first 20. |
| `node_args` | string[] |  | Extra arguments for node, e.g. ["--import=tsx"]. |

## Map the port

Tool `map` · CLI `rust-anything map`

Port map of a repository: each unit of the original with the crate that ports it, its functions in Rust and kept in the original, its cases and last diff, the whole app's glue (Rust only, or still handing cases to the original), the units not ported yet in the order analyze suggests, every port whose original changed since it was recorded (`changed_upstream`: re-record it and diff), and each port's last switch from the audit log (`last_change`). `logged_gate` is a gate result from the committed audit log that nobody checked on this machine: run `gate` before relying on it. Read-only; the CLI's `map --write` saves it as rust/PORT_MAP.md.

Read-only.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `repo` | string | yes | Repository root, or a crate folder made by `bridge`. |
| `crates` | string[] |  | Folders with crates kept outside the repository. |

## Read the audit log

Tool `log` · CLI `rust-anything log`

The audit log of a repository (rust/audit.jsonl, append-only, committed with the port): every enable, disable, app_wire and app_lift, each unit `go` switches on, and each gate result, oldest first. Each entry has the UTC time, the command, the unit and crate, what changed (functions switched on or off, `forced: true` when switched on without matching cases, routes wired, units lifted), gate pass or fail with check and case counts, the rust-anything version and the repository's git commit. Read it to see what changed what runs in production, and when; it holds no user names or emails.

Read-only.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `repo` | string | yes | Repository root, or a crate folder made by `bridge`. |

## Find recorded input gaps

Tool `coverage` · CLI `rust-anything coverage`

Inspect recorded input variety and gaps without executing the port.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `crate` | string | yes | Folder of the generated crate (holds rust-anything.json). |
| `intervals` | string[] |  | Numeric domains, each FUNCTION:INDEX:LOWER:UPPER with zero-based input index. |

## Inspect migration evidence

Tool `confidence` · CLI `rust-anything confidence`

Summarize current evidence and limits for one bridge. `logged_gate` comes from the committed audit log and was not checked here. A successful inspection never authorizes rollout.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `crate` | string | yes | Folder of the generated crate (holds rust-anything.json). |
| `intervals` | string[] |  | Numeric domains, each FUNCTION:INDEX:LOWER:UPPER with zero-based input index. |

## Diagnose the next migration step

Tool `next` · CLI `rust-anything next`

Diagnose one next step without executing it. At a repository root it picks the most urgent unfinished port. `settles` says whether `argv` changes the answer; no `argv` means a person decides. Honor review_required and inspect argv before use.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `crate` | string | yes | Repository root or generated bridge. |
| `intervals` | string[] |  | Numeric domains, each FUNCTION:INDEX:LOWER:UPPER with zero-based input index. |

## Test mutations in private builds

Tool `mutate` · CLI `rust-anything mutate`

Rebuild and replay deliberate changes to a trusted JS/TS N-API bridge in private copies. Runs local code. Review the source first.

Builds and runs trusted local JS/TS N-API code.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `crate` | string | yes | Folder of the generated crate (holds rust-anything.json). |
| `limit` | integer |  |  |

## Summarize the recording

Tool `cases` · CLI `rust-anything cases`

What a recording holds, per function or class: cases, how many threw and the errors thrown most, where the cases came from (`sources`: generated, inputs, tests, fuzz, shadow), warnings for a function that mostly throws, and with `stats` the kinds of value each argument took (string, integer, float, boolean, null, array, object, or a marker such as `$utf16`, `$bigint`, `$date`), the items of array arguments, the kinds of result, the error classes and where markers appear. Read-only; use it instead of scripting over cases.jsonl. With `minimize`, lists the cases that add nothing new (exact duplicates, and generated cases whose argument shapes and outcome another case has) without changing anything; `rust-anything cases --minimize --write` drops them.

Read-only.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `crate` | string | yes | Folder of the generated crate (holds rust-anything.json). |
| `stats` | boolean |  | Also count, per function, the kinds of each argument, the items of array arguments, the kinds of the results, the error classes and where codec markers appear. |
| `minimize` | boolean |  | List the cases a minimized recording would drop, and why. Writes nothing. |

## Port rules

Tool `rules` · CLI `rust-anything rules`

Show the port rules every agent prompt includes (rust/RULES.md, committed with the port), or add one: behavior the port must keep exactly, learned from a correction. Read them before porting; when the user corrects how the port behaves, add the correction as a rule so every later unit and agent keeps it. An exact duplicate is skipped.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `root` | string | yes | Repository root, or a crate folder made by `bridge`. |
| `add` | string[] |  | Rules to append. |

## Lay out packages

Tool `package` · CLI `rust-anything package`

Lay out installable packages for a gated port; writes files only, never builds other platforms or publishes. PyO3: a maturin project (abi3 wheel importable under the original module's name). CLI front door (`rust/app` of a Node CLI): a main npm package whose command runs `<name>-<platform>`'s front door binary, with the original pinned to its exact version as a dependency for every case the port hands back. napi: a main npm package whose loader picks `<name>-<platform>` from optionalDependencies and falls back to the original JS, one package per platform (this machine's binary copied in when built). wasm: one npm package with the built pkg/. PyO3 and napi also get a GitHub Actions workflow building macOS (arm64, x86_64), Linux (x86_64, aarch64) and Windows.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `crate` | string | yes | Folder of the generated crate (holds rust-anything.json). |
| `name` | string |  | Package name on npm or PyPI; defaults to the crate name. |
| `version` | string |  | Package version; defaults to the original package's. |
| `out` | string |  | Output folder; defaults to `<crate>/package`. |
| `fallback` | string |  | napi: module to load where no binary fits; defaults to the original file when it is plain JS that imports nothing. |
| `bin` | string[] |  | CLI front door: the commands the package installs; defaults to the package name without its scope. |
| `original` | string |  | CLI front door: the original npm package it falls back to, as `<name>@<version>`; defaults to the one in the repository's node_modules. |
| `dry_run` | boolean |  | List the files, write nothing. |

## Check definition of done

Tool `gate` · CLI `rust-anything gate`

Definition of done: fmt, clippy -D warnings, cargo test, unsafe with SAFETY comments only (with Anneal installed and anneal/request.json in the crate, an `anneal` line says what it proved: a warning unless gate-settings.json sets "anneal": "require"), no unimplemented functions, build, API present, recorded behavior matches, up to 8 recorded calls per function replayed with a changed answer are each reported as different (`canary`: a port that matches one returns what the replay expects instead of computing it; skipped when no function returns plain text, a number or a boolean), held-out inputs (fresh ones from a new seed, ones around the constants in the source and the port, recorded ones with one change, and each TS/JS or Python class explored again with values drawn from the seed) match the original (TypeScript/JavaScript napi and Python PyO3 ports; other languages skip the check with a note, and `held_out_cases: 0` turns it off), no recorded values hard-coded in the port, the port neither runs the original, starts any other program nor reads the recording, no tests or assertions removed since the last passing gate, and a recording that is the one `record` wrote (fingerprint present, original unchanged, no case edited, removed, dropped or missing for an export). `comparison` and `notes` say what the verdict leaned on (float tolerance, key order, known differences, known failures, accept_* flags, escape-hatch comments). Warnings that do not fail the gate name what no comparison covers: `error cases` an error path no recorded call reached, `side effects` a direct call that changes a file, uses the network or starts a program (TypeScript, JavaScript and Python, direct calls only). A recorded result that is itself a function fails `function results`. `progress` counts passing, known-failing (listed in known-failures.txt) and failing cases; a listed case that no longer fails fails the gate with the line to delete. A failed gate sets isError and `verdict: "fail"`. `say` is the answer in words, to pass on to the user as it is; `claims` holds its parts, each with an `outcome` and an evidence `level` (`tested` is the most a replay gives, `unknown` means it did not run). On a port translated by hand (no rust-anything.json; `crate` is `rust/` or the repository above it, with recorded cases in rust/app-cases) it runs fmt, clippy, cargo test, unsafe, stubs and tests, `app replay` of every recorded case against the port's build (`build`), and `obligations --check` when the repository keeps obligations under rust/.

Runs the original's code or commands.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `crate` | string | yes | Folder of the generated crate (holds rust-anything.json). |
| `node_args` | string[] |  | Extra arguments for node, e.g. ["--import=tsx"]. |
| `accept_known_diffs` | integer |  | Number of entries added to known-diffs.jsonl since the last passing gate, or, when the entries accept more than a tenth of the cases, the number of cases they accept. Without it, those fail the gate. Only the user decides this: refused unless they started the server with `--allow-loosening`. |
| `accept_smaller_recording` | boolean |  | The recording has fewer cases than at the last passing gate, and that is meant. Only the user decides this: refused unless they started the server with `--allow-loosening`. |
| `accept_dropped` | integer |  | record could not record this many generated cases and you have looked at them. Only the user decides this: refused unless they started the server with `--allow-loosening`. |
| `held_out_cases` | integer |  | Fresh inputs per function (and up to as many around constants, and as many perturbed recorded ones) the held-out check runs after behavior passes (default 50); 0 turns it off. |
| `held_out_seed` | integer |  | Draw the held-out inputs from this seed to replay a failing run (the failure prints it); the clock otherwise, on every run. |
| `accept_known_failures` | integer |  | Number of entries added to known-failures.txt since the last passing gate. Without it, those fail the gate: a case that starts failing is a regression. Only the user decides this: refused unless they started the server with `--allow-loosening`. |
| `accept_missing_baseline` | string |  | The tests baseline (.rust-anything/tests.json) is gone although the last gate here passed, for this reason, which goes into the verdict and the audit log. Only the user decides this: refused unless they started the server with `--allow-loosening`. |
| `build` | string |  | A port translated by hand (no rust-anything.json, recorded cases in rust/app-cases): the command line that runs its build, replayed against the cases as `app replay --build` does. Defaults to the build of the last full `app replay --build` that passed. |
| `history` | boolean |  | Return the passing, known-failing and failing counts of the last gate runs (.rust-anything/progress.jsonl) instead of running the gate. |

## Check that diff and gate catch planted bugs

Tool `selftest` · CLI `rust-anything selftest`

Check the checking: bridge and record a tiny built-in original in a scratch folder (TS/JS and Python, each when node or python is on PATH; other languages are listed as `not_run`), then plant deliberately wrong ports and tamper with the recording, and require `diff` or `gate` to refuse each one: a no-op port, an always-throws port, the wrong error type, a hard-coded table of the recorded results (also with every line marked `// recorded-literal:`), a port that exits the process, shells out to the original, includes cases.jsonl or prints extra output, a port that looks for the answers in the replay's arguments, writes its own result or is put in place with an old file date, a port that differs only outside the recording, a port without an error the original throws on one rare input, deleted recorded-from.json or cases (also under a `legacy_recording` mark), added known-diffs entries and a raised float tolerance; one correct port must pass. Returns one row per planted bug (`caught`, `not-caught`, `known-gap`, `passed`, `failed` or `unexpected`, with the check that refused it) and `passed`; a documented known gap is reported but only fails the run with `strict`. Takes minutes: it builds real ports.

Runs the original's code or commands.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `lang` | string[] |  | Languages to test (`ts`, `python`); every supported one whose toolchain is on PATH when omitted. |
| `keep` | boolean |  | Leave the scratch folder in place and return where it is. |
| `strict` | boolean |  | Fail on a documented known gap too, not only on a bug that should have been caught. |
| `only` | string[] |  | Run only the planted bugs with these ids (`hard-coded-table`, `delete-cases`, ...); all of them when omitted. |

## Record whole app

Tool `app_record` · CLI `rust-anything app record`

Record a whole CLI or server's behavior (with optional HTTP, SMTP and database effects): run the original on its own documented examples, an inputs file and semantic traps (non-ASCII and emoji, negative division, overflow, float extremes, map order), in two passes more than a second apart. What differs between runs is reported by kind in `noise`: values (now [..] wildcards), order (lines compared in any order) and lines (a ... that matches anything): show every one to the user. Cases are trycmd files in `<repo>/rust/app-cases/` for CLIs (argv, stdin, env, files in; stdout, stderr, exit code, files out) or HTTP cases in `<repo>/rust/app-cases/http/`, with recorded effects alongside. For a CLI recorded without `fresh`, `fresh_missing` names repository files that errors point at and the `fresh` values to record again with, and `failed_examples` names documented examples that failed: check both before porting. `personal_data` appears when the supplied inputs hold what looks like an email address, card number, private key or access key (kinds and counts, never values): tell the user. Its absence proves nothing.

Runs the original's code or commands.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `repo` | string | yes | Repository root. |
| `run` | string[] |  | Command that runs the original, paths relative to repo: ["python3", "cli.py"]. Optional after the first record. |
| `inputs` | string |  | JSONL of extra cases: {"name", "args": [...], "stdin", "env": {...}, "files": {path: text}, "remove": [paths]}; `remove` deletes paths from the `fresh` copy before the case runs. |
| `normalize` | string[] |  | Normalizers: timestamps, uuids, key-order (or json), or name=regex. |
| `stderr` | string |  | CLIs: status-only lets a case that fails with the original's exit code pass when its standard error is there (or empty) as the original's is, in any wording. Saved; exact by default. It loosens the verdict: ask the user first. |
| `error_bodies` | string |  | Servers: status-only lets an answer with the original's status, 400 or above, pass when its body is there (or empty) as the original's is, in any wording. Saved; exact by default. It loosens the verdict: ask the user first. |
| `name` | string |  | Name the app is invoked by in its docs. |
| `timeout` | integer |  | Seconds before a run is killed. Saved with the cases and used by replay; a later record keeps the saved one (30 seconds unless it was changed). |
| `traps` | boolean |  | Add semantic-trap cases (default true). |
| `http` | boolean |  | The app is a server: `run` starts it (it takes its port from PORT or {port}); cases are requests from curl lines in its docs, `inputs` ({"name", "method", "path", "headers", "body" \| "body_base64" \| "body_file"}) and traps. Inputs may include flow settings (expect_status, capture, response_refs) to use response IDs in later path segments. Pass `false` to drop a saved server recording and record as a CLI again. |
| `port` | integer |  | A port the server always listens on (implies http); 0 removes a saved fixed port. |
| `effects` | string[] |  | Record what leaves the process: "http" (a local sink set as HTTP_PROXY, http_proxy and RUST_ANYTHING_HTTP_SINK), "smtp" (a local mail server, SMTP_HOST and SMTP_PORT, recording decoded headers and MIME parts) and "smtp-raw" (raw MIME DATA). Each case stores what reached them, in order, and replay compares it. |
| `effect_env` | string[] |  | Point the app's own settings at a sink: VAR=http-url, VAR=smtp-host, VAR=smtp-port or VAR=smtp-url. |
| `effect_response` | string[] |  | Canned responses for the HTTP effect sink: "METHOD /path=STATUS [BODY\|@FILE]" (e.g. "POST /v1/charges=201 @fixtures/charge.json", "POST /hooks/*=500"). Matched in order with `*` wildcards, falling back to `200 {}`. Enables the outbound HTTP effect (`effects: ["http"]`, not server mode); saved for replay. |
| `db_reset` | string |  | Shell command that resets the database before each case (each start for servers), run in the folder the case runs in; a script it names by a relative path with a script extension (.py, .sh, .js, .ts, .rb, .php, .pl, .ps1, .bat, .cmd, .sql and similar) is the repository's, while other relative paths, extensionless scripts included, are the case folder's. Cases then run one at a time. |
| `db_dump` | string |  | Shell command that prints the database's state (e.g. `sqlite3 app.db .dump`), run after each case or request in the folder the case runs in, and recorded with the effects. While `dumped` files are saved, only the user may change it. |
| `dumped` | string[] |  | CLIs: SQLite files the cases write (`data/app.db`, relative to the folder the case runs in), compared by what `db_dump` prints instead of byte for byte, since another SQLite version writes another header for the same rows. Needs `db_dump`; refused when it does not show what the cases changed in the file. `dumped` in the result lists the files, and in `dump_unchanged` the cases whose write the dump did not show. Saved. Pass `[]` to compare the bytes again. Only the user decides this: refused unless they started the server with `--allow-loosening`. |
| `args` | string[] |  | Servers: arguments every start gets after its command, the original's and every build's (["db.json"]). Non-empty implies http; saved. Pass `[]` to clear saved args. |
| `fresh` | string[] |  | Repository files or folders the app reads or writes (a project tree, a database file), snapshotted and copied into a fresh working directory before every case (CLIs) or start (servers); a CLI's removed files are compared too. Saved. Pass `[]` to clear saved paths. |
| `pace` | integer |  | Servers: milliseconds to wait after each response, for work the server does after answering (a file watcher). Implies http; saved and used by replay; 0 removes it. |
| `ready_timeout` | integer |  | Servers: seconds to wait for the port before giving up (default 60). Implies http; saved with the cases and used by replay and the front door; 0 restores the default. |
| `ready` | string |  | Servers: a request that says the app is ready once it answers 2xx, e.g. "GET /health", for a framework that opens its port before its routes work. Implies http; saved with the cases and used by replay and the front door. |
| `float_tolerance` | number |  | Numeric output: numbers match when they differ by at most this times the larger magnitude (absolute below 1), e.g. 1e-9. Saved with the cases; 0 removes it. Above 1e-6 needs allow_large_tolerance: it forgives differences that are not rounding. |
| `allow_large_tolerance` | boolean |  | Allow a float_tolerance above 1e-6. |
| `float_file` | string[] |  | Written files of raw floats, compared value by value within float_tolerance: `PATH=f32le` or `PATH=f64le`. Saved with the cases. |
| `sandbox` | boolean |  | Run the original with no network, the repository read-only and a CPU limit and, on Linux only, a memory limit: bubblewrap on Linux, sandbox-exec on macOS. Fails when the tool is missing rather than recording unsandboxed. On macOS loopback stays open for http and effects; on Linux they do not combine with it. |

## Replay app cases

Tool `app_replay` · CLI `rust-anything app replay`

Replay `<repo>/rust/app-cases/` against a build (the original, the front door, the final Rust binary): passed/total, selection for filtered runs, and a diff per failure (rust/app-cases/replay-report.md). A null fallback means the rate is unknown. Check partial_fallback for incomplete logs. Library fallback counts exports.

Runs the original's code or commands.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `repo` | string | yes | Repository root. |
| `build` | string |  | Command line of the build to test; the original when omitted. |
| `port` | integer |  | Servers: the port the build always listens on; otherwise it gets a free one through PORT and {port}. |
| `timeout` | integer |  | Seconds before a run is killed (default: the one saved by `app record`, 30 seconds unless it was changed). |
| `case` | string |  | Replay this case by name (a library: only this unit). HTTP flow cases also execute and check all earlier cases to restore their state. |
| `redact` | boolean |  | Write the report and return mismatches as shapes only (no outputs, arguments or request paths). |

## Scaffold Rust front door

Tool `app_front_door` · CLI `rust-anything app front-door`

Scaffold `<repo>/rust/app`, the Rust entry point for a CLI, server or library (wiring recorded effects too): for a CLI, a clap parser for the recorded commands and flags, every command running the original with the same argv, stdin and env (each fallback counted); for a server, an axum app that starts the original on a port of its own and proxies every route no unit answers; for a library, a Rust crate re-exporting each wired unit's port. Builds it and replays the cases: 100% passed at 100% fallback. A CLI or server needs app_record first; a library does not. Never overwrites rust/app.

Runs the original's code or commands.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `repo` | string | yes | Repository root. |
| `check` | boolean |  | Build and replay (default true). |
| `library` | boolean |  | Treat the repository as a library even if it has a main: the front door is a Rust crate with the public API, re-exporting each wired unit's port. Found by default when there is no main and no server. |
| `commands` | string[] |  | Explicit CLI subcommands (skips command inference from recorded cases). |

## Wire unit into app

Tool `app_wire` · CLI `rust-anything app wire`

After a unit passes gate, hand its commands to its port.rs: adds the unit crate to rust/app as a library, writes a glue stub (`src/units/<unit>.rs`, yours to write: parse args, call `<crate>::port`, print what the original prints), regenerates the routing with a kill switch `RUST_ANYTHING_UNIT_<NAME>=original`, then builds and replays. Run it again after writing the glue: 100% passed and a lower fallback rate.

Runs the original's code or commands.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `repo` | string | yes | Repository root. |
| `unit` | string | yes | Unit crate folder, its name under rust/, or the unit id it was bridged from. |
| `commands` | string[] |  | Commands the unit answers; kept from the last wire when omitted. |
| `routes` | string[] |  | Servers: routes the unit answers, axum syntax: "GET /users/{id}", "/path" for any method, "*" for everything else; kept from the last wire when omitted. |
| `skip_gate` | boolean |  | Do not run gate on the unit first. |
| `check` | boolean |  | Build and replay (default true). |

## Read a kept result

Tool `result` · CLI `rust-anything result`

Read a part of a complete result that was too large to give whole. A tool whose answer is over the delivery budget (`analyze`, `obligations`, `obligations_check`) gives its summary view and `delivery.result_id`; this tool reads the complete result it kept (for 7 days, in the user cache): `pointer` selects a part by JSON pointer (every item of a summary list has its own `at`), `match` keeps the items of a list whose fields have the given values, `offset` and `limit` page the list (`next_offset` is null on the last page). A list gives the items that fit the budget, each with its `at`; an object too large to give gives the outline of its keys. Read-only.

Read-only.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `id` | string | yes | The 64 hexadecimal digits of `delivery.result_id`. |
| `pointer` | string |  | JSON pointer (RFC 6901) into the result, such as `/units/12` or `/obligations`; empty or omitted for the whole result. |
| `match` | object |  | Keep the items of the selected list whose fields equal these values, such as `{"family": "flag"}`. |
| `offset` | integer |  | The first item of the list to give (after `match`); the previous answer's `next_offset`. |
| `limit` | integer |  | At most this many items, fewer when the budget is reached first. |

## List what the original offers

Tool `obligations` · CLI `rust-anything obligations`

List what the original offers, read from its source: exports, commands, flags, routes, environment variables and the places where it fails on purpose (schema rust-anything/obligations@1); with `evidence`, the recorded cases linked to each obligation and the ones no case exercises, each with a candidate input (rust-anything/evidence@1). Read-only: nothing is written and nothing runs. Do not conclude that the original is listed in full: only exports can be `complete`; commands, flags, routes and environment variables are what the detectors recognised, and only a person can attest them. Do not conclude that a listed obligation is ported, or that one with a case is right: the list says what to exercise, not that it was. Waiving, attesting and binding cases to an obligation by hand (rust/obligations-bindings.toml) are decisions for the user, never yours.

Read-only.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `repo` | string | yes | Repository root. |
| `lang` | string |  | Source language; detected from the repository when omitted. |
| `package` | string[] |  | List only what these packages offer (name or folder). Without `package` or `include`, the ledger covers what `analyze` plans: the published code, leaving out packages marked private, files no published entry imports, demo, docs and example folders and tool configs. rust/obligations-source.toml holds the same scope (`package`, `include`, `exclude`) for obligations_check and app_lift; these replace it for this call. |
| `include` | string[] |  | List only what files matching these gitignore-style patterns offer. `**` lists everything. |
| `exclude` | string[] |  | Leave out files matching these gitignore-style patterns. |
| `evidence` | boolean |  | Return the evidence (rust-anything/evidence@1) instead of the ledger. |
| `detail` | string |  | How much to give. `auto` (the default): the complete result when its JSON fits the delivery budget (32,768 bytes, about 11,000 tokens; RUST_ANYTHING_RESULT_BUDGET_BYTES sets it), otherwise its summary view with `delivery` facts, the complete result being kept for the `result` tool. `summary`: the summary view whatever the size. `complete`: everything in one answer whatever the size. |

## Check what blocks the lift

Tool `obligations_check` · CLI `rust-anything obligations`

Say what blocks app_lift in a repository: obligations no recorded case exercises, families that are not complete and that nobody attested, expected-output files with a `...` line, and fallbacks no case or registry entry explains. Returns the standing (rust-anything/standing@1) plus `clear`, `lift_blockers` (one sentence per group, with the command that unblocks it) and `closed_by_binding`: the obligations a person closed by hand in rust/obligations-bindings.toml, with no ADR and whatever case they named (report them next to `waived` and `attested`). An open registry is the normal answer, not an error; a decisions or bindings file that cannot be read is an error, and so is a folder with no source of a supported language, nothing listed and nothing recorded (no case, no stored fallback and no bindings file). Read-only. `clear: true` means no listed blocker is left, not that the original was listed in full (an attestation is a person's word) nor that the port is right. Waiving an obligation, attesting a family and binding cases to an obligation by hand are decisions for a person, so there is no tool for them: ask the user, and never run `rust-anything obligations waive` or `attest`, or write a binding, on your own to make this clear.

Read-only.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `repo` | string | yes | Repository root. |
| `detail` | string |  | How much to give. `auto` (the default): the complete result when its JSON fits the delivery budget (32,768 bytes, about 11,000 tokens; RUST_ANYTHING_RESULT_BUDGET_BYTES sets it), otherwise its summary view with `delivery` facts, the complete result being kept for the `result` tool. `summary`: the summary view whatever the size. `complete`: everything in one answer whatever the size. |

## Sort the front door's fallbacks

Tool `obligations_fallbacks` · CLI `rust-anything obligations fallbacks`

Read the fallback journals a generated front door wrote (set RUST_ANYTHING_FALLBACK_JOURNAL to a file when running it) and sort each distinct command line or request: refused by the original, already recorded, explained by the registry, or outside the registry (rust-anything/fallbacks@1). With `write`, the entries outside the registry are stored in rust/obligations-fallbacks.jsonl, where app_lift stops on them until a case is recorded; that file holds command lines as typed, so the user should review it before committing. With `inputs`, a new file of app_record `inputs` lines is created (never overwritten), wherever the caller names it, outside the repository included, as the CLI does. Without `write` and `inputs` the tool only reads. A journal with a bad line is refused whole. Do not conclude from an empty report that nothing is missing: a journal holds only what the runs it came from did, and a stdin or a body is never in it.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `repo` | string | yes | Repository root. |
| `journals` | string[] | yes | Journal files (JSON lines), as the CLI takes them: absolute, or relative to the server's working directory. |
| `write` | boolean |  | Store the entries outside the registry in rust/obligations-fallbacks.jsonl. |
| `inputs` | string |  | File to create with the `app_record` inputs lines for the entries outside the registry and the ones a case would cover: absolute, or relative to the server's working directory; the folder must exist and the file must not. |

## Lift to pure Rust app

Tool `app_lift` · CLI `rust-anything app lift`

Make rust/app a pure Rust app. Refuses (and lists the blockers it found) unless replay passes with fallback rate 0, every unit passes gate and the obligations are settled: a refusal that includes the obligations is an error with code `obligations_open`, and `obligations_check` says what to do about each one. A failure before the checks (no front door, crate not found, a gate error) is a plain `failed` error that says nothing of the obligations: call `obligations_check` to see them. Then, on a copy first: removes the fallback and kill switches, turns each unit into a plain library (no cdylib, bindings or generated wrappers), adds a trycmd test running rust/app-cases on cargo test, checks fmt/clippy/tests, DECISIONS.md targets and assets, and replays the pure binary. Never touches the original.

May overwrite files, runs the original's code or commands.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `repo` | string | yes | Repository root. |

## Check app drift

Tool `app_drift` · CLI `rust-anything app drift`

Check that the recording still describes the original and the port still matches: replays the original against rust/app-cases (cases it no longer matches changed upstream, listed in `changed`; cases whose recording was edited, skipped or removed are listed apart in `recording`), lists examples in its docs that no case records (`new`), and replays the build (`failing`, each with a verdict: "original changed, port still old" or "port regression"). Writes rust/app-cases/drift-report.md and leaves replay-report.md as it was. For CLIs and servers; for one unit, `drift` asks the original its recorded inputs again, and `map` lists every port whose source changed (`changed_upstream`).

Runs the original's code or commands.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `repo` | string | yes | Repository root. |
| `build` | string |  | Build to check; defaults to rust/app, built with cargo, when it exists. |
| `timeout` | integer |  | Seconds before a run is killed (default: the one saved by `app record`, 30 seconds unless it was changed). |

## Start a new app

Tool `new` · CLI `rust-anything new`

Start a new app in Rust, spec first: makes a binary crate in an empty or missing folder with spec/SPEC.md (what it does, out of scope, open questions), spec/RULES.md, spec/cases/ (trycmd cases: <name>.toml with args, stdin and exit code, <name>.stdout and <name>.stderr beside it; `hello` is an example to replace) and a main that fails every case until the app is written. Write SPEC.md and the cases with the user, then ask the user to approve them in a terminal with `rust-anything spec approve <dir>`: there is no tool for that step.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `dir` | string | yes | Folder for the app: empty or not there yet. |
| `name` | string |  | Package and binary name; defaults to the folder's name. |

## Check app against spec

Tool `spec_check` · CLI `rust-anything spec check`

The verdict for an app made by `new`: builds it, runs every case in spec/cases against the binary, runs fmt, clippy -D warnings, cargo test, the unsafe audit and a todo!/unimplemented! scan, and says whether it is done (`done`): every case approved by the user and passing, none changed or removed since its approval, no open question (`- [ ]`) in spec/SPEC.md. Otherwise `next` names the step. A failing approved case means the code is wrong: never edit an approved case to make it pass. `trend.stalled` means the last changes to src/ gained nothing: stop and ask the user.

Runs cargo and the built app against spec cases.

| Parameter | Type | Required | Description |
| --- | --- | --- | --- |
| `dir` | string | yes | The app's folder. |
| `case` | string |  | Run only this case. |
