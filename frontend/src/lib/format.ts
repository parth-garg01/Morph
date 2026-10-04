// Display formatting shared by every screen. Each helper accepts a missing
// value and renders a dash, so callers never guard before formatting.

type Num = number | null | undefined

const DASH = '-'

const ok = (n: Num): n is number => typeof n === 'number' && Number.isFinite(n)

/** A plain number. `step` (a parameter's slider step) fixes the decimals;
 *  without it, up to two decimals with trailing zeros dropped. */
export function fmtNumber(n: Num, step?: number | null): string {
  if (!ok(n)) return DASH
  const decimals = step != null && step > 0 ? Math.min(6, (String(step).split('.')[1] ?? '').length) : 2
  return n.toLocaleString('en-US', {
    minimumFractionDigits: step != null && step > 0 ? decimals : 0,
    maximumFractionDigits: decimals,
  })
}

/** A proportion in 0..1 as a percentage. */
export function fmtRate(r: Num): string {
  if (!ok(r)) return DASH
  const pct = r * 100
  return `${Number.isInteger(pct) || Math.abs(pct) >= 10 ? Math.round(pct) : pct.toFixed(1)}%`
}

/** An e-value: small ones keep a decimal, huge ones go exponential. */
export function fmtE(e: Num): string {
  if (!ok(e)) return DASH
  if (e >= 1e6) return e.toExponential(1)
  if (e >= 100) return Math.round(e).toLocaleString('en-US')
  return e >= 10 ? e.toFixed(1) : e.toFixed(2)
}

/** A p-value, never rounded down to a misleading 0. */
export function fmtP(p: Num): string {
  if (!ok(p)) return DASH
  if (p < 0.0001) return '<0.0001'
  return p < 0.01 ? p.toFixed(4) : p.toFixed(3)
}

/** A duration given in milliseconds. */
export function fmtMs(ms: Num): string {
  if (!ok(ms)) return DASH
  if (ms < 1000) return `${Math.round(ms)} ms`
  return `${(ms / 1000).toFixed(ms < 10_000 ? 2 : 1)} s`
}

/** Any profile field value with its unit. */
export function fmtValue(value: unknown, unit = ''): string {
  if (value == null || value === '') return DASH
  if (typeof value === 'boolean') return value ? 'yes' : 'no'
  const text = typeof value === 'number' ? fmtNumber(value) : String(value)
  return unit && typeof value === 'number' ? `${text} ${unit}` : text
}

/** An ISO timestamp (or epoch seconds) in the viewer's locale. */
export function fmtDate(when: string | number | null | undefined): string {
  if (when == null || when === '') return DASH
  const date = new Date(typeof when === 'number' && when < 1e12 ? when * 1000 : when)
  if (Number.isNaN(date.getTime())) return String(when)
  return date.toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })
}

/** "1 pair", "3 pairs". */
export function plural(n: number, word: string): string {
  return `${n} ${word}${n === 1 ? '' : 's'}`
}
