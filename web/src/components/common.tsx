import { useState, type ReactNode } from 'react'
import { ArrowLeft, ArrowRight, Disc3, LoaderCircle, RefreshCcw, SearchX, Unplug } from 'lucide-react'
import { Button, Input, Skeleton } from '@/components/ui'
import { cn } from '@/lib/utils'
import { mediaUrl } from '@/lib/api'
import type { Pagination } from '@/lib/types'

export function Loading({ grid = false }: { grid?: boolean }) {
  return grid ? <div className="work-grid" role="status" aria-label="载入作品">
    {Array.from({ length: 12 }, (_, index) => <div key={index} className="space-y-3"><Skeleton className="aspect-[4/3]" /><Skeleton className="h-4" /><Skeleton className="h-3 w-3/5" /></div>)}
  </div> : <div className="row justify-center py-12 text-muted-foreground" role="status"><LoaderCircle className="size-5 animate-spin" />正在载入…</div>
}
export function Failure({ error, retry }: { error: Error; retry?: () => void }) {
  return <div className="flex flex-col items-center gap-3 py-12 text-center" role="alert">
    <Unplug className="mb-1 size-7 text-muted-foreground" /><h2>暂时无法载入</h2>
    <p className="text-muted-foreground">{error.message}</p>
    {retry && <Button variant="outline" onClick={() => retry()}><RefreshCcw />重试</Button>}
  </div>
}
export function Empty({ children, icon }: { children: ReactNode; icon?: ReactNode }) {
  return <div className="flex flex-col items-center gap-3 py-14 text-center text-muted-foreground">
    <div className="mb-1 rounded-full bg-muted p-4">{icon ?? <SearchX size={26} />}</div>{children}
  </div>
}
export function Artwork({ src, alt = '', className, eager, blur }: { src?: string; alt?: string; className?: string; eager?: boolean; blur?: boolean }) {
  const [failed, setFailed] = useState('')
  return <div className={cn('relative flex aspect-[4/3] items-center justify-center overflow-hidden rounded-lg bg-muted text-muted-foreground', className)}>
    {src && failed !== src ? <img
      alt={alt}
      loading={eager ? 'eager' : 'lazy'}
      src={src}
      className={cn(
        'absolute inset-0 size-full object-cover transition-[filter,transform] duration-300',
        blur && 'scale-110 blur-xl',
      )}
      onError={() => setFailed(src)}
    /> : <Disc3 className="size-1/3 opacity-40" />}
  </div>
}
export function cover(id: number, type = 'main', version?: number) {
  return mediaUrl(`/cover/${id}`, { type, v: version })
}
export function PageHeading({ title, count, children }: { title: ReactNode; count?: number; children?: ReactNode }) {
  return <div className="toolbar justify-between gap-y-3">
    <div className="row min-w-0 gap-3"><h1>{title}</h1>{count != null && <span className="rounded-full bg-muted px-2.5 py-0.5 text-xs font-medium tabular-nums text-muted-foreground">{count.toLocaleString()}</span>}</div>
    {children}
  </div>
}
export function Pager({ pagination, onChange }: { pagination: Pagination; onChange: (page: number) => void }) {
  const { pageSize, totalCount, currentPage } = pagination
  const pages = Math.ceil(totalCount / Math.max(1, pageSize))
  if (pages <= 1 && currentPage === 1) return null
  return <form className="row justify-center py-5" onSubmit={event => {
    event.preventDefault()
    const page = Number(new FormData(event.currentTarget).get('page'))
    if (page > 0 && page <= pages) onChange(page)
  }}>
    <Button variant="outline" disabled={currentPage <= 1} onClick={() => onChange(currentPage - 1)}><ArrowLeft />上一页</Button>
    <Input className="w-16 px-1 text-center" key={currentPage} aria-label="跳至页码" name="page" inputMode="numeric" defaultValue={currentPage} />
    <span className="mr-1 text-muted-foreground">/ {pages}</span>
    <Button variant="outline" disabled={currentPage >= pages} onClick={() => onChange(currentPage + 1)}>下一页<ArrowRight /></Button>
  </form>
}
