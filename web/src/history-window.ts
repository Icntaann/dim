import type { HistoryPage, SessionEvent } from "./rpc/protocol"
import { ProtocolError } from "./rpc/read"

function identities(events: readonly SessionEvent[]): Set<string> {
  const rows = new Set<string>()
  for (const event of events) {
    const content = event.content
    switch (content.kind) {
      case "input": rows.add(`input:${event.id}`); break
      case "text": if (content.delta !== "") rows.add(`reply:${content.requestId}`); break
      case "tool-use": rows.add(`tool:${content.requestId}:${content.callId}`); break
      case "tool-completed": rows.add(`tool:${content.requestId}:${content.callId}`); break
      case "tool-result": for (const result of content.results) rows.add(`tool:${content.requestId}:${result.callId}`); break
    }
  }
  return rows
}

/** Raw pages belong only to this load and are released after projection. */
export class HistoryWindow {
  private pages: HistoryPage[] = []
  through: number | undefined
  before: number | undefined

  private initial: boolean

  constructor(
    before?: number,
    through?: number,
    private tail = false,
    private transcript = false,
    private entries = false,
  ) {
    this.initial = before === undefined
    this.before = before
    this.through = through
  }

  params(sessionId: string, branchId: string): Record<string, unknown> {
    const useTranscript = this.transcript || this.entries
    const useTail = this.tail || useTranscript
    const entries = this.entries ? (this.before === undefined ? 16 : 32) : undefined
    const limit = this.entries
      ? (this.before === undefined ? 128 : 256)
      : (this.transcript && this.initial ? (this.pages.length === 0 ? 32 : 64) : 256)
    return { sessionId, branchId, limit,
      ...(this.through === undefined ? {} : { through: this.through }),
      ...(this.before === undefined ? (useTail ? {} : { latestTurn: true }) : { before: this.before }),
      ...(useTail ? { tail: true } : {}),
      ...(useTranscript ? { transcript: true } : {}),
      ...(entries === undefined ? {} : { entries }) }
  }

  push(page: HistoryPage): boolean {
    if ((this.through !== undefined && page.through !== this.through)
      || (page.nextBefore !== undefined && (page.nextBefore < 1 || page.nextBefore > page.through || (this.before !== undefined && page.nextBefore >= this.before)))
      || page.events.some(event => event.sequence > page.through || (this.before !== undefined && event.sequence >= this.before))) {
      throw new ProtocolError("Invalid history window cursor")
    }
    this.through = page.through
    this.before = this.previous(page)
    this.pages.unshift(page)
    const count = identities(this.pages.flatMap(page => page.events)).size
    return this.before === undefined || this.pages.length >= 4 || count >= 100 || ((this.transcript || this.entries) && this.initial && count > 0)
  }

  private previous(page?: HistoryPage): number | undefined {
    if (this.transcript && page?.done) return undefined
    return page?.nextBefore !== undefined && page.nextBefore > 1 ? page.nextBefore : undefined
  }

  take(): SessionEvent[] {
    const rows = new Set<string>()
    let keep = 0
    for (const page of [...this.pages].reverse()) {
      const before = rows.size
      for (const id of identities(page.events)) rows.add(id)
      if (before > 0 && rows.size > 300) break
      keep++
    }
    this.pages.splice(0, this.pages.length - keep)
    this.before = this.previous(this.pages[0])
    const events = this.pages.flatMap(page => page.events)
    this.pages = []
    return events
  }
}
