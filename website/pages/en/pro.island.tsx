import SpeedBudget from '../../components/pro/SpeedBudget' with { island: 'load' }
import { securityChecks } from '../../lib/proSecurity'
import { proSkills } from '../../lib/proSkills'
import Navbar from '../../components/site/Navbar' with { island: 'load' }
import WaitlistForm from '../../components/pro/WaitlistForm' with { island: 'visible' }
import Pricing from '../../components/pro/Pricing' with { island: 'load' }
import { PORTAL_URL } from '../../lib/pro'
import LookupDemo from '../../components/pro/LookupDemo'
import SampleVerdict from '../../components/pro/SampleVerdict'
import CheckoutExample from '../../components/pro/CheckoutExample'
import SecurityChecks from '../../components/pro/SecurityChecks' with { island: 'load' }
import SkillCatalog from '../../components/pro/SkillCatalog'
import Faq from '../../components/pro/Faq'
import Footer from '../../components/site/Footer'
import { messages } from '../../lib/i18n'
import { localizedNav } from '../../lib/nav'

const LOCALE = 'en'
const link = 'text-fg underline underline-offset-4 hover:text-rust'

export default function Pro() {
  const m = messages(LOCALE)
  return (
    <div className="min-h-screen bg-bg text-fg">
      <header className="sticky top-0 z-50 border-b border-line bg-bg/85 backdrop-blur-md">
        <Navbar currentPath="/pro" locale={LOCALE} ui={m.ui} nav={localizedNav(LOCALE)} />
      </header>
      <div className="px-5 pt-7 pb-16 sm:px-8 sm:pt-12">
        <main id="main-content" className="mx-auto max-w-6xl outline-none" tabIndex={-1}>
          <div className="mb-7 grid items-center gap-5 lg:grid-cols-[1.4fr_1fr] lg:gap-10">
            <div>
              <h1 className="font-display text-[clamp(1.875rem,3.4vw,3rem)] leading-[1.08] font-semibold tracking-tight text-balance">
                Which function is worth porting to Rust?
              </h1>
              <p className="mt-3 max-w-xl leading-relaxed text-muted">
                Profile locally for free. Rust Anything Pro uses recorded ports to estimate speedups and token costs.
              </p>
              <div className="mt-4 flex flex-wrap items-center gap-x-5 gap-y-3 text-sm font-semibold">
                <a href="#sample-answer" className="rounded-md bg-fg px-4 py-3 text-bg hover:underline">View sample</a>
                <a href="/docs/concepts/worth-it" className={link}>Measure for free</a>
              </div>
            </div>
            <div className="rounded-xl border border-line bg-card p-4 sm:p-5">
              <p className="text-sm font-semibold">Python sample · 62% in one function</p>
              <dl className="my-3 flex gap-6 border-y border-line py-3 text-sm text-muted">
                <div><dt>Free CLI ceiling</dt><dd className="font-display text-xl font-semibold text-fg sm:text-2xl">2.63×</dd></div>
                <div><dt>Pro estimate</dt><dd className="font-display text-xl font-semibold text-rust sm:text-2xl">1.35–2.28×</dd></div>
              </dl>
              <p className="text-sm leading-snug text-muted">A 2× goal falls inside the estimate. Benchmark this function first.</p>
            </div>
          </div>
          <Pricing />
          <SpeedBudget />
          <section id="worth-it" aria-labelledby="worth-it-title" className="mt-12 grid scroll-mt-24 items-start gap-7 border-t border-line pt-10 lg:grid-cols-[1fr_1.15fr] lg:gap-14">
            <div>
              <h2 id="worth-it-title" className="max-w-md font-display text-3xl leading-tight font-semibold tracking-tight text-balance sm:text-4xl">
                Got a “worth a closer look” verdict?
              </h2>
              <p className="mt-4 max-w-xl text-base leading-relaxed text-muted">
                Check which function could meet your target. <a className={link} href="#sample-answer">Compare the free and Pro answers</a> for one Python job. If the free CLI says to keep the original, stop there.
              </p>
              <ul className="mt-5 max-w-xl space-y-2.5 text-[15px] leading-relaxed">
                <li><span className="font-medium text-fg">A realistic speedup range</span> <span className="text-muted">for each plan, below the measured ceiling, from recorded ports in your language.</span></li>
                <li><span className="font-medium text-fg">Token cost and pass rate</span> <span className="text-muted">from agent ports of similar size, so you know the budget before you start.</span></li>
                <li><span className="font-medium text-fg">Hot functions, a whole CLI app or an HTTP server.</span> <span className="text-muted">Whole apps add runtime startup and memory to the picture.</span></li>
                <li><span className="font-medium text-fg">Names stay local.</span> <span className="text-muted">Only refs like u1, numbers and public package names are sent.</span></li>
              </ul>
              <p className="mt-5 max-w-xl text-[15px] leading-relaxed text-muted">
                Start free with <code className="rounded bg-card px-1.5 py-0.5 text-[13px] text-fg">rust-anything worth-it . -- python3 bench.py</code>. Replace the command after <code>--</code> with your workload.
              </p>
              <p className="mt-3 leading-relaxed text-muted">
                The Pro estimate uses anonymous references, sizes, runtime shares and public package names. Code, file names and function names stay local. Review the request before sending it. Some languages have too few recorded ports for an estimate.
              </p>
              <div className="mt-5 flex flex-wrap gap-x-6 gap-y-2 text-[15px] font-medium">
                <a href="/docs/concepts/worth-it" className={link}>How the verdict works</a>
                <a href="/docs/guides/rustify#assess-a-project" className={link}>Assess in Rustify</a>
              </div>
            </div>
            <figure>
              <img
                src="/brand/rustify-assess-light.png"
                width={1180}
                height={1240}
                loading="lazy"
                alt="Rustify showing a Pro assessment for a sample Python project"
                className="w-full rounded-lg border border-line"
              />
              <figcaption className="mt-2 text-sm text-muted">Rustify’s Assess page with sample data. <a className={link} href="/brand/rustify-assess.gif">Watch the walkthrough</a></figcaption>
            </figure>
            <SampleVerdict />
          </section>
          <p className="mt-6 text-muted">
            Pro also includes <a href="#skills" className={link}>{proSkills.length} migration skills</a> and <a href="#security" className={link}>{securityChecks.length} local security checks</a>.
          </p>
          <SecurityChecks />
          <div className="mt-12 grid items-start gap-7 border-t border-line pt-10 lg:grid-cols-[1fr_1.1fr] lg:gap-14">
            <div>
              <h2 className="max-w-md font-display text-3xl leading-tight font-semibold tracking-tight text-balance sm:text-4xl">
                What changes when you switch HTTP clients?
              </h2>
              <p className="mt-4 max-w-xl text-base leading-relaxed text-muted">
                Ask Pro for a Rust replacement for Axios. It recommends Reqwest and flags a difference that can change how your app handles a failed request.
              </p>
              <p className="mt-4 max-w-xl leading-relaxed text-muted">
                Compare the responses before and after the suggested fix, then run the same check locally.
              </p>
              <div className="mt-5 flex flex-wrap gap-x-6 gap-y-2 text-[15px] font-medium">
                <a href="#skills" className={link}>Explore all {proSkills.length} skills</a>
                <a href="#case-study" className={link}>See the checkout case study</a>
              </div>
            </div>
            <LookupDemo />
          </div>
          <CheckoutExample />
          <SkillCatalog />
          <div className="mt-12 grid items-start gap-x-16 border-t border-line lg:grid-cols-[1.8fr_1fr]">
            <Faq />
            <div className="mt-12 space-y-8 text-[15px] leading-relaxed text-muted">
              <section id="setup" aria-labelledby="after-title">
                <h2 id="after-title" className="font-display text-xl font-semibold text-fg">
                  After checkout
                </h2>
                <p className="my-3">
                  Get your license key from Polar. Configure your MCP client locally, then try a package lookup to
                  confirm access.
                </p>
                <div className="flex flex-wrap gap-x-5 gap-y-2">
                  <a href="/pro/setup" className={link}>
                    View setup steps
                  </a>
                  <a href={PORTAL_URL} className={link}>
                    Customer portal
                  </a>
                </div>
              </section>
              <section aria-labelledby="help-title">
                <h2 id="help-title" className="font-display text-xl font-semibold text-fg">
                  Questions about Pro?
                </h2>
                <p className="mt-3">
                  Rust Anything is built by{' '}
                  <a className={link} href="/about">
                    Erkam Yaman
                  </a>
                  . For product or billing questions, email{' '}
                  <a className={link} href="mailto:hello@rustanything.ai">
                    hello@rustanything.ai
                  </a>
                  . Leave out your license key.
                </p>
              </section>
              <div data-nosnippet="">
                <details id="sell" className="group border-t border-line pt-5">
                  <summary className="flex cursor-pointer justify-between py-2 font-medium text-fg">
                    Interested in selling skills?{' '}
                    <span aria-hidden="true" className="group-open:rotate-45">
                      +
                    </span>
                  </summary>
                  <p className="mb-4 text-sm">Join the free seller waitlist for an email when submissions open.</p>
                  <noscript>
                    To join, email{' '}
                    <a className={link} href="mailto:hello@rustanything.ai?subject=Seller%20waitlist">
                      hello@rustanything.ai
                    </a>
                    .
                  </noscript>
                  <WaitlistForm
                    list="seller"
                    noteLabel="What do your skills do?"
                    notePlaceholder="Code review for Go, Terraform audits…"
                    button="Join the seller waitlist"
                    done="You’re on the seller waitlist. We’ll email you when submissions open."
                    secondary
                  />
                </details>
              </div>
            </div>
          </div>
        </main>
      </div>
      <Footer locale={LOCALE} />
    </div>
  )
}
