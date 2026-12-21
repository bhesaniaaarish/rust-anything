import { securityChecks, securityPrompt, type SecurityCheck } from '../../lib/proSecurity'
import CopyButton from './CopyButton'

// Observations from the synthetic before/after fixtures shipped with Pro Security.
// A row is [observation, original, port, fixed]. Only differences get color.
type Example = {
  title: string
  description: string
  rows: [string, string, string, string][]
  scope: string
  fix: string
}

const examples: Record<SecurityCheck, Example> = {
  'access-policy': {
    title: 'The update was denied. The invoice still changed.',
    description: 'A user from another team tries to edit a private invoice. Both services deny the request, but only the port records a write.',
    rows: [
      ['Decision', 'Denied', 'Denied', 'Denied'],
      ['Saved changes', '0', '1', '0'],
    ],
    fix: 'Check access to the invoice before saving anything. Repeat the denied edit and confirm the database recorded zero changes.',
    scope: '8 cases per build across owners, teammates, outsiders and anonymous users.',
  },
  'session-revocation': {
    title: 'One extra read after the session expired.',
    description: 'The port lets a session read at its idle deadline. A second session can still edit when its owner loses permission. Both mistakes disappear one tick later.',
    rows: [
      ['Read at expiry', 'Denied', 'Allowed', 'Denied'],
      ['Edit at downgrade', 'Denied', 'Allowed', 'Denied'],
      ['One tick later', 'Denied', 'Denied', 'Denied'],
    ],
    fix: 'Reject the session at the deadline, including the exact expiry tick. Refresh permissions for every active session when a role changes.',
    scope: '90 decisions per build covering logout, invalidation, expiry and role changes.',
  },
  'event-replay': {
    title: 'One event, two commits.',
    description: 'After a restart, a handler receives the same event again. It calls the delivery a duplicate but saves a second change. The receiver’s journal catches it.',
    rows: [
      ['Second reply', 'Duplicate', 'Duplicate', 'Duplicate'],
      ['Total commits for this event', '1', '2', '1'],
    ],
    fix: 'Store the tenant and event ID with the change in one transaction. Enforce uniqueness so simultaneous deliveries can commit only once.',
    scope: '7 deliveries per build including a restart, conflicting data and overlapping requests.',
  },
  'log-redaction': {
    title: 'A private note turned up in a log.',
    description: 'A synthetic note stays out of the terminal but appears in a structured log. The checker reports the field and destination without printing the note.',
    rows: [
      ['Standard output', 'Absent', 'Absent', 'Absent'],
      ['Error output', 'Absent', 'Absent', 'Absent'],
      ['Structured log', 'Absent', 'Present', 'Absent'],
    ],
    fix: 'Log only approved fields on both success and error paths. Remove the note before writing the structured event.',
    scope: '3 output streams per build, checked for complete synthetic markers.',
  },
  'cookie-policy': {
    title: 'Signing out left the original cookie in place.',
    description: 'The port clears a different cookie path at logout. It also drops HttpOnly on renewal. A check at sign-in alone misses both changes.',
    rows: [
      ['HttpOnly on renewal', 'Yes', 'No', 'Yes'],
      ['Present after logout', 'No', 'Yes', 'No'],
    ],
    fix: 'Keep HttpOnly on every renewal. Clear the cookie using the same name, path and domain scope that created it.',
    scope: '4 checkpoints per build from initial issue through renewal, logout and timeout.',
  },
  'origin-policy': {
    title: 'The list of allowed sites got wider.',
    description: 'The port allows credentials for an unrelated origin. It also drops the Vary header that tells a cache to distinguish origins on the approved route.',
    rows: [
      ['Unrelated origin', 'Denied', 'Granted', 'Denied'],
      ['Vary by origin', 'Yes', 'No', 'Yes'],
    ],
    fix: 'Allow credentials only for approved origins. Include Vary: Origin when the response depends on the requesting origin.',
    scope: '10 response snapshots per build. Test browser behavior separately.',
  },
  'cache-isolation': {
    title: 'Account A saw account B’s cached data.',
    description: 'After both accounts load the same route, A visits it again. Every version reports a cache hit. Only the port returns B’s private marker.',
    rows: [
      ['Cache result', 'Hit', 'Hit', 'Hit'],
      ['Record shown to A', 'A', 'B', 'A'],
    ],
    fix: 'Include the account and tenant in the cache key. Check ownership before serving a cached record.',
    scope: '6 requests per build, with two signed-in accounts and a guest.',
  },
  'data-erasure': {
    title: 'A deleted record came back after restart.',
    description: 'The record disappears from search and storage by the deadline. A restart restores a cached copy. A separate record remains visible throughout.',
    rows: [
      ['At deadline', 'Absent', 'Absent', 'Absent'],
      ['After restart', 'Absent', 'Present', 'Absent'],
    ],
    fix: 'Remove the cached copy and exclude deleted records when rebuilding the cache. Restart and check both records again.',
    scope: '12 observations per build across storage, search and cache. Other copies are outside this check.',
  },
  'rate-limits': {
    title: 'The request was limited. The job ran anyway.',
    description: 'The quota allows two starts per account each second. One millisecond before the next window, the port reports the limit while still starting work.',
    rows: [
      ['Reply at 999 ms', 'Limited', 'Limited', 'Limited'],
      ['Job starts for this request', '0', '1', '0'],
      ['Starts across all requests', '5', '6', '5'],
    ],
    fix: 'Reserve quota atomically before starting work. Stop on a denial and check the worker journal at the window boundary.',
    scope: '8 attempts per build covering simultaneous requests, separate accounts and the exact window boundary.',
  },
  'audit-trail': {
    title: 'A denied edit vanished from the audit log.',
    description: 'A reader tries to change an invoice. The denial appears in the audit log at first. After restart, only the port loses the entry.',
    rows: [
      ['Entries before restart', '4', '4', '4'],
      ['Entries after restart', '4', '3', '4'],
    ],
    fix: 'Persist the denial before reporting it as logged. Restart the service and verify the actor, decision and record for all four actions.',
    scope: '4 actions per build covering approved changes and denials, with an independent record of writes.',
  },
  'release-integrity': {
    title: 'Same file size, wrong release.',
    description: 'A package from a previous release slips into the Intel build. Its length matches. Its SHA-256 differs from the independently approved release plan.',
    rows: [
      ['Intel file size', '32 B', '32 B', '32 B'],
      ['Digest matches', 'Yes', 'No', 'Yes'],
    ],
    fix: 'Replace the stale package with the approved Intel build. Recheck both files against the independently trusted release plan.',
    scope: '2 synthetic package files. Verify the release plan and signing identity separately.',
  },
}

