import { useEffect, useState } from 'react'
import { RotateCcw, SlidersHorizontal } from 'lucide-react'
import { create } from 'zustand'
import { cn } from '@/lib/utils'
import { IconButton, Popover, PopoverContent, PopoverTrigger, Switch } from '@/components/ui'

export type DeviceTier = 'phone' | 'pad' | 'desktop'
export type QuickPlayMode = 'cover' | 'footer' | 'off'

export interface CardDisplayProfile {
  tags: boolean
  tagLimit: number // 0 = 全部
  r18: boolean
  blurR18: boolean
  lyric: boolean
  duration: boolean
  releaseDate: boolean
  vas: boolean
  illustrators: boolean
  rj: boolean
  stats: boolean
  progress: boolean
  quickPlay: QuickPlayMode
}

type Profiles = Record<DeviceTier, CardDisplayProfile>

const STORAGE_KEY = 'kikoeru_card_display_v1'
const TIERS: { key: DeviceTier; label: string }[] = [
  { key: 'phone', label: 'Phone' },
  { key: 'pad', label: 'Pad' },
  { key: 'desktop', label: 'Desktop' },
]
const TAG_LIMITS: { value: number; label: string }[] = [
  { value: 3, label: '3' },
  { value: 4, label: '4' },
  { value: 6, label: '6' },
  { value: 0, label: '全部' },
]
const QUICK_PLAY_MODES: { value: QuickPlayMode; label: string }[] = [
  { value: 'cover', label: '封面悬浮' },
  { value: 'footer', label: '底栏按钮' },
  { value: 'off', label: '关闭' },
]

export function defaultProfiles(): Profiles {
  return {
    phone: {
      tags: false, tagLimit: 3, r18: true, blurR18: false, lyric: true, duration: true,
      releaseDate: false, vas: true, illustrators: false, rj: false,
      stats: true, progress: true, quickPlay: 'footer',
    },
    pad: {
      tags: true, tagLimit: 4, r18: true, blurR18: false, lyric: true, duration: true,
      releaseDate: true, vas: true, illustrators: true, rj: true,
      stats: true, progress: true, quickPlay: 'footer',
    },
    desktop: {
      tags: true, tagLimit: 4, r18: true, blurR18: false, lyric: true, duration: true,
      releaseDate: true, vas: true, illustrators: true, rj: true,
      stats: true, progress: true, quickPlay: 'cover',
    },
  }
}

function normalizeQuickPlay(value: unknown, fallback: QuickPlayMode): QuickPlayMode {
  if (value === 'cover' || value === 'footer' || value === 'off') return value
  if (value === false) return 'off'
  return fallback
}

function mergeTier(base: CardDisplayProfile, saved?: Partial<Record<keyof CardDisplayProfile, unknown>>): CardDisplayProfile {
  if (!saved) return base
  return {
    ...base,
    ...(saved as Partial<CardDisplayProfile>),
    quickPlay: normalizeQuickPlay(saved.quickPlay, base.quickPlay),
  }
}

function loadProfiles(): Profiles {
  const defaults = defaultProfiles()
  try {
    const raw = localStorage.getItem(STORAGE_KEY)
    if (!raw) return defaults
    const parsed = JSON.parse(raw) as Partial<Record<DeviceTier, Partial<Record<keyof CardDisplayProfile, unknown>>>>
    return {
      phone: mergeTier(defaults.phone, parsed.phone),
      pad: mergeTier(defaults.pad, parsed.pad),
      desktop: mergeTier(defaults.desktop, parsed.desktop),
    }
  } catch {
    return defaults
  }
}

function saveProfiles(profiles: Profiles) {
  try { localStorage.setItem(STORAGE_KEY, JSON.stringify(profiles)) } catch { /* ignore */ }
}

interface CardDisplayState {
  profiles: Profiles
  update: <K extends keyof CardDisplayProfile>(tier: DeviceTier, key: K, value: CardDisplayProfile[K]) => void
  resetTier: (tier: DeviceTier) => void
}

export const useCardDisplayStore = create<CardDisplayState>((set, get) => ({
  profiles: loadProfiles(),
  update: (tier, key, value) => {
    const current = get().profiles
    const next: Profiles = { ...current, [tier]: { ...current[tier], [key]: value } }
    saveProfiles(next)
    set({ profiles: next })
  },
  resetTier: tier => {
    const current = get().profiles
    const next: Profiles = { ...current, [tier]: defaultProfiles()[tier] }
    saveProfiles(next)
    set({ profiles: next })
  },
}))

function readDeviceTier(): DeviceTier {
  if (typeof window === 'undefined') return 'desktop'
  if (window.innerWidth < 768) return 'phone'
  if (window.innerWidth < 1280) return 'pad'
  return 'desktop'
}

