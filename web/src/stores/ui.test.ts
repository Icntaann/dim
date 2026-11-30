import { afterEach, beforeEach, describe, expect, it, vi } from "vitest"
import { createPinia, setActivePinia } from "pinia"
import { useUiStore } from "./ui"

beforeEach(() => {
  vi.stubGlobal("matchMedia", (query: string) => ({
    matches: false,
    media: query,
    onchange: null,
    addListener: () => {},
    removeListener: () => {},
    addEventListener: () => {},
    removeEventListener: () => {},
    dispatchEvent: () => false,
  }))
  setActivePinia(createPinia())
})

afterEach(() => {
  vi.unstubAllGlobals()
})

describe("lines panel origin", () => {
  it("returns to the branch composer that opened /lines", () => {
    const ui = useUiStore()
    ui.openLine("s", "branch")
    ui.openLines("s", "branch")
    expect(ui.activeLineTab.s, "the lines list replaces the branch").toBeUndefined()
    expect(ui.detailOpen).toBe(true)

    ui.leaveLines("s")
    expect(ui.activeLineTab.s, "Escape returns to the same branch").toBe("branch")
    expect(ui.detailOpen, "the detail pane stays open").toBe(true)
  })

  it("closes the detail pane when the main composer opened /lines", () => {
    const ui = useUiStore()
    ui.openLines("s")
    ui.leaveLines("s")
    expect(ui.detailOpen).toBe(false)
    expect(ui.activeLineTab.s).toBeUndefined()
  })

  it("forgets the branch when another tab is chosen", () => {
    const ui = useUiStore()
    ui.openLine("s", "branch")
    ui.openLines("s", "branch")
    ui.activateLine("s", "other")

    ui.leaveLines("s")
    expect(ui.activeLineTab.s).toBe("other")
    expect(ui.detailOpen).toBe(false)
  })
})
