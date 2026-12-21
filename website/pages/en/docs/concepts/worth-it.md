---
title: Is Rust worth it?
description: Measure one real run and find out whether a Rust port can pay off, before anyone writes Rust. Free with the CLI, with ranges and costs in Pro.
---

# Is Rust worth it?

Before you port anything, run the program once the way it really runs and ask:

```sh
rust-anything worth-it . -- python3 bench.py
```

`worth-it` profiles that run, the same way [`profile`](/docs/concepts/analyze) does, and answers with one of four verdicts:

| Verdict | What it means |
| --- | --- |
| **Keep the original** | Even if all of the project's own code took no time at all, the whole run could not get as fast as the target. The time is in the runtime, libraries, I/O or child processes. A port will not fix that. |
| **Worth a closer look** | One portable function could reach the target on its own. It is named with its file, line, share of the run and ceiling. |
| **Only a larger port could pay off** | No single function reaches the target, but several moving together could. |
| **Not enough evidence** | The run was too short to say where the time goes. Run a longer, realistic workload. |

`worth-it` needs Rust Anything 6.3.0 or newer.

The target is how much faster the whole run has to get to be worth the work. It defaults to 1.3x. Set your own with `--target 1.5`. Add `--json` for a machine-readable answer.

## The ceiling

Every number `worth-it` gives is a ceiling: the most the whole run could speed up if a piece of it took no time at all ([Amdahl's law](https://en.wikipedia.org/wiki/Amdahl%27s_law)). A function that is 44% of the run has a ceiling of 1.79x. A real port lands below its ceiling, so a ceiling below the target is a reliable "no", and a ceiling above it is only a "maybe".

The workload script itself is never suggested, and neither is time spent waiting on child processes: the same work in Rust still waits.

## Classes

The verdict is about the run. The class says what to do about it, for the run and for each function that [`go`](/docs/concepts/go) would accept:

| Class | When |
| --- | --- |
| **recommended** | The run took 300 ms or more, the function's ceiling reaches the target, and `analyze` marks its code ready with nothing to review. |
| **experimental** | The ceiling reaches the target, but the code needs a review first, or the run took 100 to 300 ms, or only several functions together get there. |
| **unsuitable** | Even all of the project's own code could not reach the target, or the run mostly waits on child processes, or the code cannot be ported. |
| **not-measured** | There is no run of the current source, or it took less than 100 ms. |

Recommended means worth trying one port. It is not a promise: the ceiling is the most that is possible, and a real port lands below it. Each class comes with a sentence that has the number behind it.

## Several projects

[`projects`](/docs/reference/cli) lists what is in a folder, so you can decide where to measure:

```sh
rust-anything projects ~/work
```

It only reads. It runs no project code, writes nothing and sends nothing. It shows each project's language, how many units look portable and commands it found in the project's files. The scan says nothing about speed, so a project without a run is `not-measured`.

1. **Choose a command for one project.** It should do realistic work, and it runs with your rights. Scripts with names such as `deploy` or `publish` are left out of the suggestions, but a name does not prove that a script is safe: read it first.
2. **Measure it and keep the answer.**

   ```sh
   rust-anything worth-it ~/work/shop --json -- python3 bench.py > shop.json
   ```

3. **List again with the answers you have.** Repeat `--results` for each file.

   ```sh
   rust-anything projects ~/work --results shop.json
   ```

An answer counts while the project's source files are the ones that were measured. After a change it is shown as out of date. The list is ordered by class, then by ceiling. A ceiling does not know how often a program runs, so a small gain in a program that runs all day can matter more than a large one in a script that runs once a month.

A project that cannot be read is listed as skipped, with the reason. Saved answers hold folder names, function names and the command line: keep them on your machine. `projects`, `--results` and the classes need a version newer than 6.3.0.

## Rough cost

When a port could pay off, `worth-it` adds a rough agent cost per function: 0.3M to 3.9M tokens, with a middle of 1.1M, and 21 of 32 recorded ports passed: they matched the original and ran faster. Five more matched and passed the gate but ran slower, so they do not count. That range pools every language from agent ports recorded on 2026-12-18, each porting one function from a file of 53 to 122 lines, not counting blank ones. Nothing larger was recorded, so expect a bigger file to cost something else.

## What Pro adds

If the free verdict says to keep the original, stop there. If it says “worth a closer look”, [compare a free result with a Pro assessment](/pro#sample-answer) before choosing a function to benchmark.

[Rust Anything Pro](/pro#worth-it) tells you what you would get and what it would cost:

- **A realistic speedup range** for each plan, from the speedups recorded ports in your language actually reached, never above the ceiling.
- **Token cost and pass rate** for each plan, by language and file size.
- **Plans of one to three units**, and the first unit to port with its stop rule.
- **Whole CLI apps and HTTP servers**: runtime startup, the project's own code and memory, with the runtime's own floor.
- **Package replacements**: the Rust crate for each public package the code uses.

Pro only receives refs (u1, d1...), sizes, shares and public package names. Function and file names stay on your machine, and the `worth-it` skill shows you the exact request before it is sent. When a language has fewer than five recorded ports, Pro answers "not enough evidence" rather than guess.

In [Rustify](/docs/guides/rustify#assess-a-project), the **Assess** page runs the same measurement and scores it with your Pro key.

Planning a port? See [Rust migration cost and speedup](/docs/migrate/cost-and-speedup).
