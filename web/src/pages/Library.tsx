import { useEffect, useState } from 'react'
import { Link, useParams, useSearchParams } from 'react-router-dom'
import { ArrowDownWideNarrow, ArrowUpNarrowWide, ChevronRight, History, LayoutGrid, List, Pause, Play, Search, Shuffle, X } from 'lucide-react'
import { useApi, useSession, withParams } from '@/lib/api'
import { taxonomies, type Taxonomy, type Taxon, type WorksPage, type LabelItem } from '@/lib/types'
import { clock, cn, toggle, usePreference } from '@/lib/utils'
import { Button, IconButton, Input, Progress, Select, Separator, Skeleton } from '@/components/ui'
import { Artwork, cover, Empty, Failure, Loading, PageHeading, Pager } from '@/components/common'
import { playWork, usePlayer } from '@/components/player/store'
import { DisplaySettingsButton, useBlurR18 } from '@/components/CardDisplay'
import { WorkCard } from '@/components/WorkCard'

const orders = {
  release: '发售日期', created_at: '入库时间', total_duration: '总时长', id: '作品编号',
  rating: '我的评分', dl_count: '下载量', price: '价格', rate_average_2dp: '综合评分',
  review_count: '评价数', random: '随机排序', betterRandom: '随机一部',
}
const lyricFilters = { local: '本地字幕', ai: 'AI 字幕', no: '无字幕' }
const seed = () => String(1009 + Math.floor(Math.random() * 90000))

function Pill({ active, label, onClick }: { active: boolean; label: string; onClick: () => void }) {
  return <button aria-pressed={active} className={cn('rounded-full px-3 py-1.5 text-xs font-medium transition-colors sm:text-[13px]', active ? 'bg-accent text-accent-foreground' : 'bg-muted text-muted-foreground hover:bg-secondary hover:text-foreground')} onClick={onClick}>{label}</button>
}

const RECENT_COUNT_KEY = 'kikoeru_recent_count'
function readCachedRecentCount() {
  try { return Math.min(4, Math.max(0, Number(localStorage.getItem(RECENT_COUNT_KEY)) || 0)) }
  catch { return 0 }
}

function RecentHistory() {
  const blurR18 = useBlurR18()
  const query = useApi<WorksPage>(withParams('/histroy', { page: 1, sort: 'desc' }))
  const currentHash = usePlayer(state => state.queue[state.index]?.hash)
  const playing = usePlayer(state => state.playing)
  const setPlaying = usePlayer(state => state.setPlaying)
  const [cachedCount] = useState(readCachedRecentCount)
  const items = query.data?.works.slice(0, 4) ?? []

  useEffect(() => {
    if (!query.data) return
    try { localStorage.setItem(RECENT_COUNT_KEY, String(Math.min(4, query.data.works.length))) } catch { /* ignore */ }
  }, [query.data])

  const showSkeleton = query.isPending && cachedCount > 0
  if (!showSkeleton && !items.length) return null

  const currentWorkId = currentHash ? Number(currentHash.split('/')[0]) : 0
  return <section aria-label="继续收听" className="space-y-3 border-b pb-5">
    <div className="row h-6 justify-between">
      <div className="row gap-2">
        <History className="size-4 text-primary" />
        <h2 className="text-base font-semibold tracking-tight">继续收听</h2>
        {!!query.data?.pagination.totalCount && <span className="rounded-full bg-muted px-2 py-0.5 text-[11px] font-medium tabular-nums text-muted-foreground">{query.data.pagination.totalCount}</span>}
      </div>
      <Link to="/favourites/history" className="row gap-0.5 text-xs font-medium text-muted-foreground transition-colors hover:text-primary">
        全部历史<ChevronRight className="size-3.5" />
      </Link>
    </div>

    <div className="grid grid-cols-1 gap-2.5 md:grid-cols-2 xl:grid-cols-3 2xl:grid-cols-4">
      {showSkeleton ? Array.from({ length: cachedCount }, (_, idx) => <div
        key={idx}
        aria-hidden="true"
        className={cn(
          'row h-[84px] min-w-0 gap-3 rounded-xl border bg-card p-2.5 sm:h-[88px]',
          idx === 3 && 'max-md:hidden xl:max-2xl:hidden',
        )}
      >
        <Skeleton className="aspect-[4/3] w-20 shrink-0 rounded-lg sm:w-[88px]" />
        <div className="min-w-0 flex-1 space-y-2">
          <Skeleton className="h-3.5 w-4/5" />
          <Skeleton className="h-3 w-3/5" />
          <Skeleton className="h-2 w-full" />
        </div>
        <Skeleton className="size-9 shrink-0 rounded-full" />
      </div>) : items.map((work, idx) => {
        const track = work.state?.queue?.[work.state.index]
        const time = work.state?.seconds ?? work.state?.currentTime ?? 0
        const duration = track?.duration || 0
        const pct = duration > 0 ? Math.min(100, (time / duration) * 100) : 0
        const isCurrent = currentWorkId === work.id
        const isPlaying = isCurrent && playing
        const resume = () => {
          if (isCurrent) setPlaying(!playing)
          else void playWork(work, true)
        }
        return <article
          key={work.id}
          className={cn(
            'group row h-[84px] min-w-0 gap-3 rounded-xl border bg-card p-2.5 transition-colors hover:border-primary/40 sm:h-[88px]',
            isCurrent && 'border-primary/45 bg-accent/25',
            idx === 3 && 'max-md:hidden xl:max-2xl:hidden',
          )}
        >
          <button
            type="button"
            onClick={resume}
            aria-label={`${isPlaying ? '暂停' : '继续收听'} ${work.title}`}
            className="w-20 shrink-0 overflow-hidden rounded-lg bg-muted sm:w-[88px]"
          >
            <Artwork src={cover(work.id, 'main')} blur={blurR18 && !!work.nsfw} className={cn('rounded-lg', !(blurR18 && !!work.nsfw) && 'transition-transform duration-300 group-hover:scale-[1.04]')} />
          </button>

          <div className="min-w-0 flex-1 space-y-1">
            <Link
              to={`/work/${work.id}`}
              title={work.title}
              className="block truncate text-[13px] font-semibold leading-snug hover:text-primary sm:text-sm"
            >{work.title}</Link>
            <p className="caption truncate" title={track?.title}>
              {track?.title || '上次收听位置'}
            </p>
            <div className="row gap-2 pt-0.5">
              <Progress aria-label="收听进度" value={pct} className="h-1 flex-1" />
              <span className="shrink-0 font-mono text-[11px] tabular-nums text-muted-foreground">
                {clock(time)}{duration ? ` / ${clock(duration)}` : ''}
              </span>
            </div>
          </div>

          <IconButton
            variant={isCurrent ? 'default' : 'accent'}
            className="size-9 shrink-0 rounded-full"
            title={isPlaying ? '暂停' : '继续收听'}
            onClick={resume}
          >
            {isPlaying ? <Pause className="size-4 fill-current" /> : <Play className="ml-0.5 size-4 fill-current" />}
          </IconButton>
        </article>
      })}
    </div>
  </section>
}

