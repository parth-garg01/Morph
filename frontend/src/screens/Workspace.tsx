// The project workspace: a tree of what the project holds on the left, the
// open items as tabs in the centre, details of whatever is selected on the
// right, and running analyses along the bottom. Everything shown here is
// read back from the project's folder on disk, so it survives a restart.
import { useCallback, useEffect, useMemo, useState } from 'react'
import { api, errorMessage } from '../api/client'
import type { AnalysisData, ItemKind, ProjectInfo, WorkspaceItem, WorkspaceItemMeta } from '../api/types'
import { Chip } from '../components/ui/Chips'
import { Icon, type IconName } from '../components/ui/Icon'
import { useJobStream } from '../hooks/useJobStream'
import { fmtDate } from '../lib/format'
import type { ScreenId } from '../routes'
import { updateDraft, useStore } from '../state/store'
import { AnalyzeDialog, ImportDialog } from './workspace/Dialogs'
import { ItemView, type Detail } from './workspace/ItemView'
import { recognise, type Recognised } from './workspace/recognise'
import './screens.css'
import './workspace/workspace.css'

const GROUPS: { kind: ItemKind; label: string; icon: IconName }[] = [
  { kind: 'profile', label: 'Profiles', icon: 'layers' },
  { kind: 'analysis', label: 'Analyses', icon: 'pulse' },
  { kind: 'experiment', label: 'Experiments', icon: 'flask' },
  { kind: 'minimize', label: 'Minimal sets', icon: 'minus' },
  { kind: 'threshold', label: 'Thresholds', icon: 'gauge' },
  { kind: 'run', label: 'Runs', icon: 'play' },
  { kind: 'regression', label: 'Regressions', icon: 'bookmark' },
]

