import { AgentCopyIcon } from '../site/icons'
import { useEffect, useState } from 'react'
import useCopy from '../useCopy'

interface Props {
  prompt: string
  label: string
  copiedLabel: string
  preview: string
}

export default function AgentPrompt({ prompt, label, copiedLabel, preview }: Props) {
  const [ready, setReady] = useState(false)
  useEffect(() => setReady(true), [])
  const { copy, copied, failed } = useCopy(prompt)
  return (
    <div className="mb-5 flow-root rounded-lg border border-line bg-card px-3 py-2 text-sm" data-nosnippet="" data-agent-prompt="">
      <button
        type="button"
        className="inline-flex items-center justify-center gap-2 w-full mb-1 sm:mb-0 sm:w-auto sm:float-end sm:ms-2 cursor-pointer disabled:cursor-wait disabled:opacity-60 rounded-md bg-rust px-3 py-2 font-semibold text-white dark:text-black hover:underline"
        disabled={!ready}
        onClick={copy}
        aria-live="polite"
      >
        <AgentCopyIcon copied={copied} />
        {copied ? copiedLabel : label}
      </button>
      <details open={failed || undefined}>
        <summary className="flex w-fit cursor-pointer items-center gap-2 py-1 font-medium text-muted hover:text-fg">
          <img src="/logo-mark-96.webp" alt="" width={28} height={28} className="shrink-0" />
          {preview}
        </summary>
        <p className="clear-both mt-2 select-all border-t border-line pt-3 pb-2 leading-relaxed whitespace-pre-line [overflow-wrap:anywhere]">{prompt}</p>
      </details>
    </div>
  )
}
