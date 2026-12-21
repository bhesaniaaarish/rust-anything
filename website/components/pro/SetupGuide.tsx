import { MCP_URL, PORTAL_URL } from '../../lib/pro'
import { securityPrompt } from '../../lib/proSecurity'
import CopyButton from './CopyButton'

const NAME = 'rust-anything-pro'
const CHECK = `Use ${NAME} to call crate_lookup for the npm package express. Show the tool result.`
const SECURITY = securityPrompt('access-policy')
const SKILLS = `Use ${NAME} to call skills_list. Show the available skills, then fetch the migration-review manifest with skill_get. Do not write files or run commands yet.`
const ENV = 'RUST_ANYTHING_PRO_KEY'
const ENV_NOTE = `Set ${ENV} to your key in the environment that starts the client. Restart the client from that environment. Keep the key out of shell history and project files.`

const clients = [
  {
    label: 'Claude Code',
    where: 'Run in your terminal (Bash or Zsh)',
    code: `claude mcp add --transport http --scope user ${NAME} \\\n  ${MCP_URL} \\\n  --header 'Authorization: Bearer \${RUST_ANYTHING_PRO_KEY}'`,
    note: `${ENV_NOTE} Keep the single quotes so the command saves the variable reference. Check /mcp in Claude Code.`,
  },
  {
    label: 'Codex',
    where: 'Run in your terminal',
    code: `codex mcp add ${NAME} --url ${MCP_URL} --bearer-token-env-var ${ENV}`,
    note: `${ENV_NOTE} Run codex mcp list to check that the server is enabled.`,
  },
  {
    label: 'Cursor',
    where: 'Merge into ~/.cursor/mcp.json',
    code: JSON.stringify(
      {
        mcpServers: { [NAME]: { url: MCP_URL, headers: { Authorization: 'Bearer ${env:RUST_ANYTHING_PRO_KEY}' } } },
      },
      null,
      2,
    ),
    note: `${ENV_NOTE} Keep other mcpServers entries. Check the server in Cursor’s MCP settings.`,
  },
  {
    label: 'VS Code',
    where: 'Merge into ~/.copilot/mcp-config.json on the host running Copilot',
    code: JSON.stringify(
      {
        mcpServers: {
          [NAME]: {
            type: 'http',
            url: MCP_URL,
            headers: { Authorization: 'Bearer ${RUST_ANYTHING_PRO_KEY}' },
            tools: ['*'],
          },
        },
      },
      null,
      2,
    ),
    note: `${ENV_NOTE} For VS Code with GitHub Copilot, set the variable on the host running Copilot. If COPILOT_HOME is set, use its mcp-config.json instead. Keep other mcpServers entries and start a new Copilot session.`,
  },
]

