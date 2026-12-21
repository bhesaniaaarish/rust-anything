---
title: Rust migration cost and speedup
description: How to estimate what a Rust port will cost and how much faster it can get, with the formula, recorded token costs and a worked example.
---

# Rust migration cost and speedup

**How much faster could a Rust rewrite make a Python job? Measure one real run first. It gives you a hard upper limit on the speedup, and that limit is often low enough to end the discussion.** Then look at what similar ports cost.

## The speedup limit

If a function takes a share `p` of the run and becomes `k` times faster, the whole run gets faster by:

```text
speedup = 1 / ((1 - p) + p / k)
```

This follows [Gene Amdahl’s original speedup analysis](https://doi.org/10.1145/1465482.1465560). With an infinitely fast port, the limit is `1 / (1 - p)`.

| Share of the run | Limit | If the function gets 3x faster | If it gets 10x faster |
| ---: | ---: | ---: | ---: |
| 10% | 1.11x | 1.07x | 1.10x |
| 30% | 1.43x | 1.25x | 1.37x |
| 50% | 2.00x | 1.50x | 1.82x |
| 80% | 5.00x | 2.14x | 3.57x |
| 95% | 20.00x | 2.73x | 6.90x |

Two lessons: a function that takes 10% of the time can never matter much, and the share counts for more than how fast Rust is.

## Get your own limit, free

```sh
rust-anything worth-it . -- python3 bench.py
```

It answers **keep the original**, **worth a closer look**, **only a larger port could pay off** or **not enough evidence**. Nothing leaves your machine. [How to read the answer](/docs/concepts/worth-it)

## What a port costs

We recorded 32 ports by coding agents on 18 December 2026. Each one moved a single function from a file of 53 to 122 lines.

| | Result |
| --- | --- |
| Tokens per function | 0.3M to 3.9M, middle 1.1M |
| Matched the original and ran faster | 21 of 32 |
| Matched but ran slower | 5 of 32 |
| Did not finish with a matching port | 6 of 32 |

Read that as a budget with a risk: about one in three attempts did not pay off, even on small functions. Nothing larger was recorded, so do not multiply these numbers by the size of your project.

Tokens are only part of the cost. Plan time for:

- **Review.** Someone has to read the Rust and the list of differences.
- **Inputs.** Good test data takes longer to collect than most people expect.
- **Building and shipping.** New toolchain, new CI jobs, one binary per platform.
- **Upkeep.** Two languages until the migration ends, and people who can read both.

## A worked example

A Python job takes 8.4 seconds. One function is 62% of it and another is 18%. The goal is 1.3x.

| | Free CLI | Pro |
| --- | --- | --- |
| Limit for the first function | 2.63x | 2.63x |
| Realistic range for the whole run | Not given | 1.35x to 2.28x |
| Verdict | Worth a closer look | Worth it for parts: port the first function |
| Tokens | 0.3M to 3.9M, all languages together | 0.37M to 4.6M for Python files of this size |
| How often it worked | 21 of 32, all languages | 10 of 12 Python ports matched and ran faster |
| Adding the second function | Limit 5.00x | 1.51x to 3.63x, with no cost estimate, because its file is smaller than any recorded one |

The measurements in this example are made up. The Pro column is what the service answered for them on 20 December 2026. The answer also sets a point to stop: here, a budget of 4.6M tokens, or more than 20% mismatches after the second round.

## When the estimate is "we do not know"

Pro gives a range only with at least five recorded functions in your language. Today that covers Python and JavaScript or TypeScript. For Go, Ruby and Java it says "not enough evidence". Treat any tool or person that gives you an exact number without a measurement with care.

## Cheaper options to try first

1. Fix the query, add a cache, or stop doing the work twice.
2. Use a library that is already compiled.
3. Run on more cores.
4. Then consider Rust.

## Questions

### How much faster is Rust than Python?

For one computing function, often several times. For a whole program, only as much as that function's share allows. In the worked example, the realistic range for the whole run was 1.35x to 2.28x.

### How much does it cost to rewrite an app in Rust?

Nobody can say from the line count alone. Measure one run, port one function, and use its real cost to plan the next one.

### Is a rewrite in Rust worth it?

It is when one part dominates the run, the work is computation and not waiting, and the program will live long enough to pay back the effort. If any of these is missing, it usually is not.

## Where Pro helps

The free answer tells you when to stop. [Rust Anything Pro](/pro#sample-answer) adds the right-hand column above for your own measurement. It receives sizes, shares and public package names, never your code, file names or function names.

Next: [Is Rust worth it?](/docs/concepts/worth-it) · [Python to Rust](/docs/migrate/python-to-rust) · [TypeScript to Rust](/docs/migrate/typescript-to-rust)
