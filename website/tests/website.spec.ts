import { expect, test } from '@playwright/test'
import { createRequire } from 'node:module'
import { securityChecks } from '../lib/proSecurity'
import { CHECKOUT_URL, LAUNCH, PRO, TEAM_SEAT } from '../lib/pro'

declare const axe: typeof import('axe-core')
const require = createRequire(import.meta.url)

// Exercise the production build without contacting checkout, analytics or email services.
test.beforeEach(async ({ page, baseURL }) => {
  await page.route('**/*', (route) =>
    new URL(route.request().url()).origin === baseURL ? route.continue() : route.abort(),
  )
})

test('HydraLabs links to pricing in both sponsor placements', async ({ page }) => {
  await page.goto('/')
  const href = 'https://www.hydralabs.ai/pricing'
  const card = page.locator('.sponsor-tier').filter({ hasText: 'HydraLabs' })
  for (const link of [page.locator('.band').getByRole('link', { name: 'HydraLabs' }), card]) {
    await expect(link).toHaveAttribute('href', href)
    await expect(link).toHaveAttribute('rel', 'sponsored')
  }
  await expect(card).toContainText('Company sponsor')
  for (const [width, columns] of [[390, 1], [640, 2], [1080, 4]]) {
    await page.setViewportSize({ width, height: 800 })
    await card.scrollIntoViewIfNeeded()
    const grid = page.locator('.sponsor-tiers')
    const tracks = await grid.evaluate(el => getComputedStyle(el).gridTemplateColumns.split(' ').length)
    expect(tracks).toBe(columns)
    expect(await grid.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true)
  }
  await expect(card.locator('img')).toHaveJSProperty('naturalWidth', 240)
})

test('the contributor link uses the same count as the heading', async ({ page }) => {
  await page.goto('/')
  const title = await page.locator('#people-title').innerText()
  const count = /Built by (\d+\+?) contributors/.exec(title)?.[1]
  expect(count).toBeTruthy()
  if (Number.parseInt(count!, 10) >= 100) expect(count).toMatch(/^\d+00\+$/)
  const link = page.locator('.people-all')
  await expect(link).toHaveText(`Show all ${count} contributors`)
  await expect(link).toHaveAttribute('href', 'https://github.com/erkamyaman/rust-anything/graphs/contributors')
})

