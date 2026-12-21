import { expect, test } from '@playwright/test'
import { proCtaFor } from '../lib/proCta'
import { PRO_FAQ } from '../lib/proFaq'
import { docPages } from '../scripts/pages.mjs'

const guides = docPages('en')
  .map((p) => p.route)
  .filter((route) => /^\/docs\/(migrate|compare)\//.test(route))
type Node = { '@type': string; mainEntity?: { name: string; acceptedAnswer: { text: string } }[] }

test('guides publish the questions readers can see', async ({ page }) => {
  expect(guides).toHaveLength(13)
  for (const path of guides) {
    await page.goto(path)
    const graph = await page
      .locator('script[type="application/ld+json"]')
      .evaluateAll((all) => all.flatMap((s) => JSON.parse(s.textContent!)['@graph'] ?? []) as Node[])
    const faq = graph.find((n) => n['@type'] === 'FAQPage')
    const visible = await page.locator('#questions').count()
    expect(!!faq, path).toBe(visible > 0)
    for (const { name, acceptedAnswer } of faq?.mainEntity ?? []) {
      await expect(page.locator('main h3').filter({ hasText: name }), path).toBeVisible()
      expect(acceptedAnswer.text.length, name).toBeGreaterThan(10)
      expect(acceptedAnswer.text, name).not.toContain('Where Pro helps')
    }
    expect(await page.locator('meta[name=description]').getAttribute('content').then((d) => d!.length), path).toBeLessThanOrEqual(160)
    expect(await page.locator('main a[href^="/pro"]').count(), path).toBeLessThanOrEqual(4)
    expect(await page.locator('main a[href^="/docs/"]').count(), path).toBeGreaterThan(2)
  }
})

test('the Pro page marks up the same answers it shows', async ({ page }) => {
  await page.goto('/pro')
  const text = await page.locator('script[type="application/ld+json"]').allTextContents()
  const graph = text.flatMap((t) => JSON.parse(t)['@graph'] ?? []) as Node[]
  expect(graph.find((n) => n['@type'] === 'FAQPage')!.mainEntity!.map((e) => e.name)).toEqual(PRO_FAQ.map((f) => f.q))
  await expect(page.getByRole('table', { name: 'The same measurement, free and with Pro' })).toBeVisible()
})

test('docs show one Pro note only where it is relevant', async ({ page }) => {
  for (const path of ['/docs/languages/python', '/docs/concepts/gate', '/docs/migrate/python-to-rust']) {
    await page.goto(path)
    await expect(page.getByRole('complementary', { name: 'Rust Anything Pro' })).toHaveCount(proCtaFor(path) ? 1 : 0)
  }
})

test('Pro clicks send only the page and the target', async ({ page, context }) => {
  await page.goto('/docs/languages/python')
  const sent = page.waitForRequest('**/api/event')
  await page.getByRole('complementary', { name: 'Rust Anything Pro' }).getByRole('link').click()
  const request = await sent
  expect(JSON.parse(request.postData()!)).toEqual({ page: '/docs/languages/python', to: 'pro' })
  await page.waitForURL('**/pro#lookup')
  expect(await context.cookies()).toEqual([])
})

test('Pro clicks are not counted for people who opt out', async ({ page }) => {
  const sent: string[] = []
  page.on('request', (r) => r.url().endsWith('/api/event') && sent.push(r.url()))
  await page.addInitScript(() => Object.defineProperty(navigator, 'globalPrivacyControl', { value: true }))
  await page.goto('/docs/languages/python')
  await page.getByRole('complementary', { name: 'Rust Anything Pro' }).getByRole('link').click()
  await page.waitForURL('**/pro#lookup')
  expect(sent).toEqual([])
})

test('the event endpoint rejects anything it does not need', async ({ request, baseURL }) => {
  const send = (data: unknown, origin = baseURL!) =>
    request.post('/api/event', { headers: { origin, 'content-type': 'text/plain' }, data: typeof data === 'string' ? data : JSON.stringify(data) }).then((r) => r.status())
  expect(await send({ page: '/docs/languages/python', to: 'pro' })).toBe(204)
  expect(await send({ page: '/', to: 'pro' }, 'https://unrelated.invalid')).toBe(403)
  expect(await send({ page: '/', to: 'somewhere' })).toBe(400)
  expect(await send({ page: '/a?email=x@example.com', to: 'pro' })).toBe(400)
  expect(await send('not json')).toBe(400)
  expect(await send({ page: '/', to: 'pro', note: 'x'.repeat(400) })).toBe(413)
})

test('sample, pricing and calculator actions omit inputs, queries and fragments', async ({ page }) => {
  const events: unknown[] = []
  await page.route('**/api/event', async route => {
    events.push(route.request().postDataJSON())
    await route.fulfill({ status: 204 })
  })
  await page.goto('/pro?source=example')
  await expect(page.locator('[data-nosnippet] #sell')).toHaveCount(1)
  await page.getByRole('link', { name: 'View sample' }).click()
  await expect(page.locator('#sample-answer')).toBeInViewport()
  await page.getByRole('link', { name: 'Compare Pro plans' }).click()
  await expect(page.locator('#pricing')).toBeInViewport()
  const slider = page.locator('#share')
  await expect(slider).toBeEnabled()
  await slider.press('Home')
  await slider.press('End')
  await page.locator('#speed-budget a').click()
  await expect.poll(() => events).toEqual(['sample', 'pricing', 'calculator-used', 'sample'].map(to => ({ page: '/pro', to })))
})

test('DNT prevents sample tracking', async ({ page }) => {
  const events: string[] = []
  await page.addInitScript(() => Object.defineProperty(navigator, 'doNotTrack', { value: '1' }))
  page.on('request', r => r.url().endsWith('/api/event') && events.push(r.url()))
  await page.goto('/pro')
  await page.getByRole('link', { name: 'View sample' }).click()
  await expect(page.locator('#sample-answer')).toBeInViewport()
  expect(events).toEqual([])
})
