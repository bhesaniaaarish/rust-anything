import useCopy from '../useCopy'
import { useEffect, useState } from 'react'

export default function SpeedBudget() {
  const [ready, setReady] = useState(false)
  useEffect(() => setReady(true), [])
  const [share, setShare] = useState(62)
  const [goal, setGoal] = useState(2)
  // Amdahl's law, normalized to a 100-unit run. Zero remaining time
  // would require an infinitely fast function.
  const budget = 100 / goal - (100 - share)
  const possible = budget > 0
  const target = (Math.ceil(share / budget * 100 - 1e-9) / 100).toFixed(2)
  const brief = [
    'Rust migration review · scenario only',
    `One function uses ${share}% of runtime. Target for the full run is ${goal}×.`,
    'Assumes fixed remaining work and no additional call overhead.',
    possible
      ? `Benchmark the function against a ${target}× speedup target. Recheck the full workload and compare outputs before rollout.`
      : 'This function alone cannot meet the goal. Profile a larger section before porting.',
    'Stop if behavior changes or the whole workload misses its target.',
    'https://rustanything.ai/docs/concepts/worth-it',
  ].join('\n')
  const { copy, copied, failed } = useCopy(brief)
  const link = 'font-semibold text-fg underline underline-offset-4 hover:text-rust'
  return (
    <section id="speed-budget" aria-labelledby="budget-title" className="mt-12 grid scroll-mt-24 gap-6 rounded-xl border border-line bg-card p-5 sm:p-8 lg:grid-cols-2 lg:gap-12">
      <div>
        <h2 id="budget-title" className="font-display text-2xl font-semibold tracking-tight sm:text-3xl">Can one function hit your goal?</h2>
        <p className="mt-2 text-sm leading-relaxed text-muted">Use a profile from a typical run or try the example. The calculation stays in your browser.</p>
        <label htmlFor="share" className="mt-5 flex justify-between gap-2 font-medium">Time in one function <span className="text-rust">{share}%</span></label>
        <input disabled={!ready} type="range" min="1" max="100" id="share" aria-valuetext={share + '%'} value={share} onChange={e => setShare(Number(e.target.value))} className="h-9 w-full cursor-pointer accent-rust" />
        <fieldset disabled={!ready}>
          <legend className="mb-2 font-medium">Target speedup for the whole run</legend>
          <div className="flex gap-2">
            {[1.3, 1.5, 2, 3].map(n => (
              <label key={n} className="flex-1 cursor-pointer">
                <input type="radio" className="peer sr-only" name="speed-goal" checked={goal === n} onChange={() => setGoal(n)} />
                <span className="block rounded-md border border-line py-2 text-center font-semibold peer-checked:border-rust peer-checked:bg-brand-soft peer-checked:text-rust peer-focus-visible:outline">{n}×</span>
              </label>
            ))}
          </div>
        </fieldset>
      </div>
      <div className="flex flex-col justify-center border-t border-line pt-5 lg:border-s lg:border-t-0 lg:ps-10 lg:pt-0">
        <div role="status" aria-atomic="true">
          <p className="font-display text-2xl font-semibold tracking-tight">
            {possible ? <>Aim for <span className="text-rust">{target}×</span> on this function.</> : 'One function won’t be enough.'}
          </p>
          <p className="mt-3 leading-relaxed">
            {possible ? `In a 100 ms run, this function must drop from ${share} ms to about ${Number(budget.toFixed(2))} ms. Benchmark it before porting more code.` : `The rest of the program already takes ${100 - share} ms of every 100 ms. That uses the entire ${Number((100 / goal).toFixed(2))} ms budget or more. Profile a larger section first.`}
          </p>
        </div>
        <p className="mt-3 text-sm leading-relaxed text-muted">This assumes the remaining work stays fixed and the Rust call adds no overhead.</p>
        <a href={possible ? '#sample-answer' : '/docs/concepts/worth-it'} className={link + ' mt-5'}>{possible ? 'Compare free and Pro estimates →' : 'Measure with the free CLI →'}</a>
        <button disabled={!ready} type="button" onClick={copy} className="mt-3 self-start rounded-md border border-line px-3 py-2 text-sm font-semibold hover:bg-brand-soft" aria-live="polite">
          {copied ? 'Review note copied' : 'Copy review note'}
        </button>
        {failed && <textarea readOnly aria-label="Review note to copy manually" className="mt-2 w-full bg-bg p-2 text-sm" rows={6} value={brief} />}
      </div>
    </section>
  )
}
