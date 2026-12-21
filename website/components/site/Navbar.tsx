import { useEffect, useRef, useState } from 'react'
import { createPortal } from 'react-dom'
import Logo from '../Logo'
import ThemeToggle, { useTheme } from './ThemeToggle'
import SearchDialog, { SearchButton } from './SearchDialog'
import { CloseIcon, GitHubIcon, HeartIcon, MenuIcon } from './icons'
import type { NavGroup } from '../../lib/nav'
import type { Messages } from '../../lib/messages/en'
import { LOCALES, hasTranslation, stripLocale, withLocale } from '../../lib/locales'
import { REPO_URL } from '../../lib/site'

function RustifyLink({ current }: { current: boolean }) {
  return (
    <a
      href="/docs/guides/rustify"
      className="inline-flex h-9 shrink-0 items-center gap-1.5 rounded-md px-2 text-sm font-medium text-fg/80 hover:bg-bg-soft hover:text-fg aria-[current=page]:text-rust"
      title="Rustify desktop app"
      aria-current={current ? 'page' : undefined}
    >
      <img src="/brand/rustify.svg" width={20} height={20} alt="" />
      Rustify
    </a>
  )
}

function LanguageMenu({ currentPath, locale, label }: { currentPath: string; locale: string; label: string }) {
  const rest = stripLocale(currentPath)
  const choices = LOCALES.filter((l) => hasTranslation(rest, l.code))
  const current = LOCALES.find((l) => l.code === locale) ?? LOCALES[0]
  const ref = useRef<HTMLDetailsElement>(null)

  useEffect(() => {
    const close = () => ref.current?.removeAttribute('open')
    const onDown = (e: MouseEvent) => {
      if (ref.current && !ref.current.contains(e.target as Node)) close()
    }
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && ref.current?.open) {
        close()
        ref.current.querySelector('summary')?.focus()
      }
    }
    document.addEventListener('mousedown', onDown)
    document.addEventListener('keydown', onKey)
    return () => {
      document.removeEventListener('mousedown', onDown)
      document.removeEventListener('keydown', onKey)
    }
  }, [])

  if (choices.length < 2) return null
  return (
    <details ref={ref} className="lang-menu relative">
      <summary
        className="inline-flex h-9 cursor-pointer list-none items-center gap-1.5 rounded-md px-2 text-sm text-fg/80 hover:bg-bg-soft hover:text-fg"
        title={label}
      >
        <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" aria-hidden>
          <circle cx="12" cy="12" r="9" />
          <path d="M3 12h18M12 3c2.5 2.7 3.8 5.7 3.8 9s-1.3 6.3-3.8 9c-2.5-2.7-3.8-5.7-3.8-9S9.5 5.7 12 3z" />
        </svg>
        <span className="sr-only">{label} </span>
        <span className="hidden font-mono text-xs uppercase tracking-wide sm:inline">{current.code.toUpperCase()}</span>
      </summary>
      <div className="absolute end-0 top-11 z-[70] w-[24rem] max-sm:fixed max-sm:inset-x-3 max-sm:top-[4.25rem] max-sm:w-auto rounded-xl border border-line bg-bg p-2 shadow-2xl">
        <div className="px-2 pb-1.5 pt-1 text-sm font-medium text-muted">{label}</div>
        <ul className="thin-scrollbar grid max-h-[75vh] grid-cols-2 gap-0.5 overflow-y-auto">
          {choices.map((l) => {
            const on = l.code === locale
            return (
              <li key={l.code}>
                <a
                  href={withLocale(rest, l.code)}
                  lang={l.lang}
                  hrefLang={l.lang}
                  aria-current={on ? 'true' : undefined}
                  className={`flex items-center gap-2 rounded-md px-2 py-1.5 text-sm ${on ? 'bg-brand-soft font-semibold text-brand-ink' : 'text-fg/85 hover:bg-bg-soft hover:text-fg'}`}
                  onClick={() => {
                    try {
                      localStorage.setItem('locale', l.code)
                    } catch {}
                  }}
                >
                  <span className="min-w-0 flex-1 truncate">{l.name}</span>
                  {on && (
                    <svg
                      width="14"
                      height="14"
                      viewBox="0 0 24 24"
                      fill="none"
                      stroke="currentColor"
                      strokeWidth="3"
                      aria-hidden
                    >
                      <path d="M5 12l5 5L20 7" />
                    </svg>
                  )}
                </a>
              </li>
            )
          })}
        </ul>
      </div>
    </details>
  )
}