export function HomePage({ kind }: { kind?: Taxonomy }) {
  const { admin } = useSession()
  const { id } = useParams()
  const [params, setParams] = useSearchParams()
  const [view, setView] = usePreference('kikoeru_view', 'grid')
  const keyword = params.get('keyword') ?? ''
  const isAdvance = params.get('isAdvance') === '1'
  const page = Math.max(1, Number(params.get('page')) || 1)
  const order = params.get('order') || 'release'
  const sort = params.get('sort') || 'desc'
  const nsfw = params.get('nsfw') || '0'
  const lyric = params.get('lyric') || ''
  const lyrics = lyric.split('_').filter(Boolean)
  const random = order === 'random' || order === 'betterRandom'
  const showRecent = !kind && !keyword && page === 1 && nsfw === '0' && !lyric
  const labelUrl = `/${kind}/${encodeURIComponent(id ?? '')}`
  const label = useApi<LabelItem>(labelUrl, !!kind)
  const path = kind ? `${labelUrl}/works` : keyword ? '/search' : '/works'
  const query = useApi<WorksPage>(withParams(path, {
    page, order, sort, nsfw, lyric, seed: params.get('seed') || 7919,
    ...(keyword && !kind && { keyword, isAdvance: Number(isAdvance) }),
  }))
  function change(updates: Record<string, string>) {
    const next = new URLSearchParams(params)
    next.delete('page')
    for (const [key, value] of Object.entries(updates)) {
      if (value) next.set(key, value)
      else next.delete(key)
    }
    setParams(next)
  }
  const title = kind ? <span className="row"><Link className="subtle text-base" to={`/${kind}`}>{taxonomies[kind]}</Link><ChevronRight className="size-4 text-muted-foreground" />{label.data?.name || '作品'}</span>
    : keyword ? (isAdvance ? '高级搜索结果' : `“${keyword}” 的搜索结果`) : '作品库'
  return <>
    {showRecent && <RecentHistory />}
    <PageHeading title={title} count={query.data?.pagination.totalCount}>
      <div className="row">
        {keyword && <IconButton title="清除搜索" asChild><Link to="/"><X /></Link></IconButton>}
        <Select options={orders} label="排序依据" value={order} onChange={value => change({ order: value, seed: value.toLowerCase().includes('random') ? seed() : '' })} />
        {random ? <IconButton variant="outline" title="换一批" onClick={() => change({ seed: seed() })}><Shuffle /></IconButton>
          : <IconButton variant="outline" title={sort === 'desc' ? '当前降序，切换升序' : '当前升序，切换降序'} onClick={() => change({ sort: sort === 'desc' ? 'asc' : 'desc' })}>{sort === 'desc' ? <ArrowDownWideNarrow /> : <ArrowUpNarrowWide />}</IconButton>}
        <DisplaySettingsButton />
        <div className="row gap-0 rounded-lg bg-muted p-0.5">
          {(['grid', 'list'] as const).map(mode => <IconButton key={mode} title={mode === 'grid' ? '网格视图' : '列表视图'} aria-pressed={view === mode} size="icon-sm" className={cn(view === mode && 'bg-card text-foreground shadow-sm')} onClick={() => setView(mode)}>{mode === 'grid' ? <LayoutGrid /> : <List />}</IconButton>)}
        </div>
      </div>
    </PageHeading>
    <div className="toolbar gap-x-4 gap-y-2 pb-1">
      <div className="row gap-1.5" role="group" aria-label="年龄分级">
        {['全部', '全年龄', '仅 R18'].map((text, index) => <Pill key={text} active={nsfw === String(index)} label={text} onClick={() => change({ nsfw: String(index) })} />)}
      </div>
      <Separator orientation="vertical" className="hidden h-4 md:block" />
      <div className="row gap-1.5" role="group" aria-label="字幕筛选">
        {Object.entries(lyricFilters).map(([key, text]) => <Pill key={key} active={lyrics.includes(key)} label={text} onClick={() => change({ lyric: toggle(lyrics, key).join('_') })} />)}
      </div>
    </div>
    {query.error ? <Failure error={query.error} retry={query.refetch} /> : !query.data ? <Loading grid /> : <>
      {!query.data.works.length && (keyword || lyric || nsfw !== '0' ? <Empty>
        没有符合条件的作品
        <Button asChild variant="outline"><Link to={kind ? labelUrl : '/'}>清除筛选</Link></Button>
      </Empty> : <Empty>
        <h2 className="text-foreground">这里还没有作品</h2>
        {admin && !kind && !query.data.pagination.totalCount && <>
          <p>添加媒体库目录后，扫描即可导入作品。</p>
          <div className="toolbar">
            <Button asChild><Link to="/admin?tab=libraries">管理媒体库</Link></Button>
            <Button asChild variant="outline"><Link to="/admin">扫描控制台</Link></Button>
          </div>
        </>}
      </Empty>)}
      <div className={view === 'grid' ? 'work-grid' : 'divide-y'}>
        {query.data.works.map(work => <WorkCard key={work.id} work={work} list={view === 'list'} />)}
      </div>
      {order !== 'betterRandom' && <Pager pagination={query.data.pagination} onChange={page => change({ page: String(page) })} />}
    </>}
  </>
}