export function Workspace({ onNavigate }: { onNavigate: (s: ScreenId) => void }) {
  const project = useStore((s) => s.draft.project)
  const [projects, setProjects] = useState<ProjectInfo[]>([])
  const [items, setItems] = useState<WorkspaceItemMeta[]>([])
  const [loadError, setLoadError] = useState<string | null>(null)
  const [tabs, setTabs] = useState<string[]>([])
  const [active, setActive] = useState<string | null>(null)
  const [opened, setOpened] = useState<Record<string, WorkspaceItem>>({})
  const [detail, setDetail] = useState<Detail | null>(null)
  const [tasks, setTasks] = useState<string[]>([])
  const [importOpen, setImportOpen] = useState(false)
  const [dropped, setDropped] = useState<{ file: Recognised | null; error: string | null }>({ file: null, error: null })
  const [analyzeFor, setAnalyzeFor] = useState<string | null | false>(false)
  const projectId = project?.project_id ?? null

  useEffect(() => {
    api
      .listProjects()
      .then(setProjects)
      .catch((e) => setLoadError(errorMessage(e)))
  }, [])

  const refresh = useCallback(() => {
    if (!projectId) return
    api
      .listItems(projectId)
      .then((list) => {
        setItems(list)
        setLoadError(null)
      })
      .catch((e) => setLoadError(errorMessage(e)))
  }, [projectId])

  useEffect(() => {
    refresh()
  }, [refresh])

  const open = useCallback(
    (id: string) => {
      if (!projectId) return
      setTabs((t) => (t.includes(id) ? t : [...t, id]))
      setActive(id)
      setDetail(null)
      if (!opened[id]) {
        api
          .getItem(projectId, id)
          .then((it) => setOpened((o) => ({ ...o, [id]: it })))
          .catch((e) => setLoadError(errorMessage(e)))
      }
    },
    [projectId, opened],
  )

  function close(id: string) {
    setTabs((t) => {
      const next = t.filter((x) => x !== id)
      if (active === id) setActive(next[next.length - 1] ?? null)
      return next
    })
  }

  async function remove(id: string) {
    if (!projectId || !window.confirm('Delete this item from the project? This cannot be undone.')) return
    try {
      await api.deleteItem(projectId, id)
      close(id)
      refresh()
    } catch (e) {
      setLoadError(errorMessage(e))
    }
  }

  function chooseProject(id: string) {
    const p = projects.find((x) => x.project_id === id) ?? null
    setItems([])
    setTabs([])
    setActive(null)
    setOpened({})
    setDetail(null)
    updateDraft({ project: p, command: p?.suggested_command ?? '', cwd: p?.suggested_cwd ?? null })
  }

  const grouped = useMemo(() => GROUPS.map((g) => ({ ...g, items: items.filter((i) => i.kind === g.kind) })), [items])
  const profiles = grouped[0].items
  const current = active ? opened[active] : undefined
  const currentMeta = active ? items.find((i) => i.id === active) : undefined

  return (
    <div
      className="ws"
      onDragOver={(e) => projectId && e.preventDefault()}
      onDrop={(e) => {
        if (!projectId) return
        e.preventDefault()
        const f = e.dataTransfer.files[0]
        if (!f) return
        recognise(projectId, f)
          .then((file) => setDropped({ file, error: null }))
          .catch((err) => setDropped({ file: null, error: errorMessage(err) }))
          .finally(() => setImportOpen(true))
      }}
    >
      <aside className="ws-tree" aria-label="Project contents">
        <div className="ws-tree__project">
          <label className="field__label" htmlFor="ws-project">
            Project
          </label>
          <select id="ws-project" className="select" value={projectId ?? ''} onChange={(e) => chooseProject(e.target.value)}>
            <option value="" disabled>
              {projects.length ? 'Choose a project' : 'No projects yet'}
            </option>
            {projects.map((p) => (
              <option key={p.project_id} value={p.project_id}>
                {p.name}
              </option>
            ))}
          </select>
          <button className="link-btn small" onClick={() => onNavigate('projects')}>
            Connect a project
          </button>
        </div>
        {projectId && (
          <div className="ws-tree__actions">
            <button className="btn btn--sm" onClick={() => (setDropped({ file: null, error: null }), setImportOpen(true))}>
              <Icon name="upload" size={13} />
              Add file
            </button>
            <button className="btn btn--primary btn--sm" onClick={() => setAnalyzeFor(null)} disabled={profiles.length === 0}>
              <Icon name="play" size={13} />
              Analyze
            </button>
          </div>
        )}
        {projectId &&
          grouped.map((g) => (
            <details key={g.kind} className="ws-group" open={g.items.length > 0}>
              <summary>
                <Icon name={g.icon} size={13} />
                {g.label}
                <span className="faint small">{g.items.length}</span>
              </summary>
              <ul>
                {g.items.map((i) => (
                  <li key={i.id}>
                    <button className="ws-node" aria-current={active === i.id ? 'true' : undefined} onClick={() => open(i.id)} title={i.summary}>
                      <span className="ws-node__name">{i.name}</span>
                      <span className="ws-node__sum faint">{i.summary}</span>
                    </button>
                  </li>
                ))}
              </ul>
            </details>
          ))}
      </aside>

      <section className="ws-center" aria-label="Open items">
        {loadError && <p className="field__error ws-center__error">{loadError}</p>}
        {tabs.length > 0 && (
          <div className="ws-tabs" role="tablist">
            {tabs.map((id) => {
              const m = items.find((i) => i.id === id) ?? opened[id]
              return (
                <div key={id} className="ws-tab" role="tab" aria-selected={active === id}>
                  <button className="ws-tab__name" onClick={() => setActive(id)}>
                    {m?.name ?? id}
                  </button>
                  <button className="ws-tab__close" aria-label={`Close ${m?.name ?? id}`} onClick={() => close(id)}>
                    <Icon name="x" size={11} />
                  </button>
                </div>
              )
            })}
          </div>
        )}
        <div className="ws-center__body">
          {!projectId && <Empty title="Choose a project" body="Pick a project on the left, or connect one, to see what it holds." />}
          {projectId && tabs.length === 0 && (
            <Empty
              title={items.length ? 'Open something from the tree' : 'This project is empty'}
              body={
                items.length
                  ? 'Results from analyses, experiments and threshold searches land here and stay after a restart.'
                  : 'Drop a captured profile anywhere on this page, or use Add file. Then press Analyze.'
              }
            />
          )}
          {active && !current && <p className="muted">Loading</p>}
          {current && (
            <ItemView
              item={current}
              onSelect={setDetail}
              onOpen={open}
              onAnalyze={(pid) => setAnalyzeFor(pid)}
            />
          )}
        </div>
      </section>

      <aside className="ws-inspector" aria-label="Details">
        <h3 className="ws-panel-title">Details</h3>
        {detail && (
          <dl className="kv">
            <dt>{detail.title}</dt>
            <dd />
            {detail.rows.map(([k, v]) => (
              <Pair key={k} k={k} v={v} />
            ))}
          </dl>
        )}
        {currentMeta && (
          <dl className="kv">
            <Pair k="Kind" v={currentMeta.kind} />
            <Pair k="Id" v={currentMeta.id} />
            <Pair k="Created" v={fmtDate(currentMeta.created_at)} />
            {currentMeta.sources.map((s) => (
              <div key={s} className="kv__pair">
                <dt>Made from</dt>
                <dd>
                  <button className="link-btn" onClick={() => open(s)}>
                    {items.find((i) => i.id === s)?.name ?? s}
                  </button>
                </dd>
              </div>
            ))}
          </dl>
        )}
        {currentMeta && (
          <button className="btn btn--ghost btn--sm ws-inspector__delete" onClick={() => remove(currentMeta.id)}>
            <Icon name="trash" size={13} />
            Delete item
          </button>
        )}
        {!detail && !currentMeta && <p className="small faint">Select a row in an open item to see its details here.</p>}
      </aside>

      <section className="ws-tasks" aria-label="Tasks">
        <h3 className="ws-panel-title">Tasks</h3>
        {tasks.length === 0 && <p className="small faint">No analyses running in this session.</p>}
        {tasks.map((id) => (
          <Task key={id} id={id} onDone={refresh} onOpen={open} onDismiss={() => setTasks((t) => t.filter((x) => x !== id))} />
        ))}
      </section>

      {projectId && (
        <>
          {importOpen && (
          <ImportDialog
            open
            projectId={projectId}
            initial={dropped.file}
            initialError={dropped.error}
            onClose={() => setImportOpen(false)}
            onImported={(id) => {
              refresh()
              open(id)
            }}
          />
          )}
          {analyzeFor !== false && (
          <AnalyzeDialog
            open
            projectId={projectId}
            command={project?.suggested_command ?? null}
            profiles={profiles}
            initialProfile={analyzeFor || null}
            onClose={() => setAnalyzeFor(false)}
            onStarted={(id) => setTasks((t) => [id, ...t])}
          />
          )}
        </>
      )}
    </div>
  )
}

