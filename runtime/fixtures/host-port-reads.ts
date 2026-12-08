import { definePlugin } from '@arcships/rutis'
import type {
  BridgeJsonValue,
  ExecutionSettings,
  ManagementMethods,
  PromptSuggestionSettings,
} from '../../npm/plugin.js'

type Model = { providerId: string; modelId: string }

export default definePlugin({
  name: 'HostPortReadsFixture',
  provides: {},
  inject: ['managementMethods', 'executionSettings', 'toolchainSourceHost',
    'promptSuggestionSettings', 'selectableModelsHost', 'modelSelectionHost'],
  async apply(ctx) {
    const execution = ctx.use<ExecutionSettings>('executionSettings')
    const toolchains = ctx.use<{ list(request: {}): Promise<BridgeJsonValue> }>('toolchainSourceHost')
    const suggestions = ctx.use<PromptSuggestionSettings>('promptSuggestionSettings')
    const models = ctx.use<{
      selectableModels(request: object): Promise<BridgeJsonValue>
      selectableForModality(request: object): Promise<BridgeJsonValue>
    }>('selectableModelsHost')
    const selection = ctx.use<{
      resolve(request: { explicit: Model }): Promise<BridgeJsonValue>
    }>('modelSelectionHost')
    await ctx.use<ManagementMethods>('managementMethods').register(
      'hostports',
      [{ name: 'hostports.read', mutating: false, interruption: 'report', progress: false }],
      async (call, cancelled) => {
        const { model } = call.params as { model: Model }
        return {
          kind: 'value',
          value: {
            execution: await execution.read(() => cancelled),
            toolchains: await toolchains.list({}),
            suggestions: await suggestions.read(() => cancelled),
            models: await models.selectableModels({}),
            modalities: await models.selectableForModality({}),
            selection: await selection.resolve({ explicit: model }),
          },
        }
      },
    )
  },
})