export function BrowseTaxonomiesPage({ kind }: { kind: Taxonomy }) {
  const query = useApi<Taxon[]>(`/${kind}/`)
  const [search, setSearch] = useState('')
  const [sort, setSort] = useState('count')
  const [limit, setLimit] = useState(150)
  const items = query.data?.filter(item => item.name.toLowerCase().includes(search.trim().toLowerCase()))
  if (sort === 'count') items?.sort((first, second) => second.count - first.count)
  return <>
    <PageHeading title={taxonomies[kind]} count={items?.length}>
      <div className="row min-w-0">
        <div className="relative min-w-0"><Search className="absolute left-3 top-2.5 size-4 text-muted-foreground" /><Input className="pl-9" placeholder={`查找${taxonomies[kind]}`} type="search" value={search} onChange={event => { setSearch(event.target.value); setLimit(150) }} /></div>
        <Select label="排序" className="shrink-0" value={sort} onChange={setSort} options={{ count: '作品数', name: '名称' }} />
      </div>
    </PageHeading>
    {query.error ? <Failure error={query.error} retry={query.refetch} /> : !items ? <Loading /> : !items.length ? <Empty>没有匹配的{taxonomies[kind]}</Empty> : <>
      <div className={kind === 'tags' ? 'toolbar gap-2.5' : 'grid grid-cols-2 gap-3 lg:grid-cols-3 xl:grid-cols-4'}>
        {items.slice(0, limit).map(item => <Link key={item.id} to={`/${kind}/${encodeURIComponent(item.id)}`} className={cn('row min-w-0 justify-between border bg-card transition-colors hover:border-primary/50 hover:text-primary', kind === 'tags' ? 'rounded-full px-3 py-1.5' : 'rounded-lg px-4 py-3.5')}>
          <span>{item.name}</span><span className="text-xs tabular-nums text-muted-foreground">{item.count}</span>
        </Link>)}
      </div>
      {items.length > limit && <Button variant="outline" onClick={() => setLimit(limit + 150)}>显示更多</Button>}
    </>}
  </>
}
