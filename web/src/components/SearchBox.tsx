import { useEffect, useId, useMemo, useRef, useState } from 'react'
import { keepPreviousData, useQuery } from '@tanstack/react-query'
import {
  ArrowRight, Captions, LoaderCircle, Mic2, PenTool, Plus, Search,
  SlidersHorizontal, Tags, UsersRound, X,
} from 'lucide-react'
import { useLocation, useNavigate, useSearchParams } from 'react-router-dom'
import { api, useApi, withParams } from '@/lib/api'
import { type Taxon, type Taxonomy, type Work, type WorksPage } from '@/lib/types'
import { cn, code, shortDuration } from '@/lib/utils'
import { Button, IconButton, Input, Popup, Select, Skeleton } from './ui'
import { Artwork, cover } from './common'
import { useBlurR18 } from './CardDisplay'

const labels = { 1: '标题 / 模糊', 2: '声优', 3: '标签', 4: '社团', 5: '作品编号', 6: '画师' }
const categories: Record<number, Taxonomy> = { 2: 'vas', 3: 'tags', 4: 'circles', 6: 'illustrators' }
interface Condition { t: number; d: string }

function readConditions(keyword: string): Condition[] {
  try {
    const parsed = JSON.parse(keyword)
    if (Array.isArray(parsed) && parsed.length && parsed.every(row => row.t in labels && typeof row.d === 'string')) return parsed
  } catch { return [] }
  return []
}

const taxonMeta: Record<Taxonomy, { label: string; icon: typeof UsersRound; chip: string }> = {
  circles: {
    label: '社团',
    icon: UsersRound,
    chip: 'bg-amber-500/12 text-amber-800 hover:bg-amber-500/22 dark:text-amber-300 dark:hover:bg-amber-400/22',
  },
  vas: {
    label: '声优',
    icon: Mic2,
    chip: 'bg-sky-500/12 text-sky-800 hover:bg-sky-500/22 dark:text-sky-300 dark:hover:bg-sky-400/22',
  },
  illustrators: {
    label: '画师',
    icon: PenTool,
    chip: 'bg-violet-500/12 text-violet-800 hover:bg-violet-500/22 dark:text-violet-300 dark:hover:bg-violet-400/22',
  },
  tags: {
    label: '标签',
    icon: Tags,
    chip: 'bg-muted text-foreground/85 hover:bg-accent hover:text-accent-foreground',
  },
}

interface TaxonMatch {
  kind: Taxonomy
  item: Taxon
  rank: number
}

function matchTaxons(kind: Taxonomy, list: Taxon[] | undefined, q: string, limit: number): TaxonMatch[] {
  if (!list?.length || !q) return []
  const hits: TaxonMatch[] = []
  for (const item of list) {
    const lower = item.name.toLowerCase()
    const pos = lower.indexOf(q)
    if (pos === -1) continue
    const rank = lower === q ? 0 : pos === 0 ? 1 : 2
    hits.push({ kind, item, rank })
  }
  hits.sort((a, b) => a.rank - b.rank || b.item.count - a.item.count)
  return hits.slice(0, limit)
}

