// One saved item, drawn by its kind. Viewers report what the person points
// at through `onSelect`, so the inspector follows the centre pane.
import type {
  AnalysisData,
  ComparisonResult,
  EnvironmentProfile,
  ExperimentResult,
  MinimizeResult,
  RegressionArtifact,
  RunResult,
  ThresholdResult,
  WorkspaceItem,
} from '../../api/types'
import { DoseResponseChart } from '../../components/charts/DoseResponseChart'
import { Chip } from '../../components/ui/Chips'
import { CodeBlock } from '../../components/ui/CodeBlock'
import { fmtE, fmtMs, fmtNumber, fmtRate } from '../../lib/format'
import '../../components/charts/charts.css'

export interface Detail {
  title: string
  rows: [string, string][]
}

interface ViewProps {
  item: WorkspaceItem
  onSelect: (d: Detail | null) => void
  onOpen: (itemId: string) => void
  onAnalyze: (profileItemId: string) => void
}

const SECTIONS = ['os', 'cpu', 'memory', 'locale', 'filesystem', 'network', 'process'] as const

const CLASS_LABEL: Record<string, { title: string; tone: 'fail' | 'warn' | 'ok' | 'gold' }> = {
  environment_caused: { title: 'Environment caused', tone: 'fail' },
  environment_exposed: { title: 'Environment exposed', tone: 'warn' },
  application_internal: { title: 'Application internal', tone: 'gold' },
  no_effect: { title: 'No effect', tone: 'ok' },
  unknown: { title: 'Inconclusive', tone: 'warn' },
}

/** Every set field of a profile as `section.field`, value and status. */
function profileRows(p: EnvironmentProfile): { path: string; value: unknown; status: string }[] {
  const out: { path: string; value: unknown; status: string }[] = []
  for (const section of SECTIONS) {
    const s = p[section] as Record<string, unknown> | null | undefined
    if (!s) continue
    for (const [name, f] of Object.entries(s)) {
      if (f && typeof f === 'object' && 'value' in f) {
        const field = f as { value: unknown; status?: string }
        if (field.value == null) continue
        out.push({ path: `${section}.${name}`, value: field.value, status: field.status ?? 'captured' })
      }
    }
  }
  return out
}

function shown(v: unknown): string {
  if (typeof v === 'number') return fmtNumber(v)
  if (typeof v === 'string') return v
  return JSON.stringify(v)
}

export function ItemView(props: ViewProps) {
  const { item } = props
  switch (item.kind) {
    case 'profile':
      return <ProfileView {...props} profile={item.data as EnvironmentProfile} />
    case 'experiment':
      return <ExperimentView {...props} result={item.data as ExperimentResult} />
    case 'threshold':
      return <ThresholdView result={item.data as ThresholdResult} />
    case 'minimize':
      return <MinimizeView result={item.data as MinimizeResult} />
    case 'analysis':
      return <AnalysisView {...props} data={item.data as AnalysisData} />
    case 'run':
      return <RunView result={item.data as RunResult} />
    case 'regression':
      return <RegressionView artifact={item.data as RegressionArtifact} />
    default:
      return <CodeBlock code={JSON.stringify(item.data, null, 2)} maxHeight={600} />
  }
}

