import assert from "node:assert/strict"
import { registerHooks } from "node:module"
import test from "node:test"

registerHooks({
  resolve(specifier, context, next) {
    try {
      return next(specifier, context)
    } catch (error) {
      if ((specifier.startsWith("./") || specifier.startsWith("../")) && !specifier.endsWith(".ts")) {
        return next(`${specifier}.ts`, context)
      }
      throw error
    }
  },
})

const { readProbe } = await import("./management.ts")

test("a probe model keeps the listing declaration a create sends back", () => {
  const raw = { id: "probe-tier", serviceTier: { supported: true, default: "priority", options: ["priority", "flex"] } }
  const [model] = readProbe({ models: [{
    modelId: "probe-tier", displayName: "Probe", status: "active",
    capabilities: { modalities: ["text"], toolCalling: true, streaming: true, structuredOutput: true, vision: false, audio: false, reasoning: false, contextWindow: 9000, maxOutputTokens: 900 },
    metadata: { serviceTier: { supported: false, default: "priority", options: ["priority"] }, raw },
  }] })
  assert.deepEqual(model.metadata.serviceTier, { supported: false, default: "priority", options: ["priority"] })
  assert.deepEqual(model.metadata.raw, raw, "a create sends the listing item back so the server can restore its declaration")
})
