import useCopy from '../useCopy'
import { AgentCopyIcon, CopyIcon } from '../site/icons'

export default function CopyButton({ text, label, prompt = false }: { text: string; label: string; prompt?: boolean }) {
  const { copy, copied, failed } = useCopy(text)

  return (
    <button
      type="button"
      onClick={copy}
      className="inline-flex min-h-9 items-center gap-1.5 rounded px-2 text-sm font-medium underline-offset-4 hover:underline [@media(scripting:none)]:hidden"
    >
      {prompt ? <AgentCopyIcon copied={copied} /> : <CopyIcon />}
      <span aria-live="polite">{failed ? 'Select and copy manually' : copied ? 'Copied' : label}</span>
    </button>
  )
}