for (const width of [320, 1360]) {
  test(`inspect the Three-rs curve sweep at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 850 })
    await page.goto('/verify#three-rs')
    await expect(page.locator('body')).not.toContainText('\\n\\n')
    const table = page.getByRole('table', { name: 'Rust batch throughput relative to Three.js' })
    await expect(table.getByRole('rowheader')).toHaveCount(10)
    await expect(table.locator('tr').filter({ has: page.getByRole('rowheader', { name: '50', exact: true }) })).toContainText('14 / 15')
    await expect(page.getByRole('link', { name: 'Thomas O’Neill' })).toHaveAttribute('href', 'https://github.com/oneilltomhq')
    await expect(page.getByRole('link', { name: 'three-rs', exact: true })).toHaveAttribute('href', 'https://github.com/oneilltomhq/three-rs')
    await expect(page.getByRole('link', { name: 'All 150 timing pairs' })).toHaveAttribute('href', /three-rs-sweeps\.json$/)
    expect(await page.locator('body').evaluate(body => body.scrollWidth)).toBeLessThanOrEqual(width)
  })
}

for (const width of [320, 390, 768, 1024, 1360]) {
  test(`compare free, monthly and yearly plans at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 850 })
    await page.goto('/pro')
    const pricing = page.getByRole('region', { name: 'Rust Anything Pro pricing' })
    const intro = page.getByRole('heading', { level: 1 })
    await expect(intro).toHaveText('Which function is worth porting to Rust?')
    await expect(intro).toBeInViewport()
    expect(await intro.evaluate(el => el.getBoundingClientRect().bottom <=
      document.getElementById('pricing-title')!.getBoundingClientRect().top)).toBe(true)
    await expect(pricing.getByRole('heading', { level: 3 })).toHaveText(['Free', 'Pro', 'Team', 'Enterprise'])
    await expect(pricing.getByRole('region', { name: 'Pro', exact: true }).locator('s')).toHaveText(`$${PRO.monthly}`)
    await expect(pricing.getByText(`$${LAUNCH.monthly}`, { exact: true })).toBeVisible()
    const team = pricing.getByRole('region', { name: 'Team' })
    await expect(team.getByText(`$${TEAM_SEAT.monthly}`, { exact: true })).toBeVisible()
    await expect(team.getByRole('link', { name: 'Email for a quote' })).toHaveAttribute('href', /^mailto:hello@rustanything.ai/)
    const checkout = pricing.getByRole('link', { name: /Continue to Polar/ })
    await expect(checkout).toHaveAttribute('href', CHECKOUT_URL.monthly)
    await expect(pricing.getByText('$0', { exact: true })).toBeInViewport()
    expect(await pricing.evaluate((el) => ['security', 'lookup', 'case-study', 'skills'].every((id) =>
      el.getBoundingClientRect().bottom <= document.getElementById(id)!.getBoundingClientRect().top,
    ))).toBe(true)
    if (width >= 1024) {
      await expect(pricing.getByRole('link', { name: 'Contact sales' })).toBeInViewport()
      await expect(checkout).toBeInViewport()
    }
    const coupon = page.getByText(LAUNCH.code, { exact: true })
    await expect(coupon).toBeVisible()
    await expect(checkout).toHaveAccessibleDescription(/automatically for the first 100/)
    const monthly = page.getByRole('radio', { name: 'Monthly' })
    await monthly.press('ArrowRight')
    await expect(page.getByRole('radio', { name: 'Yearly' })).toBeChecked()
    await expect(coupon).toBeHidden()
    await expect(team.getByRole('link')).toHaveAttribute('href', /^mailto:hello@rustanything.ai/)
    await expect(page.getByText('Billed $190 annually.', { exact: false })).toBeVisible()
    await expect(page.getByText(`$${PRO.yearly}`, { exact: true })).toBeVisible()
    await expect(page.getByText(`$${PRO.monthly}`, { exact: true })).toBeHidden()
    if (width >= 768) {
      const tops = await pricing.locator('section > a:visible').evaluateAll((links) => links.map((link) => link.getBoundingClientRect().top))
      expect(tops).toHaveLength(4)
      expect(Math.abs(tops[0] - tops[1])).toBeLessThan(1)
      expect(Math.abs(tops[2] - tops[3])).toBeLessThan(1)
      if (width >= 1024) expect(Math.max(...tops) - Math.min(...tops)).toBeLessThan(1)
    }
    await expect(checkout).toHaveAttribute('href', CHECKOUT_URL.yearly)
    await checkout.scrollIntoViewIfNeeded()
    await expect(checkout).toBeInViewport()
    const box = await checkout.boundingBox()
    expect(box!.x).toBeGreaterThanOrEqual(0)
    expect(box!.x + box!.width).toBeLessThanOrEqual(width)
    await page.getByText('Monthly', { exact: true }).click()
    await expect(coupon).toBeVisible()
  })
}

test('Enterprise requests go to sales and checkout periods have distinct destinations', async ({ page }) => {
  await page.goto('/pro')
  await expect(page.getByRole('link', { name: 'Contact sales' })).toHaveAttribute(
    'href', 'mailto:hello@rustanything.ai?subject=Rust%20Anything%20Enterprise',
  )
  const enterprise = page.getByRole('region', { name: 'Enterprise' })
  await expect(enterprise).toContainText('26+ seats')
  await expect(enterprise.locator('a + ul')).toBeVisible()
  expect(CHECKOUT_URL.monthly).not.toEqual(CHECKOUT_URL.yearly)
})

test('setup never asks for a key or copies one into a prompt', async ({ page }) => {
  await page.goto('/pro/setup')
  await expect(page.locator('main input, main textarea')).toHaveCount(0)
  await expect(page.locator('main')).not.toContainText('RA_PRO-')
  for (const name of ['Claude Code', 'Codex', 'Cursor', 'VS Code']) {
    await page.locator('main summary').filter({ hasText: name }).click()
    const snippet = await page.locator('details[name=client][open] code').innerText()
    expect(snippet).toContain('https://mcp.rustanything.ai/mcp')
    expect(snippet).toContain('RUST_ANYTHING_PRO_KEY')
    if (name === 'VS Code') {
      const config = JSON.parse(snippet).mcpServers['rust-anything-pro']
      expect(config.type).toBe('http')
      expect(config.headers.Authorization).toBe('Bearer ${RUST_ANYTHING_PRO_KEY}')
    }
    if (name === 'Cursor' || name === 'VS Code') expect(() => JSON.parse(snippet)).not.toThrow()
  }
  await expect(page.getByText(/Use rust-anything-pro to call crate_lookup/)).toBeVisible()
})

