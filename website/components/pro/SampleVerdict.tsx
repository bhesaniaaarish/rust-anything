import { SAMPLE_VERDICT } from '../../lib/proSample'

export default function SampleVerdict() {
  return (
    <figure id="sample-answer" className="min-w-0 scroll-mt-24 lg:col-span-2">
      <figcaption>
        <h3 id="sample-title" className="font-display text-xl font-semibold tracking-tight text-fg">
          The same measurement, free and with Pro
        </h3>
        <p className="mt-2 max-w-3xl text-[15px] leading-relaxed text-muted">
          {SAMPLE_VERDICT.input} {SAMPLE_VERDICT.note}
        </p>
      </figcaption>
      <table aria-labelledby="sample-title" className="mt-4 w-full table-fixed border-y border-line text-left text-[13px] leading-snug sm:text-[15px] [overflow-wrap:anywhere]">
        <thead>
          <tr className="border-b border-line text-fg">
            <th scope="col" className="py-3 pe-3"><span className="sr-only">Question</span></th>
            <th scope="col" className="px-2 py-3 font-semibold sm:px-3">Free CLI</th>
            <th scope="col" className="px-2 py-3 font-semibold text-rust sm:px-3">Pro</th>
          </tr>
        </thead>
        <tbody className="divide-y divide-line">
          {SAMPLE_VERDICT.rows.map(([label, free, pro]) => (
            <tr key={label}>
              <th scope="row" className="py-3 pe-3 align-top font-normal text-muted">{label}</th>
              <td className="px-2 py-3 align-top text-muted sm:px-3">{free}</td>
              <td className="px-2 py-3 align-top font-medium text-fg sm:px-3">{pro}</td>
            </tr>
          ))}
        </tbody>
      </table>
      <p className="mt-3 max-w-3xl text-sm leading-relaxed text-muted">
        {SAMPLE_VERDICT.limit} Answer from {SAMPLE_VERDICT.date}.{' '}
        <a href="/docs/migrate/cost-and-speedup" className="text-fg underline underline-offset-4 hover:text-rust">
          How to estimate cost and speedup
        </a>
      </p>
      <div className="mt-5 flex flex-wrap items-center gap-4 text-sm font-semibold">
        <a href="#pricing" className="rounded-md bg-fg px-4 py-3 text-bg hover:underline">Compare Pro plans</a>
        <a href="#speed-budget" className="underline underline-offset-4 hover:text-rust">Check your speed target for free</a>
      </div>
    </figure>
  )
}