export default function SetupGuide() {
  return (
    <div className="space-y-9 text-muted [overflow-wrap:anywhere]">
      <section>
        <h2 className="text-xl font-semibold text-fg">1. Get your key from Polar</h2>
        <p className="mt-2">
          Use the key shown after checkout or open the{' '}
          <a className="text-fg underline underline-offset-4" href={PORTAL_URL}>
            customer portal
          </a>
          . Keep it out of chat, screenshots and support messages. The examples below contain only references to your
          key.
        </p>
      </section>
      <section>
        <h2 className="text-xl font-semibold text-fg">2. Configure your client locally</h2>
        <p className="mt-2">Choose your client. Keep the variable references in the examples as written.</p>
        <details className="my-4 text-sm">
          <summary className="cursor-pointer py-2 font-medium text-fg underline underline-offset-4">
            How to set the key in Bash or Zsh
          </summary>
          <p>
            Run this in a private terminal. Paste the key at the hidden prompt and press Enter. Launch the client from
            the same shell. Repeat in each new shell session.
          </p>
          <pre className="mt-3 rounded-md bg-screen p-4 text-screen-fg whitespace-pre-wrap">
            <code>{`printf 'Pro key: ' && IFS= read -rs RUST_ANYTHING_PRO_KEY && export RUST_ANYTHING_PRO_KEY && printf '\\n'`}</code>
          </pre>
        </details>
        <div className="mt-4 divide-y divide-line border-y border-line">
          {clients.map(({ label, where, code, note }) => (
            <details key={label} name="client" className="group">
              <summary className="flex cursor-pointer items-center justify-between py-4 font-medium text-fg hover:text-rust">
                {label}
                <span aria-hidden="true" className="group-open:rotate-45">
                  +
                </span>
              </summary>
              <p className="mb-3 text-sm leading-relaxed">{note}</p>
              <div className="mb-5 rounded-lg border border-line bg-screen text-screen-fg">
                <div className="flex flex-wrap items-center justify-between gap-x-3 border-b border-white/15 px-4 py-2 text-sm">
                  {where}
                  <CopyButton text={code} label={`Copy ${label} setup`} />
                </div>
                <pre className="p-4 font-mono text-sm leading-relaxed whitespace-pre-wrap">
                  <code>{code}</code>
                </pre>
              </div>
            </details>
          ))}
        </div>
      </section>
      <section>
        <h2 className="text-xl font-semibold text-fg">3. Check a real lookup</h2>
        <p className="mt-2">Ask your agent to run this prompt.</p>
        <div className="my-3 flex flex-wrap items-center justify-between gap-2 rounded-lg border border-line bg-card p-4 text-fg">
          <p className="min-w-[min(100%,16rem)] flex-1 font-mono text-sm leading-relaxed">{CHECK}</p>
          <CopyButton prompt text={CHECK} label="Copy prompt" />
        </div>
        <p>
          Look for a successful <code>crate_lookup</code> call on <code>{NAME}</code> in the tool history. An answer
          from the model alone doesn’t confirm the connection.
        </p>
      </section>
      <section id="security-checks" className="scroll-mt-24">
        <h2 className="text-xl font-semibold text-fg">Run a Security check locally</h2>
        <p className="mt-2">
          Start with the <a className="underline underline-offset-4 hover:text-fg" href="/pro#security">invoice example</a>.
          Security uses its own tools and requires Python 3.11 or newer.
        </p>
        <div className="my-3 flex flex-wrap items-center justify-between gap-2 rounded-lg border border-line bg-card p-4 text-fg">
          <p className="min-w-0 flex-1 basis-80 font-mono text-sm leading-relaxed [overflow-wrap:anywhere]">{SECURITY}</p>
          <CopyButton prompt text={SECURITY} label="Copy Security prompt" />
        </div>
        <p>
          Download each listed path with <code>security_get</code>, starting at offset 0. Follow <code>next_offset</code> until null.
          Verify each byte count and SHA-256 against the manifest, then save the files together in a new private folder.
        </p>
        <p className="mt-3">
          Review <code>GUIDE.md</code> and the script first. Run the synthetic examples from that folder.
          The broken port should flag one unauthorized write. The fixed port should match all eight cases.
          Keep your own logs, credentials and captures out of chat.
        </p>
      </section>
      <section id="install-skills" className="scroll-mt-24">
        <h2 className="text-xl font-semibold text-fg">Install a migration skill</h2>
        <p className="mt-2">
          Choose a task from the <a href="/pro#skills" className="underline underline-offset-4 hover:text-fg">skill catalog</a>.
          Start with this prompt to inspect the files for a migration review.
        </p>
        <div className="my-3 flex flex-wrap items-center justify-between gap-2 rounded-lg border border-line bg-card p-4 text-fg">
          <p className="min-w-[min(100%,16rem)] flex-1 font-mono text-sm leading-relaxed">{SKILLS}</p>
          <CopyButton prompt text={SKILLS} label="Copy skill prompt" />
        </div>
        <p className="mb-3">
          Already using <a className="underline underline-offset-4 hover:text-fg" href="https://github.com/actionbook/rust-skills">Actionbook Rust Skills</a>?
          Ask the Pro server to call <code>skills_list</code> with <code>{'{"rust_skill":"m01-ownership"}'}</code> to find checks for an ownership fix.
          Try <a className="underline underline-offset-4 hover:text-fg" href="/pro#verify-ownership">verify-ownership</a> to see whether two handles still share writes.
          The filter only needs the skill name.
        </p>
        <p>
          Ask your agent to download the listed files using <code>skill_get</code>, follow each{' '}
          <code>next_offset</code> until it is null and verify the file sizes and SHA-256 hashes against the manifest.
          Save the files together in your private skills directory. Review the instructions before running any scripts.
        </p>
        <p className="mt-3">
          Migration review uses Rust Anything v6 and Python 3.11 or newer. Run it locally and keep raw recordings
          out of chat. You can try the{' '}
          <a href="/docs/introduction/quick-start#reproduce-the-checkout-example" className="underline underline-offset-4 hover:text-fg">
            checkout example
          </a>{' '}
          with synthetic data first.
        </p>
      </section>
      <section id="rustify" className="scroll-mt-24">
        <h2 className="text-xl font-semibold text-fg">Use Pro in Rustify</h2>
        <p className="mt-2">
          In <a className="underline underline-offset-4 hover:text-fg" href="/docs/guides/rustify">Rustify</a>, open <b>Assess</b> (⌘5), paste your key into the{' '}
          <b>Pro key</b> field and click <b>Save key</b>. Measure a workload, then click <b>Score with Pro</b> for the
          verdict, the realistic speedup range and the token cost of each plan.
        </p>
        <p className="mt-3">
          Rustify keeps the key in your settings folder (<code>~/Library/Application Support/rustify/pro-key</code> on
          a Mac), readable only by you. <b>Forget key</b> deletes it. Measuring and porting stay local and free. The key
          is only sent when you click <b>Score with Pro</b>, together with refs (u1, d1...), numbers and public package
          names. <b>Show what is sent</b> prints that request first.
        </p>
        <p className="mt-3">
          If you added the Pro server to Claude Code or Codex for your user with step 2, the coding tool Rustify starts
          for a port can use it too.
        </p>
      </section>
    </div>
  )
}