test('seller signup requires a positive acknowledgement and preserves failed submissions', async ({ page }) => {
  const replies = [
    { status: 200, json: {} },
    { status: 503, json: {} },
    { status: 200, json: { ok: true } },
  ]
  let requests = 0
  await page.route('**/api/waitlist', async (route) => {
    expect(route.request().method()).toBe('POST')
    expect(route.request().postDataJSON()).toMatchObject({ list: 'seller', email: 'test@example.org' })
    await route.fulfill(replies[requests++])
  })
  await page.goto('/pro')
  await page.locator('#sell summary').click()
  const submit = page.getByRole('button', { name: 'Join the seller waitlist' })
  await submit.click()
  expect(requests).toBe(0)
  const email = page.getByLabel('Email', { exact: true })
  await email.fill('test@example.org')
  for (let n = 1; n <= 2; n++) {
    await submit.click()
    await expect.poll(() => requests).toBe(n)
    await expect(page.getByRole('alert')).toBeVisible()
    await expect(email).toHaveValue('test@example.org')
  }
  await submit.click()
  await expect(page.locator('#sell').getByRole('status')).toContainText('seller waitlist')
  expect(requests).toBe(3)
})

test('desktop and mobile share one theme even when storage is blocked', async ({ page }) => {
  await page.addInitScript(() => {
    Object.defineProperty(window, 'localStorage', {
      get() {
        throw new Error('Unavailable')
      },
    })
  })
  await page.goto('/pro')
  await page.getByRole('button', { name: /Theme.*Switch to Light/ }).click()
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'light')
  await page.setViewportSize({ width: 390, height: 820 })
  await page.getByRole('button', { name: 'Open menu' }).click()
  await expect(page.getByRole('button', { name: /Theme.*Switch to System/ })).toBeVisible()
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'light')
})

test('a manual mobile selection stops following system changes', async ({ page }) => {
  await page.addInitScript(() => localStorage.setItem('theme', 'system'))
  await page.emulateMedia({ colorScheme: 'light' })
  await page.setViewportSize({ width: 390, height: 820 })
  await page.goto('/pro')
  await page.getByRole('button', { name: 'Open menu' }).click()
  await page.getByRole('button', { name: /Theme.*Switch to Dark/ }).click()
  await page.getByRole('button', { name: /Theme.*Switch to Light/ }).click()
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'light')
  await page.keyboard.press('Escape')
  await page.emulateMedia({ colorScheme: 'dark' })
  await page.setViewportSize({ width: 1360, height: 820 })
  await expect(page.getByRole('button', { name: /Theme.*Switch to System/ })).toBeVisible()
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'light')
})

test('the menu stays in reach on narrow LTR and RTL pages', async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 800 })
  for (const path of ['/', '/ar', '/tr', '/docs/introduction/quick-start']) {
    await page.goto(path)
    await page.evaluate(() => document.fonts.ready)
    await expect(page.locator('header button[aria-expanded]')).toBeInViewport({ ratio: 1 })
  }
})

test('mobile navigation keeps focus and a failed docs search can recover', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 820 })
  await page.goto('/tr')
  await page.locator('header a[href="/pro"]:visible').click()
  const menu = page.getByRole('button', { name: 'Open menu' })
  await menu.click()
  await expect(page.getByRole('dialog')).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(menu).toBeFocused()
  await page.route('**/search-index.en.json', (route) => route.fulfill({ status: 503 }), { times: 1 })
  const search = page.getByRole('button', { name: 'Search the docs' })
  await search.click()
  await expect(page.getByRole('alert')).toContainText('unavailable')
  await page.keyboard.press('Escape')
  await expect(search).toBeFocused()
  await search.click()
  await page.getByRole('combobox').fill('pricing')
  await expect(page.getByRole('option').first()).toHaveAttribute('href', '/pro')
})

