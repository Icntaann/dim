import { afterEach, describe, expect, it, vi } from "vitest"
import { createApp, defineComponent, h, nextTick, ref, type App } from "vue"
import { i18n } from "../../i18n"
import ComposerPermissionMenu from "./ComposerPermissionMenu.vue"

vi.mock("../../components/ConfirmDialog.vue", async () => {
  const { defineComponent } = await import("vue")
  return { default: defineComponent({ name: "ConfirmDialog", setup: () => () => null }) }
})

const UPopover = defineComponent({
  name: "UPopover",
  props: { open: Boolean },
  emits: ["update:open"],
  setup(props, { slots }) {
    return () => h("div", [
      slots.default?.(),
      props.open ? h("div", { class: "popover-content" }, slots.content?.()) : null,
    ])
  },
})

const UButton = defineComponent({
  name: "UButton",
  inheritAttrs: false,
  setup: (_, { attrs, slots }) => () => h("button", { type: "button", ...attrs }, slots.default?.()),
})
const UIcon = defineComponent({
  name: "UIcon",
  props: { name: String },
  setup: props => () => h("i", { "data-icon": props.name }),
})

const mounted: App[] = []

afterEach(() => {
  while (mounted.length > 0) mounted.pop()!.unmount()
  document.body.replaceChildren()
})

describe("ComposerPermissionMenu", () => {
  it("closes on Escape and returns focus to its trigger", async () => {
    const container = document.createElement("div")
    document.body.append(container)
    const menu = ref<InstanceType<typeof ComposerPermissionMenu>>()
    const app = createApp({
      render: () => h(ComposerPermissionMenu, {
        ref: menu,
        policy: { preset: "read-only", allowedTools: [], disallowedTools: [] },
      }),
    })
    app.use(i18n)
    app.component("UPopover", UPopover)
    app.component("UButton", UButton)
    app.component("UIcon", UIcon)
    app.mount(container)
    mounted.push(app)

    menu.value!.open()
    await nextTick()
    const content = container.querySelector<HTMLElement>(".permission-content")
    expect(content, "the picker opens").not.toBeNull()
    const option = content!.querySelector<HTMLButtonElement>("button")!
    option.focus()
    option.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))
    await nextTick()

    expect(container.querySelector(".permission-content"), "Escape closes the picker").toBeNull()
    expect(document.activeElement, "focus returns to the trigger").toBe(
      container.querySelector(".permission-trigger"),
    )
  })
})
