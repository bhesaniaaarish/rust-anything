import { test, expect } from '@playwright/test'
import { LAUNCH, PRO } from '../lib/pro'

for (const width of [320, 390, 1360]) {
  test(`shipping replay and pricing at ${width}px`, async ({ page, baseURL }) => {
    await page.route('**/*', r => new URL(r.request().url()).origin === baseURL ? r.continue() : r.abort())
    await page.setViewportSize({ width, height: 900 })
    await page.goto('/docs/introduction/quick-start')
    await page.getByText('Try three sample orders in your browser').first().click()
    const demo = page.locator('#shipping-replay')
    await expect(demo).toBeInViewport()
    const result = demo.getByRole('status')
    await expect(result).toContainText('$5 overcharge')
    await expect(demo.getByRole('button')).toBeEnabled()
    await demo.getByText('$49', { exact: true }).click()
    await expect(result).toContainText('Match · Try')
    await demo.getByRole('radio', { name: '$49' }).press('ArrowRight')
    await expect(result).toContainText('$5 overcharge')
    await demo.getByText('$51', { exact: true }).click()
    await expect(result).toContainText('Match · Try')
    await demo.getByRole('button').click()
    await expect(result).toContainText('All three cases agree')
    await demo.getByRole('button').click()
    await expect(result).toContainText('$5 overcharge')
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(width)
    await demo.getByText('Run the free CLI example').click()
    await expect(page.locator('#reproduce-the-checkout-example')).toBeInViewport()
    await page.goto('/pro')
    await page.getByText('Yearly', {exact:true}).click()
    const terms = page.locator('#checkout-terms p:visible')
    for (const price of [PRO.yearly, 12 * PRO.monthly, 12 * LAUNCH.monthly]) await expect(terms).toContainText('$' + price)
  })
}
