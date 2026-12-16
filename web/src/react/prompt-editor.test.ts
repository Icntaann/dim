import type { Editor } from "@tiptap/core"
import { act, createElement } from "react"
import { createRoot } from "react-dom/client"
import { afterEach, describe, expect, it, vi } from "vitest"

vi.hoisted(() => {
  if (typeof window !== "undefined" && typeof window.matchMedia !== "function") {
    Object.defineProperty(window, "matchMedia", {
      writable: true,
      value: () => ({ matches: false, addEventListener() {}, removeEventListener() {} }),
    })
  }
  if (typeof globalThis.CSS === "undefined") {
    Object.defineProperty(globalThis, "CSS", {
      writable: true,
      value: { escape: (value: string) => value },
    })
  }
  if (typeof globalThis.ResizeObserver === "undefined") {
    globalThis.ResizeObserver = class ResizeObserver {
      observe() {}
      unobserve() {}
      disconnect() {}
    } as unknown as typeof ResizeObserver
  }
  if (typeof globalThis.IntersectionObserver === "undefined") {
    globalThis.IntersectionObserver = class IntersectionObserver {
      readonly root = null
      readonly rootMargin = ""
      readonly thresholds = []
      observe() {}
      unobserve() {}
      disconnect() {}
      takeRecords() {
        return []
      }
    } as unknown as typeof IntersectionObserver
  }
})

import { PromptEditor } from "./prompt-editor"

let root: ReturnType<typeof createRoot> | undefined
let host: HTMLElement | undefined

afterEach(async () => {
  await act(() => root?.unmount())
  host?.remove()
  root = host = undefined
})

async function mount(value: string) {
  ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
  const changes: string[] = []
  host ??= document.body.appendChild(document.createElement("div"))
  root ??= createRoot(host)
  await act(async () => {
    root!.render(createElement(PromptEditor, {
      ref: null,
      value,
      mentions: [],
      sendCitation: () => {},
      enabled: true,
      label: "Prompt",
      placeholder: "Prompt",
      onChange: (text: string) => { changes.push(text) },
      onFocus: () => {},
      onSelection: () => {},
      onComposition: () => {},
      onKeyDown: () => false,
      onPaste: () => false,
    }))
  })
  const element = host.querySelector<HTMLElement>(".rw-prompt-editor")!
  const editor = (element as unknown as { editor: Editor }).editor
  return { element, editor, changes }
}

function shiftEnter(element: HTMLElement) {
  element.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", shiftKey: true, bubbles: true, cancelable: true }))
}

describe("prompt editor lists", () => {
  it("restores a tight Markdown list as a list and keeps it tight", async () => {
    const { element, editor, changes } = await mount("- first\n- second")
    expect([...element.querySelectorAll("ul > li")].map((item) => item.textContent)).toEqual(["first", "second"])
    expect(element.querySelector("br")).toBeNull()

    editor.commands.focus("end")
    editor.commands.insertContent("!")
    expect(changes.at(-1)).toBe("- first\n- second!")
  })

  it("keeps a loose Markdown list loose after editing", async () => {
    const { element, editor, changes } = await mount("- first\n\n- second")
    expect(element.querySelectorAll("ul > li")).toHaveLength(2)

    editor.commands.focus("end")
    editor.commands.insertContent("!")
    expect(changes.at(-1)).toBe("- first\n\n- second!")
  })

  it("splits a list item into a sibling item on Shift+Enter", async () => {
    const { element, editor, changes } = await mount("- first")
    editor.commands.focus("end")
    shiftEnter(element)

    expect(editor.state.doc.firstChild?.childCount).toBe(2)
    editor.commands.insertContent("second")
    expect(changes.at(-1)).toBe("- first\n- second")
  })

  it("lifts an empty list item out of the list on Shift+Enter", async () => {
    const { element, editor } = await mount("")
    editor.chain().focus().toggleBulletList().run()
    expect(editor.state.doc.firstChild?.type.name).toBe("bulletList")

    shiftEnter(element)
    expect(editor.state.doc.firstChild?.type.name).toBe("paragraph")
  })
})
