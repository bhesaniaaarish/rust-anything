import { securityChecks } from '../../lib/proSecurity'
import { proSkills } from '../../lib/proSkills'
import { CHECKOUT_URL, LAUNCH, PRO, TEAM_SEAT } from '../../lib/pro'
import { CheckIcon } from '../site/icons'

const secondary = 'mt-auto rounded-md border border-line px-3 py-3 text-center text-sm font-semibold hover:bg-brand-soft'
const plan = 'flex min-w-0 flex-col gap-4 bg-card p-5 sm:p-6 md:row-span-5 md:grid md:grid-rows-subgrid md:p-4 xl:p-6'
const amount = 'font-display text-4xl font-semibold tracking-tight tabular-nums text-fg lg:text-5xl'
const link = 'font-medium text-fg underline underline-offset-4 hover:text-rust'

function Rate({ rate }: { rate: typeof PRO }) {
  return (
    <div className="text-sm text-muted">
      <p className="group-has-[#yearly:checked]:hidden">
        <span className="sr-only">Regular price </span>
        <s className="me-2 text-xl">${rate.monthly}</s>
        <span className="sr-only">Launch price </span>
        <span className={amount}>${LAUNCH.monthly}</span>
        <span className="ms-1 inline-block whitespace-nowrap md:max-lg:text-xs">/ month</span>
      </p>
      <p className="hidden group-has-[#yearly:checked]:block">
        <span className={amount}>${rate.yearly}</span>
        <span className="ms-1 inline-block whitespace-nowrap md:max-lg:text-xs">/ year</span>
      </p>
    </div>
  )
}

function Benefits({ items }: { items: string[] }) {
  return (
    <ul className="mb-1 space-y-2.5 border-t border-line pt-4 text-sm leading-relaxed">
      {items.map((item) => (
        <li key={item} className="flex items-start gap-2.5">
          <CheckIcon className="mt-1 size-4 shrink-0 text-good" />
          {item}
        </li>
      ))}
    </ul>
  )
}

