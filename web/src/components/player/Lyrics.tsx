import { useEffect, useRef, useState } from 'react'
import { Captions, Save } from 'lucide-react'
import { toast } from 'sonner'
import { Button, Field, Input, Popup, Select } from '@/components/ui'
import { api, useAction, useApi } from '@/lib/api'
import { cn } from '@/lib/utils'
import type { Track } from '@/lib/types'
import { Failure, Loading } from '../common'

export interface LyricLine { time: number; timeEnd?: number; text: string }
interface LyricsResponse { result: boolean; lrc?: LyricLine[]; lyricExtension?: string }
export interface LyricFile { title: string; subtitle: string; hash: string; ext: string; isAI: boolean; matchLevel: number }

export function useAutoLyrics(hash?: string) {
  return useApi<LyricsResponse>(`/media/check-lrc/${hash}`, !!hash)
}

export function findActiveLyricIndex(lines: LyricLine[], timeSec: number): number {
  const ms = timeSec * 1000
  let active = -1
  for (const [index, line] of lines.entries()) {
    if (line.time > ms) break
    active = line.timeEnd == null || ms < line.timeEnd ? index : -1
  }
  return active
}

export function useTrackLyrics(hash: string | undefined, selection: string, time: number) {
  const automatic = useAutoLyrics(hash)
  const list = useApi<{ lyricList: LyricFile[] }>(`/media/query-lrc/${hash}`, !!hash)
  const files = list.data?.lyricList ?? []
  const file = selection === 'auto' ? undefined : files[Number(selection)]
  const work = hash?.split('/')[0] ?? ''
  const alternative = useApi<LyricsResponse>(
    `/media/fetch-lrc/${work}/${file?.hash.toString().split('/').pop()}/${file?.isAI ? 1 : 0}`,
    !!hash && !!file,
  )
  const query = file ? alternative : automatic
  const lines = query.data?.lrc ?? []
  const active = findActiveLyricIndex(lines, time)
  const currentLine = active >= 0 ? lines[active].text : ''
  const nextLine = active >= 0 && active + 1 < lines.length ? lines[active + 1].text : ''
  return { lines, active, currentLine, nextLine, files, list, query }
}

interface LyricsProps {
  track: Track
  time: number
  seek: (time: number) => void
  selection?: string
  onSelectionChange?: (value: string) => void
}

export function Lyrics({ track, time, seek, selection: controlledSelection, onSelectionChange }: LyricsProps) {
  const [localSelection, setLocalSelection] = useState('auto')
  const selection = controlledSelection ?? localSelection
  const setSelection = onSelectionChange ?? setLocalSelection
  const [save, setSave] = useState(false)
  const work = track.hash.split('/')[0]
  const { lines, active, files, list, query } = useTrackLyrics(track.hash, selection, time)
  const scroll = useRef<HTMLDivElement>(null)

  useEffect(() => {
    const container = scroll.current
    const line = container?.children[active] as HTMLElement | undefined
    if (container && line) container.scrollTo({ top: line.offsetTop - (container.clientHeight - line.offsetHeight) / 2, behavior: 'smooth' })
  }, [active, selection])

  const write = useAction((writePath: string) => api(`/media/save-lrc/${work}`, 'POST', { writePath, lrc: lines }), () => {
    toast.success('字幕已保存'); setSave(false); void list.refetch()
  })
  return <section className="flex h-full min-h-0 flex-col gap-3">
    <div className="row">
      <Captions size={18} />
      <Select label="选择字幕" value={selection} onChange={setSelection} className="flex-1" options={{ auto: '自动匹配字幕', ...Object.fromEntries(files.map((item, index) => [index, `${item.isAI ? 'AI · ' : ''}${item.subtitle || ''} ${item.title}`])) }} />
      {!!lines.length && <Button size="sm" variant="ghost" onClick={() => setSave(true)}><Save />另存</Button>}
    </div>
    {list.isError && <p className="caption">字幕列表载入失败，<button className="btn-link" onClick={() => void list.refetch()}>重试</button></p>}
    {query.error ? <Failure error={query.error} retry={query.refetch} /> : query.isPending ? <Loading /> : !lines.length ? <p className="m-auto py-5 text-muted-foreground">暂无匹配字幕</p> :
      <div ref={scroll} className="relative min-h-0 flex-1 overflow-y-auto py-12 [mask-image:linear-gradient(transparent,black_12%,black_88%,transparent)]">
        {lines.map((line, index) => <button key={index} onClick={() => seek(line.time / 1000)} className={cn('block w-full whitespace-pre-line rounded-md px-2.5 py-2 text-left text-base font-medium text-muted-foreground transition-colors hover:bg-muted lg:text-lg', active === index && 'bg-accent/45 text-primary')}>{line.text}</button>)}
      </div>}
    <Popup open={save} onClose={() => setSave(false)} title="另存字幕">
      <form className="space-y-4" onSubmit={event => { event.preventDefault(); write.mutate(String(new FormData(event.currentTarget).get('path'))) }}>
        <Field label="作品内路径（同名文件可能被覆盖）"><Input name="path" required pattern=".+\.vtt" defaultValue={(track.relPath || track.title).replace(/\.[^.]+$/, '') + '.vtt'} /></Field>
        <Button type="submit" disabled={write.isPending}>保存字幕</Button>
      </form>
    </Popup>
  </section>
}
