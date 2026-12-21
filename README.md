<p align="center">
  <a href="https://rustanything.ai/">
    <img src="docs/assets/logo.png" width="140" height="140" alt="The Rust Anything crab">
  </a>
</p>

<h1 align="center">Rust Anything</h1>

<p align="center"><b>Check a Rust port against the program it replaces.</b></p>

<p align="center">
<a href="https://crates.io/crates/rust-anything"><img src="https://img.shields.io/crates/v/rust-anything?style=flat&colorA=111111&colorB=b34a1a&label=crates.io" alt="crates.io version"></a>
<a href="https://www.npmjs.com/package/rust-anything"><img src="https://img.shields.io/npm/v/rust-anything?style=flat&colorA=111111&colorB=b34a1a&label=npm" alt="npm version"></a>
<a href="https://github.com/erkamyaman/rust-anything/stargazers"><img src="https://img.shields.io/github/stars/erkamyaman/rust-anything?style=flat&colorA=111111&colorB=b34a1a&label=stars" alt="GitHub stars"></a>
<a href="#license"><img src="https://img.shields.io/badge/license-MIT-111111?style=flat&colorA=111111&colorB=b34a1a" alt="MIT license"></a>
</p>

Rust Anything records what a program does, replays the same inputs against Rust and shows you where the two differ. Run it locally with or without a coding agent. No account or telemetry.

<table>
<tr>
<td width="33%" valign="top">
<img src="docs/assets/mark.svg" width="44" height="44" alt=""><br>
<b>Rust Anything</b><br>
The free, open source CLI. Record the original, replay it against Rust, gate the result.<br>
<a href="#install">Install</a>
</td>
<td width="33%" valign="top">
<img src="docs/assets/pro-mark.svg" width="44" height="44" alt=""><br>
<b>Rust Anything Pro</b><br>
Is Rust worth it? A realistic speedup range and the token cost of each plan, plus 52 migration skills.<br>
<a href="https://rustanything.ai/pro">See Pro</a>
</td>
<td width="33%" valign="top">
<a href="https://github.com/erkamyaman/rustify"><img src="https://raw.githubusercontent.com/erkamyaman/rustify/main/assets/rustify.png" width="44" height="44" alt=""></a><br>
<b>Rustify</b><br>
The Mac app. Assess a project, then port a function, CLI or HTTP server.<br>
<a href="https://github.com/erkamyaman/rustify/releases/latest">Download for Mac</a>
</td>
</tr>
</table>