test('plans, setup and replay evidence are usable without client JavaScript', async ({ browser, baseURL }) => {
  const page = await browser.newPage({ baseURL, javaScriptEnabled: false })
  try {
    await page.goto('/pro')
    await page.getByText('Inspect the lookup').click()
    await expect(page.locator('#lookup pre').first()).toContainText('crate_lookup')
    await page.getByText('See each result and rerun').click()
    await expect(page.getByRole('table', { name: 'HTTP status decisions' })).toBeVisible()
    const checkout = page.getByRole('link', { name: /Continue to Polar/ })
    await expect(checkout).toHaveAttribute('href', CHECKOUT_URL.monthly)
    await page.getByText('Yearly', { exact: true }).click()
    await expect(checkout).toHaveAttribute('href', CHECKOUT_URL.yearly)
    await expect(page.getByText(LAUNCH.code, { exact: true })).toBeHidden()
    await expect(page.getByText('$190', { exact: true })).toBeVisible()
    await page.locator('#sell summary').click()
    await expect(page.locator('#seller-email')).toBeHidden()
    await page.getByRole('link', { name: 'Set up Pro' }).click()
    await page.locator('main summary').filter({ hasText: 'VS Code' }).click()
    await expect(page.locator('details[open] code')).toContainText('mcpServers')
    await page.goto('/verify#replay')
    await page.locator('#replay summary').filter({ hasText: 'What did' }).click()
    await expect(page.getByRole('table', { name: 'Recorded HTTP responses' })).toBeVisible()
    await page.locator('#replay summary').filter({ hasText: 'Run this check locally' }).click()
    await expect(page.locator('#replay details code')).toHaveText('python3 scripts/replay-proof.py')
  } finally {
    await page.close()
  }
})

for (const theme of ['light', 'dark']) {
  test(`accessible buyer pages in ${theme} mode`, async ({ page }) => {
    await page.addInitScript((value) => localStorage.setItem('theme', value), theme)
    for (const path of ['/', '/pro', '/pro/setup', '/verify', '/docs/introduction/quick-start']) {
      await page.goto(path)
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme)
      await expect(page.getByRole('button', { name: 'Search the docs' })).toBeEnabled()
      await page.evaluate(() => document.fonts.ready)
      await page.addScriptTag({ path: require.resolve('axe-core/axe.min.js') })
      const violations = await page.evaluate(async () => {
        const result = await axe.run(document, {
          runOnly: ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa'],
        })
        return result.violations.map((v) => [v.id, v.nodes.map((n) => n.target)])
      })
      expect(violations, path).toEqual([])
    }
  })
}

for (const width of [320, 390, 768, 1440]) {
  test(`inspect and reproduce the HTTP replay at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 850 })
    await page.goto('/')
    await page.getByRole('link', { name: 'See a failed HTTP replay and the fix' }).click()
    await expect(page).toHaveURL(/\/verify#replay$/)
    const proof = page.getByRole('figure', { name: 'What if one post changes?' })
    await expect(proof).toContainText('GET /posts')
    await expect(proof).toContainText('Selected 1 of 514 HTTP cases')
    await expect(proof).toContainText('Body mismatch at line 4, column 17')
    await expect(proof.locator('pre')).toContainText('"title": "a title"')
    await expect(proof.locator('pre')).toContainText('"title": "a changed title"')
    await expect(proof).toContainText('514/514 HTTP cases matched · 0 skipped')
    await expect(proof).toContainText('145 cases expected a 4xx or 5xx response.')
    await expect(proof).toContainText('This build did not report fallback.')
    await expect(proof.getByRole('link', { name: 'Replay JSON' })).toHaveAttribute('href', /\/content\/replay-proof.json$/)
    await proof.locator('summary').filter({ hasText: 'What did' }).click()
    const table = proof.getByRole('table', { name: 'Recorded HTTP responses' })
    await expect(table).toBeVisible()
    await expect(table.locator('tbody th')).toHaveText(['200', '201', '204', '206', '400', '404', '416', '500'])
    await expect(table.locator('tbody td')).toHaveText(['348', '16', '3', '2', '11', '98', '1', '35'])
    await proof.locator('summary').filter({ hasText: 'Run this check locally' }).click()
    await expect(proof.getByText('python3 scripts/replay-proof.py')).toBeVisible()
    expect(await proof.evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(true)
    expect(await proof.locator('pre').evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(true)
  })
}

for (const width of [320, 390, 768, 1440]) {
  test(`Pro separates the saved lookup from the HTTP test at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 844 })
    await page.goto('/pro#lookup')
    const demo = page.locator('#lookup')
    await expect(demo.locator('li')).toHaveText([/send\(\).*2\/7 match/, /error_for_status\(\).*5\/7 match/, /is_success\(\).*7\/7 match/])
    await demo.getByText('Inspect the lookup').click()
    await expect(demo.locator('pre').first()).toContainText('"reviewed": false')
    await demo.getByText('See each result and rerun').click()
    const table = demo.getByRole('table')
    await expect(table.locator('tbody tr')).toHaveCount(7)
    await expect(table.getByRole('row', { name: /302/ }).locator('td')).toHaveText(['Err', 'OK', 'OK', 'Err'])
    await expect(table.getByRole('row', { name: /404/ }).locator('td')).toHaveText(['Err', 'OK', 'Err', 'Err'])
    await expect(demo.locator('pre').last()).toContainText('node check.mjs')
    expect(await demo.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true)
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
  })
}

