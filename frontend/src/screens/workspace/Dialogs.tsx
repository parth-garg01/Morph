// "Add to project" and "Analyze": the two ways something enters a workspace.
import { useState } from 'react'
import { api, errorMessage } from '../../api/client'
import type { WorkspaceItemMeta } from '../../api/types'
import { Dialog } from '../../components/ui/Dialog'
import { Icon } from '../../components/ui/Icon'
import { recognise, type Recognised } from './recognise'

/** Pick or drop a file, see what Morph recognised, then file it. Mount it
 *  only while open, so every opening starts clean. A file dropped on the
 *  workspace arrives already recognised, as `initial`. */
export function ImportDialog({
  open,
  projectId,
  initial,
  initialError,
  onClose,
  onImported,
}: {
  open: boolean
  projectId: string
  initial: Recognised | null
  initialError: string | null
  onClose: () => void
  onImported: (id: string) => void
}) {
  const [picked, setPicked] = useState<Recognised | null>(initial)
  const [name, setName] = useState(initial?.preview.name ?? '')
  const [error, setError] = useState<string | null>(initialError)
  const [busy, setBusy] = useState(false)
  const preview = picked?.preview ?? null

  async function choose(file: File) {
    try {
      const r = await recognise(projectId, file)
      setPicked(r)
      setName(r.preview.name)
      setError(null)
    } catch (e) {
      setPicked(null)
      setError(errorMessage(e))
    }
  }

  async function save() {
    if (!picked) return
    setBusy(true)
    try {
      const r = await api.importItem(projectId, { content: picked.content, file_name: picked.fileName, name })
      if (r.id) onImported(r.id)
      onClose()
    } catch (e) {
      setError(errorMessage(e))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Dialog open={open} title="Add to project" onClose={onClose}>
      <div className="stack">
        <label
          className="ws-drop"
          onDragOver={(e) => e.preventDefault()}
          onDrop={(e) => {
            e.preventDefault()
            const f = e.dataTransfer.files[0]
            if (f) void choose(f)
          }}
        >
          <Icon name="upload" size={18} />
          <span>Drop a profile, regression bundle or result file here, or choose one</span>
          <input
            type="file"
            accept=".json,application/json"
            className="sr-only"
            onChange={(e) => {
              const f = e.target.files?.[0]
              if (f) void choose(f)
            }}
          />
        </label>
        {error && <p className="field__error">{error}</p>}
        {preview && (
          <>
            <p>
              Recognised a <strong>{preview.kind}</strong>: <span className="muted">{preview.summary || 'no summary'}</span>
            </p>
            <div className="field">
              <label className="field__label" htmlFor="ws-import-name">
                Name in the project
              </label>
              <input id="ws-import-name" className="input" value={name} onChange={(e) => setName(e.target.value)} />
            </div>
          </>
        )}
        <div className="row ws-dialog__actions">
          <button className="btn btn--ghost" onClick={onClose}>
            Cancel
          </button>
          <button className="btn btn--primary" onClick={save} disabled={!preview || busy}>
            {busy ? 'Adding' : 'Add to project'}
          </button>
        </div>
      </div>
    </Dialog>
  )
}

/** Choose a profile and the steps, then start the analysis. Mount it only
 *  while open. */
export function AnalyzeDialog({
  open,
  projectId,
  command,
  profiles,
  initialProfile,
  onClose,
  onStarted,
}: {
  open: boolean
  projectId: string
  command: string | null
  profiles: WorkspaceItemMeta[]
  initialProfile: string | null
  onClose: () => void
  onStarted: (analysisId: string) => void
}) {
  const [profile, setProfile] = useState(initialProfile ?? profiles[0]?.id ?? '')
  const [isolate, setIsolate] = useState(true)
  const [minimize, setMinimize] = useState(true)
  const [threshold, setThreshold] = useState(true)
  const [rounds, setRounds] = useState(12)
  const [timeout, setTimeoutSec] = useState(30)
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)

  async function start() {
    setBusy(true)
    setError(null)
    try {
      const r = await api.analyze(projectId, {
        profile_item: profile,
        steps: { isolate, minimize, threshold },
        max_rounds: rounds,
        timeout_sec: timeout,
      })
      onStarted(r.analysis_id)
      onClose()
    } catch (e) {
      setError(errorMessage(e))
    } finally {
      setBusy(false)
    }
  }

  const steps: [string, string, boolean, (v: boolean) => void][] = [
    ['Isolate the cause', 'Sequential experiment over each condition, stops when decisive', isolate, setIsolate],
    ['Minimal failing set', 'Delta debugging over the conditions that differ from this host', minimize, setMinimize],
    ['Find the boundary', 'Bayesian bisection on up to two numeric conditions from the minimal set', threshold, setThreshold],
  ]

  return (
    <Dialog open={open} title="Analyze" onClose={onClose}>
      <div className="stack">
        {!command && <p className="note small">This project has no command yet. Set one on the Projects screen first.</p>}
        {command && (
          <p className="small muted">
            Runs <span className="inline-code">{command}</span> from the project folder.
          </p>
        )}
        <div className="field">
          <label className="field__label" htmlFor="ws-analyze-profile">
            Profile to reproduce
          </label>
          <select id="ws-analyze-profile" className="select" value={profile} onChange={(e) => setProfile(e.target.value)}>
            {profiles.length === 0 && <option value="">No profiles yet: add one first</option>}
            {profiles.map((p) => (
              <option key={p.id} value={p.id}>
                {p.name} ({p.summary})
              </option>
            ))}
          </select>
        </div>
        <fieldset className="ws-steps-pick">
          <legend className="field__label">Steps</legend>
          {steps.map(([label, help, on, set]) => (
            <label key={label} className="toggle">
              <input type="checkbox" checked={on} onChange={(e) => set(e.target.checked)} />
              <span>
                {label}
                <span className="field__help"> {help}</span>
              </span>
            </label>
          ))}
        </fieldset>
        <div className="row">
          <div className="field">
            <label className="field__label" htmlFor="ws-rounds">
              Max rounds
            </label>
            <input id="ws-rounds" className="input input--number" type="number" min={1} value={rounds} onChange={(e) => setRounds(Number(e.target.value))} />
          </div>
          <div className="field">
            <label className="field__label" htmlFor="ws-timeout">
              Timeout per trial (s)
            </label>
            <input id="ws-timeout" className="input input--number" type="number" min={1} value={timeout} onChange={(e) => setTimeoutSec(Number(e.target.value))} />
          </div>
        </div>
        <p className="small faint">The probe run always comes first, so a command that cannot start never spends trials.</p>
        {error && <p className="field__error">{error}</p>}
        <div className="row ws-dialog__actions">
          <button className="btn btn--ghost" onClick={onClose}>
            Cancel
          </button>
          <button
            className="btn btn--primary"
            onClick={start}
            disabled={busy || !command || !profile || !(isolate || minimize || threshold)}
          >
            <Icon name="play" size={14} />
            {busy ? 'Starting' : 'Start analysis'}
          </button>
        </div>
      </div>
    </Dialog>
  )
}
