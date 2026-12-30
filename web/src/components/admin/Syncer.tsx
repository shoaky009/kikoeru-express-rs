import { useState } from 'react'
import { Download, RotateCcw, Search, Square, Trash2 } from 'lucide-react'
import { toast } from 'sonner'
import { api, refresh, useAction, useApi, withParams } from '@/lib/api'
import type { TreeNode } from '@/lib/types'
import { cn } from '@/lib/utils'
import { Badge, Button, Card, Confirm, Field, IconButton, Input, Label, Select, Switch } from '@/components/ui'
import { Empty, Failure, Loading } from '@/components/common'
import type { RootFolder } from './config'

interface SyncTask {
  id: string; code: string; host: string; rootFolderName: string; finished: boolean; error: boolean; stop: boolean; status: string
}
interface Preview { host: string; code: string; tracks: TreeNode[] }

function SyncTasks() {
  const query = useApi<{ info: SyncTask[] }>('/syncer/task', true, 3500)
  const [remove, setRemove] = useState<SyncTask>()
  const change = useAction(({ id, action }: { id: string; action: 'stop' | 'restart' | 'delete' }) => {
    const deleting = action === 'delete'
    return api(withParams(`/syncer/task${deleting ? '' : `/${action}`}`, { id }), deleting ? 'DELETE' : 'POST')
  }, () => { setRemove(undefined); void query.refetch() })
  return <Card>
    <h2>下载任务</h2>
    {query.error ? <Failure error={query.error} retry={query.refetch} /> : !query.data ? <Loading /> : !query.data.info?.length ? <Empty icon={<Download />}>暂无同步任务</Empty> : <div className="divide-y">
      {query.data.info.map(task => <div key={task.id} className="row py-3">
        <div className="min-w-0 flex-1 space-y-1"><p><Badge>{task.code}</Badge> {task.rootFolderName}</p><div className="caption">{task.host}</div>
          <p className={cn(task.error && 'text-destructive')}>{task.stop ? '已停止' : task.finished && !task.error ? '已完成' : task.status}</p>
        </div>
        {task.finished || task.stop ? <>
          <IconButton title="重新同步" disabled={change.isPending} onClick={() => change.mutate({ id: task.id, action: 'restart' })}><RotateCcw /></IconButton>
          <IconButton title="移除任务" onClick={() => setRemove(task)}><Trash2 /></IconButton>
        </> : <IconButton title="停止同步" disabled={change.isPending} onClick={() => change.mutate({ id: task.id, action: 'stop' })}><Square /></IconButton>}
      </div>)}
    </div>}
    <Confirm title="移除同步任务？" open={!!remove} onClose={() => setRemove(undefined)} pending={change.isPending} onConfirm={() => change.mutate({ id: remove!.id, action: 'delete' })}>
      {remove?.code} 已下载的文件会保留。
    </Confirm>
  </Card>
}

function validateTracks(tracks: TreeNode[]) {
  for (const track of tracks) {
    if (!track.title || ['.', '..'].includes(track.title) || /[\\/:\0]/.test(track.title)) throw new Error('远端返回了不安全的文件名')
    if (track.children) validateTracks(track.children)
  }
}
function TrackList({ tracks }: { tracks: TreeNode[] }) {
  return <ul className="space-y-1 pl-3 text-sm">{tracks.map((node, index) => <li key={index}>
    {node.children ? <details><summary className="cursor-pointer">{node.title} · {node.children.length}</summary><TrackList tracks={node.children} /></details> : node.title}
  </li>)}</ul>
}

export function Syncer({ roots }: { roots: RootFolder[] }) {
  const local = roots.filter(root => root.type !== 'openlist')
  const [destination, setDestination] = useState(local[0]?.name ?? '')
  const [overwrite, setOverwrite] = useState(false)
  const [preview, setPreview] = useState<Preview>()
  const load = useAction(async (data: FormData): Promise<Preview> => {
    const host = String(data.get('host')).trim().replace(/\/$/, '')
    const code = String(data.get('code')).trim().toUpperCase()
    if (!/^https?:\/\//i.test(host)) throw new Error('请输入 HTTP 或 HTTPS 服务器地址')
    const params = { host, filter: code, metaApi: String(data.get('metaApi')), trackApi: String(data.get('trackApi')) }
    const result = await api<{ success: boolean; tracks: TreeNode[] }>(withParams('/syncer', params))
    if (!result.success || !result.tracks?.length) throw new Error('没有可同步的文件')
    validateTracks(result.tracks)
    return { host, code, tracks: result.tracks }
  }, result => setPreview(result))
  const start = useAction((item: Preview) => api('/syncer', 'POST', {
    host: item.host, code: item.code, rootFolderName: destination, overwrite, treeTracks: item.tracks,
  }), () => { setPreview(undefined); void refresh('/syncer/task'); toast.success('同步任务已创建') })
  return <div className="grid items-start gap-5 xl:grid-cols-2">
    <Card>
      <h2>从 Kikoeru 服务器同步</h2>
      <form className="space-y-4" onChange={() => setPreview(undefined)} onSubmit={event => {
        event.preventDefault(); setPreview(undefined); load.mutate(new FormData(event.currentTarget))
      }}>
        <Field label="远程服务器"><Input type="url" placeholder="https://…" name="host" required /></Field>
        <Field label="作品编号"><Input name="code" placeholder="RJ123456" required pattern="([RrBbVv][Jj]|[Cc][Cc])[0-9]+" /></Field>
        <details className="space-y-3"><summary className="cursor-pointer text-muted-foreground">接口路径</summary>
          <Field label="元数据接口"><Input name="metaApi" defaultValue="/api/workInfo/{code_for_the_work}" required /></Field>
          <Field label="音轨接口"><Input name="trackApi" defaultValue="/api/tracks/{code_for_the_work}" required /></Field>
        </details>
        <Button variant="outline" type="submit" disabled={load.isPending}><Search />{load.isPending ? '正在获取…' : '获取文件列表'}</Button>
      </form>
      {preview && <div className="space-y-4 border-t pt-4">
        <p>{preview.code} · {preview.host}</p>
        <div className="max-h-60 overflow-y-auto rounded-md bg-muted py-3"><TrackList tracks={preview.tracks} /></div>
        {local.length ? <Field label="目标媒体库"><Select label="本地媒体库" value={destination} onChange={setDestination} options={Object.fromEntries(local.map(root => [root.name, root.name]))} /></Field> : <p>请先添加本地媒体库</p>}
        <Label className="row"><Switch checked={overwrite} onCheckedChange={setOverwrite} />替换同编号的进行中任务</Label>
        <Button onClick={() => start.mutate(preview)} disabled={!destination || start.isPending}><Download />开始同步</Button>
      </div>}
    </Card>
    <SyncTasks />
  </div>
}
