import { securityChecks } from '../../lib/proSecurity'
import { proSkills } from '../../lib/proSkills'
import { defineHead } from 'void'
import { LAUNCH } from '../../lib/pro'

export const head = defineHead(() => ({
  title: 'Rust Anything Pro pricing and migration estimates',
  meta: [
    {
      name: 'description',
      content: `Subscribe to Rust Anything Pro for speedup and token estimates, ${proSkills.length} migration skills and ${securityChecks.length} security checks. Launch offer from $${LAUNCH.monthly}/month.`,
    },
  ],
}))
