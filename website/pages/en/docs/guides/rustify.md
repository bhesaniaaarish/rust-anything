---
title: Rustify
description: "Port a function, CLI or HTTP server to Rust and replay recorded cases on Apple Silicon."
---

# Rustify

[![Rustify for Apple Silicon](/brand/rustify-mac.svg){width=197 height=28}](https://github.com/erkamyaman/rustify/releases/tag/v0.4.0)

Rustify brings Rust Anything to the Mac desktop. Choose a Git project and a command. You can prepare a task for review or let your coding tool write Rust in a copy of the project.

## Whole app migration

[Rustify 0.4.0](https://github.com/erkamyaman/rustify/releases/tag/v0.4.0) includes whole CLI and HTTP server migration alongside Function mode.

![Rustify showing 11 matching CLI cases and remaining coverage gaps](/brand/rustify-cli-light.png){width=1180 height=806}

The screenshot uses sample data. [Watch a separate 12-case CLI replay](/brand/rustify-cli.gif) with a deterministic local adapter and edited playback timing.

1. Choose **Whole CLI app** or **HTTP server** and a trusted Git project. Rustify clones the latest commit. Make sure the command works in a fresh clone without an install step.
2. Enter the entry point, such as `python3 main.py` or `python3 server.py`. The HTTP server must listen on the port specified by the `PORT` environment variable.
3. Optionally enter a committed path like `cases.jsonl` relative to the project root. Add examples of normal operations and failures. Without examples, coverage may be as narrow as one invocation.
4. Choose a coding tool, approve the command and click **Migrate app and replay**. **Task only** stops after recording and writing the plan and task.
5. Click **Open run folder**. Inspect `work/rust-port`, the numbered replay folders and the report before integrating anything.

Select **Compare JSON by value** for a CLI or HTTP server when output formatting can change. For example, `{"a":1,"b":2}` and `{"b":2, "a":1}` match. Changed values and reordered arrays still fail. Rustify uses Rust Anything’s `--normalize key-order` during recording and reuses the recorded rules for each replay. Other text uses the usual checks. Leave the box off when formatting matters. Switching projects or modes clears the selection.

Select **Stop after one attempt** to review the first build failure or replay mismatch yourself. Rustify calls the coding tool once and skips automatic repairs. A successful build still runs through replay. This setting applies to CLI and HTTP ports for the current session.

For a CLI, put one object per line in the cases file.

```jsonl
{"name":"two-words","args":["hello","world"]}
{"name":"empty","args":[],"stdin":""}
```

If two CLI inputs have the same arguments, stdin, environment and files, changing the name alone does not add a case. Rustify shows how many duplicate inputs the recorder omitted. Open `record.json` to see which cases they repeat.

For a server, use request cases.

```jsonl
{"name":"health","method":"GET","path":"/health"}
{"name":"missing","method":"GET","path":"/missing"}
```

Rustify checks the recording against the original before handing the application to your tool in a separate checkout. The tool reads a prompt on stdin and creates a Cargo binary named `rustify-app` under `rust-port`. Rustify builds it in release mode and replays the recorded cases in a fresh folder containing the binary and cases. It can send build errors or replay differences back for up to two repairs. Check `record.json`, `baseline.json`, `run.log` and each replay's `result.json` for details.

A match covers the recorded cases for one entry point. Review the code for missing features, runtime dependencies and side effects. Test your database, external services, static assets and other entry points separately. GUI automation and automatic replacement of the original application are outside this workflow.

Use disposable data. Clones are not security sandboxes. The original command runs repeatedly, and generated code, dependencies and build scripts run with your permissions. Your coding tool may send source, command arguments and replay differences to its provider. Keep credentials and production data out of the run.

## Assess a project

![Rustify showing a Pro assessment for a sample Python project](/brand/rustify-assess-light.png){width=1180 height=1240}

[Watch the assessment walkthrough](/brand/rustify-assess.gif) with sample data.

1. Open **Assess** (⌘5) and choose a trusted project folder.
2. Enter the command that runs a realistic workload, such as `python3 bench.py`, and a target speedup, such as 1.3.
3. Pick **Hot functions**, **Whole CLI app** or **HTTP server**, then click **Measure**. Rustify runs the workload once with `rust-anything profile`. It lists each portable function's share of the run and its ceiling: the most the whole run could speed up if that function took no time. For a whole app it also counts the tracked source files and lines, times the runtime's own startup and measures peak memory.
4. With a [Pro](/pro#worth-it) key, click **Score with Pro** for the verdict, a realistic speedup range and the token cost of each plan. **Show what is sent** prints the request first: refs, numbers and public package names only.
5. Click **Copy report** to keep the result with real function names.

Without Pro, run `rust-anything worth-it . -- <workload>` in a terminal for the [free answer](/docs/concepts/worth-it).

### Rustify and Pro

- **Free:** measuring, the ceilings, porting, recording and replay all run locally without a key.
- **With a key:** paste it into **Pro key** on the Assess page and click **Save key**. Rustify keeps it in your settings folder (`~/Library/Application Support/rustify/pro-key` on a Mac), readable only by you. **Forget key** deletes it.
- **What leaves your computer:** only when you click **Score with Pro**, Rustify sends the key and a request with refs (u1, d1...), numbers and public package names to `mcp.rustanything.ai`. **Show what is sent** prints it first.
- **Coding tools:** if you added the Pro server to Claude Code or Codex for your user ([Pro setup](/pro/setup)), the tool Rustify starts for a port can use it too.

## Source languages

In Function mode, Rustify uses the command you enter to identify the source language. Install the matching runtime before running your project.

| Source languages | After verification |
| --- | --- |
| Python, JavaScript, TypeScript | Rust Anything can enable the port in the copy if it passes the checks and runs at least as fast as the original. |
| Go, Java, Ruby | The run stops after verification. Follow the report to try the shadow module. |

## Desktop platforms

Rustify is available for **macOS on Apple Silicon**. Windows and Linux versions are planned. The Rust Anything CLI is available separately.

## Install on Mac

[Download Rustify 0.4.0 for Apple Silicon](https://github.com/erkamyaman/rustify/releases/download/v0.4.0/Rustify-0.4.0-macOS-arm64.zip). Compare the zip with [SHA256SUMS](https://github.com/erkamyaman/rustify/releases/download/v0.4.0/SHA256SUMS), unzip it and move Rustify.app into Applications.

**Rustify 0.4.0 is ad hoc signed.** It has no Apple Developer ID signature or notarization. macOS may block it. If you need a notarized build, wait for a future release.

The app includes Rust Anything 6.3.0 with the `worth-it` command. Install Git, Rust with Cargo, Clippy and rustfmt, and the runtime for your project. Start with Python 3 for the example below.

## Try a function

From the Rustify source folder, create a tiny standalone Git project.

```sh
cp -R demo rustify-example
cd rustify-example
git init
git add main.py calc.py
git commit -m "Add score workload"
```

1. Drop the rustify-example folder into Rustify. Check that the workload reads `python3 main.py`. Leave the function blank for automatic selection.
2. Select **Task only**, review the command and confirm that you trust the project. Click **Prepare Rust task**. Read the generated TASK.md in the run folder.
3. To try a port, select a configured Claude Code, Codex or OpenCode CLI. You can also choose **Local adapter** and enter one executable name on PATH. It must accept the task on standard input and write src/port.rs. Keep secrets out of the workload and adapter name.
4. Confirm the tool and click **Port and verify**. Keep Rustify open during the run. Each run starts from the latest commit in a new copy.

### Replay a TypeScript function from the CLI

Use [Rust Anything 6.1.0](https://github.com/erkamyaman/rust-anything/releases/tag/v6.1.0), Node.js 24 with npm, and Rust 1.97 or newer with Cargo and the platform C build tools. No desktop app, model account or coding agent is needed. The first run may download build dependencies.

From a fresh Rustify clone, build the bridge for the [TypeScript example](https://github.com/erkamyaman/rustify/blob/main/examples/typescript/score.ts) and record only its three [explicit inputs](https://github.com/erkamyaman/rustify/blob/main/examples/typescript/cases.jsonl):

```sh
cd examples/typescript
rust-anything bridge . score.ts --kind napi --out ../../target/typescript-score
rust-anything record ../../target/typescript-score --count 0 --inputs cases.jsonl
```

The optional `bump` defaults to `2` when omitted, but `0` is a valid override. The three calls return `7`, `8` and `5`, respectively. Copy the [example port](https://github.com/erkamyaman/rustify/blob/main/examples/typescript/port.rs) over `../../target/typescript-score/src/port.rs` (`cp` on macOS/Linux, `Copy-Item` in PowerShell), then build and replay:

```sh
rust-anything build ../../target/typescript-score
rust-anything diff ../../target/typescript-score
```

The replay exits with status `0` and reports `3/3 cases match`. To see a failure, change `unwrap_or(2.0)` to `unwrap_or(3.0)` in the **generated crate's** `src/port.rs`, then rerun both commands. The replay exits with status `1` and reports `2/3 cases match`: `score(5)` expected `7` but got `8`. Restore `unwrap_or(2.0)` and rebuild to make the replay pass again. The example only verifies these three calls; it does not switch the original TypeScript to Rust.

## Choose a handoff

Select DeepSeek to prepare a task for manual sharing. No DeepSeek request is made. Use Task only for Gemini or Antigravity. Read the task and remove any private material before sharing it.

Choose **Settings → Display → Appearance** to follow the system theme or select Light or Dark. Rustify saves the choice on this Mac.

Open **Settings → Display** to choose Mona Sans, System sans or IBM Plex Mono and a base size of 14, 16, 18, 20 or 24 px. Changes apply immediately. Rustify saves the font and size in `rustify/display.json` under your user configuration directory. Commands and logs keep their fixed-width font and scale with your chosen size. **Reset font** restores Mona Sans at 16 px.

You can also show or hide the workflow stages and live log for this session. The tool list checks for files on PATH. It does not verify sign-in or run commands.

## Read a function result

**Verified and enabled in the copy** means the port passed the recorded cases and the checks for that run. Review the changes before bringing them into your project. A match only covers the inputs tested.

**Replay mismatch** means at least one result differed. When a whole app migration ends with an incomplete replay, the run report names the first failing case with its expected and actual values (cut at 300 characters); the input is hidden until you press Show input. Check the failing input before changing the implementation. If every call matched but the port was slower, Rust Anything leaves the port off. Try a larger unit of work to reduce the cost of crossing the language boundary.

Use **Copy report** to save the result, or **Copy summary** to share only the stage, case counts and measured speed, with no paths or log text. On macOS, copies and logs live in `~/Library/Application Support/Rustify RA/ports`. Review logs for sensitive information before sharing. Remove old copies when finished.

## What can run

Only open trusted source projects. The workload and your chosen tool run with your permissions. They can read files outside the copy. Your agent may send code to a provider and incur charges. Task only still executes the workload.

The copy excludes uncommitted changes, untracked dependencies and initialized submodules. If a command fails, first check that it works in a fresh clone. Use a direct command with arguments. Shell pipes and redirection are unavailable.
