import type { ReactNode } from 'react'
import { Link } from 'react-router-dom'
import { ArrowDownToLine, Captions, Clock3, Mic2, PenTool, Play, Star, UsersRound } from 'lucide-react'
import { clock, cn, code, compactCount, shortDuration } from '@/lib/utils'
import { progressLabels, type LabelItem, type Work } from '@/lib/types'
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui'
import { Artwork, cover } from './common'
import { useCardDisplay } from './CardDisplay'
import { playWork } from './player/store'

const creditTones = {
  circles: {
    text: 'text-amber-700/90 hover:text-amber-800 dark:text-amber-300/85 dark:hover:text-amber-200',
    icon: 'text-amber-600/90 dark:text-amber-400/85',
    more: 'border-amber-600/30 text-amber-700/90 hover:border-amber-600/60 dark:border-amber-400/30 dark:text-amber-300/85 dark:hover:border-amber-300/60',
    chip: 'bg-amber-500/10 text-amber-800 hover:bg-amber-500/20 dark:text-amber-300 dark:hover:bg-amber-400/20',
  },
  vas: {
    text: 'text-sky-700/90 hover:text-sky-800 dark:text-sky-300/85 dark:hover:text-sky-200',
    icon: 'text-sky-600/90 dark:text-sky-400/85',
    more: 'border-sky-600/30 text-sky-700/90 hover:border-sky-600/60 dark:border-sky-400/30 dark:text-sky-300/85 dark:hover:border-sky-300/60',
    chip: 'bg-sky-500/10 text-sky-800 hover:bg-sky-500/20 dark:text-sky-300 dark:hover:bg-sky-400/20',
  },
  illustrators: {
    text: 'text-violet-700/90 hover:text-violet-800 dark:text-violet-300/85 dark:hover:text-violet-200',
    icon: 'text-violet-600/90 dark:text-violet-400/85',
    more: 'border-violet-600/30 text-violet-700/90 hover:border-violet-600/60 dark:border-violet-400/30 dark:text-violet-300/85 dark:hover:border-violet-300/60',
    chip: 'bg-violet-500/10 text-violet-800 hover:bg-violet-500/20 dark:text-violet-300 dark:hover:bg-violet-400/20',
  },
} as const

function CreditGroup({ kind, icon, label, items, limit }: {
  kind: 'vas' | 'illustrators'
  icon: ReactNode
  label: string
  items?: LabelItem<string>[]
  limit: number
}) {
  if (!items?.length) return null
  const tone = creditTones[kind]
  const shown = limit > 0 ? items.slice(0, limit) : items
  const rest = items.length - shown.length
  return <>
    {shown.map((item, idx) => {
      const isLast = idx === shown.length - 1 && rest === 0
      return <span
        key={item.id}
        title={label}
        className={cn('inline-flex max-w-full items-center', isLast && 'mr-2.5 last:mr-0')}
      >
        {idx === 0 && icon}
        <Link
          to={`/${kind}/${encodeURIComponent(item.id)}`}
          className={cn('truncate transition-colors hover:underline underline-offset-2', tone.text)}
        >{item.name}</Link>
        {idx < shown.length - 1 && <span className="text-muted-foreground/45">、</span>}
      </span>
    })}
    {rest > 0 && <span className="ml-1 mr-2.5 inline-flex items-center last:mr-0">
      <Popover>
        <PopoverTrigger asChild>
          <button
            type="button"
            title={`查看全部 ${items.length} 位${label}`}
            className={cn('rounded border px-1 py-px text-[10.5px] leading-tight transition-colors', tone.more)}
          >+{rest}</button>
        </PopoverTrigger>
        <PopoverContent align="start" className="w-60 p-3">
          <div className="mb-2 text-xs font-medium text-muted-foreground">全部{label} ({items.length})</div>
          <div className="flex flex-wrap gap-1.5">
            {items.map(item => <Link
              key={item.id}
              to={`/${kind}/${encodeURIComponent(item.id)}`}
              className={cn('rounded px-2 py-0.5 text-xs transition-colors', tone.chip)}
            >{item.name}</Link>)}
          </div>
        </PopoverContent>
      </Popover>
    </span>}
  </>
}