export function useDeviceTier(): DeviceTier {
  const [tier, setTier] = useState<DeviceTier>(readDeviceTier)
  useEffect(() => {
    const phoneMq = window.matchMedia('(max-width: 767px)')
    const padMq = window.matchMedia('(max-width: 1279px)')
    const sync = () => setTier(phoneMq.matches ? 'phone' : padMq.matches ? 'pad' : 'desktop')
    phoneMq.addEventListener('change', sync)
    padMq.addEventListener('change', sync)
    return () => {
      phoneMq.removeEventListener('change', sync)
      padMq.removeEventListener('change', sync)
    }
  }, [])
  return tier
}

export function useCardDisplay(): CardDisplayProfile {
  const tier = useDeviceTier()
  return useCardDisplayStore(state => state.profiles[tier])
}

export function useBlurR18(): boolean {
  return useCardDisplay().blurR18
}

type BoolKey = Exclude<keyof CardDisplayProfile, 'tagLimit' | 'quickPlay'>

const TOGGLES: { key: BoolKey; label: string }[] = [
  { key: 'tags', label: '标签 (Tag)' },
  { key: 'r18', label: 'R18 标识' },
  { key: 'blurR18', label: 'R18 封面自动模糊' },
  { key: 'lyric', label: '字幕标识' },
  { key: 'duration', label: '总时长' },
  { key: 'releaseDate', label: '发售日期' },
  { key: 'vas', label: '声优' },
  { key: 'illustrators', label: '画师' },
  { key: 'rj', label: '作品编号' },
  { key: 'stats', label: '评分与下载' },
  { key: 'progress', label: '收听进度' },
]

export function DisplaySettingsButton() {
  const activeTier = useDeviceTier()
  const [editingTier, setEditingTier] = useState<DeviceTier>(activeTier)
  const [open, setOpen] = useState(false)
  const profile = useCardDisplayStore(state => state.profiles[editingTier])
  const update = useCardDisplayStore(state => state.update)
  const resetTier = useCardDisplayStore(state => state.resetTier)

  function handleOpenChange(next: boolean) {
    if (next) setEditingTier(activeTier)
    setOpen(next)
  }

  return <Popover open={open} onOpenChange={handleOpenChange}>
    <PopoverTrigger asChild>
      <IconButton variant="outline" title="卡片显示设置"><SlidersHorizontal /></IconButton>
    </PopoverTrigger>
    <PopoverContent align="end" className="max-h-[75dvh] w-72 space-y-3 overflow-y-auto p-3.5">
      <div className="row justify-between">
        <span className="text-sm font-semibold">显示设置</span>
        <button
          type="button"
          className="row gap-1 text-xs text-muted-foreground hover:text-foreground"
          onClick={() => resetTier(editingTier)}
          title="恢复该设备默认设置"
        ><RotateCcw size={12} />恢复默认</button>
      </div>

      <div className="grid grid-cols-3 gap-1 rounded-lg bg-muted p-0.5 text-xs font-medium">
        {TIERS.map(({ key, label }) => <button
          key={key}
          type="button"
          onClick={() => setEditingTier(key)}
          className={cn(
            'row justify-center gap-1 rounded-md py-1.5 transition-colors',
            editingTier === key ? 'bg-card text-foreground shadow-sm' : 'text-muted-foreground hover:text-foreground',
          )}
        >
          {label}
          {activeTier === key && <span className="size-1.5 rounded-full bg-primary" title="当前设备" />}
        </button>)}
      </div>

      <div className="space-y-2.5 pt-0.5">
        {TOGGLES.map(({ key, label }) => <div key={key} className="space-y-2">
          <label className="row justify-between text-sm">
            <span>{label}</span>
            <Switch checked={profile[key]} onCheckedChange={checked => update(editingTier, key, checked)} />
          </label>
          {key === 'tags' && profile.tags && <div className="row justify-between pl-2 text-xs text-muted-foreground">
            <span>最多显示</span>
            <div className="row gap-1">
              {TAG_LIMITS.map(opt => <button
                key={opt.value}
                type="button"
                onClick={() => update(editingTier, 'tagLimit', opt.value)}
                className={cn(
                  'rounded px-2 py-0.5 font-medium transition-colors',
                  profile.tagLimit === opt.value ? 'bg-accent text-accent-foreground' : 'bg-muted hover:text-foreground',
                )}
              >{opt.label}</button>)}
            </div>
          </div>}
        </div>)}
      </div>

      <div className="space-y-1.5 border-t pt-2.5">
        <div className="text-xs font-medium text-muted-foreground">快捷播放按钮</div>
        <div className="grid grid-cols-3 gap-1 rounded-lg bg-muted p-0.5 text-xs font-medium">
          {QUICK_PLAY_MODES.map(opt => <button
            key={opt.value}
            type="button"
            onClick={() => update(editingTier, 'quickPlay', opt.value)}
            className={cn(
              'rounded-md py-1 transition-colors',
              profile.quickPlay === opt.value ? 'bg-card text-foreground shadow-sm' : 'text-muted-foreground hover:text-foreground',
            )}
          >{opt.label}</button>)}
        </div>
      </div>
    </PopoverContent>
  </Popover>
}