export default function Pricing() {
  return (
    <section id="pricing" aria-labelledby="pricing-title" className="group scroll-mt-24">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div>
          <h2 id="pricing-title" className="font-display text-xl font-semibold tracking-tight sm:text-2xl">
            Rust Anything Pro pricing
          </h2>
          <p className="mt-1 text-sm leading-relaxed text-muted">
            USD. Paid plans renew until you cancel.
          </p>
        </div>
        <fieldset className="flex rounded-lg border border-line bg-card p-1 text-sm">
          <legend className="sr-only">Billing period</legend>
          {['Monthly', 'Yearly'].map((period) => (
            <label
              key={period}
              className="cursor-pointer rounded-md px-4 py-2 font-medium has-checked:bg-fg has-checked:text-bg has-focus-visible:outline-2 has-focus-visible:outline-offset-2 has-focus-visible:outline-rust"
            >
              <input
                type="radio"
                name="billing"
                id={period.toLowerCase()}
                value={period.toLowerCase()}
                defaultChecked={period === 'Monthly'}
                className="sr-only"
              />
              {period}
            </label>
          ))}
        </fieldset>
      </div>
      <div className="mt-4 overflow-hidden rounded-xl border border-line bg-card">
        <div className="grid gap-px bg-line md:grid-cols-2 lg:grid-cols-4">
          <section aria-labelledby="plan-free" className={plan}>
            <h3 id="plan-free" className="text-xl font-semibold">Free</h3>
            <p className="text-sm text-muted">
              <span className={amount}>$0</span> <span className="ms-1">MIT license</span>
            </p>
            <a className={`${secondary} block`} href="/docs/introduction/quick-start">
              Start with the CLI
            </a>
            <Benefits items={[
              'Record the original program’s behavior',
              'Compare outputs and run the gate locally',
              'Local MCP server and workflow skill',
              'No account required',
            ]} />
          </section>
          <section aria-labelledby="plan-pro" className={`${plan} shadow-[inset_0_3px_var(--rust)]`}>
            <div className="flex flex-wrap items-center gap-3">
              <h3 id="plan-pro" className="text-xl font-semibold text-rust">Pro</h3>
              <span className="rounded-full bg-brand-soft px-2.5 py-1 text-xs font-semibold group-has-[#yearly:checked]:hidden">Launch price</span>
            </div>
            <Rate rate={PRO} />
            {(['monthly', 'yearly'] as const).map((period) => (
              <a
                key={period}
                href={CHECKOUT_URL[period]}
                target="_blank"
                rel="noopener noreferrer"
                aria-describedby="checkout-terms"
                className={`mt-auto rounded-md border border-transparent bg-rust px-3 py-3 text-center text-sm font-semibold text-white hover:underline dark:text-[#160a04] ${
                  period === 'monthly' ? 'block group-has-[#yearly:checked]:hidden' : 'hidden group-has-[#yearly:checked]:block'
                }`}
              >
                Continue to Polar <span aria-hidden="true">↗</span>
                <span className="sr-only"> (opens in a new tab)</span>
              </a>
            ))}
            <Benefits items={[
              'One developer license for hosted MCP',
              'Is Rust worth it? Verdicts with speedup range and token cost',
              `${securityChecks.length} security checks with suggested fixes`,
              `All ${proSkills.length} migration skills`,
              'Unlimited crate lookups and porting recipes',
              'Claude Code, Codex, Cursor and VS Code',
            ]} />
            <div id="checkout-terms" className="text-sm leading-relaxed text-muted">
              <p className="group-has-[#yearly:checked]:hidden">
                Polar applies <strong>{LAUNCH.code}</strong> automatically for the first 100 monthly subscribers.
                Keep ${LAUNCH.monthly}/month while subscribed. That’s ${12 * LAUNCH.monthly} over 12 months before tax. Confirm at checkout.
              </p>
              <p className="hidden group-has-[#yearly:checked]:block">
                Billed ${PRO.yearly} annually. Twelve regular monthly payments total ${12 * PRO.monthly}. If eligible, staying on the monthly launch rate costs ${12 * LAUNCH.monthly} over 12 months. All totals before tax.
              </p>
            </div>
          </section>
          <section aria-labelledby="plan-team" className={plan}>
            <div className="flex flex-wrap items-center gap-3">
              <h3 id="plan-team" className="text-xl font-semibold">Team</h3>
              <span className="rounded-full bg-brand-soft px-2.5 py-1 text-xs font-semibold">2–25 seats</span>
            </div>
            <div className="text-sm text-muted">
              <p>
                <span className={amount}>${TEAM_SEAT.monthly}</span>
                <span className="ms-1 inline-block">/ seat / month</span>
              </p>
              <p className="mt-1">We set up each seat's key by hand for now, so Team starts with an email.</p>
            </div>
            <a
              href="mailto:hello@rustanything.ai?subject=Rust%20Anything%20Team%20quote"
              className={`${secondary} block`}
            >
              Email for a quote
            </a>
            <Benefits items={[
              'Everything in Pro for each developer',
              'One invoice for the team',
              'Priority email support',
            ]} />
          </section>
          <section aria-labelledby="plan-enterprise" className={plan}>
            <div className="flex flex-wrap items-center gap-3">
              <h3 id="plan-enterprise" className="text-xl font-semibold">Enterprise</h3>
              <span className="rounded-full bg-brand-soft px-2.5 py-1 text-xs font-semibold">26+ seats</span>
            </div>
            <p className="self-center text-base font-medium leading-snug">
              For larger organizations that need a tailored plan.
            </p>
            <a
              href="mailto:hello@rustanything.ai?subject=Rust%20Anything%20Enterprise"
              className={`${secondary} block`}
            >
              Contact sales
            </a>
            <Benefits items={[
              'Everything in Team',
              'Pricing based on your developer count',
              'Flexible seat changes across teams',
            ]} />
          </section>
        </div>
      </div>
      <div className="mt-5 flex flex-wrap justify-between gap-x-6 gap-y-3 text-sm leading-relaxed text-muted">
        <p>
          Maintain an open-source project? You may qualify for 12 months of Pro at no cost.{' '}
          <a href="#maintainers" className={link}>Check eligibility</a>
        </p>
        <p>
          Already subscribed? <a href="/pro/setup" className={link}>Set up Pro</a>
        </p>
      </div>
    </section>
  )
}
