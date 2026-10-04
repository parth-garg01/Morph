// One-line description of what a profile asks for, built from the fields the
// user changed (status "requested") or, given a host, the ones that differ.
import { getField } from '../api/profileFields'
import type { EnvironmentProfile, ProfileField } from '../api/types'
import { fmtValue } from './format'

const SECTIONS = ['os', 'cpu', 'memory', 'locale', 'filesystem', 'network', 'process'] as const

// Short phrasing for the fields people change most; anything else falls back
// to "section.field value".
const PHRASES: Record<string, (v: unknown) => string> = {
  'network.latency_ms': (v) => `${fmtValue(v)} ms latency`,
  'network.packet_loss_percent': (v) => `${fmtValue(v)}% packet loss`,
  'network.bandwidth_mbps': (v) => `${fmtValue(v)} Mbps`,
  'network.jitter_ms': (v) => `${fmtValue(v)} ms jitter`,
  'network.available': (v) => (v ? 'network on' : 'network off'),
  'cpu.cores': (v) => `${fmtValue(v)} cores`,
  'cpu.quota_percent': (v) => `${fmtValue(v)}% CPU`,
  'memory.total_mb': (v) => `${fmtValue(v)} MB RAM`,
  'locale.locale': (v) => String(v),
  'locale.timezone': (v) => String(v),
  'process.fd_limit': (v) => `${fmtValue(v)} file handles`,
  'process.timeout_s': (v) => `${fmtValue(v)} s timeout`,
}

function isField(x: unknown): x is ProfileField {
  return x != null && typeof x === 'object' && 'value' in x && 'status' in x
}

function allPaths(profile: EnvironmentProfile): string[] {
  const paths: string[] = []
  for (const section of SECTIONS) {
    const group = profile[section] as Record<string, unknown> | null | undefined
    if (!group) continue
    for (const [key, field] of Object.entries(group)) if (isField(field)) paths.push(`${section}.${key}`)
  }
  return paths
}

/** Dotted paths of every field the user set explicitly. */
export function requestedPaths(profile: EnvironmentProfile): string[] {
  return allPaths(profile).filter((p) => getField(profile, p)?.status === 'requested')
}

export function formatSummary(profile: EnvironmentProfile, host?: EnvironmentProfile | null): string {
  let paths = requestedPaths(profile)
  if (paths.length === 0 && host) {
    paths = allPaths(profile).filter((p) => {
      const h = getField(host, p)
      return h != null && h.value !== getField(profile, p)?.value
    })
  }
  const parts = paths.map((p) => {
    const value = getField(profile, p)?.value
    return PHRASES[p]?.(value) ?? `${p} ${fmtValue(value)}`
  })
  const envCount = Object.keys(profile.env_vars ?? {}).length
  if (envCount > 0) parts.push(`${envCount} env var${envCount === 1 ? '' : 's'}`)
  return parts.join(' · ')
}
