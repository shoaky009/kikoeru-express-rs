import { useEffect, useLayoutEffect, useRef, useState, type ComponentProps, type KeyboardEvent, type PointerEvent, type ReactNode } from 'react'
import * as Labels from '@radix-ui/react-label'
import * as Pop from '@radix-ui/react-popover'
import * as SwitchPrimitive from '@radix-ui/react-switch'
import { Check, ChevronDown } from 'lucide-react'
import { cn } from '@/lib/utils'

const inputStyle = 'w-full min-w-0 rounded-md border border-input bg-background px-3 py-2 text-sm placeholder:text-muted-foreground disabled:opacity-50 focus-visible:border-ring focus-visible:ring-1'
export function Input({ className, ...props }: ComponentProps<'input'>) {
  return <input className={cn(inputStyle, 'h-9 file:mr-3 file:text-primary file:cursor-pointer', className)} {...props} />
}
export function Textarea({ className, ...props }: ComponentProps<'textarea'>) {
  return <textarea className={cn(inputStyle, 'min-h-24', className)} {...props} />
}
export function Label({ className, ...props }: ComponentProps<typeof Labels.Root>) {
  return <Labels.Root className={cn('text-sm font-medium', className)} {...props} />
}
export function Field({ label, children, className }: { label: ReactNode; children: ReactNode; className?: string }) {
  return <Label className={cn('flex min-w-0 flex-col gap-1.5', className)}>{label}{children}</Label>
}
export function Switch(props: ComponentProps<typeof SwitchPrimitive.Root>) {
  return <SwitchPrimitive.Root {...props} className={cn('inline-flex h-5 w-9 shrink-0 rounded-full bg-input p-0.5 transition-colors data-[state=checked]:bg-primary', props.className)}>
    <SwitchPrimitive.Thumb className="size-4 rounded-full bg-white shadow-sm transition-transform data-[state=checked]:translate-x-4" />
  </SwitchPrimitive.Root>
}

interface SliderProps {
  label: string
  value: number
  onChange: (value: number) => void
  onCommit?: (value: number) => void
  min?: number
  max?: number
  step?: number
  className?: string
  disabled?: boolean
}

function clamp01(n: number) {
  return Number.isFinite(n) ? Math.min(1, Math.max(0, n)) : 0
}