function SearchTerm({ condition, change }: { condition: Condition; change: (text: string) => void }) {
  const kind = categories[condition.t]
  const query = useApi<Taxon[]>(`/${kind}/`, !!kind)
  const [text, setText] = useState<string>()
  const [focused, setFocused] = useState(false)
  const [highlight, setHighlight] = useState(-1)
  const listId = useId()
  const name = query.data?.find(item => String(item.id) === condition.d)?.name
  const matches = query.data?.filter(item => item.name.toLowerCase().includes((text ?? '').toLowerCase())).slice(0, 50) ?? []
  function choose(item: Taxon) {
    change(String(item.id))
    setText(item.name)
    setFocused(false)
    setHighlight(-1)
  }
  function move(next: number) {
    setFocused(true)
    setHighlight(next)
    document.getElementById(`${listId}-${next}`)?.scrollIntoView({ block: 'nearest' })
  }
  if (!kind) return <Input value={condition.d} required aria-label="搜索内容" placeholder={condition.t === 5 ? 'RJ123456' : '关键词'} onChange={event => change(event.target.value)} />
  return <div className="relative min-w-0 flex-1">
    <Input value={text ?? name ?? condition.d} aria-label="搜索名称" placeholder="输入名称后选择" required
      role="combobox" aria-expanded={focused} aria-controls={listId} aria-autocomplete="list"
      aria-activedescendant={focused && highlight >= 0 ? `${listId}-${highlight}` : undefined}
      onKeyDown={event => {
        if (event.nativeEvent.isComposing) return
        if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
          event.preventDefault()
          move(event.key === 'ArrowDown' ? Math.min(matches.length - 1, highlight + 1) : Math.max(-1, highlight - 1))
        } else if (event.key === 'Enter' && focused && matches[highlight]) {
          event.preventDefault(); choose(matches[highlight])
        }
      }}
      onFocus={() => setFocused(true)} onBlur={() => setFocused(false)} onChange={event => {
        setFocused(true); setHighlight(-1)
        setText(event.target.value)
        const match = query.data?.find(item => item.name === event.target.value || String(item.id) === event.target.value)
        change(match ? String(match.id) : '')
      }} />
    {focused && <div id={listId} role="listbox" className="mt-1 max-h-40 overflow-y-auto rounded-md border bg-popover p-1" onMouseDown={event => event.preventDefault()}>
      {matches.map((item, index) => <button type="button" key={item.id} id={`${listId}-${index}`} tabIndex={-1}
        role="option" aria-selected={highlight === index} onClick={() => choose(item)}
        className="block w-full rounded px-2 py-1.5 text-left hover:bg-muted aria-selected:bg-accent">
        {item.name} <span className="caption">{item.count}</span>
      </button>)}
      {!matches.length && <div className="caption p-2">{query.error?.message ?? (query.isPending ? '载入中…' : '没有匹配项')}</div>}
    </div>}
  </div>
}

function Builder({ initial, submit }: { initial: Condition[]; submit: (value: string) => void }) {
  const nextId = useRef(initial.length)
  const [rows, setRows] = useState(() => initial.map((row, id) => ({ ...row, id })))
  const update = (id: number, condition: Condition) => setRows(rows.map(row => id === row.id ? { ...condition, id } : row))
  return <form className="space-y-4" onSubmit={event => {
    event.preventDefault(); event.stopPropagation()
    submit(JSON.stringify(rows.map(({ t, d }) => ({ t, d: d.trim() }))))
  }}>
    <p className="text-muted-foreground">查找同时符合以下条件的作品</p>
    {rows.map(row => <div key={row.id} className="flex items-start gap-2">
      <Select label="条件类型" options={labels} className="w-28 shrink-0 px-2" value={String(row.t)} onChange={value => update(row.id, { t: Number(value), d: '' })} />
      <SearchTerm key={row.t} condition={row} change={value => update(row.id, { ...row, d: value })} />
      <IconButton title="移除条件" disabled={rows.length === 1} onClick={() => setRows(rows.filter(other => row.id !== other.id))}><X /></IconButton>
    </div>)}
    <div className="toolbar justify-between">
      <Button variant="outline" onClick={() => setRows([...rows, { t: 1, d: '', id: nextId.current++ }])}><Plus />添加条件</Button>
      <Button type="submit" disabled={rows.some(row => !row.d.trim())}><Search />搜索</Button>
    </div>
  </form>
}

