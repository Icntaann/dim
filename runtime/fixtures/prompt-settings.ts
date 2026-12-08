import { definePlugin } from '@arcships/rutis'
import type { ManagementMethods, PromptSettings } from '../../npm/plugin.js'

export default definePlugin({
  name: 'PromptSettingsFixture',
  provides: {},
  inject: ['managementMethods', 'promptSettings'],
  async apply(ctx) {
    const prompt = ctx.use<PromptSettings>('promptSettings')
    await ctx.use<ManagementMethods>('managementMethods').register(
      'promptsettingsprobe',
      [{ name: 'promptsettingsprobe.read', mutating: false, interruption: 'report', progress: false }],
      async (_call, cancelled) => ({
        kind: 'value',
        value: {
          base: await prompt.base(() => cancelled),
          skills: await prompt.skills(() => cancelled),
          summary: await prompt.summary(() => cancelled),
        },
      }),
    )
  },
})
