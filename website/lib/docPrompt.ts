import { stripLocale, messages } from './i18n'
import { localizedNav } from './nav'

const tasks: Record<string, string> = {
  'worth-it': 'Check rust-anything --version (6.3.0 or newer). Identify a representative local workload and confirm it and my speedup target with me. Run rust-anything worth-it . -- <workload> with the actual command. Report the verdict, bottleneck, measured share and theoretical whole-run ceiling. If evidence is insufficient, suggest a longer run. Stop before porting anything.',
  'the-loop': 'Locate the last completed migration step from project artifacts. Explain the evidence for that step and propose the next check before proceeding.',
  go: 'Find the slow command used in this repository. Prepare a rust-anything go command for that workload and describe how to verify and undo the port. Stop before running it.',
  batches: 'Trace calls across the Rust boundary. Compare per-item and batch overhead and propose a benchmark that preserves ordering and errors.',
  bridge: 'Identify one function and map its parameters, return type, errors and ownership across the Rust boundary. Show the proposed bridge command.',
  record: 'Select representative, boundary and invalid inputs for one function. Explain how to record them locally and exclude secrets.',
  coverage: 'Inspect the recorded cases and list untested branches, boundary values and failure paths. Suggest the three most useful additional cases.',
  diff: 'Find the first mismatch, reduce it to a reproducible case and explain the behavior on both sides. Do not accept differences automatically.',
  'float-tolerance': 'Compare absolute and relative float errors in the recorded cases. Check NaN, infinities and near-zero values before proposing a justified tolerance.',
  port: 'Locate the port.rs target and describe the original behavior, required dependencies and edge cases. Propose the smallest implementation and replay check.',
  bench: 'Find the generated crate and its recorded cases. Compare original and Rust timings including bridge costs, and flag noisy or missing measurements.',
  shadow: 'Plan a local shadow run using safe inputs. Identify side effects that must be isolated and explain how to inspect mismatches without switching implementations.',
  switch: 'Check the current implementation and gate evidence. Show enable, disable and recovery steps without changing the active implementation.',
  limits: 'Review one candidate port for behavior that replay cannot prove. Identify missing evidence for side effects, concurrency and unrecorded inputs.',
  'incremental-rewrite': 'Map the smallest independently reversible slice of this project. Identify the first parity check, rollout condition and rollback path.',
  'front-door': 'Map which commands or routes can delegate to Rust and which must stay on the original. Propose a fallback test for each.',
  servers: 'Choose one HTTP route and map its dependencies, side effects and failure modes. Propose local parity checks and a reversible cutover.',
  libraries: 'Map the public API of one module and identify a stable boundary for a Rust port. Explain compatibility risks for its callers.',
  analyze: 'Identify a realistic workload, profile it locally and rank the functions by measured time. Explain which costs Rust could actually change.',
  'cost-and-speedup': 'Use measured runtime shares to estimate the whole-run speedup at 2×, 5× and the theoretical limit. Separate measurements from assumptions. Flag any missing evidence for cost estimates.',
  'quick-start': 'Walk me through one local example. Show the original inputs, replay result and first mismatch. Explain how I can reproduce the result.',
  install: 'Check my platform, existing tool versions and PATH. Recommend one compatible install method and show how to verify the installation.',
  doctor: 'Run rust-anything doctor locally and explain each failed check. Prioritize the smallest fix for my environment.',
  agents: 'Check which Rust Anything tools are already available to this agent. Explain any missing setup and how to verify it.',
  rustify: 'Help me assess this project in Rustify on Mac. Recommend a mode, folder, workload and target. Explain which information stays local and which optional steps use Pro.',
  gate: 'Review the existing replay evidence and explain whether the gate passes. List exact mismatches and missing test cases. Keep the original active.',
  'cli-parity': 'Identify CLI cases covering flags, exit status, stdout, stderr and invalid input. Propose a replay plan using local fixtures.',
  'http-server-parity': 'Choose one route and design a parity check for status, headers, body and failures using local fixtures. Avoid production requests.',
  'record-replay': 'Plan a recording using non-sensitive fixtures. Explain which outputs to compare and how to reproduce the first divergence.',
  rollout: 'Draft a reversible rollout plan with acceptance criteria, stop conditions and the exact steps to restore the original.',
}

export function docPrompt(path: string, title: string, locale: string) {
  const route = stripLocale(path).replace(/\/$/, '')
  const topic = route.split('/').at(-1) ?? ''
  const task = tasks[topic] ?? (route.startsWith('/docs/languages/') || topic.endsWith('-to-rust')
    ? 'Identify one candidate function, the language boundary and the inputs needed to prove an equivalent Rust implementation. Flag unsupported types and behavior.'
    : 'Apply this guide to my repository. Identify the relevant files, explain which steps apply and give one concrete next step with a command or example and an expected result.')
  return [
    `Use the Rust Anything guide “${title}” as reference (https://rustanything.ai${path}).`,
    task,
    'Keep the assessment local and use free tools. Ask before executing project code, changing files, installing packages or sending data. Report what you verified and what remains unknown.',
    ...(locale === 'en' ? [] : [`Reply in the language of the guide (${locale}).`]),
  ].join('\n\n')
}

export function promptProps(path: string, locale: string) {
  const m = messages(locale)
  const title = localizedNav(locale).flatMap(g => g.items).find(i => i.path === path)?.title
  return {
    prompt: docPrompt(path, title ?? path.split('/').pop() ?? 'Rust Anything', locale),
    label: locale === 'en' ? 'Copy agent prompt' : locale === 'tr' ? 'İstemi kopyala' : m.ui.copy,
    copiedLabel: m.ui.copied,
    preview: locale === 'en' ? 'Preview prompt' : locale === 'tr' ? 'Ajan istemini göster' : m.hero.agentLabel,
  }
}
