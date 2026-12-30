import { useEffect, useLayoutEffect, useRef, useState } from 'react'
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

interface DragState {
  pointerId: number
  offsetX: number
  offsetY: number
  width: number
  height: number
  vw: number
  vh: number
  moved: boolean
}

function clamp(value: number, min: number, max: number) {
  return Math.min(Math.max(value, min), Math.max(min, max))
}

export function FloatingLyrics({ text, fontSize, onFontSizeChange, onPopOut, onClose, onOpenFull }: FloatingLyricsProps) {
  const boxRef = useRef<HTMLDivElement>(null)
  const posRef = useRef<{ x: number; y: number } | null>(null)
  const dragRef = useRef<DragState | null>(null)
  const hideTimerRef = useRef<number>(0)
  const [pinned, setPinned] = useState(false)
  const [showTools, setShowTools] = useState(false)

  const visible = text.trim().length > 0

  function revealToolsBriefly() {
    setShowTools(true)
    window.clearTimeout(hideTimerRef.current)
    hideTimerRef.current = window.setTimeout(() => setShowTools(false), 3500)
  }

  useEffect(() => () => window.clearTimeout(hideTimerRef.current), [])

  // 静默空行隐藏 DOM 时重置残留拖拽状态
  useEffect(() => {
    if (!visible) dragRef.current = null
  }, [visible])

  // 非拖拽态：同步或修正已固定悬浮字幕的 GPU 位移，确保换行/字号变化/静默恢复后仍留在视口内
  useLayoutEffect(() => {
    const el = boxRef.current
    const pos = posRef.current
    if (!el || !pos || !pinned || dragRef.current) return
    el.style.left = ''
    el.style.top = ''
    el.style.bottom = ''
    el.style.translate = ''
    const x = clamp(pos.x, 8, window.innerWidth - el.offsetWidth - 8)
    const y = clamp(pos.y, 8, window.innerHeight - el.offsetHeight - 8)
    posRef.current = { x, y }
    el.style.transform = `translate3d(${x}px, ${y}px, 0)`
  }, [pinned, visible, text, fontSize])

  // 窗口缩放时约束已拖拽位置（单次挂载监听，拖拽中绝不重复绑定）
  useEffect(() => {
    function onResize() {
      const el = boxRef.current
      const pos = posRef.current
      if (!el || !pos || dragRef.current) return
      const x = clamp(pos.x, 8, window.innerWidth - el.offsetWidth - 8)
      const y = clamp(pos.y, 8, window.innerHeight - el.offsetHeight - 8)
      posRef.current = { x, y }
      el.style.transform = `translate3d(${x}px, ${y}px, 0)`
    }
    window.addEventListener('resize', onResize)
    return () => window.removeEventListener('resize', onResize)
  }, [])

  if (!visible) return null

  function onPointerDown(event: React.PointerEvent<HTMLDivElement>) {
    if (event.pointerType === 'mouse' && event.button !== 0) return
    if ((event.target as HTMLElement).closest('button')) return
    const el = boxRef.current
    if (!el) return
    event.preventDefault()

    const rect = el.getBoundingClientRect()
    const x = clamp(rect.left, 8, window.innerWidth - rect.width - 8)
    const y = clamp(rect.top, 8, window.innerHeight - rect.height - 8)
    posRef.current = { x, y }

    // 首次拖动时立即接管到 left:0 / top:0 + translate3d 合成层，避免首帧跳动
    if (!pinned) {
      el.style.left = '0px'
      el.style.top = '0px'
      el.style.bottom = 'auto'
      el.style.translate = 'none'
      el.style.transform = `translate3d(${x}px, ${y}px, 0)`
      setPinned(true)
    }

    dragRef.current = {
      pointerId: event.pointerId,
      offsetX: event.clientX - x,
      offsetY: event.clientY - y,
      width: rect.width,
      height: rect.height,
      vw: window.innerWidth,
      vh: window.innerHeight,
      moved: false,
    }
    el.dataset.dragging = ''
    el.setPointerCapture(event.pointerId)
  }

  function onPointerMove(event: React.PointerEvent<HTMLDivElement>) {
    const drag = dragRef.current
    const el = boxRef.current
    if (!drag || drag.pointerId !== event.pointerId || !el) return
    if (event.pointerType === 'mouse' && !(event.buttons & 1)) {
      finishDrag(event)
      return
    }
    const nextX = clamp(event.clientX - drag.offsetX, 8, drag.vw - drag.width - 8)
    const nextY = clamp(event.clientY - drag.offsetY, 8, drag.vh - drag.height - 8)
    const prev = posRef.current
    if (!prev || Math.abs(nextX - prev.x) > 1 || Math.abs(nextY - prev.y) > 1) {
      drag.moved = true
    }
    posRef.current = { x: nextX, y: nextY }
    el.style.transform = `translate3d(${nextX}px, ${nextY}px, 0)`
  }

  function finishDrag(event?: React.PointerEvent<HTMLDivElement>) {
    const drag = dragRef.current
    const el = boxRef.current
    if (!drag) return
    if (event && drag.pointerId !== event.pointerId) return
    const moved = drag.moved
    dragRef.current = null
    if (el) {
      delete el.dataset.dragging
      if (event && el.hasPointerCapture(event.pointerId)) {
        el.releasePointerCapture(event.pointerId)
      }
      if (posRef.current) {
        const x = clamp(posRef.current.x, 8, window.innerWidth - el.offsetWidth - 8)
        const y = clamp(posRef.current.y, 8, window.innerHeight - el.offsetHeight - 8)
        posRef.current = { x, y }
        el.style.transform = `translate3d(${x}px, ${y}px, 0)`
      }
    }
    if (!moved) revealToolsBriefly()
  }

  return <div
    ref={boxRef}
    role="region"
    aria-label="悬浮字幕"
    onPointerDown={onPointerDown}
    onPointerMove={onPointerMove}
    onPointerUp={finishDrag}
    onPointerCancel={finishDrag}
    onLostPointerCapture={() => finishDrag()}
    onDoubleClick={() => onOpenFull?.()}
    className={cn(
      'group fixed z-40 max-w-[min(92vw,720px)] cursor-grab touch-none select-none will-change-transform data-[dragging]:cursor-grabbing',
      pinned
        ? 'left-0 top-0'
        : 'bottom-[calc(var(--player-h)+var(--mobile-nav-h)+14px)] left-[calc(50%+var(--sidebar-w)/2)] max-w-[min(92vw,calc(100vw-var(--sidebar-w)-2rem),720px)] -translate-x-1/2',
    )}
  >
    {/* 悬停或轻触时浮现的极简控制条（拖动时自动隐藏，减少重绘干扰） */}
    <div className={cn(
      'pointer-events-none absolute -top-8 left-1/2 flex -translate-x-1/2 items-center gap-0.5 rounded-full border bg-popover/95 px-1.5 py-0.5 text-xs text-muted-foreground shadow-md backdrop-blur-md transition-opacity group-data-[dragging]:pointer-events-none group-data-[dragging]:opacity-0',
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