[Install](#install) · [Is Rust worth it?](#is-rust-worth-it) · [Try it](#try-it) · [Results](#results) · [Languages](#languages) · [Commands](#commands) · [Privacy](#security-and-privacy) · [Docs](https://rustanything.ai/) · [Translations](docs/translations.md)

## Install

With Cargo installed, run these commands one at a time in a project you trust.

```sh
cargo install rust-anything
rust-anything doctor
rust-anything analyze .
```

`doctor` checks your tools. If it reports only missing agent setup, you can still run `analyze` and try the example below. `analyze` [orders candidates by runtime dependency](docs/how-it-works.md#reading-a-recommendation) and flags risks without using a model or changing your code.

[npm, Homebrew, Scoop, Debian and Nix](docs/install.md) · [Connect your coding agent](docs/install.md#agents) · [Documentation](https://rustanything.ai/) · [Agent reference](https://rustanything.ai/llms.txt)

## Is Rust worth it?

Before porting anything, measure one real run. `worth-it` profiles it and answers from the ceiling: the most the whole run could speed up if a function took no time at all.

```sh
rust-anything worth-it . -- python3 bench.py
```

```text
# Is Rust worth it? Worth a closer look

Porting levenshtein (text.py:1) alone could make the whole run up to 9.34x faster,
at or above the 1.30x target. That is a ceiling: a real port lands below it.

- Best single function: levenshtein (text.py:1), 89% of the run including the calls
  it makes, ceiling 9.34x
- Rough agent cost per function: 0.3M to 3.9M tokens (middle 1.1M); 21 of 32
  recorded ports passed
```

When even porting all of the project's own code could not reach the target, it says **keep the original** instead. The token cost is pooled from 32 agent ports we recorded. [How the answer is worked out](https://rustanything.ai/docs/concepts/worth-it)

[Compare a sample free and Pro assessment](https://rustanything.ai/pro#sample-answer). [Pro](https://rustanything.ai/pro#worth-it) turns the same measurement into a realistic speedup range and the token cost and pass rate of each plan, from recorded ports. Only refs, numbers and public package names are sent; function and file names stay on your computer. [Rustify](https://github.com/erkamyaman/rustify) does both from its Assess page.

Guides: [Python](https://rustanything.ai/docs/migrate/python-to-rust) · [TypeScript](https://rustanything.ai/docs/migrate/typescript-to-rust) · [Go](https://rustanything.ai/docs/migrate/go-to-rust) · [Rewrite step by step](https://rustanything.ai/docs/migrate/incremental-rewrite) · [Cost and speedup](https://rustanything.ai/docs/migrate/cost-and-speedup) · [Compared with PyO3, napi-rs, Hurl and others](https://rustanything.ai/docs/compare/overview)

## Try it

### Can a port get away with memorizing the answers?

With Node.js 22.6+, Rust, Cargo, rustfmt and Clippy, run this built-in experiment. It creates a temporary project.

```sh
rust-anything selftest --lang ts --only hard-coded-table --only good-port
```

In our v6.1.0 run, the first port copied **35 recorded values** into its source. The gate caught it. The correct port passed. [Inspect the test](tests/selftest.rs).

### Catch a mistake in your own port

A TypeScript function checks whether a string contains `@`. The first Rust port uses `starts_with`. It compiles and correctly rejects `"plain"`, but misses `"a@b"`.

```text
comparison: exact
1/2 cases match
- hasAt("a@b"): expected {"ok":true}, got {"ok":false}
  at return $ (value): expected true, got false
  from inputs (inputs.jsonl:1)
```

Change one line and replay the **same recording**.

```diff
-    Ok(text.starts_with('@'))
+    Ok(text.contains('@'))
```

```text
2/2 cases match
pass  held-out    50 fresh and 50 perturbed inputs match the original
Gate passed.
```

[Run the example from scratch](docs/examples/first-port.md) without an agent. The excerpts above show the two recorded calls and the 100 additional comparisons from one gate run.

**What a pass means.** `diff` compares the port with the recording under the selected rules. A passing `gate` means the port cleared the configured checks for behavior, build quality and tests. Where supported, `gate` also tries new inputs. Check the report for [accepted differences, known failures and skipped inputs](docs/how-it-works.md#what-loosens-a-verdict). When it passes, its first line names what these tests did not show, such as an error path no recorded call reached. Untested inputs can still behave differently.

[Check what the recording missed](docs/verification-confidence.md) with `rust-anything coverage rust/check-rs`. Run `rust-anything confidence rust/check-rs` to review the evidence.

For your own project, `rust-anything setup` connects your agent. If you benchmark with `node bench.mjs`, for example, `rust-anything go -- node bench.mjs` profiles that workload and prepares a porting task. Add `--agent codex` before `--` to [run the full workflow](docs/how-it-works.md#the-loop), which can switch callers to Rust on supported projects.

## Where should I start?

| Your question | First step |
| --- | --- |
| Is Rust worth it for my project? | Run `rust-anything worth-it . -- <your workload>`. It measures one real run and says when to keep the original. |
| Which module should I move first? | [Read the migration plan](docs/how-it-works.md#reading-a-recommendation) from `rust-anything analyze .`. |
| Can I start before writing Rust? | [Capture local HTTP traffic](#whole-apps). Save full requests and responses only with synthetic data. |
| Both servers returned 200. Did the response change? | [See a changed title fail replay](https://rustanything.ai/verify#replay), then [run the same check](demo/real-world/json-server-rs/README.md#check-the-verifier). |
| How much still runs on the original? | [Compare matches with fallbacks](#results) before removing it. |
| Will Rust speed up a tight loop? | [Measure the cost of crossing the language boundary](docs/examples/three-rs/README.md#at-what-size-did-batching-pay-off). |

## Why

The two calls above exercised every line of the TypeScript function. Replace `"a@b"` with `"@ab"` and the wrong port passes both cases with the same line coverage. The hard part of a migration is deciding **which behavior must stay the same** and choosing inputs that will catch a change.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/how-it-works-dark.svg">
    <img src="docs/assets/how-it-works-light.svg" width="880" alt="Analyze the project, record the original, port a unit and check the result">
  </picture>
</p>

## Results

A Rust front door can send a request back to the original program. That request can still match the recording. **Rust only** counts runs completed without that fallback.

| Project | Recorded matches | Rust only | Fallback to original |
| --- | ---: | ---: | ---: |
| [Prettier](docs/real-world.md#prettier) | 17,224 / 17,224 | 15,861 (92.1%) | 1,363 (7.9%) |
| [ESLint](docs/real-world.md#eslint) | 10,585 / 10,585 | 10,204 (96.4%) | 381 (3.6%) |
| [json-server](docs/real-world.md#json-server) | 514 / 514 | 514 (100%) | 0 (0%) |

Prettier produced byte-identical output. ESLint matched stdout, stderr and exit codes. The final json-server binary served all 514 recorded HTTP requests without Node.

A changed post title still returned 200, and replay flagged the body at line 4, column 17. [See the failed replay and the recovery](https://rustanything.ai/verify#replay).

**Speed depends on the workload.** The Prettier CLI took 0.20 s versus 3.63 s on 59 repository files (**18×**). Most of that gain came from avoiding Node startup. In a separate warmed-up benchmark over 2,360 files, the median speedup per file was about **7×**. With 50 connections, json-server served 115,000 versus 19,700 `GET /posts` requests per second in one run.

| Library | Matched / recorded | What the runs showed |
| --- | ---: | --- |
| [ffmpeg libavutil](docs/real-world.md#ffmpeg) | 225,980 / 226,447 | The remaining 467 calls had undefined C behavior. The driver skipped them and included them in its pass count. |
| [Fuse.js](docs/real-world.md#fusejs) | 3,414 / 3,414 | Fuzzy search over 50,000 strings was **32×** faster on all cores and 5.3× on one. |
| [vercel/ms](docs/real-world.md#vercelms) | 975 / 975 | Parsing a batch of 100,000 strings was **18×** faster on all cores, 3.4× including the initial transfer. |
| [Three-rs math](docs/case-studies.md#three-rs) by [Thomas O’Neill](https://github.com/oneilltomhq) | 4,812 / 4,812 | On one Apple M4, the custom Rust binding beat JS in 0/15 timing pairs at one curve per call, 2/15 at 20 and 14/15 at 50. [All 150 pairs](website/content/three-rs-sweeps.json) |
| [Maskito](docs/real-world.md#maskito) | 16,256 / 16,256 | Another 964 held-out inputs matched. A number mask was **7.6×** faster per call. A phone pattern (0.52×) and `parseDate` (0.72×) were slower than JavaScript. |

Use `bench` to measure the cost of crossing the language boundary. For small functions, batching calls can matter more than the speed of one call. [Full runs, commands and limitations](docs/real-world.md)

## How it works

For a single unit, `bridge` creates the Rust crate and its bindings. Run `record` against the original, implement `src/port.rs`, then run `build`, `diff` and `gate`. Use `bench` to check whether callers actually benefit. [See the commands in order](docs/how-it-works.md#the-loop).

<details>
<summary>Migration checklist</summary>

1. **Record the original first.** Start with integration tests, golden files or sanitized examples of real requests. Use `record --from-tests` where supported. Include failures and [observable side effects](docs/how-it-works.md#what-a-call-is-compared-on).
2. **Move one slice at a time.** Pick a module and its endpoints that you can roll back independently. Keep both versions running. Where supported, `shadow` compares calls while the original still answers.
3. **Make the interface explicit.** Use language bindings, a C ABI or a shared request and response schema. Use [`contract`](docs/how-it-works.md#check-one-boundary-in-two-jobs) to verify the original recording and replay the same cases through the built Rust bindings.
4. **Automate repeatable edits.** For recurring changes like renaming symbols, review a deterministic script once, test it on fixtures and replay its output in CI. [Project rules](docs/how-it-works.md#port-rules) guide agents. Tests enforce the behavior.
5. **Choose when to use AI.** Let a generator handle bindings. Ask an agent to draft unfamiliar code or suggest edge cases when that helps. You can write the port and run every check without a model.
6. **Review before rollout.** Have a person review generated code, unexplained differences and proposed exceptions. For a service, [test the rollback](docs/rollout.md#exercise-the-kill-switch-before-anything-moves), then use your proxy to send a small share of traffic to Rust and compare results.
7. **Set a retirement date.** Name the owner and agree on the evidence needed to delete the old path. Check real traffic, resolve remaining fallbacks and confirm the rollback plan before the cutover.

**Upgrading an existing port?** If the last gate stored only the number of `known-diffs.jsonl` entries, review those entries once. If you still accept them, rerun `gate` with the `--accept-known-diffs N` it prints. Replacing a reviewed exception now requires a new review even if the count stays the same.

</details>

### Whole apps

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/how-it-works-app-dark.svg">
    <img src="docs/assets/how-it-works-app-light.svg" width="880" alt="Record real requests, move units to Rust and check for remaining fallbacks before removing the original">
  </picture>
</p>

**Only have the original server?** [Capture local HTTP traffic](docs/whole-apps.md#capture-http-traffic-from-one-server) before writing Rust. This records timings, status codes and body sizes. Add `--save-cases` only for synthetic test data to save plaintext requests and responses for replay.

```sh
rust-anything app capture --upstream 127.0.0.1:3000 --listen 8080 --out trace-01
# After stopping capture, inspect the trace offline.
rust-anything app inspect trace-01 --status 404
```

For a CLI or server, `app record` captures real interactions. Include the side effects you care about, such as [webhooks, mail or database changes](docs/whole-apps.md#side-effects-email-webhooks-and-databases). `app front-door` lets Rust handle some requests and forward the rest. Use `app replay` to track both matches and fallbacks as you migrate each route.

Run `rust-anything obligations . --check` to find gaps and review any proposed waivers. Once replay passes with zero fallbacks and each unit passes its gate, `app lift` can produce a standalone Rust app. [Whole-app guide](docs/whole-apps.md) · [Rollout and rollback](docs/rollout.md) · [Limits of verification](docs/how-it-works.md#what-it-cant-catch)

## Case studies

- **[Three-rs](docs/case-studies.md#three-rs)**: a Rust port of Three.js whose lights moved twice as fast. Four CPU workloads replayed and matched; a planted shortcut passed 4,308 checks until 504 new inputs caught it.
- **[How Anthropic did it](docs/case-studies.md#how-anthropic-did-it)**: run the model once, replay its output to both versions. About 70% less CPU per request after moving the Messages API to Rust.
- **[How Shopify did it](docs/case-studies.md#how-shopify-did-it)**: the Storefront Renderer, Ruby to Rust in about 90 days with saved examples judging every change. Half the CPU and half the median response time.

## Languages

| Language | Status | Checked on |
| --- | --- | --- |
| TypeScript/JavaScript | Verified | ESLint, Prettier, json-server, Fuse.js, vercel/ms, Maskito |
| Python | Verified | CPython's `colorsys` (2,400/2,400 cases) |
| Go | Verified | Go's `path` (2,642/2,642) |
| Ruby | Verified | `shellwords` from Ruby 3.3 (1,617/1,617) |
| Java | Verified | JDK 21 behind a facade (4,492/4,492) |
| C | Verified | ffmpeg's libavutil, glibc |
| C# | Verified | Google.Protobuf (2,941/2,941) |
| PHP | Verified | PEAR `XML_Util` (1,838/1,838) |
| Kotlin | Tested | this repository's fixtures; Android on one TV, 279 of 291 cases matched, 12 not investigated |
| PowerShell | Tested | this repository's fixtures |
| Swift | Tested | this repository's fixtures |

**Verified** means ported end to end on real code someone else wrote; **Tested** means covered by this repository's tests on fixtures. Every run, with dates and how it was checked: [docs/STATUS.md](docs/STATUS.md).

## Commands

<details>
<summary>Show the command reference</summary>

| Command | What it does |
| --- | --- |
| `rust-anything go -- <workload>` | Profile a workload and prepare a port. Add `--agent` to run an agent through verification and benchmarking. |
| `rust-anything worth-it <repo> -- <workload>` | Is a port worth it? The measured ceiling, the best function to port and a rough token cost (`--target 1.5`) |
| `rust-anything projects <folder>` | List the projects in a folder: language, how many units look portable, and saved `worth-it` answers (`--results`). It only reads: no project code runs |
| `rust-anything analyze <repo>` | Ranked migration plan: units, readiness, risks, dependencies |
| `rust-anything profile <repo> -- <workload>` | What is hot under a real workload, and what to port or batch |
| `rust-anything bridge <repo> <unit>` | Rust crate with bindings for one unit, stubs in `src/port.rs` |
| `rust-anything record <crate>` | Record what the original returns, throws and prints (`--inputs`, `--from-tests`, `--pin-clock`) |
| `rust-anything explore <crate>` | Every state a class reaches, each by its shortest call sequence (`--dot` draws the graph) |
| `rust-anything diff <crate>` | Compare the port with the recording and show differences |
| `rust-anything bench <crate> --batch-sweep <function>` | For a generated JS/TS N-API batch, find the smallest tested size with a sustained win over JS. [Method and limits](https://rustanything.ai/docs/concepts/bench#find-a-batch-size) |
| `rust-anything bench <crate>` | Time the original and Rust on the recorded cases, bridge included; names the load average and Node version and warns when either is off |
| `rust-anything fuzz <crate>` | Fresh inputs through both sides: what the recording did not cover |
| `rust-anything gate <crate>` | Check the recording, behavior, build, tests and review decisions |
| `rust-anything selftest` | Plant wrong ports in a scratch folder and check that `diff` and `gate` refuse each |
| `rust-anything enable` / `disable <crate>` | Switch callers to Rust, or back |
| `rust-anything report <crate>` | `REPORT.md` and a card for a pull request |
| `rust-anything contract` | Check the [original recording and built bridge](docs/how-it-works.md#check-one-boundary-in-two-jobs) independently |
| `rust-anything app inspect` | Filter [offline HTTP traces](docs/whole-apps.md#inspect-a-capture-offline) by status, method and latency |
| `rust-anything app shadow-replay` | [Replay recorded dependency calls](docs/shadow-replay.md) in order and locate the first mismatch. |
| `rust-anything app client-check` | [Check client behavior](docs/shadow-replay.md#check-a-client-port) against seven offline test plans. |
| `rust-anything app shadow` | Compare [every Nth read request under one route](docs/whole-apps.md#shadow-live-traffic) while the original answers |
| `rust-anything app capture` | Trace one local server and optionally save HTTP cases for replay |
| `rust-anything app record` / `front-door` / `wire` / `replay` / `lift` / `drift` | Port a whole CLI or server |
| `rust-anything app handoff <repo> --build <binary>` | Check that the original and the port read each other's files, before a rollout and for a rollback (CLIs) |
| `rust-anything obligations <repo>` | What the original offers, and with `--check` what still blocks `app lift` |
| `rust-anything result <id>` | Read part of a result too large to give whole (`--detail summary` or `auto` keeps it), by JSON pointer, `--match` and pages |
| `rust-anything rules <repo> --add "<rule>"` | Behavior you corrected, kept by every later port |
| `rust-anything map <repo>` | Every unit, its crate, cases and last diff |
| `rust-anything drift <crate>` | Ask the original every recorded input again and show each answer that changed: old, new, and which one the port gives |
| `rust-anything cases <crate>` | Per function: cases, share that threw, top errors; `--stats` adds value kinds per argument and result; `--minimize` lists cases that add nothing new |
| `rust-anything log <repo>` | Every switch on or off, wire, lift and gate result, from `rust/audit.jsonl` |
| `rust-anything setup` / `doctor` / `mcp` | Install for agents, check runtimes, MCP server |

</details>

## Security and privacy

Recording runs the original's real code. Work on a copy, and point a server at a test database.
`record --sandbox` and `app record --sandbox` run it with no network, the repository read-only
and a CPU limit (sandbox-exec on macOS, bubblewrap on Linux; `doctor` checks for it). There is no
memory limit on macOS, and the Linux path has not been run yet (see [STATUS](docs/STATUS.md)).

rust-anything runs on your machine. The CLI, its local MCP server and the bundled skill send none of your code, recordings or results anywhere, collect no telemetry, and need no account. What reaches the network is what you or your agent run: Cargo, the package managers your original needs, and the RustSec database when `gate` runs `cargo deny` or `cargo audit`. Details: [Privacy](docs/privacy.md).

## Consulting

Moving a codebase to Rust? I offer consulting for Rust migrations: [hello@rustanything.ai](mailto:hello@rustanything.ai)

## Sponsors

<p align="center">
  Made in Türkiye 🇹🇷 by <a href="https://github.com/erkamyaman">erKam Yaman</a><br>
  X: <a href="https://x.com/RustAnything">@RustAnything</a> · <a href="https://x.com/erkamyaman_ng">@erkamyaman_ng</a><br>
  Rust Anything is free and open source. If it helps your work, sponsoring keeps it going.
</p>

<p align="center"><sub>Your safety comes first: sponsors get a logo and a link here, and a shout-out on social media. No paid recommendations and no setup guides for third-party AI API resellers, so nothing here steers your code, keys or data somewhere you didn't choose.</sub></p>

<p align="center"><sub><b>There is no Rust Anything coin or token.</b> Anyone offering or selling one is not affiliated with this project or with me, so don't trust anything shady or dodgy that uses these names.</sub></p>

<p align="center">
  <a href="https://coderabbit.link/er-kam">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/assets/sponsors/company-dark.svg">
      <img src="docs/assets/sponsors/company-light.svg" width="800" alt="Company sponsor: CodeRabbit">
    </picture>
  </a>
</p>

<p align="center">
  <a href="https://www.hydralabs.ai/pricing" rel="sponsored">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/assets/sponsors/hydralabs-dark.svg">
      <img src="docs/assets/sponsors/hydralabs-light.svg" width="800" alt="Company sponsor: HydraLabs">
    </picture>
  </a>
</p>

<p align="center">
  <a href="https://contextmode.ai">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/assets/sponsors/partner-dark.svg">
      <img src="docs/assets/sponsors/partner-light.svg" width="800" alt="Partner: Context Mode">
    </picture>
  </a>
</p>

<p align="center">
  <a href="https://www.atakdomain.com/">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/assets/sponsors/domain-dark.svg">
      <img src="docs/assets/sponsors/domain-light.svg" width="800" alt="Domain sponsor: Atak Domain">
    </picture>
  </a>
</p>

<p align="center">
  <a href="https://github.com/sponsors/erkamyaman">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/assets/sponsors/sponsors-dark.svg">
      <img src="docs/assets/sponsors/sponsors-light.svg" width="800" alt="Sponsors: Santosh Yadav, Hakan Soytürk, Ali Yilmaz, Ashley Hunter, Fatih Uzuntaş, bugrcvi, starwish.ing, omerrgoren">
    </picture>
  </a>
</p>

<p align="center">
  <a href="https://github.com/sponsors/erkamyaman"><img src="https://img.shields.io/badge/Become_a_sponsor-%E2%9D%A4-db61a2?style=for-the-badge&logo=githubsponsors&logoColor=white" alt="Become a sponsor"></a>
  <a href="https://buymeacoffee.com/erkamyaman"><img src="https://img.shields.io/badge/Buy_me_a_coffee-%E2%98%95-FFDD00?style=for-the-badge&logo=buymeacoffee&logoColor=black" alt="Buy me a coffee"></a>
</p>

<p align="center">Sponsoring as a company, or anything else? <a href="mailto:hello@rustanything.ai">hello@rustanything.ai</a></p>

## License

Licensed under [MIT](./LICENSE-MIT). © [Erkam Yaman](https://github.com/erkamyaman). Ports and generated code in your repository are yours.

Unless you explicitly state otherwise, any contribution you intentionally submit for inclusion in rust-anything is licensed under MIT, without any additional terms or conditions.

## Community

### Get involved

<p>
<a href="https://trendshift.io/repositories/363468" target="_blank" rel="noopener noreferrer"><img src="https://trendshift.io/api/badge/trendshift/repositories/363468/daily?language=Rust" alt="Daily Rust ranking on Trendshift" width="250" height="55"/></a>
<a href="https://trendshift.io/repositories/363468" target="_blank" rel="noopener noreferrer"><img src="https://trendshift.io/api/badge/trendshift/repositories/363468/weekly?language=Rust" alt="Weekly Rust ranking on Trendshift" width="250" height="55"/></a>
</p>

Questions and ideas on [Discord](https://discord.gg/FXhUEA8eBR). Bugs and requests in [issues](https://github.com/erkamyaman/rust-anything/issues).

Every contributor gets a badge and share cards in their own language: [find yours](https://github.com/erkamyaman/rust-anything/discussions/1508).

### No crypto token

Rust Anything has no coin or token and never will. A token using its name or mine is not ours, takes no money for this project, and is not endorsed. Please don't buy it.
