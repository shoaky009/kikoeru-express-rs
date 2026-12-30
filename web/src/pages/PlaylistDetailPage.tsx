import { useRef, useState } from 'react'
import { Link, useNavigate, useParams } from 'react-router-dom'
import { closestCenter, DndContext, KeyboardSensor, PointerSensor, useSensor, useSensors, type DragEndEvent } from '@dnd-kit/core'
import { arrayMove, SortableContext, sortableKeyboardCoordinates, useSortable, verticalListSortingStrategy } from '@dnd-kit/sortable'
import { CSS } from '@dnd-kit/utilities'
import { GripVertical, ImagePlus, Pencil, Play, RotateCcw, Trash2, X } from 'lucide-react'
import { toast } from 'sonner'
import { api, refresh, useAction, useApi } from '@/lib/api'
import { cn } from '@/lib/utils'
import type { Playlist, Work } from '@/lib/types'
import { Artwork, cover, Empty, Failure, Loading } from '@/components/common'
import { Button, Confirm, IconButton } from '@/components/ui'
import { DeletePlaylist, PlaylistEditor, playlistCover } from '@/components/Playlists'
import { useBlurR18 } from '@/components/CardDisplay'
import { playWork } from '@/components/player/store'

function SortableWork({ work, disabled, remove }: { work: Work; disabled: boolean; remove: () => void }) {
  const blurR18 = useBlurR18()
  const { attributes, listeners, setNodeRef, transform, transition, isDragging } = useSortable({ id: work.id, disabled })
  return <div ref={setNodeRef} style={{ transform: CSS.Transform.toString(transform), transition }} className={cn('row relative gap-1 bg-background py-3 sm:gap-3', isDragging && 'z-10 bg-muted shadow-lg')}>
    <button {...attributes} {...listeners} className="subtle touch-none cursor-grab p-1" aria-label={`调整 ${work.title} 的顺序`}><GripVertical size={18} /></button>
    <Artwork src={cover(work.id, 'main')} blur={blurR18 && !!work.nsfw} className="w-16 shrink-0 sm:w-24" />
    <Link className="min-w-0 flex-1 px-1 font-medium hover:text-primary" to={`/work/${work.id}`}><span className="line-clamp-2">{work.title}</span><span className="caption block truncate">{work.circle?.name}</span></Link>
    <IconButton title="播放作品" onClick={() => void playWork(work)}><Play /></IconButton>
    <IconButton title="从列表移除" disabled={disabled} onClick={remove}><X /></IconButton>
  </div>
}

export default function PlaylistDetailPage() {
  const path = `/playlists/${useParams().id}`
  const navigate = useNavigate()
  const query = useApi<{ playlist: Playlist; works: Work[]; totalCount: number }>(path)
  const [ordered, setOrdered] = useState<Work[]>()
  const [remove, setRemove] = useState<Work>()
  const [dialog, setDialog] = useState('')
  const upload = useRef<HTMLInputElement>(null)
  const sensors = useSensors(useSensor(PointerSensor), useSensor(KeyboardSensor, { coordinateGetter: sortableKeyboardCoordinates }))
  const close = () => setDialog('')
  const change = useAction(async ({ url, method, body }: { url: string; method: string; body?: unknown }) => {
    await api(path + url, method, body)
    await refresh('/playlists')
  }, () => { close(); setRemove(undefined); toast.success('播放列表已更新') })
  const reorder = useAction(async (works: Work[]) => {
    try {
      await api(`${path}/works/order`, 'PUT', { workIds: works.map(work => work.id) })
      await refresh('/playlists')
    } finally { setOrdered(undefined) }
  })
  if (query.error) return <Failure error={query.error} retry={query.refetch} />
  if (!query.data) return <Loading />
  const { playlist, totalCount } = query.data
  const works = ordered || query.data.works
  const pending = reorder.isPending || change.isPending
  function sort({ active, over }: DragEndEvent) {
    if (!over || active.id === over.id || pending) return
    const next = arrayMove(works, works.findIndex(item => item.id === active.id), works.findIndex(item => item.id === over.id))
    setOrdered(next); reorder.mutate(next)
  }
  return <>
    <div className="flex flex-wrap items-center gap-6">
      <Artwork src={playlistCover(playlist)} className="w-52" />
      <div className="min-w-[min(100%,280px)] flex-1 space-y-3">
        <Link className="caption hover:text-primary" to="/favourites/playlists">播放列表 · {totalCount} 部作品</Link>
        <h1>{playlist.name}</h1><p className="whitespace-pre-line text-muted-foreground">{playlist.description}</p>
        <div className="toolbar">
          <Button variant="outline" onClick={() => setDialog('edit')}><Pencil />编辑</Button>
          <Button variant="outline" onClick={() => upload.current?.click()} disabled={pending}><ImagePlus />上传封面 (4:3)</Button>
          <input hidden type="file" ref={upload} accept="image/png,image/jpeg,image/webp" onChange={event => {
            const file = event.target.files?.[0]
            if (!file) return
            const body = new FormData(); body.set('file', file)
            change.mutate({ url: '/cover', method: 'POST', body }); event.target.value = ''
          }} />
          {playlist.coverType === 'custom' && <IconButton title="恢复默认封面" onClick={() => setDialog('reset')}><RotateCcw /></IconButton>}
          <IconButton title="删除播放列表" onClick={() => setDialog('delete')}><Trash2 /></IconButton>
        </div>
      </div>
    </div>
    {!works.length && <Empty>列表为空，可在作品详情中加入作品。</Empty>}
    <DndContext sensors={sensors} collisionDetection={closestCenter} onDragEnd={sort}>
      <SortableContext items={works} strategy={verticalListSortingStrategy}>
        <div className="divide-y border-t">{works.map(work => <SortableWork key={work.id} work={work} disabled={pending} remove={() => setRemove(work)} />)}</div>
      </SortableContext>
    </DndContext>
    {dialog === 'edit' && <PlaylistEditor playlist={playlist} close={close} />}
    {dialog === 'delete' && <DeletePlaylist playlist={playlist} close={close} deleted={() => navigate('/favourites/playlists', { replace: true })} />}
    <Confirm title="恢复默认封面？" open={dialog === 'reset'} onClose={close} pending={pending} confirm="恢复" onConfirm={() => change.mutate({ url: '/cover', method: 'DELETE' })}>自定义封面将被删除。</Confirm>
    <Confirm title="从播放列表移除？" open={!!remove} onClose={() => setRemove(undefined)} pending={pending} confirm="移除" onConfirm={() => change.mutate({ url: `/works/${remove?.id}`, method: 'DELETE' })}>{remove?.title}</Confirm>
  </>
}
