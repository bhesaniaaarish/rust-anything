import useCopy from '../useCopy'
import { useRef, useState } from 'react'
import { AgentCopyIcon, GitHubIcon } from '../site/icons'
import { REPO_URL } from '../../lib/site'
import { fill, withLocale } from '../../lib/locales'
import type { Messages } from '../../lib/messages/en'

type Lang = {
  name: string
  file: string
  bridge: string
  proof?: { what: string; total: number }
}

const LANGS: Lang[] = [
  {
    name: 'TypeScript',
    file: 'src/words.ts',
    bridge: 'napi-rs',
    proof: { what: 'Fuse.js', total: 3414 },
  },
  {
    name: 'JavaScript',
    file: 'lib/words.js',
    bridge: 'napi-rs',
    proof: { what: 'json-server', total: 514 },
  },
  {
    name: 'Python',
    file: 'words.py',
    bridge: 'PyO3',
    proof: { what: 'CPython colorsys', total: 2400 },
  },
  {
    name: 'Go',
    file: 'words.go',
    bridge: 'cgo',
    proof: { what: 'Go path', total: 2642 },
  },
  {
    name: 'Ruby',
    file: 'words.rb',
    bridge: 'magnus',
    proof: { what: 'shellwords', total: 1617 },
  },
  {
    name: 'Java',
    file: 'Words.java',
    bridge: 'JNI',
    proof: { what: 'JDK facade', total: 4492 },
  },
  {
    name: 'C',
    file: 'words.c',
    bridge: 'extern "C"',
    proof: { what: 'glibc facade', total: 1859 },
  },
  {
    name: 'PHP',
    file: 'words.php',
    bridge: 'ext-ffi',
    proof: { what: 'PEAR XML_Util', total: 1838 },
  },
  {
    name: 'C#',
    file: 'Words.cs',
    bridge: 'P/Invoke',
    proof: { what: 'Google.Protobuf', total: 2941 },
  },
  {
    name: 'Kotlin',
    file: 'Words.kt',
    bridge: 'JNI',
  },
  {
    name: 'PowerShell',
    file: 'Words.psm1',
    bridge: 'P/Invoke',
  },
  {
    name: 'Swift',
    file: 'Words.swift',
    bridge: 'C ABI',
  },
]

const SHOWN = [0, 2, 3, 5]

