import { useEffect, useRef, useState } from 'react'
import { AudioLines, Copy, Image, RefreshCw, ScanLine, Square, Trash2, TriangleAlert } from 'lucide-react'
import { toast } from 'sonner'
import { api, client, mediaUrl, refresh, refreshWorks, useAction, useApi } from '@/lib/api'
import { cn, toggle } from '@/lib/utils'
import { Badge, Button, Card, Confirm, HelpTip, Input, Label, Progress, Select } from '@/components/ui'
import { Failure, Loading } from '@/components/common'
import type { RootFolder } from './config'

const actions = { scan: '全量扫描', update: '刷新元数据', cover: '补齐封面', work_files: '扫描作品文件与时长', cleanup: '清理失效作品' }
const counters = { total: '总数', added: '新增', updated: '更新', skipped: '跳过', failed: '失败', removed: '移除', kept: '保留' }
type Action = keyof typeof actions
type Stats = Record<keyof typeof counters, number>
interface Log { level: string; message: string; timestamp?: number }
interface Task { code: string; logs: Log[] }
interface Result { code: string; result: string; count: number }
interface Queue {
  busy: boolean; queueLength: number; finishedWorks: number
  current?: { code: string; title: string; filesDone: number; filesTotal: number; currentFile?: string }
  bulk?: { running: boolean; total: number; done: number; failed: number; cancelled: boolean }
  pending?: { code: string }[]; logs?: Log[]
}
interface Status {
  running: boolean; pendingRescan?: boolean; action: Action | null; jobId: string | null; startedAt: number | null; finishedAt: number | null
  summary: string | null; stats: Stats; activeTasks: Task[]; results: Result[]; mainLogs: Log[]; workQueue: Queue
}
type ScanEvent = { type: 'snapshot'; status: Status } | ({ type: 'log' } & Log) | ({ type: 'task'; code: string } & Log)
  | ({ type: 'task_done' } & Result) | { type: 'finished'; action: Action; message: string; stats: Stats } | { type: 'error'; message: string }

function mergeEvent(previous: Status | undefined, event: ScanEvent): Status | undefined {
  if (event.type === 'snapshot') return event.status
  if (!previous) return previous
  switch (event.type) {
    case 'log': return { ...previous, running: true, mainLogs: [...previous.mainLogs.slice(-999), event] }
    case 'task': {
      const existing = previous.activeTasks.find(item => item.code === event.code)
      const task = { code: event.code, logs: [...(existing?.logs.slice(-99) ?? []), event] }
      return { ...previous, running: true, activeTasks: existing ? previous.activeTasks.map(item => item === existing ? task : item) : [...previous.activeTasks, task] }
    }
    case 'task_done': return { ...previous, activeTasks: previous.activeTasks.filter(item => item.code !== event.code), results: [...previous.results.slice(-999), event] }
    case 'finished': return { ...previous, running: false, pendingRescan: false, activeTasks: [], action: event.action, stats: event.stats, summary: event.message }
    case 'error': return { ...previous, running: false, pendingRescan: false, activeTasks: [], summary: event.message, mainLogs: [...previous.mainLogs, { level: 'error', message: event.message }] }
  }
}

function useScanStatus() {
  const [live, setLive] = useState(false)
  const status = useApi<Status>('/scan/status', true, live ? 15000 : 4000)
  useEffect(() => {
    if (typeof EventSource === 'undefined') return
    const events = new EventSource(mediaUrl('/scan/events'))
    events.onopen = () => setLive(true)
    events.onerror = () => setLive(false)
    events.onmessage = message => {
      let event: ScanEvent
      try { event = JSON.parse(message.data) } catch { return }
      if (event.type === 'snapshot') void client.cancelQueries({ queryKey: ['/scan/status'] })
      const started = event.type === 'log' && !client.getQueryData<Status>(['/scan/status'])?.running
      client.setQueryData<Status>(['/scan/status'], previous => mergeEvent(previous, event))
      if (started) void refresh('/scan/status')
      if (event.type === 'error') toast.error(event.message)
      if (event.type === 'finished') { void refreshWorks(); void refresh('/scan/work-queue') }
    }
    return () => events.close()
  }, [])
  return { status, live }
}