export default function SecurityChecks() {
  return (
    <section id="security" aria-labelledby="security-title" className="mt-12 scroll-mt-20 border-t border-line pt-9">
      <div className="flex flex-wrap items-baseline justify-between gap-x-6 gap-y-2">
        <h2 id="security-title" className="font-display text-3xl font-semibold tracking-tight sm:text-4xl">
          {securityChecks.length} security fixes you can verify
        </h2>
        <a href="/pro/setup#security-checks" className="font-medium text-rust underline underline-offset-4">
          Set up Security
        </a>
      </div>
      <p className="mt-3 max-w-3xl leading-relaxed text-muted">
        Included with Pro, Team and Enterprise. Run a check locally with Python 3.11+, apply the suggested fix in your code and rerun the check.
      </p>
      <div className="mt-6 grid overflow-hidden rounded-xl border border-line bg-card md:grid-cols-[15rem_1fr] lg:grid-cols-[19rem_1fr]">
        <fieldset className="grid min-w-0 grid-cols-2 content-start gap-1 border-b border-line bg-bg-soft p-2 md:grid-cols-1 md:border-r md:border-b-0 md:p-4">
          <legend className="sr-only">Choose a security example</legend>
          {securityChecks.map(({ name, id }, i) => (
            <label key={id} className="flex cursor-pointer items-center justify-between gap-1 rounded-md border border-transparent px-2 py-2.5 text-[13px] leading-snug sm:text-sm font-medium hover:bg-brand-soft has-checked:border-line has-checked:bg-card has-checked:text-rust has-focus-visible:outline-2 has-focus-visible:outline-rust sm:px-4 md:py-2 md:text-[15px]">
              <input type="radio" className="peer sr-only" id={'demo-' + id} name="security-example" defaultChecked={i === 0} aria-controls={'result-' + id} />
              {name}
              <span className="hidden opacity-0 peer-checked:opacity-100 md:inline" aria-hidden="true">→</span>
            </label>
          ))}
        </fieldset>
        <div aria-live="polite" className="min-w-0 p-4 sm:p-7 lg:p-9">
          {securityChecks.map(({ id }) => {
            const { title, description, rows, scope, fix } = examples[id]
            const headers = id === 'release-integrity' ? ['Approved', 'Package', 'Fixed'] : ['Original', 'Rust port', 'Fixed']
            return (
              <article key={id} id={'result-' + id} className="security-result">
                <div className="flex flex-wrap justify-between gap-2 text-xs text-muted sm:text-sm">
                  <span>Synthetic example</span>
                  <code>{id}</code>
                </div>
                <h3 className="mt-3 font-display text-xl leading-tight font-semibold tracking-tight text-balance sm:text-2xl">{title}</h3>
                <p className="mt-3 max-w-2xl text-[15px] leading-relaxed text-muted">{description}</p>
                <table className="mt-5 w-full table-fixed border-y border-line text-center text-xs tabular-nums sm:text-[15px]">
                  <caption className="sr-only">{title}</caption>
                  <thead className="text-muted">
                    <tr>
                      <th scope="col" className="w-[31%] py-2 text-left font-medium">Observation</th>
                      {headers.map(label => <th key={label} scope="col" className="py-2 font-medium">{label}</th>)}
                    </tr>
                  </thead>
                  <tbody>
                    {rows.map(([label, original, port, fixed]) => (
                      <tr key={label} className="border-t border-line">
                        <th scope="row" className="py-3 pr-1 text-left font-medium">{label}</th>
                        <td>{original}</td>
                        <td className={port !== original ? 'bg-bad-soft font-semibold text-bad' : ''}>{port}</td>
                        <td className={port !== original ? 'bg-good-soft font-semibold text-good' : ''}>{fixed}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
                <div className="mt-5">
                  <h4 className="font-semibold">How to fix it</h4>
                  <p className="mt-1 max-w-2xl text-[15px] leading-relaxed">{fix}</p>
                </div>
                <p className="mt-3 text-sm leading-relaxed text-muted">{scope}</p>
                <div className="mt-6 flex flex-wrap items-start justify-between gap-2 border-t border-line pt-3">
                  <details className="min-w-0 flex-1 basis-36 text-sm">
                    <summary className="cursor-pointer py-2 font-medium underline-offset-4 hover:underline">View agent prompt</summary>
                    <p className="pt-2 font-mono text-xs leading-relaxed text-muted [overflow-wrap:anywhere]">{securityPrompt(id)}</p>
                  </details>
                  <CopyButton prompt text={securityPrompt(id)} label="Copy prompt" />
                </div>
              </article>
            )
          })}
        </div>
      </div>
      <p className="mt-3 text-sm leading-relaxed text-muted">
        These examples show recorded results. A pass covers only the cases you run.
      </p>
    </section>
  )
}