function Pair({ k, v }: { k: string; v: string }) {
  return (
    <div className="kv__pair">
      <dt>{k}</dt>
      <dd>{v}</dd>
    </div>
  )
}

function Empty({ title, body }: { title: string; body: string }) {
  return (
    <div className="ws-empty">
      <h2 className="display-sm">{title}</h2>
      <p className="muted">{body}</p>
    </div>
  )
}

const STATUS_TONE = { running: 'accent', done: 'ok', skipped: 'warn', failed: 'fail' } as const

/** One analysis in the task panel: its steps live, then a link to the result. */
function Task({ id, onDone, onOpen, onDismiss }: { id: string; onDone: () => void; onOpen: (id: string) => void; onDismiss: () => void }) {
  const stream = useJobStream<AnalysisData>('analysis', id)
  const finished = stream.status === 'done' || stream.status === 'error'
  const steps = stream.steps
  const latest = new Map<string, (typeof steps)[number]>()
  for (const s of steps) latest.set(s.step, s)
  const trials = stream.events.filter((e) => e.kind === 'trial' || e.kind === 'search_probe').length

  useEffect(() => {
    // Every finished step is filed on the server; show it in the tree.
    onDone()
  }, [steps.length, stream.status, onDone])

  return (
    <div className="ws-task" data-done={finished}>
      <div className="ws-task__head">
        <span className="inline-code">{id}</span>
        <span className="faint small">{trials} trials</span>
        {!finished && (
          <button className="btn btn--ghost btn--sm" onClick={() => void api.cancelAnalysis(id)}>
            <Icon name="stop" size={12} />
            Stop
          </button>
        )}
        {stream.status === 'done' && (
          <button className="btn btn--sm" onClick={() => onOpen(id)}>
            Open analysis
          </button>
        )}
        {finished && (
          <button className="btn btn--ghost btn--icon btn--sm" aria-label="Dismiss" onClick={onDismiss}>
            <Icon name="x" size={12} />
          </button>
        )}
      </div>
      <ul className="ws-task__steps">
        {[...latest.values()].map((s) => (
          <li key={s.step}>
            <Chip tone={STATUS_TONE[s.status]}>{s.status}</Chip>
            <span className="inline-code">{s.step}</span>
            <span className="muted small">{s.detail}</span>
          </li>
        ))}
      </ul>
      {stream.error && <p className="field__error small">{stream.error.cancelled ? 'Stopped. Finished steps are kept.' : stream.error.message}</p>}
    </div>
  )
}
