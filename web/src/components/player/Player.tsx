import { memo, useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react'
import { useQuery } from '@tanstack/react-query'
import { Link } from 'react-router-dom'
import {
  AudioLines, Captions, ChevronDown, ChevronUp, FastForward, Gauge, ListMusic,
  Maximize2, Pause, PictureInPicture2, Play, Rewind, SkipBack, SkipForward, Volume1, Volume2, VolumeX,
} from 'lucide-react'
import { toast } from 'sonner'
import { api, client, mediaUrl, refresh, resourceUrl, tokenKey, useApi } from '@/lib/api'
import { clock, cn, usePreference } from '@/lib/utils'
import { Button, IconButton, Popover, PopoverContent, PopoverTrigger, ScrollArea, Sheet, Slider, Switch } from '@/components/ui'
import { Artwork, cover } from '../common'
import { useBlurR18 } from '../CardDisplay'
import { usePlayer } from './store'
import { Lyrics, useTrackLyrics } from './Lyrics'
import { FloatingLyrics } from './FloatingLyrics'
import { usePipLyrics } from './PipLyrics'
import { useWaveform, WaveformSeek } from './Waveform'
import { mediaTask } from './mediaTask'

function Loudness({ hash }: { hash: string }) {
  const [progress, setProgress] = useState('')
  const analysis = useQuery({
    queryKey: ['loudnorm', hash], enabled: false, staleTime: Infinity,
    queryFn: async ({ signal }) => {
      const response = await mediaTask('loudnorm', hash, signal, setProgress)
      const result = await response.json()
      const value = Number(result.loudnorm?.input_i)
      if (!Number.isFinite(value)) throw new Error('未获取到响度')
      return value
    },
  })
  return <div className="row justify-between text-sm">
    综合响度
    {analysis.data != null ? <span>{analysis.data.toFixed(1)} LUFS</span> :
      <Button size="sm" variant="secondary" disabled={analysis.isFetching} onClick={() => void analysis.refetch()}>
        {analysis.isFetching ? `分析中 ${progress}` : analysis.error ? '分析失败，重试' : '分析响度'}
      </Button>}
  </div>
}

function useAudio() {
  const audio = useRef<HTMLAudioElement>(null!)
  const { queue, index, currentTime, playing, setPlaying, revision } = usePlayer()
  const track = queue[index]
  const [time, setTime] = useState(currentTime)
  const [duration, setDuration] = useState(track?.duration || 0)
  const [rate, setRate] = usePreference('kikoeru_rate', '1')
  const [volume, setVolume] = usePreference('kikoeru_volume', '0.85')
  const [muted, setMuted] = useState(false)
  const [transcode, setTranscode] = useState(false)
  const position = useRef({ revision: -1, time: 0 })
  const src = track && (transcode ? mediaUrl(`/media/transcode/${track.hash}`, { bitRate: 128 }) : resourceUrl(track.mediaStreamUrl || `/api/media/stream/${track.hash}`))

  useEffect(() => {
    const element = audio.current
    if (!src || !track) {
      element.removeAttribute('src'); element.load()
      setTime(0); setDuration(0)
      return
    }
    const start = position.current.revision === revision ? position.current.time : currentTime
    const token = localStorage.getItem(tokenKey)
    const workId = Number(track.hash.split('/')[0])
    const historyQueue = queue.map(({ hash, type, title, subtitle, duration: dur }) => ({ hash, type, title, subtitle, duration: dur }))
    let ready = false
    let lastSaved = -1

    function loaded() {
      ready = true
      const length = Number.isFinite(element.duration) ? element.duration : track.duration || 0
      setDuration(length)
      historyQueue[index].duration = length
      if (start > 0 && (!length || start < length)) {
        element.currentTime = start
        setTime(start)
      }
    }
    function save(event?: Event) {
      if (!ready || lastSaved === element.currentTime || token !== localStorage.getItem(tokenKey)) return
      const pos = element.currentTime
      const state = { queue: historyQueue, index, seconds: pos, currentTime: pos }
      lastSaved = pos
      void api('/histroy', 'PUT', { work_id: workId, state }, { keepalive: event?.type === 'pagehide' })
        .then(() => {
          void refresh('/histroy')
          void client.invalidateQueries({ queryKey: [`/work/${workId}`], refetchType: 'none' })
        })
        .catch(() => {
          if (lastSaved === pos) lastSaved = -1
          toast.error('播放记录保存失败', { id: 'history-error' })
        })
    }
    function savePausedSeek() {
      if (element.paused && !element.ended) save()
    }
    function ended() {
      save()
      usePlayer.getState().next()
    }
    function failed() {
      setPlaying(false)
      toast.error(transcode ? '转码播放失败，请切换至原音' : '音频播放失败，可尝试切换至 128k 转码')
    }
    setTime(start); setDuration(track.duration || 0)
    element.addEventListener('loadedmetadata', loaded)
    element.addEventListener('pause', save)
    element.addEventListener('seeked', savePausedSeek)
    element.addEventListener('ended', ended)
    element.addEventListener('error', failed)
    window.addEventListener('pagehide', save)
    const timer = window.setInterval(() => { if (!element.paused) save() }, 15000)
    element.src = src
    return () => {
      position.current = { revision, time: ready ? element.currentTime : start }
      save()
      clearInterval(timer)
      window.removeEventListener('pagehide', save)
      element.removeEventListener('loadedmetadata', loaded)
      element.removeEventListener('pause', save)
      element.removeEventListener('seeked', savePausedSeek)
      element.removeEventListener('ended', ended)
      element.removeEventListener('error', failed)
      element.pause()
    }
  }, [src, track, revision, queue, index, currentTime, setPlaying, transcode])

  useEffect(() => {
    const element = audio.current
    element.volume = Math.min(1, Math.max(0, Number(volume) || 0))
    element.muted = muted
  }, [volume, muted, src, revision])

  useEffect(() => {
    const element = audio.current
    const speed = Number(rate) || 1
    element.defaultPlaybackRate = speed
    element.playbackRate = speed
  }, [rate, src, revision])

  useEffect(() => {
    if (playing && src) {
      void audio.current.play().catch(error => {
        if (error.name !== 'AbortError') setPlaying(false)
        if (error.name === 'NotAllowedError') toast.info('请点击播放继续收听')
      })
    } else audio.current.pause()
  }, [playing, src, revision, setPlaying])

  useEffect(() => () => usePlayer.getState().setPlaying(false), [])

  const seek = useCallback((value: number) => {
    const element = audio.current
    if (!element || !usePlayer.getState().queue[usePlayer.getState().index]) return
    const cap = Number.isFinite(element.duration) && element.duration > 0 ? element.duration : Infinity
    const next = Math.min(cap, Math.max(0, value))
    element.currentTime = next
    setTime(next)
  }, [])

  const previewVolume = useCallback((value: number) => {
    const element = audio.current
    if (!element) return
    const next = Math.min(1, Math.max(0, value))
    element.muted = false
    element.volume = next
  }, [])

  const commitVolume = useCallback((value: number) => {
    const next = Math.min(1, Math.max(0, value))
    const element = audio.current
    if (element) {
      element.muted = false
      element.volume = next
    }
    setMuted(false)
    setVolume(String(Math.round(next * 1000) / 1000))
  }, [setVolume])

  return {
    audio, time, setTime, duration, seek,
    volume, setVolume, previewVolume, commitVolume, muted, setMuted, rate, setRate, transcode, setTranscode,
  }
}

const VolumeControl = memo(function VolumeControl({
  volume,
  muted,
  onToggleMute,
  onPreview,
  onCommit,
  sliderClass = 'w-24',
  showPercent = false,
}: {
  volume: number
  muted: boolean
  onToggleMute: () => void
  onPreview: (value: number) => void
  onCommit: (value: number) => void
  sliderClass?: string
  showPercent?: boolean
}) {
  const containerRef = useRef<HTMLDivElement>(null)
  const [draft, setDraft] = useState<number | null>(null)
  const draftPctRef = useRef<number | null>(null)

  const committed = muted ? 0 : volume
  const shown = draft ?? committed
  const pct = Math.round(shown * 100)
  const Icon = shown === 0 ? VolumeX : shown <= 0.5 ? Volume1 : Volume2

  const wheelStateRef = useRef({ shown, onCommit })
  wheelStateRef.current = { shown, onCommit }

  useEffect(() => {
    const el = containerRef.current
    if (!el) return
    function onWheel(event: WheelEvent) {
      if (event.deltaY === 0) return
      event.preventDefault()
      const step = event.deltaY < 0 ? 0.05 : -0.05
      const next = Math.min(1, Math.max(0, Math.round((wheelStateRef.current.shown + step) * 100) / 100))
      wheelStateRef.current.onCommit(next)
    }
    el.addEventListener('wheel', onWheel, { passive: false })
    return () => el.removeEventListener('wheel', onWheel)
  }, [])

  const handleChange = useCallback((next: number) => {
    onPreview(next)
    const nextPct = Math.round(next * 100)
    if (draftPctRef.current !== nextPct) {
      draftPctRef.current = nextPct
      setDraft(next)
    }
  }, [onPreview])

  const handleCommit = useCallback((next: number) => {
    draftPctRef.current = null
    setDraft(null)
    onCommit(next)
  }, [onCommit])

  return <div ref={containerRef} className={cn('row gap-1', showPercent && 'w-full')}>
    <IconButton
      size={showPercent ? 'icon-sm' : 'icon'}
      title={muted ? '取消静音 (M)' : `静音 · 当前 ${pct}% (M)`}
      onClick={onToggleMute}
    >
      <Icon className={cn(showPercent && 'size-4')} />
    </IconButton>
    <Slider
      className={sliderClass}
      label="音量"
      value={shown}
      max={1}
      step={0.05}
      onChange={handleChange}
      onCommit={handleCommit}
    />
    {showPercent && <span className="w-8 shrink-0 text-right text-[11px] tabular-nums text-muted-foreground">{pct}%</span>}
  </div>
})

export function Player() {
  const { queue, index, jump, next, prev, playing, setPlaying } = usePlayer()
  const track = queue[index]
  const workId = track ? Number(track.hash.split('/')[0]) : 0

  const [expanded, setExpanded] = useState(false)
  const [showQueue, setShowQueue] = useState(false)
  const [phoneTab, setPhoneTab] = useState<'cover' | 'lyrics'>('cover')
  const [lyricSelection, setLyricSelection] = useState('auto')
  const [playerMode, setPlayerMode] = usePreference('kikoeru_player_mode', 'bar')
  const [waveformPref, setWaveformPref] = usePreference('kikoeru_waveform', '0')
  const [floatLyricPref, setFloatLyricPref] = usePreference('kikoeru_float_lyric', '1')
  const [lyricSizePref, setLyricSizePref] = usePreference('kikoeru_lyric_size', '1.2')

  const waveformEnabled = waveformPref === '1'
  const floatLyricEnabled = floatLyricPref === '1'
  const lyricFontSize = Math.min(2.4, Math.max(0.85, Number(lyricSizePref) || 1.2))
  const hasTrack = !!track
  const blurR18 = useBlurR18()
  const blurCover = blurR18 && !!track?.nsfw
  const cardDock = playerMode === 'card' && hasTrack
  const barActive = hasTrack && !cardDock

  const player = useAudio()
  const { audio, seek, time, duration, muted, volume, rate, transcode, previewVolume, commitVolume, setMuted } = player
  const numericVolume = Math.min(1, Math.max(0, Number(volume) || 0))
  const toggleMute = useCallback(() => {
    if (numericVolume === 0) {
      commitVolume(0.5)
    } else {
      setMuted(prev => !prev)
    }
  }, [numericVolume, commitVolume, setMuted])

  const { data } = useApi<{ sharedConfig: { rewindSeekTime: number; forwardSeekTime: number } }>('/config/shared')
  const rewind = data?.sharedConfig?.rewindSeekTime ?? 5
  const forward = data?.sharedConfig?.forwardSeekTime ?? 5

  // 切轨时重置字幕选择为自动匹配
  useEffect(() => { setLyricSelection('auto') }, [track?.hash])

  // 同步文档级播放器状态类，精确驱动底部横栏与大封面悬浮卡片留白（未播放时不占用任何空间）
  useLayoutEffect(() => {
    const root = document.documentElement.classList
    root.toggle('player-has-track', hasTrack)
    root.toggle('player-bar-active', barActive)
    root.toggle('player-card-active', cardDock)
    return () => {
      root.remove('player-has-track', 'player-bar-active', 'player-card-active')
    }
  }, [hasTrack, barActive, cardDock])

  const trackLyrics = useTrackLyrics(track?.hash, lyricSelection, time)
  const waveform = useWaveform(track?.hash, waveformEnabled)

  const pip = usePipLyrics({
    currentLine: trackLyrics.currentLine,
    nextLine: trackLyrics.nextLine,
    trackTitle: track?.title ?? '',
    playing,
    fontSize: lyricFontSize,
    onFontSizeChange: nextSize => setLyricSizePref(String(nextSize)),
    onTogglePlay: () => setPlaying(!usePlayer.getState().playing),
    onRewind: () => seek((audio.current?.currentTime ?? 0) - rewind),
    onForward: () => seek((audio.current?.currentTime ?? 0) + forward),
  })

  // 浏览器标签页标题状态
  useEffect(() => {
    document.title = playing && track ? `▶ ${track.title} · Kikoeru` : 'Kikoeru'
    return () => { document.title = 'Kikoeru' }
  }, [playing, track])

  // 系统 Media Session API（锁屏卡片 / 蓝牙耳机 / 媒体键）
  const mediaHandlersRef = useRef({ seek, rewind, forward, prev, next, setPlaying })
  mediaHandlersRef.current = { seek, rewind, forward, prev, next, setPlaying }

  useEffect(() => {
    if (typeof navigator === 'undefined' || !('mediaSession' in navigator)) return
    const session = navigator.mediaSession
    if (!track) {
      session.metadata = null
      session.playbackState = 'none'
      return
    }
    try {
      const artworkUrl = new URL(cover(workId, 'main'), window.location.origin).href
      session.metadata = new MediaMetadata({
        title: track.title,
        artist: track.workTitle || track.subtitle || 'Kikoeru',
        album: track.subtitle || track.workTitle || 'Kikoeru',
        artwork: blurCover ? [] : [{ src: artworkUrl, sizes: '560x420', type: 'image/jpeg' }],
      })
    } catch { /* ignore unsupported MediaMetadata */ }
    session.playbackState = playing ? 'playing' : 'paused'
  }, [track, workId, playing, blurCover])

  useEffect(() => {
    if (typeof navigator === 'undefined' || !('mediaSession' in navigator)) return
    const session = navigator.mediaSession
    const bind = (action: MediaSessionAction, handler: MediaSessionActionHandler | null) => {
      try { session.setActionHandler(action, handler) } catch { /* ignore unsupported action */ }
    }
    bind('play', () => mediaHandlersRef.current.setPlaying(true))
    bind('pause', () => mediaHandlersRef.current.setPlaying(false))
    bind('previoustrack', () => { mediaHandlersRef.current.prev() })
    bind('nexttrack', () => { mediaHandlersRef.current.next() })
    bind('seekbackward', details => {
      const offset = details.seekOffset || mediaHandlersRef.current.rewind
      mediaHandlersRef.current.seek((audio.current?.currentTime ?? 0) - offset)
    })
    bind('seekforward', details => {
      const offset = details.seekOffset || mediaHandlersRef.current.forward
      mediaHandlersRef.current.seek((audio.current?.currentTime ?? 0) + offset)
    })
    bind('seekto', details => {
      if (typeof details.seekTime === 'number') mediaHandlersRef.current.seek(details.seekTime)
    })
    return () => {
      for (const action of ['play', 'pause', 'previoustrack', 'nexttrack', 'seekbackward', 'seekforward', 'seekto'] as MediaSessionAction[]) {
        bind(action, null)
      }
    }
  }, [audio])

  useEffect(() => {
    if (typeof navigator === 'undefined' || !('mediaSession' in navigator) || !track) return
    if (typeof navigator.mediaSession.setPositionState !== 'function') return
    if (!Number.isFinite(duration) || duration <= 0) return
    try {
      navigator.mediaSession.setPositionState({
        duration,
        playbackRate: Number(rate) || 1,
        position: Math.min(duration, Math.max(0, time)),
      })
    } catch { /* ignore position range errors */ }
  }, [track, duration, time, rate])

  // 全局桌面快捷键（自动避开输入框与非播放器弹窗）
  const shortcutRef = useRef({ time, seek, rewind, forward, volume, muted, setMuted: player.setMuted, setVolume: player.setVolume, playing, setPlaying, prev, next, hasTrack: !!track })
  shortcutRef.current = { time, seek, rewind, forward, volume, muted, setMuted: player.setMuted, setVolume: player.setVolume, playing, setPlaying, prev, next, hasTrack: !!track }

  useEffect(() => {
    function onKeyDown(event: KeyboardEvent) {
      if (event.metaKey || event.ctrlKey || event.altKey || event.isComposing) return
      const target = event.target as HTMLElement | null
      if (target && (target.matches('input, textarea, select, [contenteditable="true"]') || target.isContentEditable)) return
      const dialog = document.querySelector('[role="dialog"]')
      if (dialog && !dialog.querySelector('[data-player-sheet="true"]')) return
      const cur = shortcutRef.current
      if (!cur.hasTrack) return

      if (event.code === 'Space') {
        if (target?.closest('button, a, [role="slider"], summary')) return
        event.preventDefault()
        cur.setPlaying(!cur.playing)
      } else if (event.key === 'ArrowLeft') {
        event.preventDefault()
        if (event.shiftKey) cur.prev()
        else cur.seek(cur.time - cur.rewind)
      } else if (event.key === 'ArrowRight') {
        event.preventDefault()
        if (event.shiftKey) cur.next()
        else cur.seek(cur.time + cur.forward)
      } else if (event.key === 'ArrowUp') {
        event.preventDefault()
        cur.setMuted(false)
        cur.setVolume(String(Math.min(1, +(Number(cur.volume) + 0.05).toFixed(2))))
      } else if (event.key === 'ArrowDown') {
        event.preventDefault()
        cur.setMuted(false)
        cur.setVolume(String(Math.max(0, +(Number(cur.volume) - 0.05).toFixed(2))))
      } else if (event.key === 'm' || event.key === 'M') {
        event.preventDefault()
        cur.setMuted(!cur.muted)
      } else if (event.key === 'l' || event.key === 'L') {
        event.preventDefault()
        setExpanded(open => !open)
      }
    }
    window.addEventListener('keydown', onKeyDown)
    return () => window.removeEventListener('keydown', onKeyDown)
  }, [])

  const canPrev = index > 0
  const canNext = index < queue.length - 1

  const controls = (size: 'bar' | 'card' | 'full') => {
    const isFull = size === 'full'
    const isCard = size === 'card'
    return <div className={cn('row justify-center', isFull ? 'gap-2.5 sm:gap-4' : isCard ? 'gap-1.5' : 'gap-0.5 md:gap-1.5')}>
      <IconButton title={`后退 ${rewind} 秒 (←)`} className={cn(size === 'bar' && 'hidden md:inline-flex', isFull && 'size-11')} disabled={!track} onClick={() => seek(time - rewind)}><Rewind className={cn(isFull && 'size-5')} /></IconButton>
      <IconButton title="上一首 (Shift+←)" className={cn('text-foreground', size === 'bar' && 'hidden md:inline-flex', isFull && 'size-11')} disabled={!track || !canPrev} onClick={() => prev()}><SkipBack className={cn('fill-current', isFull ? 'size-5' : 'size-[18px]')} /></IconButton>
      <IconButton title={playing ? '暂停 (Space)' : '播放 (Space)'} disabled={!track} variant="default" onClick={() => setPlaying(!playing)} className={cn('rounded-full shadow-sm', isFull ? 'size-14' : isCard ? 'size-11' : 'size-10 md:size-9')}>
        {playing ? <Pause className={cn('fill-current', isFull ? 'size-6' : isCard && 'size-5')} /> : <Play className={cn('ml-0.5 fill-current', isFull ? 'size-6' : isCard && 'size-5')} />}
      </IconButton>
      <IconButton title="下一首 (Shift+→)" className={cn('text-foreground', isFull && 'size-11')} disabled={!track || !canNext} onClick={() => next()}><SkipForward className={cn('fill-current', isFull ? 'size-5' : 'size-[18px]')} /></IconButton>
      <IconButton title={`前进 ${forward} 秒 (→)`} className={cn(size === 'bar' && 'hidden md:inline-flex', isFull && 'size-11')} disabled={!track} onClick={() => seek(time + forward)}><FastForward className={cn(isFull && 'size-5')} /></IconButton>
    </div>
  }

  const effectiveVolume = muted ? 0 : numericVolume
  const volumePct = Math.round(effectiveVolume * 100)
  const VolumeIcon = effectiveVolume === 0 ? VolumeX : effectiveVolume <= 0.5 ? Volume1 : Volume2

  const renderVolumeInline = (sliderClass = 'w-24', showPercent = false) => <VolumeControl
    volume={numericVolume}
    muted={muted}
    onToggleMute={toggleMute}
    onPreview={previewVolume}
    onCommit={commitVolume}
    sliderClass={sliderClass}
    showPercent={showPercent}
  />

  const volumePopover = <Popover>
    <PopoverTrigger asChild>
      <IconButton title={`音量 ${volumePct}% (↑/↓ 调节, M 静音)`} aria-label="调节音量"><VolumeIcon className="size-[18px]" /></IconButton>
    </PopoverTrigger>
    <PopoverContent className="w-52 p-3" align="end">
      {renderVolumeInline('flex-1', true)}
    </PopoverContent>
  </Popover>

  const floatLyricButton = <IconButton
    title={floatLyricEnabled ? '关闭页面内悬浮字幕' : '开启页面内悬浮字幕'}
    variant={floatLyricEnabled ? 'accent' : 'ghost'}
    disabled={!track}
    onClick={() => setFloatLyricPref(floatLyricEnabled ? '0' : '1')}
  ><Captions className="size-[18px]" /></IconButton>

  const pipButton = <IconButton
    title={pip.open ? '关闭独立字幕窗口' : '弹出独立置顶字幕窗口'}
    variant={pip.open ? 'accent' : 'ghost'}
    disabled={!track}
    onClick={() => void pip.toggle()}
  ><PictureInPicture2 className="size-[18px]" /></IconButton>

  const options = <Popover>
    <PopoverTrigger asChild><Button size="sm" variant="ghost" aria-label="播放设置" title="倍速、字幕与音频设置" className="h-9 px-2 tabular-nums">{rate}×</Button></PopoverTrigger>
    <PopoverContent className="w-64 space-y-3.5 p-4">
      <div className="row text-sm font-medium"><Gauge size={16} />播放速度</div>
      <div className="grid grid-cols-3 gap-1">{['0.5', '0.75', '1', '1.25', '1.5', '2'].map(value => <Button key={value} variant={rate === value ? 'accent' : 'ghost'} size="sm" onClick={() => player.setRate(value)}>{value}×</Button>)}</div>
      <div className="space-y-2.5 border-t pt-3">
        <label className="row justify-between text-sm">悬浮字幕<Switch checked={floatLyricEnabled} onCheckedChange={checked => setFloatLyricPref(checked ? '1' : '0')} /></label>
        {track && <div className="row justify-between text-sm">
          独立窗口字幕
          <Button size="sm" variant={pip.open ? 'accent' : 'secondary'} onClick={() => void pip.toggle()}>{pip.open ? '关闭窗口' : '弹出窗口'}</Button>
        </div>}
        <label className="row justify-between text-sm">128k 转码 · M4A<Switch checked={transcode} onCheckedChange={player.setTranscode} /></label>
        <label className="row justify-between text-sm">音频波形<Switch checked={waveformEnabled} onCheckedChange={checked => setWaveformPref(checked ? '1' : '0')} /></label>
        {track && <Loudness key={track.hash} hash={track.hash} />}
      </div>
    </PopoverContent>
  </Popover>

  const queueButton = <IconButton title={`播放队列 (${queue.length})`} disabled={!queue.length} onClick={() => setShowQueue(true)}><ListMusic className="size-5" /></IconButton>
  const waveformProps = { waveform, time, duration, seek }
  const playedPct = duration ? Math.min(100, (time / duration) * 100) : 0

  function handleBarTrackClick() {
    if (!track) return
    if (window.innerWidth < 768) setExpanded(true)
    else setPlayerMode('card')
  }

  return <>
    <audio
      ref={audio}
      preload="metadata"
      onTimeUpdate={() => { if (!audio.current.seeking) player.setTime(audio.current.currentTime) }}
      onSeeked={() => player.setTime(audio.current.currentTime)}
    />

    {/* 页面内可拖拽悬浮字幕（未打开全屏且未弹出独立窗口时显示） */}
    {floatLyricEnabled && !expanded && !pip.open && track && trackLyrics.currentLine && <FloatingLyrics
      text={trackLyrics.currentLine}
      fontSize={lyricFontSize}
      onFontSizeChange={nextSize => setLyricSizePref(String(nextSize))}
      onPopOut={() => void pip.toggle()}
      onClose={() => setFloatLyricPref('0')}
      onOpenFull={() => setExpanded(true)}
    />}

    {/* 形态 1：底部横栏播放器（仅在有音轨时显示；对齐左侧导航右边界，绝不截断左侧导航） */}
    {track && <section
      aria-label="音频播放器"
      className={cn(
        'fixed right-0 bottom-(--mobile-nav-h) left-0 z-30 flex h-(--player-h) items-center gap-2 border-t bg-card/98 px-3 backdrop-blur-md transition-[left] duration-200 md:left-(--sidebar-w) md:grid md:grid-cols-[minmax(150px,1fr)_minmax(230px,1.4fr)_auto] md:gap-4 md:px-4 xl:grid-cols-[minmax(180px,1fr)_minmax(300px,1.45fr)_auto] xl:gap-5 xl:px-6 2xl:grid-cols-[minmax(0,1fr)_minmax(380px,1.5fr)_minmax(0,1fr)]',
        cardDock && 'md:hidden',
      )}
    >
      <button className="row min-w-0 flex-1 gap-2.5 text-left md:gap-3" onClick={handleBarTrackClick} aria-label="切换竖屏大封面播放器">
        <Artwork src={cover(workId, 'main')} blur={blurCover} className="size-11 shrink-0 bg-secondary md:size-13" />
        <span className="min-w-0">
          <span className="block truncate text-sm font-semibold">{track.title}</span>
          <span className="block truncate text-xs text-muted-foreground">{track.workTitle || 'Kikoeru'}</span>
        </span>
      </button>

      <div className="md:space-y-0.5">
        {controls('bar')}
        <div className="hidden md:block"><WaveformSeek key={track.hash} {...waveformProps} /></div>
      </div>

      <div className="row justify-end gap-0 md:gap-0.5 xl:gap-1">
        <div className="hidden md:flex items-center gap-0.5">
          {floatLyricButton}
          {pipButton}
          {options}
        </div>
        <div className="hidden md:inline-flex lg:hidden">{volumePopover}</div>
        <div className="hidden lg:flex">{renderVolumeInline('w-24 xl:w-28')}</div>
        {queueButton}
        <IconButton title="切换大封面悬浮播放器" className="hidden md:inline-flex" onClick={() => setPlayerMode('card')}><ChevronUp className="size-5" /></IconButton>
        <IconButton title="全屏播放器与完整字幕 (L)" className="hidden md:inline-flex" onClick={() => setExpanded(true)}><Maximize2 className="size-4" /></IconButton>
      </div>

      {/* Phone 顶部细进度线 */}
      <div className="pointer-events-none absolute inset-x-0 top-0 h-0.5 bg-muted md:hidden">
        <div className="h-full bg-primary transition-[width] duration-150" style={{ width: `${playedPct}%` }} />
      </div>
    </section>}

    {/* 形态 2：大封面悬浮卡片播放器（Pad / Desktop 专属，右下角不占主区宽度，可一键切回底栏） */}
    {cardDock && track && <aside
      aria-label="大封面播放器"
      className="fixed right-4 bottom-4 z-30 hidden w-[316px] flex-col overflow-hidden rounded-2xl border bg-card/98 shadow-2xl backdrop-blur-md md:flex lg:w-[344px]"
    >
      <div className="row justify-between border-b px-3 py-2">
        <Link to={`/work/${workId}`} className="min-w-0 truncate text-xs font-medium text-muted-foreground hover:text-primary" title={track.workTitle}>
          {track.workTitle || '正在播放'}
        </Link>
        <div className="row shrink-0 gap-0.5">
          <IconButton size="icon-sm" title="全屏播放器与完整字幕 (L)" onClick={() => setExpanded(true)}><Maximize2 className="size-3.5" /></IconButton>
          <IconButton size="icon-sm" title="切回底部播放栏" onClick={() => setPlayerMode('bar')}><ChevronDown className="size-4" /></IconButton>
        </div>
      </div>

      <div className="space-y-3 p-3.5 pb-2.5">
        <button type="button" className="block w-full overflow-hidden rounded-xl" title="点击展开全屏与完整字幕" onClick={() => setExpanded(true)}>
          <Artwork src={cover(workId, 'main')} blur={blurCover} className={cn('rounded-xl shadow-md', !blurCover && 'transition-transform duration-300 hover:scale-[1.02]')} eager />
        </button>
        <div className="min-w-0">
          <div className="truncate text-sm font-semibold" title={track.title}>{track.title}</div>
          {track.subtitle && <div className="caption truncate">{track.subtitle}</div>}
        </div>
        <WaveformSeek key={track.hash} {...waveformProps} expanded />
        {controls('card')}
        <div className="pt-0.5">{renderVolumeInline('flex-1', true)}</div>
      </div>

      <div className="row justify-between border-t px-2.5 py-1.5">
        <div className="row gap-0.5">
          {floatLyricButton}
          {pipButton}
        </div>
        <div className="row gap-0.5">
          {options}
          {queueButton}
        </div>
      </div>
    </aside>}

    {/* 全屏播放器：Phone(大封面/字幕切页，可随时收起回底栏) / Pad竖屏 / Pad横屏&Desktop */}
    {track && <Sheet open={expanded} title="正在播放" className="max-w-none" onClose={() => setExpanded(false)}>
      <div data-player-sheet="true" className="mx-auto flex min-h-0 w-full max-w-6xl flex-1 flex-col gap-4 overflow-hidden px-4 pb-[max(1.25rem,env(safe-area-inset-bottom))] sm:px-8 lg:gap-7 lg:px-10 lg:pb-8">
        {/* Phone 专属顶部 封面 / 字幕 分段切换 */}
        <div className="flex justify-center md:hidden">
          <div className="inline-flex rounded-full bg-muted p-0.5 text-xs font-medium">
            <button
              className={cn('rounded-full px-4 py-1.5 transition-colors', phoneTab === 'cover' ? 'bg-card text-foreground shadow-sm' : 'text-muted-foreground')}
              onClick={() => setPhoneTab('cover')}
            >封面</button>
            <button
              className={cn('row gap-1 rounded-full px-4 py-1.5 transition-colors', phoneTab === 'lyrics' ? 'bg-card text-foreground shadow-sm' : 'text-muted-foreground')}
              onClick={() => setPhoneTab('lyrics')}
            ><Captions size={14} />字幕</button>
          </div>
        </div>

        {/* Pad 竖屏(md..lg) 上方紧凑信息条 + 下方全宽字幕；Phone 单区切换；lg+ 左右双栏 */}
        <div className="flex min-h-0 flex-1 flex-col gap-4 lg:grid lg:grid-cols-2 lg:items-center lg:gap-12">
          {/* 封面区 */}
          <div className={cn(
            'my-auto shrink-0 md:my-0',
            phoneTab === 'lyrics' && 'hidden md:block',
            'md:flex md:items-center md:gap-5 md:rounded-xl md:border md:bg-card/60 md:p-3.5 lg:block lg:border-0 lg:bg-transparent lg:p-0',
          )}>
            <div className="mx-auto w-full max-w-[min(100%,44dvh)] md:mx-0 md:w-44 md:shrink-0 lg:mx-auto lg:w-full lg:max-w-[min(100%,54dvh)]">
              <Artwork src={cover(workId, 'main')} blur={blurCover} className="rounded-xl shadow-lg lg:shadow-xl" eager />
            </div>
            <div className="hidden min-w-0 flex-1 space-y-1 md:block lg:hidden">
              <h2 className="line-clamp-2 text-lg leading-snug">{track.title}</h2>
              <Link className="subtle block truncate text-sm" onClick={() => setExpanded(false)} to={`/work/${workId}`}>{track.workTitle || '查看作品'}</Link>
              {track.subtitle && <p className="caption truncate">{track.subtitle}</p>}
            </div>
          </div>

          {/* 字幕区 */}
          <div className={cn(
            'min-h-0 flex-1 lg:h-full lg:max-h-[58dvh]',
            phoneTab === 'cover' && 'hidden md:flex md:flex-col',
          )}>
            <Lyrics key={track.hash} track={track} time={time} seek={seek} selection={lyricSelection} onSelectionChange={setLyricSelection} />
          </div>
        </div>

        {/* 底部控制区 */}
        <div className="mx-auto w-full max-w-3xl shrink-0 space-y-3 text-center sm:space-y-4">
          <div className="md:hidden lg:block">
            <h2 className="truncate text-base sm:text-lg">{track.title}</h2>
            <Link className="subtle block truncate text-xs sm:text-sm" onClick={() => setExpanded(false)} to={`/work/${workId}`}>{track.workTitle || '查看作品'}</Link>
          </div>
          <WaveformSeek key={track.hash} {...waveformProps} expanded />
          {controls('full')}
          <div className="row flex-wrap justify-center gap-1.5 sm:gap-3">
            {floatLyricButton}
            {pipButton}
            {options}
            <div className="sm:hidden">{volumePopover}</div>
            <div className="hidden sm:flex">{renderVolumeInline('w-24')}</div>
            {queueButton}
          </div>
        </div>
      </div>
    </Sheet>}

    {/* 播放队列抽屉 */}
    <Sheet open={showQueue} onClose={() => setShowQueue(false)} title={`播放队列 · ${queue.length}`}>
      <ScrollArea className="min-h-0 flex-1 px-3 py-2 pb-[max(1rem,env(safe-area-inset-bottom))]">
        <div className="space-y-0.5">
          {queue.map((entry, position) => <button
            key={`${entry.hash}-${position}`}
            className={cn('row w-full gap-3 rounded-md p-2.5 text-left hover:bg-muted', index === position && 'bg-accent text-accent-foreground')}
            onClick={() => jump(position)}
          >
            {index === position ? <AudioLines size={18} /> : <span className="w-[18px] text-center text-xs tabular-nums text-muted-foreground">{position + 1}</span>}
            <span className="min-w-0 flex-1">
              <span className="block truncate text-sm font-medium">{entry.title}</span>
              <span className="caption block truncate">{entry.subtitle || entry.workTitle}</span>
            </span>
            {!!entry.duration && <span className="caption shrink-0 tabular-nums">{clock(entry.duration)}</span>}
          </button>)}
        </div>
      </ScrollArea>
    </Sheet>
  </>
}