export default function Hero({ t, locale = 'en' }: { t: Messages['hero']; locale?: string }) {
  const [i, setI] = useState(0)
  const { copy, copied, failed } = useCopy(t.agentPrompt)
  const tabs = useRef<(HTMLButtonElement | null)[]>([])
  const lang = LANGS[i]
  const count = lang.proof?.total ?? 0
  const pick = (n: number) => setI(n)

  const onKey = (e: React.KeyboardEvent) => {
    if (!['ArrowRight', 'ArrowLeft', 'ArrowDown', 'ArrowUp'].includes(e.key)) return
    e.preventDefault()
    const at = SHOWN.indexOf(i)
    const row = (at + (e.key === 'ArrowDown' || e.key === 'ArrowRight' ? 1 : SHOWN.length - 1)) % SHOWN.length
    pick(SHOWN[row])
    tabs.current[row]?.focus()
  }

  return (
    <section className="hero" aria-labelledby="hero-title">
      <div className="wrap hero-grid">
        <div className="hero-copy">
          <a className="announce" href={locale === 'en' ? '/pro#sample-answer' : '/pro'}>
            <span className="announce-tag">Pro</span>
            <span className="announce-text">{t.announce}</span>
            <span className="announce-go" aria-hidden="true">
              <svg width="14" height="14" viewBox="0 0 16 16" fill="none">
                <path d="M6 3.5 10.5 8 6 12.5" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" />
              </svg>
            </span>
          </a>
          <h1 id="hero-title">
            {t.title1}{' '}
            <span className="line2">{t.title2}</span>
          </h1>
          <p className="sub">{t.sub}</p>
          <div className="actions">
            <a className="btn btn-primary" href={withLocale('/docs/introduction/quick-start', locale)}>
              {t.cta}
            </a>
            <a className="btn btn-quiet" href={REPO_URL}>
              <GitHubIcon />
              {t.source}
            </a>
          </div>
          {locale === 'en' && (
            <a className="rustify-link" href="/docs/guides/rustify">
              <img src="/brand/rustify.svg" width={44} height={44} alt="" />
              <span>
                <strong>Rustify</strong> <span className="text-muted">Desktop app for Mac</span>
                <span className="block text-sm">Port a CLI or HTTP server to Rust.</span>
              </span>
              <span aria-hidden="true" className="text-rust">→</span>
            </a>
          )}
          <div className="agent-prompt">
            <span className="agent-trail" aria-hidden>
              <svg>
                <rect className="tail" pathLength={100} />
                <rect pathLength={100} />
              </svg>
              <span className="walker">
                <img src="/logo-mark-96.webp" alt="" width={16} height={16} />
              </span>
            </span>
            <div className="agent-head">
              <span className="agent-label">{t.agentLabel}</span>
              <button type="button" onClick={copy}>
                <AgentCopyIcon copied={copied} />
                <span className="swap-label" aria-live="polite">
                  <span aria-hidden={copied} data-on={!copied}>{t.copy}</span>
                  <span aria-hidden={!copied} data-on={copied}>{t.copied}</span>
                </span>
              </button>
            </div>
            <p>{t.agentPrompt}</p>
            {failed && <p role="status" lang="en">Select the prompt and copy it manually.</p>}
          </div>
        </div>

        <div className="flow">
          <div className="flow-card">
            <div className="flow-grid">
              <div className="flow-col">
                <div className="flow-label">{t.sourceLanguage}</div>
                <div role="tablist" aria-label={t.sourceLanguage} onKeyDown={onKey} className="flow-list">
                  {SHOWN.map((n, row) => {
                    const l = LANGS[n]
                    return (
                      <button
                        key={l.name}
                        ref={(el) => {
                          tabs.current[row] = el
                        }}
                        role="tab"
                        type="button"
                        aria-selected={n === i}
                        tabIndex={n === i ? 0 : -1}
                        className={`flow-node${n === i ? ' on' : ''}`}
                        onClick={() => pick(n)}
                      >
                        {l.name}
                      </button>
                    )
                  })}
                </div>
              </div>

              <div className="flow-core">
                <div className="flow-core-title">
                  <img src="/logo-mark-96.webp" width={22} height={22} alt="" />
                  <span>
                    <span className="rust">Rust</span> Anything
                  </span>
                </div>
                <div className="flow-step done">
                  record<span>{lang.proof ? lang.proof.total.toLocaleString('en-US') : '...'}</span>
                </div>
                <div className="flow-step done">
                  diff
                  <span>{lang.proof ? `${count.toLocaleString('en-US')} / ${lang.proof.total.toLocaleString('en-US')}` : '...'}</span>
                </div>
                <div className={`flow-step${lang.proof ? ' on' : ''}`}>
                  gate<span>{lang.proof ? 'pass' : ''}</span>
                </div>
              </div>

              <div className="flow-col">
                <div className="flow-label">{t.bridge}</div>
                <div className="flow-list">
                  {SHOWN.map((n) => (
                    <div key={n} className={`flow-node out${n === i ? ' on' : ''}`}>
                      {LANGS[n].bridge}
                    </div>
                  ))}
                </div>
              </div>
            </div>
            <div className="flow-also">
              {LANGS.filter((_, n) => !SHOWN.includes(n))
                .map((l) => l.name)
                .join(', ')}
            </div>
          </div>

          <div className="flow-result">
            <span className="flow-chip">{lang.name}</span>
            <code>{lang.file}</code>
            <span className="what">
              {lang.proof
                ? fill(t.verified, {
                    lang: lang.name,
                    what: lang.proof.what,
                    count: `${count.toLocaleString('en-US')} / ${lang.proof.total.toLocaleString('en-US')}`,
                  })
                : fill(t.tested, { lang: lang.name })}
            </span>
            <span className={`state${lang.proof ? ' ok' : ''}`}>
              {lang.proof ? 'match' : 'fixture'}
            </span>
          </div>
          <a className="flow-foot underline underline-offset-4" href="/verify#replay" lang="en">
            See a failed HTTP replay and the fix
          </a>
        </div>
      </div>
    </section>
  )
}
