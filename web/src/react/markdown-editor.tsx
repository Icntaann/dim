import { useImperativeHandle, useLayoutEffect, useRef } from "react"
import { quoteInto } from "../features/chat/quote"
import type { FileMention } from "../mentions"
import { citationText, type CitationOrigin, type DraftCitation } from "./citation"
import type { ComposerEditorProps, PromptEditorHandle, PromptSelection } from "./composer-editor"

function readSelection(node: HTMLTextAreaElement): PromptSelection | undefined {
  if (node.selectionStart !== node.selectionEnd) return undefined
  const at = node.selectionStart
  return { before: node.value.slice(0, at), at, spaceAfter: node.value[at] === " " }
}

function trackQuotes(previous: string, next: string, quotes: readonly (DraftCitation | string)[] | undefined): DraftCitation[] | undefined {
  if (!quotes?.length) return undefined
  let prefix = 0
  const limit = Math.min(previous.length, next.length)
  while (prefix < limit && previous[prefix] === next[prefix]) prefix++
  let suffix = 0
  const maxSuffix = Math.min(previous.length - prefix, next.length - prefix)
  while (suffix < maxSuffix && previous[previous.length - 1 - suffix] === next[next.length - 1 - suffix]) suffix++
  const oldEnd = previous.length - suffix
  const delta = next.length - previous.length
  const kept: DraftCitation[] = []
  for (const quote of quotes) {
    if (typeof quote === "string" || quote.at === undefined) continue
    const at = quote.at >= oldEnd ? quote.at + delta : quote.at <= prefix ? quote.at : undefined
    if (at === undefined || at < 0 || !next.startsWith(citationText(quote), at)) continue
    kept.push({ ...quote, at })
  }
  return kept.length ? kept : undefined
}

export function MarkdownEditor(props: ComposerEditorProps) {
  const latest = useRef(props)
  latest.current = props
  const field = useRef<HTMLTextAreaElement>(null)
  const composing = useRef(false)
  const pending = useRef<{ value: string; start: number; end: number } | undefined>(undefined)

  useLayoutEffect(() => {
    const selection = pending.current
    const node = field.current
    if (!selection || !node || node.value !== selection.value) return
    node.setSelectionRange(selection.start, selection.end)
    pending.current = undefined
  }, [props.value])

  function placeSelection(value: string, start: number, end = start) {
    const node = field.current
    if (node?.value === value) {
      node.setSelectionRange(start, end)
      pending.current = undefined
    } else pending.current = { value, start, end }
  }

  function emit(text: string, mention?: FileMention, quotes = trackQuotes(latest.current.value, text, latest.current.quotes)) {
    latest.current.onChange(text, mention, quotes)
  }

  function emitSelection() {
    const node = field.current
    if (!node || document.activeElement !== node) return
    latest.current.onSelection(readSelection(node))
  }

  useImperativeHandle(props.ref, (): PromptEditorHandle => ({
    focus(position) {
      const node = field.current
      if (!node || !latest.current.enabled) return
      if (position === "end") node.setSelectionRange(node.value.length, node.value.length)
      node.focus()
      emitSelection()
    },
    atHistoryEdge(direction) {
      const node = field.current
      if (!node || !latest.current.enabled || document.activeElement !== node || node.selectionStart !== node.selectionEnd) return false
      const at = node.selectionStart
      if (direction === "up") return at === 0 || !node.value.slice(0, at).includes("\n")
      return at === node.value.length || !node.value.slice(at).includes("\n")
    },
    quote(text, origin?: CitationOrigin) {
      if (!latest.current.enabled) return
      const current = latest.current.value
      const quoteText = quoteInto("", text)
      if (!quoteText) return
      const next = quoteInto(current, text)
      const block = quoteText.slice(0, -2)
      const at = next.length - quoteText.length
      const quote: DraftCitation = { block, origin, at }
      const quotes = [...(trackQuotes(current, next, latest.current.quotes) ?? []), quote]
      placeSelection(next, next.length)
      emit(next, undefined, quotes)
      field.current?.focus()
    },
    insertMention(from, to, text, mention) {
      const node = field.current
      if (!node) return
      const current = latest.current.value
      const start = Math.max(0, Math.min(from, current.length))
      const end = Math.max(start, Math.min(to, current.length))
      const next = current.slice(0, start) + text + current.slice(end)
      const cursor = start + text.length
      placeSelection(next, cursor)
      emit(next, mention)
      node.focus()
      if (document.activeElement === node) latest.current.onSelection({ before: next.slice(0, cursor), at: cursor, spaceAfter: next[cursor] === " " })
    },
  }), [])

  return <textarea
    ref={field}
    className="rw-markdown-editor"
    value={props.value}
    readOnly={!props.enabled}
    tabIndex={props.enabled ? 0 : -1}
    rows={1}
    aria-label={props.label}
    aria-multiline="true"
    aria-placeholder={props.placeholder}
    placeholder={props.placeholder}
    aria-controls={props.controls ?? ""}
    aria-activedescendant={props.activeOption ?? ""}
    aria-readonly={!props.enabled}
    onFocus={() => { latest.current.onFocus(true); emitSelection() }}
    onBlur={() => {
      composing.current = false
      latest.current.onComposition(false)
      latest.current.onFocus(false)
      latest.current.onSelection(undefined)
    }}
    onSelect={emitSelection}
    onKeyUp={emitSelection}
    onClick={emitSelection}
    onCompositionStart={() => { composing.current = true; latest.current.onComposition(true) }}
    onCompositionEnd={(event) => {
      composing.current = false
      latest.current.onComposition(false)
      emit(event.currentTarget.value)
    }}
    onChange={(event) => {
      if (composing.current || (event.nativeEvent as InputEvent).isComposing) return
      emit(event.currentTarget.value)
      emitSelection()
    }}
    onKeyDown={(event) => {
      if (composing.current || event.nativeEvent.isComposing || event.keyCode === 229 || !latest.current.enabled) return
      if (latest.current.onKeyDown(event.nativeEvent)) event.preventDefault()
    }}
    onPaste={(event) => {
      if (latest.current.onPaste(event.nativeEvent)) event.preventDefault()
    }}
  />
}