function WorkTags({ tags, limit }: { tags: Work['tags']; limit: number }) {
  if (!tags?.length) return null
  const shown = limit > 0 ? tags.slice(0, limit) : tags
  const rest = tags.length - shown.length
  return <div className="mt-1.5 flex flex-wrap items-center gap-1">
    {shown.map(tag => <Link
      key={tag.id}
      to={`/tags/${tag.id}`}
      className="max-w-full truncate rounded bg-muted px-1.5 py-0.5 text-[11px] leading-tight text-muted-foreground transition-colors hover:bg-accent hover:text-accent-foreground"
    >{tag.name}</Link>)}
    {rest > 0 && <Popover>
      <PopoverTrigger asChild>
        <button
          type="button"
          title={`查看全部 ${tags.length} 个标签`}
          className="rounded border border-border px-1.5 py-0.5 text-[11px] leading-tight text-muted-foreground transition-colors hover:border-primary/50 hover:text-foreground"
        >+{rest}</button>
      </PopoverTrigger>
      <PopoverContent align="start" className="w-64 p-3">
        <div className="mb-2 text-xs font-medium text-muted-foreground">全部标签 ({tags.length})</div>
        <div className="flex flex-wrap gap-1.5">
          {tags.map(tag => <Link
            key={tag.id}
            to={`/tags/${tag.id}`}
            className="rounded bg-muted px-2 py-0.5 text-xs text-muted-foreground transition-colors hover:bg-accent hover:text-accent-foreground"
          >{tag.name}</Link>)}
        </div>
      </PopoverContent>
    </Popover>}
  </div>
}