function InstantWorkRow({
  work,
  id,
  active,
  blurR18,
  onHover,
  onSelect,
}: {
  work: Work
  id: string
  active: boolean
  blurR18: boolean
  onHover: () => void
  onSelect: () => void
}) {
  const circleName = work.circle?.name || work.name
  const vaNames = work.vas?.slice(0, 2).map(v => v.name).join('、')
  const illNames = work.illustrators?.slice(0, 2).map(i => i.name).join('、')
  const dur = shortDuration(work.memo?.totalDuration)
  const hasLyric = work.lyric_status && work.lyric_status !== 'no'

  return <button
    type="button"
    id={id}
    role="option"
    aria-selected={active}
    onMouseEnter={onHover}
    onClick={onSelect}
    className={cn(
      'flex w-full items-center gap-3 rounded-lg px-2.5 py-2 text-left transition-colors',
      active ? 'bg-accent text-accent-foreground' : 'hover:bg-muted/80',
    )}
  >
    <Artwork
      src={cover(work.id, 'main')}
      blur={blurR18 && !!work.nsfw}
      className="w-16 shrink-0 rounded-md"
    />
    <div className="min-w-0 flex-1 space-y-1">
      <div className="flex items-center gap-1.5">
        <span className="min-w-0 flex-1 truncate text-sm font-medium leading-snug">{work.title}</span>
        {work.nsfw && <span className="shrink-0 rounded bg-destructive/12 px-1 py-px text-[10px] font-semibold text-destructive">R18</span>}
        {hasLyric && <Captions className="size-3.5 shrink-0 text-primary" aria-label="含字幕" />}
      </div>
      <div className="flex items-center gap-2 overflow-hidden text-xs text-muted-foreground">
        <span className="shrink-0 font-mono text-[11px]">{code(work.id)}</span>
        <span className="min-w-0 flex-1 truncate">
          {circleName && <span className="text-amber-700/90 dark:text-amber-300/85">{circleName}</span>}
          {circleName && (vaNames || illNames) && <span className="mx-1.5 opacity-45">·</span>}
          {vaNames && <span className="text-sky-700/90 dark:text-sky-300/85">{vaNames}</span>}
          {vaNames && illNames && <span className="mx-1.5 opacity-45">·</span>}
          {illNames && <span className="text-violet-700/90 dark:text-violet-300/85">{illNames}</span>}
        </span>
        {dur && <span className="shrink-0 font-mono text-[11px] tabular-nums">{dur}</span>}
      </div>
    </div>
  </button>
}

