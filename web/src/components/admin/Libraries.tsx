import { useState } from 'react'
import { useQuery } from '@tanstack/react-query'
import { ArrowUp, Cloud, Folder, FolderSearch, HardDrive, Pencil, Plus, Trash2 } from 'lucide-react'
import { toast } from 'sonner'
import { api, useAction } from '@/lib/api'
import { Badge, Button, Card, Confirm, Field, IconButton, Input, Popup, Select } from '@/components/ui'
import { Empty, Failure, Loading } from '@/components/common'
import { useSaveConfig, type RootFolder } from './config'

interface Listing { path: string; parent: string | null; home: string; notice?: string; entries: { name: string; path: string }[] }
function browseParams(root: RootFolder, path?: string) {
  const { name, url, username, password } = root
  return root.type === 'openlist' ? { name, url, username, password, path } : { path }
}

function FolderBrowser({ root, close, pick }: { root: RootFolder; close: () => void; pick: (path: string) => void }) {
  const [path, setPath] = useState(root.type === 'local' ? root.path : root.basePath)
  const query = useQuery({
    queryKey: ['browse', root.type, root.name, path], gcTime: 0,
    queryFn: ({ signal }) => api<Listing>(`/browse/${root.type}`, 'POST', browseParams(root, path), { signal }),
  })
  const data = query.data
  return <Popup open title={root.type === 'local' ? '浏览服务器文件夹' : '浏览 OpenList'} onClose={close}>
    <form className="row" onSubmit={event => {
      event.preventDefault(); event.stopPropagation()
      setPath(String(new FormData(event.currentTarget).get('path')))
    }}>
      <IconButton title="上一级" disabled={!data?.parent} onClick={() => setPath(data?.parent || '/')}><ArrowUp /></IconButton>
      <Input key={data?.path || path} defaultValue={data?.path || path} name="path" aria-label="文件夹路径" />
      <Button variant="outline" type="submit">前往</Button>
    </form>
    {query.error ? <Failure error={query.error} retry={query.refetch} /> : !data ? <Loading /> : <>
      {data.notice && <p className="caption">{data.notice}</p>}
      <div className="max-h-[46dvh] divide-y overflow-auto rounded-md border">
        {!data.entries.length && <p className="caption p-4">没有子文件夹</p>}
        {data.entries.map(entry => <button className="row w-full p-3 text-left hover:bg-muted" key={entry.path} onClick={() => setPath(entry.path)}><Folder className="size-4 text-primary" />{entry.name}</button>)}
      </div>
      <div className="dialog-footer"><Button variant="outline" onClick={() => setPath(data.home)}>主目录</Button><Button onClick={() => pick(data.path)}>选择此目录</Button></div>
    </>}
  </Popup>
}

