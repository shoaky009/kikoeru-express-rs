import { memo, useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent, type PointerEvent } from 'react'
import { useQuery } from '@tanstack/react-query'
import { cn, clock } from '@/lib/utils'
import { Slider } from '@/components/ui'
import { loadWaveform, type Waveform } from './mediaTask'

const Plot = memo(function Plot({ wave, className }: { wave: Waveform; className: string }) {
  const ref = useRef<HTMLCanvasElement>(null)
  useEffect(() => {
    const canvas = ref.current!
    const context = canvas.getContext('2d')!
    function draw() {
      const { clientWidth: width, clientHeight: height } = canvas
      const scale = window.devicePixelRatio || 1
      canvas.width = width * scale
      canvas.height = height * scale
      context.scale(scale, scale)
      context.lineWidth = 2
      context.lineCap = 'round'
      context.strokeStyle = getComputedStyle(canvas).color
      const count = Math.max(1, Math.floor(width / 3))
      const stride = wave.peaks.length / count
      const amplitude = (db: number) => Math.max(1, Math.min(1, 10 ** (db / 42)) * (height / 2 - 1))
      context.beginPath()
      for (let column = 0; column < count; column++) {
        let high = -Infinity, low = -Infinity
        for (let sample = Math.floor(column * stride); sample < Math.min(wave.peaks.length, (column + 1) * stride); sample++) {
          high = Math.max(high, wave.posPeaks[sample], wave.rms[sample])
          low = Math.max(low, wave.negPeaks[sample], wave.rms[sample])
        }
        const position = (column + 0.5) * width / count
        context.moveTo(position, height / 2 - amplitude(high))
        context.lineTo(position, height / 2 + amplitude(low))
      }
      context.stroke()
    }
    const observer = new ResizeObserver(draw)
    const theme = new MutationObserver(draw)
    observer.observe(canvas)
    theme.observe(document.documentElement, { attributes: true, attributeFilter: ['class'] })
    return () => { observer.disconnect(); theme.disconnect() }
  }, [wave])
  return <canvas ref={ref} className={cn('absolute inset-0 size-full', className)} />
})

export function useWaveform(hash?: string, enabled = false) {
  const [progress, setProgress] = useState('')
  const query = useQuery({
    queryKey: ['waveform', hash], enabled: enabled && !!hash, staleTime: Infinity,
    queryFn: ({ signal }) => loadWaveform(hash!, signal, setProgress),
  })
  useEffect(() => setProgress(''), [hash, enabled])
  return {
    data: enabled ? query.data : undefined,
    loading: enabled && query.isFetching,
    progress: enabled ? progress : '',
  }
}

