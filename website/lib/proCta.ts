export interface ProCta {
  text: string
  href: string
  label: string
}

const estimate: ProCta = {
  text: 'The measurement on this page is free. Pro turns it into a realistic speedup range and a token budget, based on recorded ports.',
  href: '/pro#sample-answer',
  label: 'See a sample answer',
}
const crates: ProCta = {
  text: 'Everything on this page is free. Pro can look up the Rust crate for each package you import and tell you what behaves differently.',
  href: '/pro#lookup',
  label: 'See a package lookup',
}

const CTAS: Record<string, ProCta> = {
  '/docs/concepts/analyze': estimate,
  '/docs/concepts/go': estimate,
  '/docs/concepts/port': crates,
  '/docs/guides/porting': crates,
  '/docs/languages/python': crates,
  '/docs/languages/typescript': crates,
  '/docs/guides/rollout': {
    text: 'You can do this with the free CLI. Pro adds a migration review that looks for missing inputs around business rules and writes a report you can print.',
    href: '/pro#case-study',
    label: 'See the checkout example',
  },
  '/docs/whole-apps/servers': {
    text: 'Recording and replay are free. Pro adds agent skills for moving an HTTP service route by route, partial updates and database access.',
    href: '/pro#port-web-server',
    label: 'See the service skills',
  },
  '/docs/whole-apps/record-replay': {
    text: 'Recording and replay are free. Pro adds an agent skill for keeping help text, exit codes and output streams stable.',
    href: '/pro#port-cli',
    label: 'See the CLI skill',
  },
}

export const proCtaFor = (path: string): ProCta | undefined => CTAS[path]
