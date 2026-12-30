import { useState } from 'react'
import { Link } from 'react-router-dom'
import { Check, ListMusic, Pencil, Plus, Trash2 } from 'lucide-react'
import { toast } from 'sonner'
import { api, mediaUrl, refresh, useAction, useApi } from '@/lib/api'
import type { Playlist, Work } from '@/lib/types'
import { Artwork, cover, Empty, Failure, Loading } from './common'
import { Button, Confirm, Field, IconButton, Input, Popup, Textarea } from './ui'

export function playlistCover(playlist: Playlist) {
  if (playlist.coverType === 'none') return undefined
  if (playlist.coverType === 'work' && playlist.coverWorkId) return cover(playlist.coverWorkId, 'main')
  return mediaUrl(`/playlists/${playlist.id}/cover`, { v: playlist.coverVersion || playlist.coverWorkId })
}

export function PlaylistEditor({ playlist, close, created }: { playlist?: Playlist; close: () => void; created?: (item: Playlist) => void }) {
  const save = useAction((form: FormData) => api<{ playlist: Playlist }>(playlist ? `/playlists/${playlist.id}` : '/playlists', playlist ? 'PUT' : 'POST', Object.fromEntries(form)), result => {
    void refresh('/playlists'); close(); created?.(result.playlist)
  })
  return <Popup open title={playlist ? '编辑播放列表' : '新建播放列表'} onClose={close}>
    <form className="space-y-4" onSubmit={event => { event.preventDefault(); event.stopPropagation(); save.mutate(new FormData(event.currentTarget)) }}>
      <Field label="名称"><Input autoFocus name="name" required defaultValue={playlist?.name} maxLength={64} /></Field>
      <Field label="简介"><Textarea name="description" defaultValue={playlist?.description} maxLength={500} /></Field>
      <div className="dialog-footer"><Button type="submit" disabled={save.isPending}>{playlist ? '保存' : '创建'}</Button></div>
    </form>
  </Popup>
}

export function DeletePlaylist({ playlist, close, deleted }: { playlist: Playlist; close: () => void; deleted?: () => void }) {
  const remove = useAction(() => api(`/playlists/${playlist.id}`, 'DELETE'), () => {
    close(); deleted?.(); void refresh('/playlists'); toast.success('播放列表已删除')
  })
  return <Confirm title="删除播放列表？" open onClose={close} onConfirm={() => remove.mutate()} pending={remove.isPending}>
    将删除「{playlist.name}」，不会删除列表中的作品。
  </Confirm>
}

export function AddToPlaylist({ work, close }: { work: Work; close: () => void }) {
  const query = useApi<{ playlists: Playlist[] }>(`/playlists?workId=${work.id}`)
  const [create, setCreate] = useState(false)
  const add = useAction((playlist: Playlist) => api<{ added: number; skipped: number }>(`/playlists/${playlist.id}/works`, 'POST', { workIds: [work.id] }), (result, playlist) => {
    void refresh('/playlists'); toast.success(result.added ? `已加入「${playlist.name}」` : '作品已在列表中')
  })
  return <Popup open title="加入播放列表" onClose={close}>
    <Button variant="outline" className="w-full" onClick={() => setCreate(true)}><Plus />新建并加入</Button>
    {query.error ? <Failure error={query.error} retry={query.refetch} /> : query.isPending ? <Loading /> : <div className="divide-y">
      {query.data.playlists.map(playlist => <button className="row w-full py-2 text-left hover:text-primary" key={playlist.id} disabled={playlist.containsWork || add.isPending} onClick={() => add.mutate(playlist)}>
        <Artwork className="w-14 shrink-0" src={playlistCover(playlist)} />{playlist.name}{playlist.containsWork && <Check className="ml-auto size-4 text-primary" />}
      </button>)}
    </div>}
    {create && <PlaylistEditor close={() => setCreate(false)} created={playlist => add.mutate(playlist)} />}
  </Popup>
}

export function Playlists() {
  const query = useApi<{ playlists: Playlist[] }>('/playlists')
  const [edit, setEdit] = useState<Playlist | 'new'>()
  const [remove, setRemove] = useState<Playlist>()
  return <>
    <Button className="mb-5" onClick={() => setEdit('new')}><Plus />新建播放列表</Button>
    {query.error ? <Failure error={query.error} retry={query.refetch} /> : query.isPending ? <Loading /> : !query.data.playlists.length ? <Empty icon={<ListMusic />}>还没有播放列表</Empty> : <div className="work-grid">
      {query.data.playlists.map(playlist => <article key={playlist.id} className="min-w-0">
        <Link to={`/playlist/${playlist.id}`}><Artwork src={playlistCover(playlist)} alt={playlist.name} /></Link>
        <div className="row mt-2 gap-1">
          <Link className="min-w-0 flex-1 hover:text-primary" to={`/playlist/${playlist.id}`}><h2 className="truncate">{playlist.name}</h2><p className="caption">{playlist.workCount} 部作品</p></Link>
          <IconButton title="编辑" size="icon-sm" onClick={() => setEdit(playlist)}><Pencil /></IconButton>
          <IconButton title="删除" size="icon-sm" onClick={() => setRemove(playlist)}><Trash2 /></IconButton>
        </div>
      </article>)}
    </div>}
    {edit && <PlaylistEditor playlist={edit === 'new' ? undefined : edit} close={() => setEdit(undefined)} />}
    {remove && <DeletePlaylist playlist={remove} close={() => setRemove(undefined)} />}
  </>
}