function WaveScrubBar({
  wave,
  value,
  length,
  expanded,
  onPreview,
  onCommit,
}: {
  wave: Waveform
  value: number
  length: number
  expanded?: boolean
  onPreview: (next: number) => void
  onCommit: (next: number) => void
}) {
  const barRef = useRef<HTMLDivElement>(null)
  const clipRef = useRef<HTMLDivElement>(null)
  const headRailRef = useRef<HTMLDivElement>(null)
  const rectRef = useRef<DOMRect | null>(null)
  const draggingRef = useRef(false)
  const latestRef = useRef(value)
  const rafRef = useRef<number | null>(null)
  const onPreviewRef = useRef(onPreview)
  onPreviewRef.current = onPreview

  const ratio = length > 0 ? Math.min(1, Math.max(0, value / length)) : 0

  const applyVisual = (r: number) => {
    const pct = Math.min(1, Math.max(0, r)) * 100
    if (clipRef.current) clipRef.current.style.clipPath = `inset(0 ${100 - pct}% 0 0)`
    if (headRailRef.current) headRailRef.current.style.transform = `translate3d(${pct}%, 0, 0)`
  }

  useLayoutEffect(() => {
    if (draggingRef.current) return
    latestRef.current = value
    applyVisual(ratio)
  }, [value, ratio])

  useEffect(() => () => {
    if (rafRef.current != null) cancelAnimationFrame(rafRef.current)
  }, [])

  function compute(clientX: number) {
    const rect = rectRef.current ?? barRef.current?.getBoundingClientRect()
    if (!rect || rect.width <= 0 || length <= 0) return { r: 0, next: 0 }
    const r = Math.min(1, Math.max(0, (clientX - rect.left) / rect.width))
    return { r, next: r * length }
  }

  function finish(event?: PointerEvent<HTMLDivElement>) {
    if (!draggingRef.current) return
    if (rafRef.current != null) {
      cancelAnimationFrame(rafRef.current)
      rafRef.current = null
    }
    draggingRef.current = false
    rectRef.current = null
    if (event && barRef.current?.hasPointerCapture(event.pointerId)) {
      barRef.current.releasePointerCapture(event.pointerId)
    }
    onCommit(latestRef.current)
  }

  function handleKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    if (length <= 0) return
    const delta = event.shiftKey ? 30 : 5
    let next: number | null = null
    if (event.key === 'ArrowRight' || event.key === 'ArrowUp') next = value + delta
    else if (event.key === 'ArrowLeft' || event.key === 'ArrowDown') next = value - delta
    else if (event.key === 'Home') next = 0
    else if (event.key === 'End') next = length
    if (next == null) return
    event.preventDefault()
    const clamped = Math.min(length, Math.max(0, next))
    latestRef.current = clamped
    applyVisual(clamped / length)
    onCommit(clamped)
  }

  return <div
    ref={barRef}
    role="slider"
    tabIndex={0}
    aria-label="波形进度"
    aria-valuemin={0}
    aria-valuemax={Math.round(length)}
    aria-valuenow={Math.round(value)}
    onPointerDown={event => {
      if (length <= 0 || (event.pointerType === 'mouse' && event.button !== 0)) return
      const el = barRef.current
      if (!el) return
      event.preventDefault()
      el.setPointerCapture(event.pointerId)
      rectRef.current = el.getBoundingClientRect()
      draggingRef.current = true
      const { r, next } = compute(event.clientX)
      latestRef.current = next
      applyVisual(r)
      onPreview(next)
    }}
    onPointerMove={event => {
      if (!draggingRef.current) return
      if (event.pointerType === 'mouse' && !(event.buttons & 1)) {
        finish(event)
        return
      }
      const { r, next } = compute(event.clientX)
      latestRef.current = next
      applyVisual(r)
      if (rafRef.current == null) {
        rafRef.current = requestAnimationFrame(() => {
          rafRef.current = null
          onPreviewRef.current(latestRef.current)
        })
      }
    }}
    onPointerUp={finish}
    onPointerCancel={finish}
    onLostPointerCapture={() => finish()}
    onKeyDown={handleKeyDown}
    className={cn(
      'relative min-w-0 cursor-pointer touch-none select-none overflow-hidden rounded-sm outline-none focus-visible:ring-2 focus-visible:ring-ring',
      expanded ? 'h-14 w-full sm:h-16' : 'h-6 flex-1',
    )}
  >
    <Plot wave={wave} className="pointer-events-none text-muted-foreground/55" />
    <div ref={clipRef} className="pointer-events-none absolute inset-0">
      <Plot wave={wave} className="text-primary" />
    </div>
    <div ref={headRailRef} className="pointer-events-none absolute inset-0 will-change-transform">
      <div className="h-full w-0.5 -translate-x-1/2 bg-primary" />
    </div>
  </div>
}

interface Props {
  waveform: ReturnType<typeof useWaveform>
  time: number; duration: number; seek: (time: number) => void; expanded?: boolean
}
export function WaveformSeek({ waveform, time, duration, seek, expanded }: Props) {
  const [scrub, setScrub] = useState<number | null>(null)
  const length = duration || waveform.data?.durationSec || 0
  const displayTime = scrub ?? time
  const hasWave = !!(waveform.data && length)

  function handleCommit(next: number) {
    seek(next)
    setScrub(null)
  }

  const bar = hasWave
    ? <WaveScrubBar
      wave={waveform.data!}
      value={displayTime}
      length={length}
      expanded={expanded}
      onPreview={setScrub}
      onCommit={handleCommit}
    />
    : <Slider
      className={expanded ? 'w-full' : 'w-auto min-w-0 flex-1'}
      label="播放进度"
      value={displayTime}
      disabled={!length}
      max={length || 1}
      step={5}
      onChange={setScrub}
      onCommit={handleCommit}
    />

  if (expanded) {
    return <div className="w-full font-mono text-xs tabular-nums text-muted-foreground">
      {bar}
      <div className={cn('flex items-center justify-between gap-2', hasWave ? 'mt-1.5' : '-mt-0.5')}>
        <span className="shrink-0">{clock(displayTime)}</span>
        {waveform.loading && <span className="truncate font-sans text-[11px]">正在生成波形 {waveform.progress}</span>}
        <span className="shrink-0">{clock(length)}</span>
      </div>
    </div>
  }

  return <div className="row w-full gap-2.5 font-mono text-[11px] tabular-nums text-muted-foreground">
    <span className="min-w-9 shrink-0 text-right">{clock(displayTime)}</span>
    {bar}
    <span className="min-w-9 shrink-0">{clock(length)}</span>
  </div>
}
