import type { Ref } from "react"
import type { FileMention } from "../mentions"
import type { CitationOrigin, CitationTarget, DraftCitation } from "./citation"

export type PromptSelection = { before: string; at: number; spaceAfter: boolean }

export type PromptEditorHandle = {
  focus: (position?: "end") => void
  atHistoryEdge: (direction: "up" | "down") => boolean
  quote: (text: string, origin?: CitationOrigin) => void
  insertMention: (from: number, to: number, text: string, mention?: FileMention) => void
}

export type ComposerEditorProps = {
  ref: Ref<PromptEditorHandle>
  value: string
  mentions: readonly FileMention[]
  quotes?: readonly (DraftCitation | string)[]
  revealCitation?: (origin: CitationTarget) => boolean
  sendCitation: () => void
  enabled: boolean
  label: string
  placeholder: string
  controls?: string
  activeOption?: string
  onChange: (text: string, mention?: FileMention, quotes?: DraftCitation[]) => void
  onFocus: (focused: boolean) => void
  onSelection: (selection?: PromptSelection) => void
  onComposition: (active: boolean) => void
  onKeyDown: (event: KeyboardEvent) => boolean
  onPaste: (event: ClipboardEvent) => boolean
}
