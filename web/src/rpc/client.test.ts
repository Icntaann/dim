import { expect, test, vi } from "vitest"
import { randomId } from "../uuid"
import { RpcClient } from "./client"

class FakeWebSocket {
  static OPEN = 1
  static instances: FakeWebSocket[] = []
  readyState = 0
  sent: Array<{ id: number; method: string; params: Record<string, unknown> }> = []
  onopen?: () => void
  onmessage?: (event: { data: string }) => void
  onclose?: () => void
  constructor(readonly url: string) {
    FakeWebSocket.instances.push(this)
  }
  send(data: string) {
    this.sent.push(JSON.parse(data))
  }
  close() {
    this.readyState = 3
    this.onclose?.()
  }
  open() {
    this.readyState = FakeWebSocket.OPEN
    this.onopen?.()
  }
  respond(value: unknown) {
    this.onmessage?.({ data: JSON.stringify(value) })
  }
}

const tick = () => new Promise((resolve) => setTimeout(resolve, 0))

test("a hello with features retries once without them for an older daemon", async () => {
  vi.stubGlobal("WebSocket", FakeWebSocket)
  vi.stubGlobal("location", { protocol: "http:", host: "localhost" })
  FakeWebSocket.instances = []
  try {
    let ready: (hello: unknown) => void = () => undefined
    const connected = new Promise<unknown>((resolve) => { ready = resolve })
    const client = new RpcClient({
      phase() {},
      ready(hello) { ready(hello) },
      notification() {},
      invalid() {},
    })
    client.start()
    const socket = FakeWebSocket.instances[0]!
    socket.open()
    await tick()
    expect(socket.sent[0]!.method).toBe("hello")
    expect(socket.sent[0]!.params.features).toEqual(["session.mcp.identity"])
    socket.respond({
      jsonrpc: "2.0",
      id: socket.sent[0]!.id,
      error: { code: -32602, message: "Invalid params", data: { appError: "invalid_params" } },
    })
    await tick()
    expect(socket.sent[1]!.method).toBe("hello")
    expect(socket.sent[1]!.params.features).toBeUndefined()
    socket.respond({
      jsonrpc: "2.0",
      id: socket.sent[1]!.id,
      result: {
        instanceId: "fixture",
        serverVersion: "fixture",
        protocolVersion: 4,
        features: ["session.create", "session.history", "session.mcp.identity"],
      },
    })
    const hello = await connected
    expect(hello).toMatchObject({ protocolVersion: 4 })
    client.stop()
  } finally {
    vi.unstubAllGlobals()
  }
})

test("randomId falls back to getRandomValues when randomUUID is unavailable", () => {
  const original = crypto.randomUUID
  Object.defineProperty(crypto, "randomUUID", { value: undefined, configurable: true })
  try {
    const id = randomId()
    expect(id).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/)
    expect(randomId()).not.toBe(id)
  } finally {
    Object.defineProperty(crypto, "randomUUID", { value: original, configurable: true })
  }
})

test("a synchronous send failure rejects the call and cleans up pending state", async () => {
  vi.stubGlobal("WebSocket", FakeWebSocket)
  vi.stubGlobal("location", { protocol: "http:", host: "localhost" })
  FakeWebSocket.instances = []
  try {
    const client = new RpcClient({
      phase() {},
      ready() {},
      notification() {},
      invalid() {},
    })
    client.start()
    const socket = FakeWebSocket.instances[0]!
    socket.open()
    await tick()
    socket.respond({
      jsonrpc: "2.0",
      id: socket.sent[0]!.id,
      result: { instanceId: "fixture", serverVersion: "fixture", protocolVersion: 4, features: [] },
    })
    await tick()
    socket.send = () => { throw new Error("socket closed mid-write") }
    await expect(client.call("session.list", {}, (v) => v)).rejects.toThrow("socket closed mid-write")
    client.stop()
  } finally {
    vi.unstubAllGlobals()
  }
})