export default function Navbar({
  currentPath,
  locale = 'en',
  ui,
  nav,
}: {
  currentPath: string
  locale?: string
  ui: Messages['ui']
  nav: NavGroup[]
}) {
  const L = (p: string) => withLocale(p, locale)
  const LINKS = [
    { title: ui.docs, href: L('/docs/introduction/what-is-rust-anything'), match: '/docs/' },
    { title: ui.languages, href: L('/docs/languages/overview'), match: '/docs/languages/' },
    { title: ui.realWorld, href: L('/docs/real-world/overview'), match: '/docs/real-world/' },
  ]
  const theme = useTheme()
  const [ready, setReady] = useState(false)
  const [searchOpen, setSearchOpen] = useState(false)
  const menu = useRef<HTMLDialogElement>(null)
  const [menuOpen, setMenuOpen] = useState(false)

  useEffect(() => {
    setReady(true)
    const onKey = (e: KeyboardEvent) => {
      if (menu.current?.open) return
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault()
        setSearchOpen((o) => !o)
      } else if (e.key === '/' && !(e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement)) {
        e.preventDefault()
        setSearchOpen(true)
      }
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [])

  useEffect(() => {
    if (!menuOpen) return
    const dialog = menu.current
    const overflow = document.body.style.overflow
    document.body.style.overflow = 'hidden'
    dialog?.showModal()
    const desktop = matchMedia('(min-width: 64rem)')
    const close = () => dialog?.close()
    desktop.addEventListener('change', close)
    return () => {
      desktop.removeEventListener('change', close)
      document.body.style.overflow = overflow
    }
  }, [menuOpen])

  const path = stripLocale(currentPath)
  const active = (match: string) =>
    match === '/docs/'
      ? path !== '/docs/guides/rustify' && path.startsWith(match) && !LINKS.slice(1).some((l) => path.startsWith(l.match))
      : path.startsWith(match)

  return (
    <div className="mx-auto flex h-16 max-w-[1440px] items-center gap-4 px-4 sm:px-6">
      <a href={L('/')} className="shrink-0 font-display text-[17px] font-bold" aria-label={ui.home}>
        <Logo size={32} compact />
      </a>
      <div className="ms-auto flex items-center gap-0.5 sm:gap-1">
        <nav className="me-3 hidden items-center gap-1 border-line pe-3 lg:flex lg:border-e" aria-label={ui.menu}>
          {LINKS.map((l) => (
            <a
              key={l.href}
              href={l.href}
              className={`inline-flex h-9 items-center whitespace-nowrap rounded-md px-2 text-sm font-medium xl:px-3 ${active(l.match) ? 'font-semibold text-fg' : 'text-fg/80 hover:bg-bg-soft hover:text-fg'}`}
              aria-current={active(l.match) ? 'page' : undefined}
            >
              {l.title}
            </a>
          ))}
          <RustifyLink current={path === '/docs/guides/rustify'} />
          <a
            href="/pro"
            className="ms-1 inline-flex h-8 items-center rounded-md border border-rust/35 bg-rust/10 hover:bg-rust/15 px-3 text-sm font-semibold text-[#94370d] dark:text-rust hover:underline"
            aria-current={path === '/pro' ? 'page' : undefined}
          >
            Pro
          </a>
        </nav>
        <a
          href="/pro"
          className="me-1 inline-flex h-8 items-center rounded-md border border-rust/35 bg-rust/10 hover:bg-rust/15 px-2 text-sm font-semibold text-[#94370d] dark:text-rust lg:hidden"
          aria-current={currentPath.endsWith('/pro') ? 'page' : undefined}
        >
          Pro
        </a>
        <SearchButton disabled={!ready} ui={ui} compact onOpen={() => setSearchOpen(true)} />
        <div className="hidden lg:block">
          <ThemeToggle ui={ui} theme={theme} />
        </div>
        <LanguageMenu currentPath={currentPath} locale={locale} label={ui.language} />
        <a
          href={REPO_URL}
          className="hidden h-9 w-9 items-center justify-center rounded-md text-fg/80 hover:text-fg sm:inline-flex"
          aria-label={ui.github}
        >
          <GitHubIcon className="h-[22px] w-[22px]" />
        </a>
        <a
          href="https://github.com/sponsors/erkamyaman"
          className="group hidden h-9 items-center justify-center gap-1.5 rounded-md px-2 text-sm text-fg/80 hover:text-fg sm:inline-flex"
          aria-label={ui.sponsor}
          title={ui.sponsor}
        >
          <HeartIcon className="h-[18px] w-[18px] fill-transparent stroke-current stroke-2 transition-colors group-hover:fill-current motion-reduce:transition-none" />
        </a>
        <button
          type="button"
          className="inline-flex h-9 w-9 items-center justify-center rounded-md text-fg/80 hover:text-fg lg:hidden"
          onClick={() => setMenuOpen(true)}
          disabled={!ready}
          aria-label={ui.openMenu}
          aria-expanded={menuOpen}
        >
          <MenuIcon />
        </button>
      </div>

      {menuOpen &&
        createPortal(
          <dialog
            ref={menu}
            className="fixed inset-0 m-0 h-dvh max-h-none w-screen max-w-none bg-transparent backdrop:bg-black/50"
            aria-label={ui.menu}
            onClose={() => setMenuOpen(false)}
          >
            <button
              type="button"
              tabIndex={-1}
              aria-label={ui.closeMenu}
              className="absolute inset-0 cursor-default"
              onClick={() => menu.current?.close()}
            />
            <div className="absolute inset-y-0 end-0 flex w-[min(20rem,88vw)] flex-col border-s border-line bg-bg text-fg">
              <div className="flex h-16 items-center justify-between border-b border-line px-4">
                <span className="font-display font-bold">
                  <Logo size={26} />
                </span>
                <button
                  type="button"
                  className="inline-flex h-9 w-9 items-center justify-center rounded-md text-muted hover:text-fg"
                  autoFocus
                  onClick={() => menu.current?.close()}
                  aria-label={ui.closeMenu}
                >
                  <CloseIcon />
                </button>
              </div>
              <nav className="thin-scrollbar flex-1 overflow-y-auto px-3 py-4" aria-label={ui.docs}>
                <div className="mb-4 flex flex-col">
                  <a
                    href="/pro"
                    className="mb-1 self-start rounded-md border-2 border-rust px-2 py-0.5 text-sm font-semibold text-rust"
                  >
                    Pro
                  </a>
                  <RustifyLink current={path === '/docs/guides/rustify'} />
                  {LINKS.map((l) => (
                    <a key={l.href} href={l.href} className="rounded-md px-2 py-1.5 text-sm font-semibold">
                      {l.title}
                    </a>
                  ))}
                </div>
                {nav.map((g) => (
                  <div key={g.title} className="mb-4">
                    <div className="mb-1 px-2 text-xs font-semibold text-muted">{g.title}</div>
                    <ul>
                      {g.items.map((i) => (
                        <li key={i.path}>
                          <a
                            href={i.path}
                            className={`block rounded-md px-2 py-1.5 text-sm ${i.path === currentPath ? 'bg-brand-soft font-medium text-brand-ink' : 'text-fg/80 hover:bg-bg-soft'}`}
                          >
                            {i.title}
                          </a>
                        </li>
                      ))}
                    </ul>
                  </div>
                ))}
              </nav>
              <div className="border-t border-line px-3 py-3">
                <ThemeToggle withLabel ui={ui} theme={theme} />
              </div>
            </div>
          </dialog>,
          document.body,
        )}

      <SearchDialog open={searchOpen} onClose={() => setSearchOpen(false)} ui={ui} locale={locale} />
    </div>
  )
}