function Logs({ entries }: { entries: Log[] }) {
  const log = useRef<HTMLDivElement>(null)
  const follow = useRef(true)
  useEffect(() => { if (log.current && follow.current) log.current.scrollTop = log.current.scrollHeight }, [entries])
  return <div className="max-h-72 min-h-36 overflow-auto rounded-lg bg-[#121213] p-3 font-mono text-xs leading-6 text-stone-300" ref={log} role="log" onScroll={event => {
    const element = event.currentTarget
    follow.current = element.scrollHeight - element.scrollTop - element.clientHeight < 36
  }}>
    {!entries.length && <span className="text-stone-400">等待扫描任务…</span>}
    {entries.map((entry, index) => <div key={index} className={cn(entry.level === 'error' && 'text-red-300', entry.level === 'warn' && 'text-orange-300')}>
      {entry.timestamp && <span className="mr-3 text-stone-400">{new Date(entry.timestamp).toLocaleTimeString('zh-CN')}</span>}{entry.message}
    </div>)}
  </div>
}

function Console({ status, live }: { status: Status; live: boolean }) {
  return <Card>
    <div className="toolbar justify-between"><h2>扫描日志</h2><div className="row">{status.pendingRescan && <Badge>完成后将自动重扫</Badge>}<Badge className={live ? 'bg-accent text-accent-foreground' : ''}>{live ? '实时连接' : '定时刷新'}</Badge></div></div>
    <div className="toolbar gap-x-5 text-xs text-muted-foreground">
      {(Object.keys(counters) as (keyof Stats)[]).map(key => <span key={key}>{counters[key]} <strong className={cn('ml-1 text-base font-medium tabular-nums text-foreground', key === 'failed' && status.stats.failed > 0 && 'text-destructive')}>{status.stats[key]}</strong></span>)}
    </div>
    {status.summary && <p>{status.summary}</p>}
    <Logs entries={status.mainLogs} />
    {!!status.activeTasks.length && <div className="max-h-64 space-y-3 overflow-auto"><h2>正在处理 · {status.activeTasks.length}</h2>
      {status.activeTasks.map(task => <details key={task.code}><summary className="cursor-pointer"><Badge>{task.code}</Badge> {task.logs.at(-1)?.message}</summary><Logs entries={task.logs} /></details>)}
    </div>}
    <details open={!!status.results.length}>
      <summary className="cursor-pointer font-medium">任务结果 · {status.results.length}</summary>
      <div className="mt-2 max-h-52 divide-y overflow-auto text-sm">{status.results.slice().reverse().map((item, index) => <div className="row py-2" key={index}><Badge>{item.code}</Badge>{item.result}<span className="caption ml-auto">{item.count}</span></div>)}</div>
    </details>
  </Card>
}

