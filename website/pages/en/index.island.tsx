import { PRO, TEAM_SEAT } from '../../lib/pro'
import Navbar from '../../components/site/Navbar' with { island: 'load' }
import ShippingReplay from '../../components/landing/ShippingReplay' with { island: 'load' }
import Hero from '../../components/landing/Hero' with { island: 'load' }
import InstallBox from '../../components/landing/InstallBox' with { island: 'visible' }
import Home from '../../components/landing/Home'
import Footer from '../../components/site/Footer'
import { messages } from '../../lib/i18n'
import { localizedNav } from '../../lib/nav'

const LOCALE = 'en'

export default function Index() {
  const m = messages(LOCALE)
  return (
    <div className="bg-bg text-fg">
      <header className="sticky top-0 z-50 border-b border-line bg-bg/85 backdrop-blur-md">
        <Navbar currentPath="/" locale={LOCALE} ui={m.ui} nav={localizedNav(LOCALE)} />
      </header>
      <main id="main-content">
        <Home
          locale={LOCALE}
          hero={<><Hero t={m.hero} locale={LOCALE} /><ShippingReplay /></>}
          install={<InstallBox ui={m.ui} agent={[m.home.agentPrompt, m.home.agentRestart]} />}
        />
        <section aria-labelledby="plan-summary" className="mx-auto max-w-5xl px-6 py-12">
          <div className="rounded-xl border border-line bg-card p-6">
            <h2 id="plan-summary" className="font-display text-2xl font-semibold">Start free. Add Pro when you need it.</h2>
            <p className="mt-3 leading-relaxed">The open-source CLI is free under MIT. Pro adds migration skills and local security checks for {`$${PRO.monthly}/month or $${PRO.yearly}/year. Team is $${TEAM_SEAT.monthly}`} per seat per month by quote.</p>
            <a className="mt-4 inline-block font-semibold text-rust underline underline-offset-4" href="/pro">Compare plans and see the current Polar offer →</a>
          </div>
        </section>
      </main>
      <Footer locale={LOCALE} />
    </div>
  )
}
