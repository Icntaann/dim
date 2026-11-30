import { expect, expectTypeOf, it } from "vitest"
import type { Notification } from "../../../npm/client-protocol"
import { readNotification } from "./read"

it("decodes both control attention notices into the published notification union", () => {
  const changed = {
    method: "session.attention.changed",
    sessionId: "s",
    pendingApprovalCount: 1,
    pendingQuestionCount: 0,
    lastAttentionAt: 42,
  } satisfies Notification
  const reset = { method: "session.attention.reset" } satisfies Notification

  for (const { method, ...params } of [changed, reset]) {
    const notice = readNotification(method, params)
    expect(notice).toEqual({ method, ...params })
    if (notice?.method === "session.attention.changed") {
      expectTypeOf(notice.pendingApprovalCount).toEqualTypeOf<number>()
      expectTypeOf(notice.lastAttentionAt).toEqualTypeOf<number | undefined>()
    } else if (notice?.method === "session.attention.reset") {
      expectTypeOf(notice).toEqualTypeOf<typeof reset>()
    }
  }
})