export function Slider({
  value,
  onChange,
  onCommit,
  min = 0,
  max = 100,
  step = 1,
  disabled,
  label,
  className,
}: SliderProps) {
  const rootRef = useRef<HTMLDivElement>(null)
  const fillRef = useRef<HTMLDivElement>(null)
  const thumbRailRef = useRef<HTMLDivElement>(null)
  const rectRef = useRef<DOMRect | null>(null)
  const draggingRef = useRef(false)
  const latestRef = useRef(value)
  const rafRef = useRef<number | null>(null)
  const onChangeRef = useRef(onChange)
  onChangeRef.current = onChange
  const [dragging, setDragging] = useState(false)

  const span = max - min
  const propRatio = span > 0 ? clamp01((value - min) / span) : 0

  const applyVisual = (ratio: number) => {
    const r = clamp01(ratio)
    if (fillRef.current) fillRef.current.style.transform = `scaleX(${r})`
    if (thumbRailRef.current) thumbRailRef.current.style.transform = `translate3d(${(r - 1) * 100}%, 0, 0)`
  }

  // 非拖拽态由受控 value 同步；拖拽期间完全由指针事件直接驱动合成层，避免父级刷新回弹抖动
  useLayoutEffect(() => {
    if (draggingRef.current) return
    latestRef.current = value
    applyVisual(propRatio)
  }, [value, propRatio])

  useEffect(() => () => {
    if (rafRef.current != null) cancelAnimationFrame(rafRef.current)
  }, [])

  function valueFromClientX(clientX: number) {
    const rect = rectRef.current ?? rootRef.current?.getBoundingClientRect()
    if (!rect || rect.width <= 0 || span <= 0) return { ratio: 0, next: min }
    const ratio = clamp01((clientX - rect.left) / rect.width)
    return { ratio, next: min + ratio * span }
  }

  function flushChange() {
    rafRef.current = null
    onChangeRef.current(latestRef.current)
  }

  function handlePointerDown(event: PointerEvent<HTMLDivElement>) {
    if (disabled || span <= 0) return
    if (event.pointerType === 'mouse' && event.button !== 0) return
    const el = rootRef.current
    if (!el) return
    event.preventDefault()
    el.setPointerCapture(event.pointerId)
    rectRef.current = el.getBoundingClientRect()
    draggingRef.current = true
    setDragging(true)

    const { ratio, next } = valueFromClientX(event.clientX)
    latestRef.current = next
    applyVisual(ratio)
    if (rafRef.current != null) {
      cancelAnimationFrame(rafRef.current)
      rafRef.current = null
    }
    onChange(next)
  }

  function handlePointerMove(event: PointerEvent<HTMLDivElement>) {
    if (!draggingRef.current) return
    if (event.pointerType === 'mouse' && !(event.buttons & 1)) {
      finishDrag(event)
      return
    }
    const { ratio, next } = valueFromClientX(event.clientX)
    latestRef.current = next
    applyVisual(ratio)
    if (rafRef.current == null) {
      rafRef.current = requestAnimationFrame(flushChange)
    }
  }

  function finishDrag(event?: PointerEvent<HTMLDivElement>) {
    if (!draggingRef.current) return
    if (rafRef.current != null) {
      cancelAnimationFrame(rafRef.current)
      rafRef.current = null
    }
    draggingRef.current = false
    rectRef.current = null
    setDragging(false)
    if (event && rootRef.current?.hasPointerCapture(event.pointerId)) {
      rootRef.current.releasePointerCapture(event.pointerId)
    }
    const finalValue = latestRef.current
    onChange(finalValue)
    onCommit?.(finalValue)
  }

  function handleKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    if (disabled || span <= 0) return
    const baseStep = step > 0 ? step : span / 100
    const delta = event.shiftKey ? baseStep * 10 : baseStep
    let next: number | null = null
    if (event.key === 'ArrowRight' || event.key === 'ArrowUp') next = value + delta
    else if (event.key === 'ArrowLeft' || event.key === 'ArrowDown') next = value - delta
    else if (event.key === 'PageUp') next = value + baseStep * 10
    else if (event.key === 'PageDown') next = value - baseStep * 10
    else if (event.key === 'Home') next = min
    else if (event.key === 'End') next = max
    if (next == null) return

    event.preventDefault()
    const clamped = Math.min(max, Math.max(min, next))
    latestRef.current = clamped
    applyVisual((clamped - min) / span)
    onChange(clamped)
    onCommit?.(clamped)
  }

  return <div
    ref={rootRef}
    role="slider"
    tabIndex={disabled ? -1 : 0}
    aria-label={label}
    aria-valuemin={min}
    aria-valuemax={max}
    aria-valuenow={Number.isFinite(value) ? Number(value.toFixed(3)) : min}
    aria-disabled={disabled || undefined}
    data-disabled={disabled ? '' : undefined}
    data-dragging={dragging ? '' : undefined}
    onPointerDown={handlePointerDown}
    onPointerMove={handlePointerMove}
    onPointerUp={finishDrag}
    onPointerCancel={finishDrag}
    onLostPointerCapture={() => finishDrag()}
    onKeyDown={handleKeyDown}
    className={cn(
      'group relative flex h-7 w-full touch-none select-none items-center outline-none data-[disabled]:opacity-50',
      !disabled && 'cursor-pointer',
      className,
    )}
  >
    <div className="relative h-1.5 w-full overflow-hidden rounded-full bg-input transition-[height] duration-150 sm:h-1 sm:group-hover:h-1.5 sm:group-data-[dragging]:h-1.5">
      <div
        ref={fillRef}
        className="absolute inset-0 origin-left rounded-full bg-primary will-change-transform"
      />
    </div>
    <div
      ref={thumbRailRef}
      className="pointer-events-none absolute inset-x-0 top-1/2 will-change-transform"
    >
      <span
        className="ml-auto block size-3.5 translate-x-1/2 -translate-y-1/2 rounded-full bg-primary shadow-sm opacity-0 transition-[opacity,scale,box-shadow] duration-150 group-hover:opacity-100 group-focus-visible:opacity-100 group-focus-visible:ring-2 group-focus-visible:ring-ring/75 group-data-[dragging]:opacity-100 group-data-[dragging]:scale-[1.15] group-data-[dragging]:shadow-md max-md:opacity-100 [@media(hover:none)]:opacity-100 [@media(pointer:coarse)]:size-4"
      />
    </div>
  </div>
}

