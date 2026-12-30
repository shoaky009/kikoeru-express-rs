import { useEffect, useRef, useState } from 'react'
import { Minus, PictureInPicture2, Plus, X } from 'lucide-react'
import { cn } from '@/lib/utils'

interface FloatingLyricsProps {
  text: string
  fontSize: number
  onFontSizeChange: (next: number) => void
  onPopOut: () => void
  onClose: () => void
  onOpenFull?: () => void
}

function clamp(value: number, min: number, max: number) {
  return Math.min(Math.max(value, min), Math.max(min, max))
}

export function FloatingLyrics({ text, fontSize, onFontSizeChange, onPopOut, onClose, onOpenFull }: FloatingLyricsProps) {
  const boxRef = useRef<HTMLDivElement>(null)
  const dragRef = useRef<{ pointerId: number; offsetX: number; offsetY: number; moved: boolean } | null>(null)
  const hideTimerRef = useRef<number>(0)
  const [pos, setPos] = useState<{ x: number; y: number } | null>(null)
  const [dragging, setDragging] = useState(false)
  const [showTools, setShowTools] = useState(false)

  function revealToolsBriefly() {
    setShowTools(true)
    window.clearTimeout(hideTimerRef.current)
    hideTimerRef.current = window.setTimeout(() => setShowTools(false), 3500)
  }

  useEffect(() => () => window.clearTimeout(hideTimerRef.current), [])

  // 窗口缩放时把拖拽过的位置约束在可视区域内
  useEffect(() => {
    if (!pos) return
    function onResize() {
      const el = boxRef.current
      if (!el) return
      const rect = el.getBoundingClientRect()
      setPos(prev => prev ? {
        x: clamp(prev.x, 8, window.innerWidth - rect.width - 8),
        y: clamp(prev.y, 8, window.innerHeight - rect.height - 8),
      } : null)
    }
    window.addEventListener('resize', onResize)
    return () => window.removeEventListener('resize', onResize)
  }, [pos])

  if (!text.trim()) return null

  function onPointerDown(event: React.PointerEvent<HTMLDivElement>) {
    if ((event.target as HTMLElement).closest('button')) return
    const el = boxRef.current
    if (!el) return
    const rect = el.getBoundingClientRect()
    dragRef.current = {
      pointerId: event.pointerId,
      offsetX: event.clientX - rect.left,
      offsetY: event.clientY - rect.top,
      moved: false,
    }
    el.setPointerCapture(event.pointerId)
    setDragging(true)
    revealToolsBriefly()
  }

  function onPointerMove(event: React.PointerEvent<HTMLDivElement>) {
    const drag = dragRef.current
    const el = boxRef.current
    if (!drag || drag.pointerId !== event.pointerId || !el) return
    const rect = el.getBoundingClientRect()
    const nextX = clamp(event.clientX - drag.offsetX, 8, window.innerWidth - rect.width - 8)
    const nextY = clamp(event.clientY - drag.offsetY, 8, window.innerHeight - rect.height - 8)
    drag.moved = true
    setPos({ x: nextX, y: nextY })
  }

  function onPointerUp(event: React.PointerEvent<HTMLDivElement>) {
    const drag = dragRef.current
    if (!drag || drag.pointerId !== event.pointerId) return
    dragRef.current = null
    setDragging(false)
    try { boxRef.current?.releasePointerCapture(event.pointerId) } catch { /* ignore */ }
  }

  return <div
    ref={boxRef}
    role="region"
    aria-label="悬浮字幕"
    onPointerDown={onPointerDown}
    onPointerMove={onPointerMove}
    onPointerUp={onPointerUp}
    onPointerCancel={onPointerUp}
    onDoubleClick={() => onOpenFull?.()}
    style={pos ? { left: `${pos.x}px`, top: `${pos.y}px` } : undefined}
    className={cn(
      'group fixed z-40 max-w-[min(92vw,720px)] touch-none select-none',
      !pos && 'bottom-[calc(var(--player-h)+var(--mobile-nav-h)+14px)] left-[calc(50%+var(--sidebar-w)/2)] max-w-[min(92vw,calc(100vw-var(--sidebar-w)-2rem),720px)] -translate-x-1/2',
      dragging ? 'cursor-grabbing' : 'cursor-grab',
    )}
  >
    {/* 悬停或轻触时浮现的极简控制条 */}
    <div className={cn(
      'pointer-events-none absolute -top-8 left-1/2 flex -translate-x-1/2 items-center gap-0.5 rounded-full border bg-popover/95 px-1.5 py-0.5 text-xs text-muted-foreground shadow-md backdrop-blur-md transition-opacity',
      showTools ? 'pointer-events-auto opacity-100' : 'opacity-0 group-hover:pointer-events-auto group-hover:opacity-100',
    )}>
      <button
        type="button"
        title="缩小字幕字号"
        className="grid size-6 place-items-center rounded-full hover:bg-secondary hover:text-foreground"
        onClick={() => { revealToolsBriefly(); onFontSizeChange(Math.max(0.85, +(fontSize - 0.15).toFixed(2))) }}
      ><Minus size={12} /></button>
      <button
        type="button"
        title="放大字幕字号"
        className="grid size-6 place-items-center rounded-full hover:bg-secondary hover:text-foreground"
        onClick={() => { revealToolsBriefly(); onFontSizeChange(Math.min(2.4, +(fontSize + 0.15).toFixed(2))) }}
      ><Plus size={12} /></button>
      <span className="mx-0.5 h-3 w-px bg-border" />
      <button
        type="button"
        title="弹出独立窗口字幕"
        className="grid size-6 place-items-center rounded-full hover:bg-secondary hover:text-primary"
        onClick={onPopOut}
      ><PictureInPicture2 size={13} /></button>
      <button
        type="button"
        title="关闭悬浮字幕"
        className="grid size-6 place-items-center rounded-full hover:bg-secondary hover:text-foreground"
        onClick={onClose}
      ><X size={13} /></button>
    </div>

    <div className="rounded-xl border border-border/70 bg-popover/88 px-4 py-2 text-center shadow-lg backdrop-blur-md">
      <p
        style={{ fontSize: `${fontSize}rem` }}
        className="whitespace-pre-line font-semibold leading-snug tracking-tight text-foreground"
      >{text}</p>
    </div>
  </div>
}
