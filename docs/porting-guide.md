# Porting guide

What to keep in mind while the Rust is being written: exact output, behavior that is not output,
patterns that make the wrong port hard to write, and when to port a whole path. Moving traffic is
in [Rollout](rollout.md). Back to the [README](../README.md).

## How Shopify did it

In December 2026 Shopify described how it rewrote its Storefront Renderer from Ruby to Rust in
about 90 days, in time for Black Friday:
[90 days to Black Friday: Rewriting Shopify's Storefront Renderer in Rust](https://shopify.engineering/rust)
(Logan Martel, Shopify Engineering). Agents wrote the Rust. Saved examples of the Ruby renderer's
behavior, which they call specs, judged every change locally. A second lane compared the deployed
Rust with Ruby on production traffic and turned each difference into a new spec. Traffic moved
one routing rule at a time, and every rule could be withdrawn.

The numbers, as the article states them:

- the Rust renderer passed its first 20 specs on day one, and more than 34,000 specs by the end;
- nearly 20,000 pull requests were merged by Black Friday;
- Rust ran at half the CPU utilization and half the median response time of Ruby, and the median
  server response time fell by 48%;
- it served about 350 billion requests in the five days of Black Friday and Cyber Monday, without
  a single incident.

Shopify did not use Rust Anything. Rust Anything is the same approach, packaged for your app:
recorded cases are the specs, `diff`, `gate` and `app replay` are the local judge, `fuzz --keep`,
`shadow`, `app shadow --keep` and the front door's fallback journals find the cases nobody wrote,
and the front door moves one unit at a time with a way back. The sections below are what their
write-up teaches about a port; [Rollout](rollout.md) is what it teaches about moving traffic.

## Exact output, and Hyrum's law

With enough users, every observable behavior of a system is depended on by somebody (Hyrum's
law). Shopify's examples come from Liquid templates: `{% if a and b or c %}` is read right to left,
as `a and (b or c)`, and `{% if cart.item_count %}` is true on an empty cart, because only `nil`
and `false` are false. A port that fixes either one breaks a store that relied on it. So the bar
is the same bytes for the same input, not output that looks equivalent.

Rust Anything holds a port to that bar. A unit's `diff` compares the return value, the error
type, the arguments after the call and what the function printed; a whole app's `app replay`
compares exit code, stdout, stderr, written files, HTTP status, headers and body, and the side
effects you record. A port that is "better" than the original fails, and that is the point: port
the behavior, bugs included, and fix a bug in its own change after `gate` passes, with the user's
yes.

Normalizers are the only escape hatch, and each one is named and saved:

- `app record --normalize timestamps`, `uuids`, `key-order` or `name=regex` for your own. Saved
  with the cases, so every later replay, and every reviewer, sees what is not compared.
- `app record` runs each case twice and turns values that differed between the original's own
  runs (times, ids) into wildcards by itself, and lists each one.
- For a unit, `--float-tolerance` forgives float rounding (never formatting), and
  `known-diffs.jsonl` accepts one case's exact difference with a reason.

A normalizer is for a value the original itself does not repeat. It is never for a value the port
gets wrong. Every loosening is printed on the first line of the verdict
([What loosens a verdict](how-it-works.md#what-loosens-a-verdict)).

## Errors keep their cause

Shopify's mirrored requests once went to a region that could not read the shop's data, so reads
failed at the network level. A retry wrapper replaced that network error with "circuit open", and
the logs blamed the database circuit breakers for a failure they did not cause.

An error is behavior. In a port:

- Return the original's error type: `Err("TypeName: message")`, which the bindings raise as that
  type. `diff` compares the error's class on every case, and `record --messages` holds the port
  to the message too.
- Do not wrap an error in a new one on the way out (a retry helper, a generic `anyhow` context, a
  `map_err` to a catch-all variant) unless the original does the same. A `return vs throw`
  mismatch, or a different error type, is usually a wrapper.
- When reading a mismatch, read the raw error on both sides: `diff --json` gives the expected
  and the actual result of each of the first mismatches (`--all` for every one), and groups
  them by likely cause, `error class` or `error message` among them. Do not summarize a mismatch
  as "failed".

## Find the cases nobody wrote

Shopify's write-up notes that coverage alone is not strongly correlated with how well a suite
finds faults, and that production comparisons surfaced requirements its ported tests had missed.
The article cites the same finding from Anthropic's migration of its Messages API to Rust. Line
coverage tells you what the cases ran, not what they checked: `gate`'s `coverage` check reports
it as information only.

Run discovery as its own lane, apart from fixing the failing cases:

- `gate`'s `held-out` check runs fresh and perturbed inputs on every run.
- `fuzz <crate> --time 600 --keep` appends every input where the port differs to `cases.jsonl`.
- `record --from-tests -- <test command>` turns the original's own suite into cases, and
  `record --inputs` takes real inputs (production samples, bug reports).
- `shadow` runs a unit's original and port side by side in the app, and `app shadow --keep`
  saves each live request a server's build answered differently as an input for `app record`.
  A TS/JS or Python shadow can compare a sample of calls until a given day, skip exports with side
  effects, and journal each mismatching function call (`RUST_ANYTHING_SHADOW_JOURNAL`; a class
  mismatch is printed, not journaled); `fuzz --journal <file> --keep` turns the journaled calls
  that reproduce into recorded cases.
- A front door run with `RUST_ANYTHING_FALLBACK_JOURNAL` set logs every command or request it
  handed to the original; `obligations fallbacks --inputs` turns the unexplained ones into inputs.

Keep a candidate only when it reproduces: the original gives the same answer twice (`app record`
and `fuzz --journal` run every case twice) and the port differs. Shopify kept only candidates that passed in Ruby and
failed in Rust.

## Behavior beyond output

Some behavior never shows in one response. Recorded cases do not compare timing, memory or
concurrency under load ([What it can't catch](how-it-works.md#what-it-cant-catch)), so port these
on purpose and test them outside the cases.

**What the old process model gave for free.** A pre-fork server (Unicorn, Gunicorn with sync
workers) or a runtime with a global lock (Ruby's GVL, Python's GIL) runs one request per worker.
That gives, without any code:

- a concurrency limit equal to the worker count, and a capacity signal: the number of busy workers;
- a cap on connections to each database or service, one per worker;
- memory isolation: one oversized worker is recycled alone.

One multi-threaded Rust process has none of these. Rebuild each one explicitly: a fixed number of
execution slots, a short queue in front of them that sheds load (a 503) when full, a capped share
per tenant, a bounded connection pool, and a memory watchdog that takes the whole process out of
rotation before it runs out, since a process cannot recycle part of itself. Shopify built all of
these. Its binomial circuit breaker and its pressure metric for the autoscaler are examples of its
own system, not a recipe.

**Rules tuned to the old model break.** A circuit breaker that opens after N errors, a limit
sized to the worker count, a per-worker recycle threshold: each meant one thing when one worker
served one request, and something else in a process that serves thousands. Review each one.

**Retries and timeouts are behavior.** Ruby failed a request at once on a refused connection;
early Rust held it through blind retries. Port the original's attempts, backoff, timeouts and
fail-fast cases as they are. With Rust Anything:

- `app record --effects http --effect-response 'POST /hooks/*=500'` makes the outbound service
  fail, and every call that reaches the sink is recorded in order: a port that retries a
  different number of times fails replay.
- For a CLI, a case in `--inputs` whose `env` points a setting at a closed port records how the
  original fails (exit code, stderr). A port that retries past the case's `--timeout` is killed
  and the case fails as timed out. Timing within the timeout is not compared.

**Shadow a new rule before it gates anything.** Shopify ran its new breaker in production beside
the old rule, recording only what it would have done, before it decided a single request. Do the
same for any new limit, breaker or shedding rule: log its decisions first, compare them with what
happened, then switch it on. It is the same idea as `shadow` for code.

## Make the wrong port hard to write

Shopify's architecture and agent guide steered every agent to patterns where the wrong code does
not compile or fails loudly. Four of them apply to any port.

**No silent defaults.** A trait default hid an omission: an object that skipped its Ruby class's
integer conversion silently converted to 0. Their guide makes every object port each conversion
or declare it undefined. In a port, the same holds for:

- conversions (to integer, float, string, JSON),
- truthiness (Ruby: only `nil` and `false` are false; Python: empty containers, zero, `__bool__`
  and `__len__`; JS: `""`, `0`, `NaN`, `null`, `undefined`),
- equality and ordering (by value, by identity, or by a custom `==`),
- iteration (order, and what iterating a map or a string yields).

Port each one from the original's definition for each type, or mark it undefined so a call fails
with the original's error. Do not give a trait method a default body that returns a plausible
value, do not `#[derive(PartialEq)]` where the original compares by identity, and do not use
`unwrap_or_default()` where the original raises.

**Typed stages: parse, don't validate.** Shopify replaced an untyped bag of request values with
one type per stage, so code that reads a value before it is resolved does not compile. Parse each
input once, at the edge, into a type that can only hold a valid value, and pass that type on; do
not check a string and keep passing the string.

**Declared inputs only.** Each Shopify endpoint receives only the inputs it declares, and that
struct is the list of what its output depends on. In Ruby that list was kept by hand, and nothing
flagged a missing input. Give each entry point of the port one struct of what it reads
(arguments, environment variables, headers, cookies, settings) and nothing ambient. If you cache
its output, that struct is the cache key. `rust-anything obligations <repo>` lists what the
original offers, environment variables, flags and routes included; check the structs against it.

**Batch IO under every call site.** Shopify's Ruby batched reads by hand at each call site, one
layer deep. Its Rust has one IO client that batches every read made in the same turn, a loader
that caches each answer for the length of the request, and recorded load plans started beside the
next render of a page; a wrong plan wastes work but never changes the page. A checker rule blocks
awaiting one read before starting an independent one. In a port:

- start independent reads together (`join!`, `try_join!`, a batching loader), never `.await` them
  one after another;
- cache each read for the length of one request, never longer unless the original does;
- batch reads only. Writes and outbound calls others see keep the original's order and count, and
  `app record --effects` compares them call by call.

Make these changes after the port matches, as their own step, and run `diff` or `app replay` again
([Keep the original's shape](how-it-works.md#keep-the-originals-shape)).

## Port the whole path, not one more piece

Before the rewrite, every value a Shopify template read from a shop object crossed from Rust into
Ruby over the foreign function interface, which Ruby's JIT could not optimize; Ruby's global lock
limited threads; nearly half the CPU time stayed in Ruby. Porting one more piece would only have moved the boundary, so they rewrote the whole
renderer.

Each crossing costs a little, and many small crossings cost a lot. Rust Anything measures it:
`profile` says when a hot function is called once per item and should be batched or ported with
its callers, and `bench` times the port as its callers call it, bridge included, and says when to
port a bigger unit. Port the whole path when:

- `bench` says the port is slower as its callers call it, and batching the loop does not fix it;
- the profile shows the time spread over many small functions on both sides of the bridge;
- the state the hot path reads lives on the other side of the bridge.

Then move the path, not the function: batch the loop ([Hot paths](how-it-works.md#hot-paths-keep-the-data-in-rust)),
take the callers into the same unit, or port the whole app behind a front door
([Port a whole app](whole-apps.md)).