export function SearchBox() {
  const navigate = useNavigate()
  const location = useLocation()
  const [params] = useSearchParams()
  const blurR18 = useBlurR18()

  const advanced = params.get('isAdvance') === '1'
  const keyword = params.get('keyword') ?? ''

  const [open, setOpen] = useState(false)
  const [panelOpen, setPanelOpen] = useState(false)
  const [text, setText] = useState(() => (advanced ? '' : keyword))
  const [debounced, setDebounced] = useState(() => (advanced ? '' : keyword.trim()))
  const [activeIndex, setActiveIndex] = useState(-1)

  const containerRef = useRef<HTMLDivElement>(null)
  const inputRef = useRef<HTMLInputElement>(null)
  const composingRef = useRef(false)
  const listId = useId()

  // 路由变化时同步搜索词并收起实时联想面板
  useEffect(() => {
    setText(advanced ? '' : keyword)
    setDebounced(advanced ? '' : keyword.trim())
    setPanelOpen(false)
    setActiveIndex(-1)
  }, [location.pathname, keyword, advanced])

  // 输入防抖（IME 组合输入期间不触发请求）
  useEffect(() => {
    if (composingRef.current) return
    const trimmed = text.trim()
    if (!trimmed) {
      setDebounced('')
      return
    }
    const timer = window.setTimeout(() => setDebounced(trimmed), 180)
    return () => clearTimeout(timer)
  }, [text])

  // 快捷键 `/` 聚焦搜索框
  useEffect(() => {
    function focus(event: KeyboardEvent) {
      if (event.key !== '/' || document.querySelector('[role=dialog]') || (event.target as HTMLElement).matches('input,textarea,[contenteditable]')) return
      event.preventDefault()
      inputRef.current?.focus()
    }
    window.addEventListener('keydown', focus)
    return () => window.removeEventListener('keydown', focus)
  }, [])

  // 点击搜索区域外收起实时面板
  useEffect(() => {
    if (!panelOpen) return
    function onPointerDown(event: globalThis.PointerEvent) {
      if (!containerRef.current?.contains(event.target as Node)) {
        setPanelOpen(false)
      }
    }
    document.addEventListener('pointerdown', onPointerDown)
    return () => document.removeEventListener('pointerdown', onPointerDown)
  }, [panelOpen])

  const trimmedText = text.trim()
  const showPanel = panelOpen && trimmedText.length > 0 && !open
  const queryActive = showPanel && debounced.length > 0

  const worksQuery = useQuery({
    queryKey: ['instant-search', debounced],
    queryFn: ({ signal }) => api<WorksPage>(
      withParams('/search', { keyword: debounced, isAdvance: 0, page: 1 }),
      'GET',
      undefined,
      { signal },
    ),
    enabled: queryActive,
    placeholderData: keepPreviousData,
    staleTime: 30_000,
  })

  const circlesQuery = useQuery({
    queryKey: ['/circles/'],
    queryFn: ({ signal }) => api<Taxon[]>('/circles/', 'GET', undefined, { signal }),
    enabled: queryActive,
    staleTime: 5 * 60_000,
  })
  const vasQuery = useQuery({
    queryKey: ['/vas/'],
    queryFn: ({ signal }) => api<Taxon[]>('/vas/', 'GET', undefined, { signal }),
    enabled: queryActive,
    staleTime: 5 * 60_000,
  })
  const illustratorsQuery = useQuery({
    queryKey: ['/illustrators/'],
    queryFn: ({ signal }) => api<Taxon[]>('/illustrators/', 'GET', undefined, { signal }),
    enabled: queryActive,
    staleTime: 5 * 60_000,
  })
  const tagsQuery = useQuery({
    queryKey: ['/tags/'],
    queryFn: ({ signal }) => api<Taxon[]>('/tags/', 'GET', undefined, { signal }),
    enabled: queryActive,
    staleTime: 5 * 60_000,
  })

  const taxonHits = useMemo(() => {
    const q = debounced.toLowerCase()
    if (!q) return []
    return [
      ...matchTaxons('circles', circlesQuery.data, q, 3),
      ...matchTaxons('vas', vasQuery.data, q, 3),
      ...matchTaxons('illustrators', illustratorsQuery.data, q, 3),
      ...matchTaxons('tags', tagsQuery.data, q, 3),
    ]
      .sort((a, b) => a.rank - b.rank || b.item.count - a.item.count)
      .slice(0, 8)
  }, [debounced, circlesQuery.data, vasQuery.data, illustratorsQuery.data, tagsQuery.data])

  const works = useMemo(
    () => (debounced ? worksQuery.data?.works.slice(0, 8) ?? [] : []),
    [debounced, worksQuery.data],
  )
  const totalCount = debounced ? (worksQuery.data?.pagination.totalCount ?? 0) : 0
  const hasFooterAction = debounced.length > 0 && (totalCount > 0 || !worksQuery.isPending)
  const selectableCount = works.length + (hasFooterAction ? 1 : 0)

  useEffect(() => { setActiveIndex(-1) }, [debounced])

  function search(value: string, isAdvance = 0) {
    setPanelOpen(false)
    setOpen(false)
    setActiveIndex(-1)
    inputRef.current?.blur()
    navigate(value ? withParams('/search', { keyword: value, isAdvance }) : '/')
  }

  function jumpTo(path: string) {
    setPanelOpen(false)
    setActiveIndex(-1)
    inputRef.current?.blur()
    navigate(path)
  }

  function clearInput() {
    setText('')
    setDebounced('')
    setPanelOpen(false)
    setActiveIndex(-1)
    if (location.pathname === '/search' || keyword) {
      navigate('/')
    }
    inputRef.current?.focus()
  }

  function handleKeyDown(event: React.KeyboardEvent<HTMLInputElement>) {
    if (event.nativeEvent.isComposing) return
    if (event.key === 'Escape') {
      if (panelOpen) {
        event.preventDefault()
        setPanelOpen(false)
        setActiveIndex(-1)
      } else {
        inputRef.current?.blur()
      }
      return
    }
    if (!showPanel || selectableCount === 0) return
    if (event.key === 'ArrowDown') {
      event.preventDefault()
      const next = activeIndex < selectableCount - 1 ? activeIndex + 1 : 0
      setActiveIndex(next)
      document.getElementById(`${listId}-${next}`)?.scrollIntoView({ block: 'nearest' })
    } else if (event.key === 'ArrowUp') {
      event.preventDefault()
      const next = activeIndex > 0 ? activeIndex - 1 : selectableCount - 1
      setActiveIndex(next)
      document.getElementById(`${listId}-${next}`)?.scrollIntoView({ block: 'nearest' })
    } else if (event.key === 'Enter' && activeIndex >= 0) {
      event.preventDefault()
      if (activeIndex < works.length) {
        jumpTo(`/work/${works[activeIndex].id}`)
      } else {
        search(trimmedText)
      }
    }
  }

  const initial = advanced ? readConditions(keyword) : []
  const isWaitingDebounce = trimmedText !== debounced
  const isInitialLoading = queryActive && worksQuery.isPending && !worksQuery.data

  return <div ref={containerRef} className="relative min-w-0 max-w-[540px] flex-1">
    <form
      className="row h-9 w-full gap-1 rounded-lg border border-transparent bg-muted pl-3 pr-0.5 transition-colors focus-within:border-input focus-within:bg-card"
      role="search"
      onSubmit={event => {
        event.preventDefault()
        search(trimmedText)
      }}
    >
      {queryActive && (worksQuery.isFetching || isWaitingDebounce)
        ? <LoaderCircle className="mr-1 size-4 shrink-0 animate-spin text-muted-foreground" />
        : <Search className="mr-1 size-4 shrink-0 text-muted-foreground" />}
      <input
        ref={inputRef}
        type="text"
        inputMode="search"
        enterKeyHint="search"
        autoComplete="off"
        spellCheck={false}
        aria-label="搜索作品"
        role="combobox"
        aria-expanded={showPanel}
        aria-controls={showPanel ? listId : undefined}
        aria-autocomplete="list"
        aria-activedescendant={showPanel && activeIndex >= 0 ? `${listId}-${activeIndex}` : undefined}
        placeholder={advanced ? `高级搜索 · ${initial.length} 个条件` : '搜索作品、社团、声优、画师…'}
        className="h-full min-w-0 flex-1 bg-transparent text-sm placeholder:text-muted-foreground focus-visible:ring-0"
        value={text}
        onFocus={() => {
          const sameAsPage = location.pathname === '/search' && !advanced && trimmedText === keyword.trim()
          if (trimmedText && !sameAsPage) setPanelOpen(true)
        }}
        onCompositionStart={() => { composingRef.current = true }}
        onCompositionEnd={event => {
          composingRef.current = false
          const next = event.currentTarget.value
          setText(next)
          setDebounced(next.trim())
          if (next.trim()) setPanelOpen(true)
        }}
        onChange={event => {
          const next = event.target.value
          setText(next)
          setPanelOpen(next.trim().length > 0)
        }}
        onKeyDown={handleKeyDown}
      />
      {(text || advanced) && <IconButton
        size="icon-sm"
        title="清除搜索"
        aria-label="清除搜索"
        onClick={clearInput}
      ><X className="size-3.5" /></IconButton>}
      {!text && !advanced && <kbd className="mr-1 hidden rounded border border-input px-1.5 text-xs text-muted-foreground sm:block">/</kbd>}
      <IconButton
        title="高级搜索"
        variant={advanced ? 'accent' : 'ghost'}
        onClick={() => { setPanelOpen(false); setOpen(true) }}
      ><SlidersHorizontal /></IconButton>
    </form>

    {showPanel && <div
      id={listId}
      role="listbox"
      aria-label="实时搜索结果"
      className="fixed inset-x-3 top-14 z-50 flex max-h-[min(72dvh,540px)] flex-col overflow-hidden rounded-xl border bg-popover text-popover-foreground shadow-xl sm:absolute sm:inset-x-auto sm:left-0 sm:top-[calc(100%+6px)] sm:w-full sm:min-w-[440px] sm:max-w-[calc(100vw-2rem)] md:min-w-[520px]"
    >
      <div className="min-h-0 flex-1 overflow-y-auto overscroll-contain p-2">
        {taxonHits.length > 0 && <div className="mb-2 border-b pb-2.5">
          <div className="mb-1.5 px-2 text-[11px] font-medium text-muted-foreground">快速筛选</div>
          <div className="flex flex-wrap gap-1.5 px-1.5">
            {taxonHits.map(({ kind, item }) => {
              const meta = taxonMeta[kind]
              const Icon = meta.icon
              return <button
                key={`${kind}-${item.id}`}
                type="button"
                onClick={() => jumpTo(`/${kind}/${encodeURIComponent(item.id)}`)}
                className={cn('inline-flex max-w-full items-center gap-1.5 rounded-full px-2.5 py-1 text-xs font-medium transition-colors', meta.chip)}
              >
                <Icon className="size-3 shrink-0 opacity-80" />
                <span className="truncate">{item.name}</span>
                <span className="text-[10.5px] opacity-65 tabular-nums">{item.count}</span>
              </button>
            })}
          </div>
        </div>}

        {worksQuery.error ? <div className="px-3 py-6 text-center text-sm text-muted-foreground">
          搜索失败：{worksQuery.error.message}
        </div> : isInitialLoading || (isWaitingDebounce && !worksQuery.data) ? <div className="space-y-1.5 p-1">
          {Array.from({ length: 4 }, (_, idx) => <div key={idx} className="flex items-center gap-3 px-2 py-1.5">
            <Skeleton className="aspect-[4/3] w-16 shrink-0 rounded-md" />
            <div className="min-w-0 flex-1 space-y-2">
              <Skeleton className="h-3.5 w-4/5" />
              <Skeleton className="h-3 w-3/5" />
            </div>
          </div>)}
        </div> : works.length > 0 ? <div>
          <div className="mb-1 flex items-center justify-between px-2 text-[11px] font-medium text-muted-foreground">
            <span>作品</span>
            <span className="tabular-nums">共 {totalCount.toLocaleString()} 部</span>
          </div>
          <div className="space-y-0.5">
            {works.map((work, idx) => <InstantWorkRow
              key={work.id}
              work={work}
              id={`${listId}-${idx}`}
              active={activeIndex === idx}
              blurR18={blurR18}
              onHover={() => setActiveIndex(idx)}
              onSelect={() => jumpTo(`/work/${work.id}`)}
            />)}
          </div>
        </div> : !taxonHits.length ? <div className="px-3 py-8 text-center text-sm text-muted-foreground">
          未找到与「{debounced || trimmedText}」匹配的作品或分类
        </div> : null}
      </div>

      {hasFooterAction && <div className="border-t bg-muted/35 p-1.5">
        <button
          type="button"
          id={`${listId}-${works.length}`}
          role="option"
          aria-selected={activeIndex === works.length}
          onMouseEnter={() => setActiveIndex(works.length)}
          onClick={() => search(trimmedText)}
          className={cn(
            'flex w-full items-center justify-between gap-2 rounded-lg px-2.5 py-2 text-xs font-medium transition-colors',
            activeIndex === works.length ? 'bg-accent text-accent-foreground' : 'text-muted-foreground hover:bg-muted hover:text-foreground',
          )}
        >
          <span className="row min-w-0 gap-1.5">
            <Search className="size-3.5 shrink-0" />
            <span className="truncate">
              {totalCount > 0 ? `查看全部 ${totalCount.toLocaleString()} 部作品结果` : `在搜索页查找「${trimmedText}」`}
            </span>
          </span>
          <span className="row shrink-0 gap-1 text-[11px] opacity-75">
            <kbd className="hidden rounded border border-input bg-background px-1 py-px font-mono text-[10px] sm:inline">Enter</kbd>
            <ArrowRight className="size-3.5" />
          </span>
        </button>
      </div>}
    </div>}

    <Popup open={open} onClose={() => setOpen(false)} className="max-w-lg" title="高级搜索">
      <Builder initial={initial.length ? initial : [{ t: 1, d: text }]} submit={value => search(value, 1)} />
    </Popup>
  </div>
}