export function WorkCard({ work, list, className }: { work: Work; list?: boolean; className?: string }) {
  const display = useCardDisplay()
  const link = `/work/${work.id}`
  const duration = work.memo?.totalDuration ?? 0
  const durText = display.duration ? shortDuration(duration) : ''
  const release = display.releaseDate ? work.release?.slice(0, 10) : ''
  const rjCode = display.rj ? code(work.id) : ''

  const showR18 = display.r18 && work.nsfw
  const blurCover = display.blurR18 && !!work.nsfw
  const showLyric = display.lyric && !!work.lyric_status
  const showProgress = display.progress && !!work.progress
  const hasInlineBadges = showR18 || showLyric || showProgress
  const hasMetaLine = !!(release || rjCode)
  const hasFooter = display.stats || !!durText || display.quickPlay === 'footer'

  const coverPlayButton = display.quickPlay === 'cover' && <button
    type="button"
    className="absolute bottom-2 left-2 grid size-9 place-items-center rounded-full bg-primary text-primary-foreground opacity-0 shadow-md transition-opacity group-hover:opacity-100 focus-visible:opacity-100"
    title={work.state ? '继续收听' : '立即播放'}
    aria-label={`播放 ${work.title}`}
    onClick={() => void playWork(work, !!work.state)}
  ><Play size={17} className="ml-0.5 fill-current" /></button>

  const inlineBadges = hasInlineBadges && <span className="mr-1.5 inline-flex items-center gap-1 align-[1px]">
    {showR18 && <span className="rounded border border-destructive/50 px-1 py-px text-[10px] font-bold leading-none text-destructive">R18</span>}
    {showLyric && <span
      title={work.lyric_status.includes('ai') ? 'AI 字幕' : '本地字幕'}
      className={cn(
        'inline-flex items-center gap-0.5 rounded px-1 py-px text-[10px] font-semibold leading-none',
        work.lyric_status === 'ai' ? 'bg-accent text-accent-foreground' : 'bg-secondary text-secondary-foreground',
      )}
    ><Captions size={11} />{work.lyric_status === 'ai' && 'AI'}</span>}
    {showProgress && <span className="rounded bg-accent px-1 py-px text-[10px] font-medium leading-none text-accent-foreground">{progressLabels[work.progress!]}</span>}
  </span>

  const credits = <>
    <div className="mt-1.5 flex flex-wrap items-center gap-y-1 text-xs leading-4 text-muted-foreground">
      <span className="mr-2.5 inline-flex max-w-full items-center last:mr-0" title="社团">
        <UsersRound size={11} className={cn('mr-1 shrink-0', creditTones.circles.icon)} />
        <Link to={`/circles/${encodeURIComponent(work.circle?.id ?? work.circle_id)}`} className={cn('truncate transition-colors hover:underline underline-offset-2', creditTones.circles.text)}>{work.circle?.name || work.name || '未知社团'}</Link>
      </span>
      {display.vas && <CreditGroup kind="vas" icon={<Mic2 size={11} className={cn('mr-1 shrink-0', creditTones.vas.icon)} />} label="声优" items={work.vas} limit={5} />}
      {display.illustrators && <CreditGroup kind="illustrators" icon={<PenTool size={11} className={cn('mr-1 shrink-0', creditTones.illustrators.icon)} />} label="画师" items={work.illustrators} limit={3} />}
    </div>
    {hasMetaLine && <div className="mt-1 flex min-w-0 items-center gap-1.5 text-[11.5px] leading-4 tabular-nums text-muted-foreground">
      {release && <span className="shrink-0" title="发售日期">{release}</span>}
      {release && rjCode && <span className="text-input">·</span>}
      {rjCode && <span className="truncate">{rjCode}</span>}
    </div>}
  </>

  const footer = hasFooter && <div className={cn(
    'flex min-w-0 items-center gap-1.5 text-[11.5px] leading-none tabular-nums text-muted-foreground sm:gap-2.5 sm:text-xs',
    list ? 'mt-auto pt-2' : 'border-t border-border/60 pt-2',
  )}>
    {display.stats && <>
      <span className="inline-flex shrink-0 items-center gap-0.5 sm:gap-1"><Star size={12} className="fill-primary text-primary" /><span>{work.rate_average_2dp?.toFixed(2) || '—'}</span></span>
      <span className="inline-flex min-w-0 items-center gap-0.5 sm:gap-1" title={`${work.dl_count?.toLocaleString() ?? 0} 次下载`}>
        <ArrowDownToLine size={12} /><span className="truncate">{compactCount(work.dl_count)}</span>
      </span>
    </>}
    {durText && <span
      className={cn('inline-flex shrink-0 items-center gap-1', display.stats && display.quickPlay !== 'footer' && 'ml-auto')}
      title={clock(duration)}
    >
      <Clock3 size={12} className="hidden sm:block" />
      <span>{durText}</span>
    </span>}
    {display.quickPlay === 'footer' && <button
      type="button"
      className="ml-auto grid size-6 shrink-0 place-items-center rounded-full bg-accent text-accent-foreground transition-colors hover:bg-primary hover:text-primary-foreground active:scale-95 sm:size-7"
      title={work.state ? '继续收听' : '立即播放'}
      aria-label={`播放 ${work.title}`}
      onClick={() => void playWork(work, !!work.state)}
    ><Play size={12} className="ml-0.5 fill-current" /></button>}
  </div>

  if (list) {
    return <article className={cn('group flex min-w-0 items-stretch gap-3 py-3 sm:gap-4', className)}>
      <div className="relative w-[108px] shrink-0 self-start overflow-hidden rounded-lg bg-muted sm:w-40">
        <Link to={link} aria-label={work.title} tabIndex={-1} className="block">
          <Artwork src={cover(work.id, 'main')} blur={blurCover} className={cn('rounded-lg', !blurCover && 'transition-transform duration-300 group-hover:scale-[1.03]')} />
        </Link>
        {coverPlayButton}
      </div>
      <div className="flex min-w-0 flex-1 flex-col">
        <Link to={link} className="line-clamp-2 text-[14px] font-semibold leading-[1.45] hover:text-primary sm:text-[15px]" title={work.title}>
          {inlineBadges}{work.title}
        </Link>
        {credits}
        {display.tags && <WorkTags tags={work.tags} limit={display.tagLimit} />}
        {footer}
      </div>
    </article>
  }

  return <article className={cn('group flex h-full min-w-0 flex-col overflow-hidden rounded-xl border bg-card transition-colors hover:border-primary/45', className)}>
    <div className="relative overflow-hidden bg-muted">
      <Link to={link} aria-label={work.title} tabIndex={-1} className="block">
        <Artwork src={cover(work.id, 'main')} blur={blurCover} className={cn('rounded-none', !blurCover && 'transition-transform duration-300 group-hover:scale-[1.03]')} />
      </Link>
      {coverPlayButton}
    </div>
    <div className="flex min-w-0 flex-1 flex-col p-2.5 sm:p-3">
      <Link to={link} className="line-clamp-2 text-[13.5px] font-semibold leading-[1.45] hover:text-primary sm:text-[14px]" title={work.title}>
        {inlineBadges}{work.title}
      </Link>
      {credits}
      {display.tags && <WorkTags tags={work.tags} limit={display.tagLimit} />}
      {hasFooter && <div className="mt-2.5 flex-1" />}
      {footer}
    </div>
  </article>
}
