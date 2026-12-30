import { useState } from 'react'
import { Link, useNavigate, useParams, useSearchParams } from 'react-router-dom'
import { ArrowDownUp, Play, Star, Trash2 } from 'lucide-react'
import { api, refresh, useAction, useApi, withParams } from '@/lib/api'
import { clock } from '@/lib/utils'
import { progressLabels, type Work, type WorksPage } from '@/lib/types'
import { Button, Confirm, IconButton, Progress, Select, Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui'
import { Artwork, cover, Empty, Failure, Loading, PageHeading, Pager } from '@/components/common'
import { Playlists } from '@/components/Playlists'
import { playWork } from '@/components/player/store'
import { WorkCard } from '@/components/WorkCard'
import { useBlurR18 } from '@/components/CardDisplay'
import { ReviewEditor } from '@/components/work/Editors'

const tabs = { history: '播放历史', reviews: '我的评价', progress: '收听进度', playlists: '播放列表' }

function HistoryRow({ work }: { work: Work }) {
  const blurR18 = useBlurR18()
  const [confirm, setConfirm] = useState(false)
  const remove = useAction(() => api('/histroy', 'DELETE', { work_id: work.id }), () => {
    setConfirm(false); void refresh('/histroy', `/work/${work.id}`)
  })
  const track = work.state?.queue?.[work.state.index]
  const time = work.state?.seconds ?? work.state?.currentTime ?? 0
  return <div className="row flex-wrap gap-3 py-4">
    <Artwork src={cover(work.id, 'main')} blur={blurR18 && !!work.nsfw} className="w-20 shrink-0 sm:w-32" />
    <div className="min-w-0 flex-1 space-y-1.5">
      <Link className="line-clamp-2 font-medium hover:text-primary" to={`/work/${work.id}`}>{work.title}</Link>
      <div className="caption truncate">{track?.title} · {work.play_updated_at}</div>
      <div className="row"><Progress aria-label="收听进度" value={track?.duration ? 100 * time / track.duration : 0} className="max-w-64" />
        <span className="caption shrink-0 tabular-nums">{clock(time)}{track?.duration ? ` / ${clock(track.duration)}` : ''}</span>
      </div>
    </div>
    <div className="row ml-auto"><Button variant="accent" size="sm" onClick={() => void playWork(work, true)}><Play />继续收听</Button>
      <IconButton title="删除记录" onClick={() => setConfirm(true)}><Trash2 /></IconButton>
    </div>
    <Confirm open={confirm} title="删除播放记录？" onClose={() => setConfirm(false)} pending={remove.isPending} onConfirm={() => remove.mutate()}>将清除《{work.title}》的收听位置。</Confirm>
  </div>
}

function Collection({ tab }: { tab: string }) {
  const [params, setParams] = useSearchParams()
  const [edit, setEdit] = useState<Work>()
  const history = tab === 'history'
  const filter = tab === 'progress' ? params.get('filter') || 'marked' : undefined
  const sort = params.get('sort') || 'desc'
  const order = params.get('order') || 'updated_at'
  const query = useApi<WorksPage>(withParams(history ? '/histroy' : '/review', {
    page: params.get('page') || 1, sort, order: history ? undefined : order, filter,
  }))
  function change(key: string, value: string) {
    const next = new URLSearchParams(params)
    next.delete('page'); next.set(key, value); setParams(next)
  }
  return <>
    <div className="toolbar mb-4">
      {filter && Object.entries(progressLabels).map(([key, label]) => <Button key={key} size="sm" variant={filter === key ? 'accent' : 'ghost'} onClick={() => change('filter', key)}>{label}</Button>)}
      <div className="row ml-auto">
        {!history && <Select label="排序" value={order} options={{ updated_at: '更新时间', rating: '我的评分', release: '发售日期' }} onChange={value => change('order', value)} />}
        <Button variant="outline" onClick={() => change('sort', sort === 'desc' ? 'asc' : 'desc')}><ArrowDownUp />{sort === 'desc' ? '降序' : '升序'}</Button>
      </div>
    </div>
    {query.error ? <Failure error={query.error} retry={query.refetch} /> : query.isPending ? <Loading /> : <>
      {!query.data.works.length && <Empty>暂无记录</Empty>}
      <div className={history ? 'divide-y' : 'work-grid'}>
        {query.data.works.map(work => history ? <HistoryRow key={work.id} work={work} /> : <div className="flex min-w-0 flex-col" key={work.id}>
          <WorkCard work={work} className="flex-1" />
          <button className="row mt-2 w-full rounded-md bg-muted px-2 py-1.5 text-left text-xs" onClick={() => setEdit(work)}>
            <Star size={13} className="text-primary" />{work.userRating || '—'} <span className="truncate">{work.review_text || '编辑评价'}</span>
          </button>
        </div>)}
      </div>
      <Pager pagination={query.data.pagination} onChange={page => change('page', String(page))} />
    </>}
    {edit && <ReviewEditor work={edit} close={() => setEdit(undefined)} />}
  </>
}

export default function FavouritesPage() {
  const { tab = 'history' } = useParams()
  const navigate = useNavigate()
  return <>
    <PageHeading title="我的收藏" />
    <Tabs value={Object.hasOwn(tabs, tab) ? tab : 'history'} onValueChange={value => navigate(`/favourites/${value}`)}>
      <TabsList className="max-sm:justify-between max-sm:gap-1">{Object.entries(tabs).map(([key, label]) => <TabsTrigger key={key} value={key}>{label}</TabsTrigger>)}</TabsList>
      {Object.keys(tabs).map(key => <TabsContent key={key} value={key}>{key === 'playlists' ? <Playlists /> : <Collection tab={key} />}</TabsContent>)}
    </Tabs>
  </>
}