interface CommandResult { message: string; started?: boolean; queued?: boolean; stopped?: boolean; cancelled?: boolean }
function WorkQueue({ snapshot, scope }: { snapshot?: Queue; scope: string[] }) {
  const query = useApi<Queue>('/scan/work-queue', true, 4000)
  const queue = query.data ?? snapshot
  const current = queue?.current
  const bulk = queue?.bulk
  const action = useAction((cancel: boolean) => api<CommandResult>(`/scan/work-queue${cancel ? '/cancel' : ''}`, 'POST', cancel ? undefined : { rootFolders: scope }), result => {
    toast.info(result.message); void query.refetch()
  })
  return <Card>
    <div className="toolbar justify-between"><h2>后台文件队列</h2>
      {bulk?.running || queue?.busy ? <Button size="sm" variant="outline" disabled={action.isPending} onClick={() => action.mutate(true)}>取消批量任务</Button>
        : <Button size="sm" variant="outline" disabled={action.isPending || !scope.length} onClick={() => action.mutate(false)}>加入所选媒体库</Button>}
    </div>
    {query.error && !queue && <Failure error={query.error} retry={query.refetch} />}
    {queue && <>
      <p className="text-muted-foreground">{queue.busy ? '运行中' : '空闲'} · 等待 {queue.queueLength ?? 0} · 已完成 {queue.finishedWorks ?? 0}</p>
      {bulk && bulk.total > 0 && <div className="space-y-2"><p className="caption">{bulk.cancelled ? '已取消' : '批量进度'} {bulk.done} / {bulk.total} · 失败 {bulk.failed}</p><Progress aria-label="队列进度" value={bulk.done * 100 / bulk.total} /></div>}
      {current && <div><Badge>{current.code}</Badge> {current.title}<p className="caption">{current.filesDone} / {current.filesTotal} · {current.currentFile}</p></div>}
      {!!queue.pending?.length && <p className="caption">等待中：{queue.pending.slice(0, 10).map(item => item.code).join('、')}</p>}
      {!!queue.logs?.length && <details><summary className="cursor-pointer">队列日志</summary><Logs entries={queue.logs} /></details>}
    </>}
  </Card>
}

function Cleanup({ scope, close, confirm, pending }: { scope: RootFolder[]; close: () => void; confirm: (include: boolean) => void; pending: boolean }) {
  const [include, setInclude] = useState(false)
  const orphan = useApi<{ total: number; libraries: { name: string; count: number }[] }>('/scan/orphan-works')
  return <Confirm open title="清理失效作品？" onClose={close} confirm="确认清理" onConfirm={() => confirm(include)} pending={pending || !orphan.data}>
    <p>将检查「{scope.map(root => root.name).join('、')}」并移除目录不存在的作品记录、封面和关联数据。此操作无法撤销。</p>
    {scope.some(folder => folder.type === 'openlist') && <p className="row text-destructive"><TriangleAlert size={18} />包含远程媒体库，请先确认 OpenList 已连接且目录挂载正常，避免误删记录。</p>}
    {orphan.error ? <Failure error={orphan.error} retry={orphan.refetch} /> : !orphan.data ? <Loading /> : orphan.data.total > 0 ? <>
      <p>已移除媒体库中的作品：{orphan.data.libraries.map(root => `${root.name}（${root.count}）`).join('、')}</p>
      <Label className="row"><input type="checkbox" checked={include} onChange={event => setInclude(event.target.checked)} />同时清理这 {orphan.data.total} 部孤立作品</Label>
    </> : <p className="caption">未发现孤立作品</p>}
  </Confirm>
}

function ScanApi() {
  const snippet = `curl -X POST '${location.origin}/api/scan/start' \\\n  -H 'Content-Type: application/json' \\\n  -H "X-API-Key: $KIKOERU_SCAN_API_KEY" \\\n  -d '{"action":"scan","allRootFolders":true}'`
  return <Card>
    <div className="toolbar justify-between">
      <div className="row gap-1.5">
        <h2>外部扫描 · HTTP API</h2>
        <HelpTip label="外部扫描说明">在系统设置中生成扫描密钥，将其设为调用端的 <code className="font-mono text-foreground">KIKOERU_SCAN_API_KEY</code> 环境变量。</HelpTip>
      </div>
      <Button size="sm" variant="ghost" onClick={async () => {
        try { await navigator.clipboard.writeText(snippet); toast.success('命令已复制') } catch { toast.error('无法访问剪贴板，请手动复制') }
      }}><Copy />复制</Button>
    </div>
    <pre className="whitespace-pre-wrap rounded-lg bg-muted p-3 font-mono text-xs leading-5">{snippet}</pre>
  </Card>
}

