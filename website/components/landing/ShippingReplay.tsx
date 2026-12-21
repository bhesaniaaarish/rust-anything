import { useEffect, useState } from 'react'

export default function ShippingReplay() {
  const [ready, setReady] = useState(false)
  useEffect(() => setReady(true), [])
  const [amount, setAmount] = useState(50)
  const [fixed, setFixed] = useState(false)
  const original = amount >= 50 ? 0 : 5
  const port = fixed ? original : amount > 50 ? 0 : 5
  const same = original === port
  const link = 'font-semibold underline underline-offset-4 hover:text-rust'

  return (
    <section id="shipping-replay" aria-labelledby="shipping-title" className="wrap scroll-mt-24 py-8">
      <div className="grid items-center gap-6 rounded-xl border border-line bg-card p-5 sm:p-8 lg:grid-cols-2 lg:gap-12">
        <div>
          <p className="font-mono text-xs font-semibold uppercase tracking-widest text-rust">Interactive example · TypeScript → Rust</p>
          <h2 id="shipping-title" className="mt-3 font-display text-3xl font-semibold tracking-tight">Would you ship this port?</h2>
          <p className="mt-3 max-w-md leading-relaxed text-muted">Orders of $50 or more ship free. The first Rust version passed the $49 and $51 tests. Try the order in between.</p>
          <div className="mt-5 flex flex-wrap gap-x-5 gap-y-3 text-sm">
            <a className={link} href="/docs/introduction/quick-start#reproduce-the-checkout-example">Run the free CLI example</a>
            <a className={link} href="/pro#case-study">See the Pro review</a>
          </div>
        </div>
        <div className="min-w-0 rounded-lg border border-line bg-bg p-4 sm:p-5">
          <fieldset disabled={!ready}>
            <legend className="mb-2 text-sm font-semibold">Order subtotal</legend>
            <div className="flex gap-2">
              {[49, 50, 51].map(n => (
                <label key={n} className="flex-1 cursor-pointer">
                  <input type="radio" name="subtotal" checked={amount === n} onChange={() => setAmount(n)} className="peer sr-only" />
                  <span className="block rounded-md border border-line py-2 text-center font-mono peer-checked:border-rust peer-checked:bg-brand-soft peer-checked:text-rust peer-focus-visible:outline">${n}</span>
                </label>
              ))}
            </div>
          </fieldset>
          <div role="status" aria-atomic="true" className="my-4 space-y-2 font-mono text-sm">
            <div className="flex justify-between"><span>TypeScript ≥ 50</span><span>${original} fee</span></div>
            <div className="flex justify-between"><span>Rust {fixed ? '≥' : '>'} 50</span><span>${port} fee</span></div>
            <p className={same ? 'text-good' : 'text-bad'}>{!same ? 'Mismatch · $5 overcharge' : fixed ? 'Match · All three cases agree' : 'Match · Try $50 before shipping'}</p>
          </div>
          <button disabled={!ready} type="button" onClick={() => { setFixed(!fixed); setAmount(50) }} className="w-full rounded-md border border-line py-2 text-sm font-semibold hover:bg-brand-soft">
            {fixed ? 'Restore the bug at $50' : 'Fix the Rust rule and retry $50'}
          </button>
          <p className="mt-3 text-xs leading-relaxed text-muted">Browser simulation with sample orders. No code is uploaded.</p>
        </div>
      </div>
    </section>
  )
}
