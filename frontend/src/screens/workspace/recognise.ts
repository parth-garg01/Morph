// Read a file the person dropped and ask the server what it is, without
// saving anything yet.
import { api } from '../../api/client'
import type { ImportResult } from '../../api/types'

export interface Recognised {
  fileName: string
  content: unknown
  preview: ImportResult
}

export async function recognise(projectId: string, file: File): Promise<Recognised> {
  const text = await file.text()
  let content: unknown
  try {
    content = JSON.parse(text)
  } catch {
    throw new Error(`${file.name} is not JSON. Morph imports profiles, regression bundles and results saved as JSON.`)
  }
  const preview = await api.importItem(projectId, { content, file_name: file.name, dry_run: true })
  return { fileName: file.name, content, preview }
}