function LibraryEditor({ roots, original, close }: { roots: RootFolder[]; original?: RootFolder; close: () => void }) {
  const [draft, setDraft] = useState<RootFolder>(original ?? { type: 'local', path: '', name: '' })
  const [browse, setBrowse] = useState(false)
  const save = useSaveConfig(close)
  const remote = draft.type === 'openlist'
  const path = remote ? draft.basePath : draft.path
  function setPath(value: string) { setDraft({ ...draft, [remote ? 'basePath' : 'path']: value }) }
  const check = useAction(async () => {
    const result = await api<{ ok: boolean; error?: string }>('/browse/check', 'POST', { mode: draft.type, ...browseParams(draft, path) })
    if (!result.ok) throw new Error(result.error || '目录不可用')
    toast.success('可以访问此目录')
  })
  const renamed = original && original.name !== draft.name.trim()
  const needsPassword = draft.password === '******' && (renamed || original?.url !== draft.url)
  return <Popup title={original ? '编辑媒体库' : '添加媒体库'} open onClose={close} className="max-w-lg">
    <form className="space-y-4" onSubmit={event => {
      event.preventDefault()
      const name = draft.name.trim()
      if (!name || !path?.trim()) { toast.error('名称和路径不能为空'); return }
      if (roots.some(item => item !== original && item.name === name)) { toast.error('媒体库名称已存在'); return }
      const next = { ...draft, name }
      save.mutate({ rootFolders: original ? roots.map(item => item === original ? next : item) : [...roots, next] })
    }}>
      <div className="form-grid">
        <Field label="名称"><Input required value={draft.name} onChange={event => setDraft({ ...draft, name: event.target.value })} /></Field>
        <Field label="类型"><Select label="媒体库类型" options={{ local: '本地目录', openlist: 'OpenList' }} value={draft.type} onChange={type => setDraft(type === 'local' ? { type, name: draft.name, path: '' } : { type: 'openlist', name: draft.name, basePath: '/', url: '' })} /></Field>
      </div>
      {renamed && <p className="caption">改名后原名称下的作品将成为孤立作品，需重新扫描。</p>}
      {remote && <>
        <Field label="OpenList 地址"><Input required type="url" placeholder="https://…" value={draft.url} onChange={event => setDraft({ ...draft, url: event.target.value })} /></Field>
        <div className="form-grid">
          <Field label="用户名"><Input value={draft.username ?? ''} autoComplete="off" onChange={event => setDraft({ ...draft, username: event.target.value })} /></Field>
          <Field label="密码"><Input type="password" autoComplete="new-password" value={draft.password ?? ''} onFocus={event => event.target.select()} onChange={event => setDraft({ ...draft, password: event.target.value })} /></Field>
          <Field label="请求超时（毫秒）"><Input type="number" min="0" value={draft.requestTimeoutMs ?? ''} onChange={event => setDraft({ ...draft, requestTimeoutMs: event.target.value ? Number(event.target.value) : undefined })} /></Field>
          <Field label="直链缓存（毫秒）"><Input type="number" min="0" value={draft.rawUrlCacheTtlMs ?? ''} onChange={event => setDraft({ ...draft, rawUrlCacheTtlMs: event.target.value ? Number(event.target.value) : undefined })} /></Field>
        </div>
        {needsPassword && <p className="text-destructive">名称或地址已变更，请重新输入密码或清空。</p>}
      </>}
      <Field label={remote ? 'OpenList 根路径' : '服务器绝对路径'}><Input required value={path || ''} onChange={event => setPath(event.target.value)} /></Field>
      <div className="toolbar">
        <Button variant="outline" disabled={needsPassword} onClick={() => setBrowse(true)}><FolderSearch />浏览</Button>
        <Button variant="outline" disabled={needsPassword || !path || check.isPending} onClick={() => check.mutate()}>检查路径</Button>
        <Button className="ml-auto" type="submit" disabled={needsPassword || save.isPending}>保存</Button>
      </div>
    </form>
    {browse && <FolderBrowser root={draft} close={() => setBrowse(false)} pick={next => { setPath(next); setBrowse(false) }} />}
  </Popup>
}

export function Libraries({ roots }: { roots: RootFolder[] }) {
  const [edit, setEdit] = useState<RootFolder | 'new'>()
  const [remove, setRemove] = useState<RootFolder>()
  const save = useSaveConfig(() => setRemove(undefined))
  return <Card>
    <div className="row justify-between"><h2>媒体库目录</h2><Button onClick={() => setEdit('new')}><Plus />添加媒体库</Button></div>
    {!roots.length && <Empty icon={<Folder />}>尚未添加媒体库</Empty>}
    <div className="divide-y">{roots.map(root => <div key={root.name} className="row gap-3 py-4">
      {root.type === 'openlist' ? <Cloud className="text-muted-foreground" /> : <HardDrive className="text-muted-foreground" />}
      <div className="min-w-0 flex-1"><div className="toolbar font-medium">{root.name}<Badge>{root.type === 'openlist' ? 'OpenList · 只读' : '本地'}</Badge></div><div className="caption mt-1">{root.type === 'openlist' ? `${root.url} · ${root.basePath}` : root.path}</div></div>
      <IconButton title="编辑媒体库" onClick={() => setEdit(root)}><Pencil /></IconButton>
      <IconButton title="移除媒体库" onClick={() => setRemove(root)}><Trash2 /></IconButton>
    </div>)}</div>
    {edit && <LibraryEditor roots={roots} original={edit === 'new' ? undefined : edit} close={() => setEdit(undefined)} />}
    <Confirm open={!!remove} title="移除媒体库？" confirm="移除" onClose={() => setRemove(undefined)} pending={save.isPending} onConfirm={() => save.mutate({ rootFolders: roots.filter(root => root !== remove) })}>
      移除「{remove?.name}」不会删除磁盘文件。该库的作品记录将成为孤立作品，可在扫描控制台清理。
    </Confirm>
  </Card>
}
