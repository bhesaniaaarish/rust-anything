---
title: Quick start
description: Migrate an existing codebase to Rust one module at a time. Record the original behavior, test a checkout rule, and review the results before switching callers.
---

# Quick start

[Try three sample orders in your browser](/#shipping-replay) or [run the same example locally](#reproduce-the-checkout-example). You’ll see why a Rust port can pass every recorded test and still charge a customer $5 too much.

**Getting started?** [Install the CLI](#or-install-it-yourself). The local example also needs Node.js 22.6 or later and a Rust toolchain with Cargo, rustfmt and Clippy. You can skip agent setup for this exercise.

## What tools help migrate an existing codebase to Rust step by step?

[Rust Anything](https://github.com/erkamyaman/rust-anything) is a free CLI for moving one function or module at a time. Start by recording how the original handles a business rule. Then run the same inputs through Rust and compare the results. You can do this with or without a coding agent.

1. **Choose a small module.** Run `rust-anything analyze .` to see which functions you can move and which dependencies need attention.
2. **Record the original.** Use `bridge` to create the Rust crate and its bindings. Use `record` to save inputs, return values and errors. Include cases just below, at and above each business limit.
3. **Compare the rewrite.** Write the Rust implementation, run `build`, then use `diff` to find the first difference on each failing input.
4. **Look for gaps.** Inspect the recording with `coverage` and try fresh inputs with `fuzz` where supported. Run `gate` and read `confidence` for skipped cases, accepted differences and missing checks.
5. **Switch callers gradually.** Where supported, use shadow mode to compare both implementations while callers still receive the original result. Measure how often calls fall back to the original and [test your rollback plan](/docs/guides/rollout).

## A checkout rule that passed every recorded test

In a synthetic TypeScript checkout, **orders of $50 or more qualify for free shipping**. The first Rust version used `>` instead of `>=`. Orders of $49 and $51 exercised every line of the original. Both matched, as did 20 additional comparisons. The missing case was an order of exactly $50. Rust charged a $5 delivery fee when shipping should have been free.

After the fix, all three orders and 21 additional comparisons matched. Reintroducing the original mistake made the test fail. [A passing check](/verify) covers the inputs we tried.

[Reproduce the example with the free CLI](#reproduce-the-checkout-example). [Rust Anything Pro](/pro#case-study) can also check for missing inputs around a cutoff you specify and summarize the evidence in a printable migration report.

## Let your agent install it

If you use Claude Code, Codex, Cursor, Gemini CLI or OpenCode, paste this request into your agent.

```text
Install rust-anything: run `cargo install rust-anything`, then `rust-anything setup`.
Tell me when to restart you.
```

## Or install it yourself

::: tabs
== cargo
```sh
cargo install rust-anything   # from crates.io
rust-anything setup           # registers it with Claude Code, Codex, Cursor, Gemini CLI and OpenCode
```
== npm
```sh
npm install -g rust-anything
rust-anything setup
```
:::

No Rust toolchain yet? See the [downloads and checksums for macOS, Linux and Windows](/docs/introduction/install#release-evidence). For JavaScript projects, npm installs a prebuilt binary.

For CLI-only use, skip `setup`. Otherwise, `setup` adds the MCP server to each agent it finds and installs the workflow skill where the agent reads skills. See [Set up your agent](/docs/introduction/agents) for what it changes.

## Ask your agent

- *"Use rust-anything to plan the migration of `src/parser/`. Record the original behavior of one function before writing Rust."*
- *"Replay the recording and show me the smallest input that produces a different result."*
- *"Review the gate and list any skipped cases, accepted differences or calls still handled by the original."*

## Reproduce the checkout example

Run the following steps in order in a POSIX shell. You need Rust Anything v6, Node.js 22.6 or later, and a Rust toolchain with Cargo, rustfmt and Clippy.

### Record the TypeScript rule

The example uses whole dollars. We deliberately leave the threshold out of the first recording. `--count 0` limits it to the two supplied orders.

```sh
mkdir shipping-example
cd shipping-example
cat > shop.ts <<'TS'
export function shipping(subtotal: number): number {
  return subtotal >= 50 ? 0 : 5
}
TS

rust-anything analyze .
rust-anything bridge . shop.ts --kind napi
printf '%s\n' '{"fn":"shipping","args":[49]}' '{"fn":"shipping","args":[51]}' > inputs.jsonl
rust-anything record rust/shop-rs --count 0 --inputs inputs.jsonl
```

### Test the first Rust version

This implementation contains the deliberate mistake. We use a fixed seed so you can repeat the extra comparisons.

```sh
cat > rust/shop-rs/src/port.rs <<'RS'
pub fn shipping(subtotal: f64) -> Result<f64, String> {
    Ok(if subtotal > 50.0 { 0.0 } else { 5.0 })
}
RS
rust-anything build rust/shop-rs
rust-anything diff rust/shop-rs
rust-anything gate rust/shop-rs --held-out-seed 42
```

### Add the missing order

Keep the first two orders and add the exact threshold. The final command should exit with code 1 and report that two of three calls matched.

```sh
printf '%s\n' '{"fn":"shipping","args":[50]}' >> inputs.jsonl
rust-anything record rust/shop-rs --count 0 --inputs inputs.jsonl
rust-anything diff rust/shop-rs
```

Here is the relevant output from a local run with Rust Anything 6.1.0 and Node.js 24.15.0.

```text
2/3 cases match
- shipping(50): expected {"ok":0}, got {"ok":5}
```

### Fix the comparison and check for a regression

Save the faulty version outside the crate, then change `>` to `>=`. Leave the three recorded inputs unchanged.

```sh
cp rust/shop-rs/src/port.rs wrong.rs
sed 's/subtotal > 50/subtotal >= 50/' wrong.rs > rust/shop-rs/src/port.rs
rust-anything build rust/shop-rs
rust-anything diff rust/shop-rs
rust-anything gate rust/shop-rs --held-out-seed 42
rust-anything mutate rust/shop-rs --variant wrong.rs
rust-anything confidence rust/shop-rs
```

In the same run, all three cases matched after the fix. The mutation check tried the faulty version in a temporary copy and the $50 order caught it.

**Try this review prompt on your next rule.**

```text
Inspect this rule and the recorded examples without editing files.
List each threshold, the smallest supported increment and the expected
result just below, exactly at and just above the threshold. Identify
which examples are missing. Mark any unclear business rule for review.
```
 For a larger project, see [the full migration workflow](/docs/concepts/the-loop).

::: tip When something is missing
If a step fails because a runtime, the agent setup or the MCP server is missing or out of date, run [`rust-anything doctor`](/docs/introduction/doctor).
:::
