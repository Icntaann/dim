import type { FileMention } from "../mentions"
import { act, createElement, createRef, useState, type RefObject } from "react"
import { createRoot } from "react-dom/client"
import { afterEach, describe, expect, it, vi } from "vitest"
import type { DraftCitation, CitationOrigin } from "./citation"
import type { PromptEditorHandle, PromptSelection } from "./composer-editor"
import { MarkdownEditor } from "./markdown-editor"

type Change = { text: string; mention?: FileMention; quotes?: DraftCitation[] }

type Options = {
  onKeyDown?: (event: KeyboardEvent) => boolean
  onPaste?: (event: ClipboardEvent) => boolean
  changes: Change[]
  selections: Array<PromptSelection | undefined>
  handle: RefObject<PromptEditorHandle | null>
}

function Harness({ initial, changes, selections, handle, onKeyDown = () => false, onPaste = () => false }: Options & { initial: string }) {
  const [state, setState] = useState<{ value: string; quotes?: DraftCitation[] }>({ value: initial })
  return createElement(MarkdownEditor, {
    ref: handle,
    value: state.value,
    mentions: [],
    quotes: state.quotes,
    sendCitation: () => {},
    enabled: true,
    label: "Prompt",
    placeholder: "Prompt",
    onChange: (text, mention, quotes) => {
      changes.push({ text, mention, quotes })
      setState({ value: text, quotes: quotes?.map((quote) => ({ ...quote })) })
    },
    onFocus: () => {},
    onSelection: (selection) => { selections.push(selection) },
    onComposition: () => {},
    onKeyDown,
    onPaste,
  })
}

let root: ReturnType<typeof createRoot> | undefined
let host: HTMLElement | undefined

afterEach(async () => {
  await act(() => root?.unmount())
  host?.remove()
  root = host = undefined
})

async function mount(initial: string, options: Partial<Pick<Options, "onKeyDown" | "onPaste">> = {}) {
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
  const changes: Change[] = []
  const selections: Array<PromptSelection | undefined> = []
  const handle = createRef<PromptEditorHandle>()
  host = document.body.appendChild(document.createElement("div"))
  root = createRoot(host)
  await act(async () => {
    root!.render(createElement(Harness, { initial, changes, selections, handle, ...options }))
  })
  const textarea = host.querySelector("textarea")!
  return { textarea, changes, selections, handle }
}

async function input(textarea: HTMLTextAreaElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!
  await act(async () => {
    setter.call(textarea, value)
    textarea.dispatchEvent(new Event("input", { bubbles: true }))
  })
}

describe("Markdown prompt editor", () => {
  it("shows raw Markdown and emits exact text edits", async () => {
    const initial = "# Titel\n\n- eins\n- zwei\n\n> zitat"
    const { textarea, changes } = await mount(initial)
    expect(textarea.value).toBe(initial)

    await input(textarea, "- eins\n- zwei\n- drei")
    expect(changes.at(-1)?.text).toBe("- eins\n- zwei\n- drei")
    expect(textarea.value).toBe("- eins\n- zwei\n- drei")
  })

  it("delegates Enter to the composer and leaves Shift+Enter to the textarea", async () => {
    const onKeyDown = vi.fn((event: KeyboardEvent) => event.key === "Enter" && !event.shiftKey)
    const { textarea } = await mount("hello", { onKeyDown })
    const enter = new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true })
    await act(async () => { textarea.dispatchEvent(enter) })
    expect(enter.defaultPrevented).toBe(true)

    const shiftEnter = new KeyboardEvent("keydown", { key: "Enter", shiftKey: true, bubbles: true, cancelable: true })
    await act(async () => { textarea.dispatchEvent(shiftEnter) })
    expect(shiftEnter.defaultPrevented).toBe(false)
    expect(onKeyDown).toHaveBeenCalledTimes(2)
  })

  it("replaces a mention range, reports the mention and moves the caret past it", async () => {
    const { textarea, changes, selections, handle } = await mount("hello")
    textarea.focus()
    await act(async () => {
      handle.current!.insertMention(0, 5, "@a.ts ", { label: "@a.ts", path: "/tmp/a.ts" })
    })
    expect(changes.at(-1)?.text).toBe("@a.ts ")
    expect(changes.at(-1)?.mention).toEqual({ label: "@a.ts", path: "/tmp/a.ts" })
    expect(selections.at(-1)).toEqual({ before: "@a.ts ", at: 6, spaceAfter: false })
    expect(textarea.selectionStart).toBe(6)
  })

  it("appends a quote, shifts its offset after earlier edits and drops it when edited", async () => {
    const { textarea, changes, handle } = await mount("hello")
    const origin: CitationOrigin = { id: "m1" }
    await act(async () => { handle.current!.quote("line 1\nline 2", origin) })
    expect(changes.at(-1)?.text).toBe("hello\n\n> line 1\n> line 2\n\n")
    expect(changes.at(-1)?.quotes).toEqual([{ block: "> line 1\n> line 2", origin, at: 7 }])

    await act(async () => { handle.current!.insertMention(0, 0, "prefix ") })
    expect(changes.at(-1)?.text).toBe("prefix hello\n\n> line 1\n> line 2\n\n")
    expect(changes.at(-1)?.quotes?.[0]?.at).toBe(14)

    await input(textarea, "prefix hello\n\n> line X\n> line 2\n\n")
    expect(changes.at(-1)?.text).toBe("prefix hello\n\n> line X\n> line 2\n\n")
    expect(changes.at(-1)?.quotes).toBeUndefined()
  })

  it("treats the first and last text lines as history edges", async () => {
    const { textarea, handle } = await mount("one\ntwo")
    textarea.focus()
    textarea.setSelectionRange(0, 0)
    expect(handle.current!.atHistoryEdge("up")).toBe(true)
    expect(handle.current!.atHistoryEdge("down")).toBe(false)

    textarea.setSelectionRange(5, 5)
    expect(handle.current!.atHistoryEdge("up")).toBe(false)
    expect(handle.current!.atHistoryEdge("down")).toBe(true)

    textarea.setSelectionRange(0, 1)
    expect(handle.current!.atHistoryEdge("up")).toBe(false)
  })

  it("prevents the native paste only when the composer handles it", async () => {
    const onPaste = vi.fn(() => true)
    const { textarea } = await mount("", { onPaste })
    const paste = new Event("paste", { bubbles: true, cancelable: true })
    await act(async () => { textarea.dispatchEvent(paste) })
    expect(onPaste).toHaveBeenCalledTimes(1)
    expect(paste.defaultPrevented).toBe(true)
  })
})