function ProfileView({ item, profile, onSelect, onAnalyze }: ViewProps & { profile: EnvironmentProfile }) {
  const rows = profileRows(profile)
  return (
    <div className="stack ws-view">
      <div className="ws-view__head">
        <p className="muted">{item.summary || 'Environment profile'}</p>
        <button className="btn btn--primary btn--sm" onClick={() => onAnalyze(item.id)}>
          Analyze under this profile
        </button>
      </div>
      <div className="table-wrap">
        <table className="table">
          <thead>
            <tr>
              <th>Field</th>
              <th>Value</th>
              <th>Status</th>
            </tr>
          </thead>
          <tbody>
            {rows.map((r) => (
              <tr
                key={r.path}
                className="ws-row"
                tabIndex={0}
                onClick={() => onSelect({ title: r.path, rows: [['Value', shown(r.value)], ['Status', r.status]] })}
              >
                <td>{r.path}</td>
                <td>{shown(r.value)}</td>
                <td className="muted">{r.status}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </div>
  )
}

function comparisonDetail(c: ComparisonResult): Detail {
  const rows: [string, string][] = [
    ['Baseline', `${c.baseline_failures} / ${c.baseline_total} failed`],
    ['Treatment', `${c.treatment_failures} / ${c.treatment_total} failed`],
    ['Significant', c.is_significant ? 'yes' : 'no'],
    ['Effect', c.effect_label],
  ]
  if (c.e_value != null) rows.push(['E-value', fmtE(c.e_value)])
  if (c.pairs != null) rows.push(['Pairs', String(c.pairs)])
  if (c.stopped_early != null) rows.push(['Stopped early', c.stopped_early ? 'yes' : 'no'])
  if (c.p_value != null) rows.push(['p-value', fmtNumber(c.p_value)])
  if (c.risk_difference_ci) rows.push(['Risk difference CI', c.risk_difference_ci.map((x) => fmtNumber(x)).join(' to ')])
  return { title: c.condition_label, rows }
}

function ExperimentView({ result, onSelect }: ViewProps & { result: ExperimentResult }) {
  const label = CLASS_LABEL[result.classification] ?? CLASS_LABEL.unknown
  const lanes = [...result.comparisons, ...(result.interactions ?? [])]
  return (
    <div className="stack ws-view">
      <div className="ws-verdict">
        <Chip tone={label.tone}>{label.title}</Chip>
        {result.strongest_condition && <span className="inline-code">{result.strongest_condition}</span>}
      </div>
      <p>{result.summary}</p>
      {(result.warnings ?? []).map((w) => (
        <p key={w} className="note small">
          {w}
        </p>
      ))}
      <div className="table-wrap">
        <table className="table">
          <thead>
            <tr>
              <th>Condition</th>
              <th>Baseline</th>
              <th>Treatment</th>
              <th>E-value</th>
              <th>Decisive</th>
            </tr>
          </thead>
          <tbody>
            {lanes.map((c, i) => (
              <tr key={`${c.condition_label}-${i}`} className="ws-row" tabIndex={0} onClick={() => onSelect(comparisonDetail(c))}>
                <td>{c.condition_label}</td>
                <td>{fmtRate(c.baseline_total ? c.baseline_failures / c.baseline_total : null)}</td>
                <td>{fmtRate(c.treatment_total ? c.treatment_failures / c.treatment_total : null)}</td>
                <td>{c.e_value != null ? fmtE(c.e_value) : '-'}</td>
                <td>{c.is_significant ? 'yes' : 'no'}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </div>
  )
}

function ThresholdView({ result }: { result: ThresholdResult }) {
  const probes = result.search_points
    .filter((p) => p.value != null)
    .map((p) => ({ value: p.value as number, passed: p.passed ?? (p.failure_rate ?? 0) <= 0.5 }))
  const values = probes.map((p) => p.value)
  const low = values.length ? Math.min(...values) : 0
  const high = values.length ? Math.max(...values) : 1
  const unit = result.parameter.endsWith('_ms') ? 'ms' : result.parameter.endsWith('_percent') ? '%' : ''
  return (
    <div className="stack ws-view">
      <p>
        {result.boundary_estimate != null ? (
          <>
            Boundary at <strong>{fmtNumber(result.boundary_estimate)} {unit}</strong>
            {result.credible_low != null && result.credible_high != null && (
              <span className="muted">
                {' '}
                ({fmtRate(result.credible_mass ?? 0.9)} credible interval {fmtNumber(result.credible_low)} to{' '}
                {fmtNumber(result.credible_high)})
              </span>
            )}
          </>
        ) : (
          <>No boundary in the searched range ({result.outcome ?? 'inconclusive'}).</>
        )}
      </p>
      {high > low && (
        <DoseResponseChart low={low} high={high} unit={unit} probes={probes} result={result} paramName={result.parameter} />
      )}
    </div>
  )
}

function MinimizeView({ result }: { result: MinimizeResult }) {
  return (
    <div className="stack ws-view">
      <p>{result.summary}</p>
      <div className="row">
        {result.minimal.map((c) => (
          <Chip key={c} tone="accent">
            {c}
          </Chip>
        ))}
      </div>
      {result.history && result.history.length > 0 && (
        <div className="table-wrap">
          <table className="table">
            <thead>
              <tr>
                <th>Subset tried</th>
                <th>Fails</th>
              </tr>
            </thead>
            <tbody>
              {result.history.map((h, i) => (
                <tr key={i}>
                  <td>{((h.conditions as string[]) ?? []).join(', ') || '(none)'}</td>
                  <td>{h.fails ? 'yes' : 'no'}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </div>
  )
}

const STEP_TONE: Record<string, 'ok' | 'warn' | 'fail' | undefined> = { done: 'ok', skipped: 'warn', failed: 'fail' }

function AnalysisView({ data, onOpen }: ViewProps & { data: AnalysisData }) {
  const produced = new Map(data.items.map((i) => [i.step, i.item_id]))
  return (
    <div className="stack ws-view">
      <p>{data.summary}</p>
      <p className="small muted">
        Command <span className="inline-code">{data.command}</span>
      </p>
      <ol className="ws-steps">
        {data.steps.map((s) => (
          <li key={s.step}>
            <Chip tone={STEP_TONE[s.status]}>{s.status}</Chip>
            <span className="inline-code">{s.step}</span>
            <span className="muted">{s.detail}</span>
            {produced.get(s.step) && (
              <button className="link-btn" onClick={() => onOpen(produced.get(s.step)!)}>
                Open result
              </button>
            )}
          </li>
        ))}
      </ol>
    </div>
  )
}

function RunView({ result }: { result: RunResult }) {
  return (
    <div className="stack ws-view">
      <div className="ws-verdict">
        <Chip tone={result.passed ? 'ok' : 'fail'}>{result.passed ? 'Passed' : 'Failed'}</Chip>
        <span className="muted">
          exit {result.exit_code}, {fmtMs(result.duration_ms)}
        </span>
      </div>
      {result.stdout && <CodeBlock code={result.stdout} filename="stdout" />}
      {result.stderr && <CodeBlock code={result.stderr} filename="stderr" />}
    </div>
  )
}

function RegressionView({ artifact }: { artifact: RegressionArtifact }) {
  return (
    <div className="stack ws-view">
      <p>
        Bundle <span className="inline-code">{artifact.regression_id}</span> runs <span className="inline-code">{artifact.command}</span> and
        expects exit {artifact.expected_exit_code} with at most {fmtRate(artifact.expected_max_failure_rate)} failures.
      </p>
      <CodeBlock code={JSON.stringify(artifact.environment, null, 2)} filename="environment.json" maxHeight={420} />
    </div>
  )
}