export function Scanner({ roots }: { roots: RootFolder[] }) {
  const { status, live } = useScanStatus()
  const [selection, setSelection] = useState(roots.map(root => root.name))
  const scope = roots.filter(root => selection.includes(root.name))
  const names = scope.map(root => root.name)
  const all = names.length === roots.length
  const [cleanup, setCleanup] = useState(false)
  const [single, setSingle] = useState('')
  const [kind, setKind] = useState('workCode')
  const command = useAction(({ action, include = false, target }: { action: Action | 'stop'; include?: boolean; target?: string }) => {
    if (action === 'stop') return api<CommandResult>('/scan/stop', 'POST')
    return api<CommandResult>('/scan/start', 'POST', {
      action, rootFolders: names, allRootFolders: all, includeOrphanWorks: include,
      ...(target && { [kind]: kind === 'workCode' ? target.toUpperCase() : target }),
    })
  }, result => {
    if (result.queued) toast.info(result.message)
    else if (result.started === false || result.stopped === false) toast.warning(result.message)
    else toast.success(result.message)
    setCleanup(false); void refresh('/scan/status', '/scan/work-queue')
  })
  const busy = command.isPending || !!status.data?.running || !names.length
  return <div className="grid items-start gap-5 xl:grid-cols-[minmax(0,1.45fr)_minmax(320px,1fr)]">
    <div className="min-w-0 space-y-5">
      <Card>
        <div className="toolbar justify-between"><h2>扫描范围</h2>
          {status.data?.running && <Button size="sm" variant="destructive" disabled={command.isPending} onClick={() => command.mutate({ action: 'stop' })}><Square />停止{actions[status.data.action ?? 'scan']}</Button>}
        </div>
        {!roots.length && <p className="text-muted-foreground">请先在「媒体库」中添加作品目录。</p>}
        {!!roots.length && <div className="toolbar gap-x-5 gap-y-3">
          <Label className="row"><input type="checkbox" checked={all} onChange={() => setSelection(all ? [] : roots.map(root => root.name))} />全部媒体库</Label>
          {roots.map(root => <Label key={root.name} className="row"><input type="checkbox" checked={names.includes(root.name)} onChange={() => setSelection(toggle(names, root.name))} />{root.name}{root.type === 'openlist' && <Badge>远程</Badge>}</Label>)}
        </div>}
        <div className="toolbar">{(Object.keys(actions) as Action[]).map(action => {
          const Icon = { scan: ScanLine, cover: Image, update: RefreshCw, work_files: AudioLines, cleanup: Trash2 }[action]
          return <Button key={action} variant={action === 'scan' ? 'default' : 'outline'} className={cn(action === 'cleanup' && 'text-destructive')} disabled={busy} onClick={() => action === 'cleanup' ? setCleanup(true) : command.mutate({ action })}><Icon />{actions[action]}</Button>
        })}</div>
        <form className="toolbar border-t pt-4" onSubmit={event => {
          event.preventDefault()
          if (!single.trim() || busy) return
          command.mutate({ action: 'scan', target: single.trim() })
        }}>
          <Select label="单作扫描方式" value={kind} options={{ workCode: '作品编号', path: '相对路径' }} onChange={value => { setKind(value); setSingle('') }} />
          <Input aria-label="单作扫描目标" className="min-w-32 flex-1" value={single} placeholder={kind === 'path' ? '社团/RJ123456' : 'RJ123456'} required pattern={kind === 'workCode' ? '([RrBbVv][Jj]|[Cc][Cc])[0-9]+' : undefined} onChange={event => setSingle(event.target.value)} />
          <Button type="submit" variant="secondary" disabled={busy || !single.trim()}>扫描单作</Button>
        </form>
      </Card>
      {status.data ? <Console status={status.data} live={live} /> : status.error ? <Failure error={status.error} retry={status.refetch} /> : <Loading />}
    </div>
    <div className="min-w-0 space-y-5"><WorkQueue snapshot={status.data?.workQueue} scope={names} /><ScanApi /></div>
    {cleanup && <Cleanup scope={scope} close={() => setCleanup(false)} confirm={include => command.mutate({ action: 'cleanup', include })} pending={command.isPending} />}
  </div>
}
