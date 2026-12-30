import { clsx, type ClassValue } from 'clsx'
import { twMerge } from 'tailwind-merge'
import { useCallback, useState } from 'react'

export function cn(...inputs: ClassValue[]) {
  return twMerge(clsx(inputs))
}

export function usePreference(key: string, fallback: string) {
  const [value, setValue] = useState(() => localStorage.getItem(key) ?? fallback)
  const update = useCallback((next: string) => {
    localStorage.setItem(key, next)
    setValue(next)
  }, [key])
  return [value, update] as const
}

const prefixes = ['RJ', 'BJ', 'VJ', 'CC']
const splitAt = 1_000_000_000_000
export function code(id: number) {
  const digits = id % splitAt
  return (prefixes[Math.floor(id / splitAt)] ?? 'RJ') + String(digits).padStart(digits >= 1_000_000 ? 8 : 6, '0')
}
export function workId(text: string) {
  const match = /^(RJ|BJ|VJ|CC)?(\d{1,12})$/.exec(text.trim().toUpperCase())
  return match ? prefixes.indexOf(match[1] ?? 'RJ') * splitAt + Number(match[2]) : 0
}

export function clock(seconds = 0) {
  const total = Number.isFinite(seconds) ? Math.floor(Math.max(seconds, 0)) : 0
  const hours = Math.floor(total / 3600)
  const minutes = Math.floor(total / 60) % 60
  const pad = (num: number) => String(num).padStart(2, '0')
  return `${hours ? `${hours}:` : ''}${pad(minutes)}:${pad(total % 60)}`
}

export function shortDuration(seconds = 0) {
  const total = Number.isFinite(seconds) ? Math.max(0, seconds) : 0
  if (total <= 0) return ''
  const mins = Math.round(total / 60)
  if (mins < 1) return '<1m'
  if (mins < 60) return `${mins}m`
  const h = Math.floor(mins / 60)
  const m = mins % 60
  return m ? `${h}h${m}m` : `${h}h`
}

export function compactCount(value = 0) {
  if (!Number.isFinite(value) || value < 1000) return String(Math.max(0, Math.floor(value || 0)))
  if (value < 1_000_000) {
    const k = value / 1000
    return `${(k < 100 ? k.toFixed(1) : k.toFixed(0)).replace(/\.0$/, '')}k`
  }
  return `${(value / 1_000_000).toFixed(1).replace(/\.0$/, '')}M`
}

export function toggle<Item>(items: Item[], item: Item) {
  return items.includes(item) ? items.filter(value => value !== item) : [...items, item]
}