test('Pro links to a separate free verification example', async ({ page }) => {
  await page.goto('/pro')
  await page.getByRole('link', { name: /See the free verifier catch/ }).click()
  await expect(page.locator('#replay')).toBeInViewport()
})

test('the install guide links to seven files from one verified release', async ({ page }) => {
  await page.setViewportSize({width: 390, height: 844})
  await page.goto('/')
  await page.getByRole('link', {name: 'downloads and checksums', exact: true}).click()
  await expect(page).toHaveURL(/\/docs\/introduction\/install#release-evidence$/)
  await expect(page.locator('#release-evidence')).toBeVisible()
  const base = 'https://github.com/erkamyaman/rust-anything/releases/download/'
  const links = page.locator(`a[href^="${base}"]`)
  await expect(links).toHaveCount(8)
  const files = await links.evaluateAll(nodes => nodes.map(link => link.getAttribute('href')!))
  expect(new Set(files).size).toBe(8)
  expect(new Set(files.map(url => url.slice(base.length).split('/')[0])).size).toBe(1)
  expect(files.filter(url => url.endsWith('/SHA256SUMS'))).toHaveLength(1)
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
})

test('Pro shows all hosted skills and links to installation', async ({ page }) => {
  await page.goto('/pro')
  await page.getByRole('link', { name: 'Explore all 52 skills' }).click()
  await expect(page.locator('#skills dt code')).toHaveText([
    'worth-it', 'migration-review', 'port-pitfalls', 'verify-ownership', 'fix-diff-mismatches',
    'verify-backend-execution', 'verify-benchmark-evidence', 'verify-port-coverage', 'verify-upstream-drift',
    'verify-session-restore', 'verify-profile-isolation', 'verify-idle-work', 'verify-child-processes',
    'port-web-server', 'port-partial-updates', 'port-database-layer', 'port-erp-reports',
    'port-cli', 'verify-native-install', 'port-python-bindings',
    'verify-shadow-replay',
    'verify-sse-framing',
    'verify-retry-budget',
    'verify-cancellation',
    'verify-schema-evolution',
    'verify-credential-scope',
    'verify-stream-memory',
    'verify-http-platforms',
    'port-protobuf-relay', 'verify-message-streams', 'verify-client-recovery', 'verify-agent-effects',
    'verify-stream-boundaries', 'port-async-writes', 'verify-json-ids',
    'verify-job-retries', 'verify-kafka-recovery', 'port-daily-schedules',
    'verify-file-identity', 'verify-save-outcomes', 'verify-state-upgrades',
    'verify-editor-behavior', 'verify-extension-contracts', 'verify-command-routing', 'verify-stale-results', 'verify-input-units',
    'verify-audio-cuts', 'verify-frame-reuse', 'verify-keyframe-seeks',
    'verify-parallel-exports', 'verify-thumbnail-refresh', 'verify-track-selection',
  ])
  await expect(page.locator('#skills details')).toHaveCount(36)
  const ownership = page.locator('#verify-ownership')
  await expect(ownership).toContainText('E0382')
  await ownership.locator('summary').click()
  await expect(ownership.getByText(/three intermediate reads/)).toBeVisible()
  await page.getByRole('link', { name: /Release evidence/ }).click()
  await expect(page.locator('#skills-evidence')).toBeInViewport()
  const benchmark = page.locator('#verify-benchmark-evidence')
  await benchmark.locator('summary').click()
  await expect(benchmark.getByText(/Five runs/)).toBeVisible()
  await page.getByRole('link', { name: /App lifecycle/ }).click()
  const lifecycle = page.getByRole('region', { name: 'App lifecycle' })
  await expect(lifecycle).toBeInViewport()
  await expect(lifecycle.locator('details')).toHaveCount(4)
  await lifecycle.locator('#verify-idle-work summary').click()
  await expect(lifecycle.getByText(/320 for 64/)).toBeVisible()
  await page.getByRole('link', { name: /Messages and streams/ }).click()
  await expect(page.locator('#skills-runtime')).toBeInViewport()
  const relay = page.locator('#skills details').filter({ hasText: 'Preserve newer Protobuf fields' })
  await relay.locator('summary').click()
  await expect(relay.getByText(/2 of 8/)).toBeVisible()
  await page.getByRole('link', { name: 'How to install a skill' }).click()
  await expect(page.locator('#install-skills')).toBeInViewport()
  await expect(page.locator('#install-skills')).toContainText('skills_list')
  await expect(page.locator('#install-skills')).toContainText('skill_get')
  await expect(page.locator('#install-skills')).toContainText('{"rust_skill":"m01-ownership"}')
  await expect(page.locator('#install-skills a[href="/pro#verify-ownership"]')).toBeVisible()
})

test('a skill search opens the matching entry even on the Pro page', async ({ page }) => {
  await page.goto('/pro')
  for (const [query, id] of [
    ['Kafka restart', 'verify-kafka-recovery'], ['verify-json-ids', 'verify-json-ids'], ['job retries', 'verify-job-retries'],
    ['benchmark samples', 'verify-benchmark-evidence'], ['backend fallback', 'verify-backend-execution'],
    ['portable profiles', 'verify-profile-isolation'], ['idle scans', 'verify-idle-work'],
    ['process cleanup', 'verify-child-processes'], ['workspace restart', 'verify-session-restore'],
    ['E0382', 'verify-ownership'], ['stale search', 'verify-stale-results'], ['verify-input-units', 'verify-input-units'],
  ]) {
    await page.getByRole('button', { name: 'Search the docs' }).first().click()
    await page.getByRole('combobox').fill(query)
    const option = page.getByRole('option').first()
    await expect(option).toHaveAttribute('href', '/pro#' + id)
    if (query === 'Kafka restart') await option.click()
    else await page.keyboard.press('Enter')
    await expect(page.getByRole('dialog')).toBeHidden()
    await expect(page.locator('#' + id)).toBeInViewport()
  }
})

test('Pro skill examples work from the keyboard and remain readable on phones', async ({ page, request }) => {
  await page.setViewportSize({ width: 320, height: 780 })
  await page.goto('/pro#skills')
  const catalog = page.locator('#skills')
  const descriptions = catalog.locator('details')
  const skillIds = await catalog.locator('dt code').allTextContents()
  const inventory = await request.get('/llms.txt')
  expect(inventory.ok()).toBe(true)
  const body = await inventory.text()
  expect(body).toContain(skillIds.length + ' migration skills')
  for (const group of await catalog.locator('h3').allTextContents()) {
    expect(body).toContain('### ' + group)
  }
  for (const id of skillIds) {
    expect(body).toContain('https://rustanything.ai/pro#' + id)
    await expect(catalog.locator('#' + id + ' a[href="#' + id + '"]')).toHaveText(id)
  }
  await expect(descriptions.locator('a')).toHaveCount(16)
  for (const detail of await descriptions.all()) {
    const toggle = detail.locator('summary')
    await toggle.focus()
    await toggle.press('Enter')
    await expect(detail.getByText(/Synthetic example/)).toBeVisible()
    for (const link of await detail.getByRole('link').all()) {
      await expect(link).toHaveAttribute('href', /^https:\/\//)
    }
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
    await toggle.press('Space')
    await expect(detail.getByText(/Synthetic example/)).toBeHidden()
  }
})

for (const width of [320, 1360]) {
  test(`checkout evidence and CLI reproduction at ${width}px`, async ({ page, request }) => {
    await page.setViewportSize({ width, height: 820 })
    await page.goto('/pro#case-study')
    const example = page.locator('#case-study')
    const table = example.getByRole('table', { name: 'Delivery fee by order subtotal' })
    await expect(table.locator('tbody tr')).toHaveCount(3)
    await expect(table.getByRole('row', { name: /\$50/ }).locator('td')).toHaveText(['Free', '$5 Error', 'Free'])
    expect(await example.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true)
    const report = await example.getByRole('link', { name: /Sample report/ }).getAttribute('href')
    const pdf = await request.get(report!)
    expect(pdf.ok()).toBe(true)
    expect(pdf.headers()['content-type']).toMatch(/^application\/pdf/)
    expect((await pdf.body()).subarray(0, 5).toString()).toBe('%PDF-')
    await example.getByRole('link', { name: 'Run it with the free CLI' }).click()
    await expect(page.locator('#reproduce-the-checkout-example')).toBeInViewport()
    await expect(page.locator('main')).toContainText('rust-anything gate rust/shop-rs --held-out-seed 42')
    await expect(page.locator('main')).toContainText('rust-anything mutate rust/shop-rs --variant wrong.rs')
  })
}

for (const width of [320, 1280]) {
  test(`Security is separate from skills and works without JavaScript at ${width}px`, async ({ browser, baseURL }) => {
    const page = await browser.newPage({ javaScriptEnabled: false, viewport: { width, height: 850 }, baseURL })
    try {
      await page.goto('/pro')
      await page.getByRole('link', { name: '11 local security checks' }).click()
      const section = page.getByRole('region', { name: '11 security fixes you can verify' })
      await expect(section).toBeInViewport()
      await expect(section.locator('article:visible')).toHaveCount(1)
      await expect(section.locator('tbody tr:visible').last().locator('td')).toHaveText(['0', '1', '0'])
      await expect(page.locator('#skills #security')).toHaveCount(0)
      const choices = section.getByRole('radio')
      await expect(choices).toHaveCount(11)
      await choices.first().focus()
      const fixes = new Set<string>()
      for (const { id: name } of [...securityChecks.slice(1), securityChecks[0]]) {
        await page.keyboard.press('ArrowRight')
        const result = section.locator('#result-' + name)
        await expect(result).toBeVisible()
        await expect(result.getByRole('heading', { name: 'How to fix it' })).toBeVisible()
        fixes.add(await result.locator('h4 + p').innerText())
        await expect(section.locator('article:visible')).toHaveCount(1)
        expect(await page.locator('body').evaluate(el => el.scrollWidth)).toBeLessThanOrEqual(width)
        expect(await result.locator('td').evaluateAll(cells => cells.every(cell => cell.scrollWidth <= cell.clientWidth))).toBe(true)
      }
      expect(fixes.size).toBe(11)
      await section.getByRole('link', { name: 'Set up Security' }).click()
      await expect(page.locator('#security-checks')).toBeInViewport()
      await expect(page.locator('#security-checks')).toContainText('security_list')
      await expect(page.locator('#security-checks')).toContainText('security_get')
      await expect(page.locator('#security-checks')).toContainText('GUIDE.md')
    } finally {
      await page.close()
    }
  })
}

test('each Security example offers a readable and copyable prompt for the selected check', async ({ page }) => {
  await page.addInitScript(() => {
    Object.defineProperty(navigator, 'clipboard', {
      value: { writeText: async (value: string) => { document.body.dataset.copied = value } },
    })
  })
  await page.goto('/pro#security')
  const panel = page.locator('[data-hydrated="true"] #security')
  for (const { id } of securityChecks) {
    await panel.locator('label').filter({ has: page.locator('#demo-' + id) }).click()
    const example = panel.locator('#result-' + id)
    await example.getByText('View agent prompt').click()
    const text = await example.locator('details p').innerText()
    expect(text).toContain('security_list')
    expect(text).toContain('security_get')
    expect(text).toContain(JSON.stringify({ name: id, manifest: true }))
    const copy = example.getByRole('button', { name: 'Copy prompt' })
    await expect(copy.locator('svg rect')).toBeVisible()
    await copy.click()
    await expect(example.getByRole('button', { name: 'Copied' }).locator('svg path')).toBeVisible()
    await expect(page.locator('body')).toHaveAttribute('data-copied', text)
  }
})

test('desktop navigation stays on a single centered row', async ({ page }) => {
  for (const [width, path] of [[1024, '/'], [1280, '/pro'], [1440, '/docs/guides/rustify']] as const) {
    await page.setViewportSize({ width, height: 900 })
    await page.goto(path)
    await page.evaluate(() => document.fonts.ready)
    const nav = page.locator('header nav:visible').first()
    const links = nav.locator('a')
    await expect(links).toHaveText(['Docs', 'Languages', 'Real-world ports', 'Rustify', 'Pro'])
    const centers = await links.evaluateAll(nodes => nodes.map(node => {
      const rect = node.getBoundingClientRect()
      return rect.top + rect.height / 2
    }))
    expect(Math.max(...centers) - Math.min(...centers)).toBeLessThan(1)
    expect(await nav.locator('a[aria-current="page"]').count()).toBe(path === '/' ? 0 : 1)
  }
})

for (const width of [320, 1440]) {
  test(`home offers the Pro example and pricing separately from the free CLI at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 840 })
    await page.goto('/')
    await expect(page.locator('.announce')).toHaveAttribute('href', '/pro#sample-answer')
    const actions = page.locator('.cta-actions')
    await expect(actions.getByText('Start with the free CLI')).toHaveAttribute('href', '/docs/introduction/quick-start')
    expect(await actions.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true)
    await actions.getByText('Compare Pro plans').click()
    await expect(page.locator('#pricing')).toBeInViewport()
  })
}

test('a page-specific prompt can be previewed and copied at mobile width', async ({ page, context }) => {
  await context.grantPermissions(['clipboard-read', 'clipboard-write'])
  await page.setViewportSize({ width: 320, height: 740 })
  for (const [route, part] of [['concepts/worth-it', 'rust-anything worth-it'], ['guides/rustify', 'Rustify on Mac'], ['migrate/cli-parity', 'exit status']]) {
    await page.goto('/docs/' + route)
    const panel = page.locator('[data-agent-prompt]')
    await expect(panel.locator('summary img')).toHaveAttribute('src', '/logo-mark-96.webp')
    await panel.locator('summary').click()
    const body = await panel.locator('p').innerText()
    expect(body).toContain(part)
    expect(body).toContain('https://rustanything.ai/docs/' + route)
    const copy = panel.getByRole('button', { name: 'Copy agent prompt', exact: true })
    await expect(copy.locator('svg[aria-hidden="true"] rect')).toBeVisible()
    await copy.click()
    await expect(panel.locator('button svg rect')).toHaveCount(0)
    await expect(panel.getByRole('button')).toHaveText('Copied')
    expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(body)
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(320)
  }
})

test('clipboard failure reveals the prompt for manual copying', async ({ page }) => {
  await page.addInitScript(() => Object.defineProperty(navigator, 'clipboard', { value: undefined }))
  await page.goto('/docs/concepts/worth-it')
  await page.getByRole('button', { name: 'Copy agent prompt' }).click()
  await expect(page.locator('[data-agent-prompt] p')).toBeVisible()
})

test('Rustify previews and docs code follow the selected theme', async ({ page }) => {
  await page.addInitScript(() => { if (!localStorage.getItem('theme')) localStorage.setItem('theme', 'dark') })
  await page.goto('/docs/guides/rustify')
  const preview = page.locator('img[src*="rustify-assess-light"]')
  await expect(preview).toHaveCSS('content', /rustify-assess-dark/)
  await page.getByRole('button', { name: /^Theme: Dark/ }).click()
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'light')
  await expect(preview).toHaveCSS('content', 'normal')
  await page.goto('/docs/concepts/worth-it')
  await expect(page.locator('.void-md div[class*="language-"]').first()).toHaveCSS('background-color', 'rgb(255, 255, 255)')
})

test('without JavaScript the preview works and the copy action stays disabled', async ({ browser, baseURL }) => {
  const page = await browser.newPage({ javaScriptEnabled: false, baseURL })
  try {
    await page.goto('/docs/concepts/worth-it')
    const panel = page.locator('[data-agent-prompt]')
    await expect(panel.getByRole('button')).toBeDisabled()
    await expect(panel.locator('summary img')).toHaveAttribute('src', '/logo-mark-96.webp')
    await panel.locator('summary').click()
    await expect(panel.locator('p')).toBeVisible()
  } finally {
    await page.close()
  }
})

test('mobile prompt actions show the agent and confirm copying', async ({ page, context }) => {
  await context.grantPermissions(['clipboard-read', 'clipboard-write'])
  await page.setViewportSize({ width: 320, height: 780 })
  for (const route of ['/', '/pro/setup']) {
    await page.goto(route)
    const buttons = route === '/' ? page.locator('.agent-head button') : page.getByRole('button', { name: /^Copy .*prompt$/ })
    await expect(buttons).toHaveCount(route === '/' ? 1 : 3)
    for (const button of (await buttons.all()).reverse()) {
      await expect(button.locator('svg[aria-hidden="true"] rect')).toBeVisible()
      await button.click()
      await expect(page.getByRole('button', { name: 'Copied', exact: true }).locator('svg path').first()).toBeVisible()
      await expect(button.locator('svg rect')).toHaveCount(0)
    }
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(320)
  }
})
