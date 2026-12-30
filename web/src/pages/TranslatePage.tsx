import { useState } from 'react'
import { Link } from 'react-router-dom'
import { RefreshCw, RotateCcw, Search, Trash2 } from 'lucide-react'
import { toast } from 'sonner'
import { api, refresh, useAction, useApi, withParams } from '@/lib/api'
import { code, toggle, workId } from '@/lib/utils'
import type { Pagination } from '@/lib/types'
import { Badge, Button, Confirm, IconButton, Input } from '@/components/ui'
import { Empty, Failure, Loading, PageHeading, Pager } from '@/components/common'

const statuses: Record<number, string> = { 1: '排队中', 2: '转写中', 3: '已完成', 4: '失败' }
interface Task { id: number; work_id: number; title: string; audio_path: string; worker_name: string; worker_status: string; status: number }

export default function TranslatePage() {
  const [page, setPage] = useState(1)
  const [filters, setFilters] = useState({ work_id: 0, file_name: '' })
  const [status, setStatus] = useState<number[]>([])
  const [remove, setRemove] = useState<Task>()
  const query = useApi<{ pagination: Pagination; tasks: Task[] }>(withParams('/lyric/translate', { ...filters, page, status: JSON.stringify(status) }), true, 10000)
  const action = useAction(({ id, redo }: { id: number; redo?: boolean }) => api(`/lyric/translate/${redo ? 'redo/' : ''}${id}`, redo ? 'POST' : 'DELETE', {}), (_, input) => {
    toast.success(input.redo ? '已重新排队' : '任务已删除')
    setRemove(undefined)
    void refresh('/lyric/translate', '/media/check-lrc/', '/media/query-lrc/', '/media/fetch-lrc/')
  })
  return <>
    <PageHeading title="AI 字幕" count={query.data?.pagination.totalCount}><IconButton title="刷新" onClick={() => void query.refetch()}><RefreshCw /></IconButton></PageHeading>
    <form className="toolbar" onSubmit={event => {
      event.preventDefault()
      const form = new FormData(event.currentTarget)
      const value = String(form.get('work')).trim()
      if (value && !workId(value)) { toast.error('请输入正确的作品编号'); return }
      setFilters({ work_id: workId(value), file_name: String(form.get('file')) }); setPage(1)
    }}>
      <Input placeholder="作品编号" aria-label="作品编号" name="work" className="w-36" /><Input name="file" placeholder="文件名" aria-label="文件名" className="w-40 flex-1 sm:max-w-xs" /><Button type="submit" variant="outline"><Search />查找</Button>
    </form>
    <div className="toolbar">{Object.entries(statuses).map(([key, label]) => <Button size="sm" key={key} variant={status.includes(+key) ? 'accent' : 'secondary'} aria-pressed={status.includes(+key)} onClick={() => { setStatus(toggle(status, +key)); setPage(1) }}>{label}</Button>)}</div>
    {query.error ? <Failure error={query.error} retry={query.refetch} /> : !query.data ? <Loading /> : <>
      {!query.data.tasks.length ? <Empty>暂无字幕任务</Empty> : <table className="block w-full table-fixed text-left md:table">
        <thead className="hidden text-muted-foreground md:table-header-group"><tr><th className="pb-3">作品 / 音轨</th><th className="w-24">状态</th><th className="w-1/4">处理节点</th><th className="w-24 text-center">操作</th></tr></thead>
        <tbody className="block md:table-row-group">{query.data.tasks.map(task => <tr key={task.id} className="flex flex-wrap items-center gap-2 border-t max-md:py-3 md:table-row">
          <td className="w-full pr-3 md:py-4"><Link to={`/work/${task.work_id}`} className="hover:text-primary">{task.title || code(task.work_id)}</Link><p className="caption">{task.audio_path}</p></td>
          <td><Badge>{statuses[task.status] ?? task.status}</Badge></td><td className="caption">{task.worker_name} {task.worker_status}</td>
          <td className="ml-auto text-center"><IconButton title="重新执行" disabled={action.isPending} onClick={() => action.mutate({ id: task.id, redo: true })}><RotateCcw /></IconButton><IconButton title="删除任务" onClick={() => setRemove(task)}><Trash2 /></IconButton></td>
        </tr>)}</tbody>
      </table>}
      <Pager pagination={query.data.pagination} onChange={setPage} />
    </>}
    <Confirm open={!!remove} onClose={() => setRemove(undefined)} title="删除字幕任务？" pending={action.isPending} onConfirm={() => action.mutate({ id: remove!.id })}>
      <p>{remove?.audio_path}</p><p>任务生成的 AI 字幕也将被删除。</p>
    </Confirm>
  </>
}