type SelectProps = {
  label: string; value: string; onChange: (value: string) => void; options: Record<string, string>
  placeholder?: string; disabled?: boolean; className?: string; icon?: ReactNode
}
export function Select({ value, label, options, onChange, placeholder, disabled, className, icon }: SelectProps) {
  const entries = Object.entries(options)
  const [open, setOpen] = useState(false)
  const [highlighted, setHighlighted] = useState(() => Math.max(0, entries.findIndex(([key]) => key === value)))
  const listRef = useRef<HTMLDivElement>(null)

  useEffect(() => {
    if (!open) return
    const idx = Math.max(0, entries.findIndex(([key]) => key === value))
    setHighlighted(idx)
    requestAnimationFrame(() => {
      listRef.current?.children[idx]?.scrollIntoView({ block: 'nearest' })
    })
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open])

  function choose(key: string) {
    onChange(key)
    setOpen(false)
  }

  function onListKeyDown(event: KeyboardEvent) {
    if (!entries.length) return
    if (event.key === 'ArrowDown') {
      event.preventDefault()
      setHighlighted(i => (i + 1) % entries.length)
    } else if (event.key === 'ArrowUp') {
      event.preventDefault()
      setHighlighted(i => (i - 1 + entries.length) % entries.length)
    } else if (event.key === 'Home') {
      event.preventDefault()
      setHighlighted(0)
    } else if (event.key === 'End') {
      event.preventDefault()
      setHighlighted(entries.length - 1)
    } else if (event.key === 'Enter' || event.key === ' ') {
      event.preventDefault()
      const item = entries[highlighted]
      if (item) choose(item[0])
    }
  }

  const currentText = Object.hasOwn(options, value) ? options[value] : undefined

  return <Pop.Root open={open} onOpenChange={next => !disabled && setOpen(next)} modal={false}>
    <Pop.Trigger asChild>
      <button
        type="button"
        role="combobox"
        aria-expanded={open}
        aria-haspopup="listbox"
        aria-label={label}
        disabled={disabled}
        onKeyDown={event => {
          if (!open && (event.key === 'ArrowDown' || event.key === 'ArrowUp')) {
            event.preventDefault()
            setOpen(true)
          }
        }}
        className={cn('row min-w-0 max-w-full justify-between h-9 rounded-md border bg-card px-3 text-sm hover:bg-secondary', className)}
      >
        {icon}
        <span className={cn('truncate', !currentText && 'text-muted-foreground')}>{currentText ?? placeholder ?? label}</span>
        <ChevronDown className="size-3.5 text-muted-foreground" />
      </button>
    </Pop.Trigger>
    <Pop.Portal>
      <Pop.Content
        align="start"
        sideOffset={5}
        onKeyDown={onListKeyDown}
        onWheel={event => event.stopPropagation()}
        className="z-[80] max-h-[min(20rem,var(--radix-popover-content-available-height))] min-w-(--radix-popover-trigger-width) max-w-[92vw] overflow-y-auto rounded-lg border bg-popover p-1 text-popover-foreground shadow-lg outline-none"
      >
        <div ref={listRef} role="listbox" aria-label={label}>
          {entries.map(([key, text], idx) => {
            const selected = key === value
            return <button
              key={key}
              type="button"
              role="option"
              aria-selected={selected}
              onMouseEnter={() => setHighlighted(idx)}
              onClick={() => choose(key)}
              className={cn(
                'relative flex min-h-8 w-full cursor-pointer items-center rounded-sm py-1 pl-7 pr-3 text-left text-sm outline-none',
                highlighted === idx && 'bg-secondary',
              )}
            >
              {selected && <Check size={15} className="absolute left-1.5 text-primary" />}
              <span className="truncate">{text}</span>
            </button>
          })}
        </div>
      </Pop.Content>
    </Pop.Portal>
  </Pop.Root>
}
