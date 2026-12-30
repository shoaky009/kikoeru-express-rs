import { useMemo, useRef, useState } from 'react'
import { ArrowUp, Copy, Download, FolderInput, FolderPlus, Languages, Pencil, Trash2, Upload } from 'lucide-react'
import { toast } from 'sonner'
import { api, mediaUrl, refresh, useAction, useApi, withParams } from '@/lib/api'
import type { TreeNode } from '@/lib/types'
import { toggle } from '@/lib/utils'
import { Button, Field, IconButton, Input, Label, Popup, Select } from '@/components/ui'
import { Empty, Failure, Loading } from '@/components/common'
import { FilePreview, nodeIcons, type PreviewFile } from './Tracks'

interface FileTree { rootFolder: string; dir: string; writable: boolean; tree: TreeNode[] }
interface FileResult { success?: boolean; errors?: { path?: string; name?: string; error: string }[] }
interface GbkItem { from: string; to: string; currentName: string; proposedName: string; isDir: boolean; status: string; reason?: string }
const commands = { mkdir: '新建文件夹', rename: '重命名', move: '移动', copy: '复制', delete: '删除', 'fix-gbk': '修复 GBK 乱码', upload: '上传' }
type Command = keyof typeof commands

function directories(nodes: TreeNode[], parent = '', result = new Map<string, TreeNode[]>()) {
  result.set(parent, nodes)
  for (const node of nodes) {
    if (node.type === 'folder') directories(node.children ?? [], node.relPath ?? (parent ? `${parent}/${node.title}` : node.title), result)
  }
  return result
}

export function FileManager({ id }: { id: number }) {
  const base = `/files/${id}`
  const query = useApi<FileTree>(`${base}/tree`)
  const folders = useMemo(() => directories(query.data?.tree ?? []), [query.data])
  const [path, setPath] = useState('')
  const [selected, setSelected] = useState<string[]>([])
  const [command, setCommand] = useState<Command>()
  const [input, setInput] = useState('')
  const [recursive, setRecursive] = useState(false)
  const [file, setFile] = useState<PreviewFile>()
  const upload = useRef<HTMLInputElement>(null)
  const dryRun = useAction((paths: string[]) => api<{ items: GbkItem[] }>(`${base}/fix-gbk`, 'POST', { paths, dryRun: true }))
  function open(next: Command) {
    setInput(next === 'rename' ? selected[0].split('/').pop()! : '')
    setRecursive(false)
    setCommand(next)
    if (next === 'fix-gbk') dryRun.mutate(selected)
  }
  function navigate(next: string) { setPath(next); setSelected([]) }
  const change = useAction(({ action, data }: { action: Command; data: unknown }) => api<FileResult>(`${base}/${action}`, 'POST', data), (result, { action }) => {
    if (result?.errors?.length) {
      toast.error(result.errors.map(error => `${error.path ?? error.name}: ${error.error}`).join('；'))
    } else if (result?.success === false) toast.error(`${commands[action]}失败`)
    else toast.success(`${commands[action]}完成`)
    setCommand(undefined); setSelected([])
    void refresh(base, `/tracks/${id}`, `/work/${id}`)
  })
  function apply() {
    if (!command) return
    const payload = {
      mkdir: { path, name: input }, rename: { path: selected[0], newName: input },
      move: { paths: selected, target: input }, copy: { paths: selected, target: input },
      delete: { paths: selected, recursive }, 'fix-gbk': { paths: selected, dryRun: false }, upload: null,
    }
    change.mutate({ action: command, data: payload[command] })
  }
  if (query.error) return <Failure error={query.error} retry={query.refetch} />
  if (!query.data) return <Loading />
  const entries = folders.get(path) ?? []
  const paths = entries.map(node => node.relPath ?? (path ? `${path}/${node.title}` : node.title))
  const writable = query.data.writable
  return <div className="space-y-3">
    <div className="row"><IconButton title="上一级" variant="outline" disabled={!path} onClick={() => navigate(path.split('/').slice(0, -1).join('/'))}><ArrowUp /></IconButton>
      <button className="btn-link" onClick={() => navigate('')}>{query.data.rootFolder}</button> / {path || '作品目录'}
    </div>
    {writable ? <fieldset disabled={change.isPending} className="toolbar">
      <Button size="sm" variant="outline" onClick={() => open('mkdir')}><FolderPlus />新建文件夹</Button>
      <Button size="sm" onClick={() => upload.current?.click()}><Upload />上传文件</Button>
      <input type="file" ref={upload} hidden multiple onChange={event => {
        if (!event.target.files?.length) return
        const data = new FormData()
        data.set('path', path)
        for (const item of event.target.files) data.append('files', item)
        change.mutate({ action: 'upload', data }); event.target.value = ''
      }} />
      <Button size="sm" variant="outline" disabled={selected.length !== 1} onClick={() => open('rename')}><Pencil />重命名</Button>
      <Button size="sm" variant="outline" disabled={!selected.length} onClick={() => open('move')}><FolderInput />移动</Button>
      <Button size="sm" variant="outline" disabled={!selected.length} onClick={() => open('copy')}><Copy />复制</Button>
      <Button size="sm" variant="outline" disabled={!selected.length} onClick={() => open('fix-gbk')}><Languages />修复 GBK</Button>
      <Button size="sm" variant="ghost" className="text-destructive" disabled={!selected.length} onClick={() => open('delete')}><Trash2 />删除</Button>
    </fieldset> : <p className="caption">只读媒体库，不支持文件修改。</p>}
    <div className="divide-y rounded-lg border bg-card px-3">
      {writable && !!entries.length && <Label className="row gap-3 py-3"><input type="checkbox" checked={selected.length === entries.length} onChange={event => setSelected(event.target.checked ? paths : [])} />全选 · 已选 {selected.length} 项</Label>}
      {!entries.length && <Empty>文件夹为空</Empty>}
      {entries.map((node, index) => {
        const relative = paths[index]
        const Icon = nodeIcons[node.type]
        const url = withParams(`/api${base}/content`, { path: relative })
        const download = mediaUrl(`${base}/download`, { path: relative })
        return <div key={relative} className="row min-h-12 gap-3 py-1">
          {writable && <input type="checkbox" aria-label={`选择 ${node.title}`} checked={selected.includes(relative)} onChange={() => setSelected(toggle(selected, relative))} />}
          <Icon className={node.type === 'folder' ? 'text-primary' : 'text-muted-foreground'} size={17} />
          {node.type === 'other' ? <a className="flex-1" href={download} download>{node.title}</a> : <button className="min-w-0 flex-1 py-2 text-left hover:text-primary" onClick={() => {
            if (node.type === 'folder') navigate(relative)
            else setFile({ url, type: node.type, title: node.title })
          }}>{node.title}</button>}
          {node.size != null && <span className="caption hidden sm:block">{(node.size / 1024).toLocaleString(undefined, { maximumFractionDigits: 1 })} KB</span>}
          {node.type !== 'folder' && <IconButton asChild title="下载"><a href={download} download><Download /></a></IconButton>}
        </div>
      })}
    </div>
    <FilePreview file={file} close={() => setFile(undefined)} />
    <Popup open={!!command} title={command ? commands[command] : ''} onClose={() => setCommand(undefined)}>
      {command !== 'mkdir' && <div className="caption max-h-24 overflow-auto">{selected.join('、')}</div>}
      <form className="space-y-4" onSubmit={event => { event.preventDefault(); apply() }}>
        {(command === 'mkdir' || command === 'rename') && <Field label="新名称"><Input required value={input} autoFocus onChange={event => setInput(event.target.value)} /></Field>}
        {(command === 'move' || command === 'copy') && <Field label="目标文件夹"><Select label="目标文件夹" value={input || '/'} onChange={value => setInput(value === '/' ? '' : value)} options={Object.fromEntries([...folders.keys()].filter(folder => !selected.some(item => folder === item || folder.startsWith(item + '/'))).map(folder => [folder || '/', folder || '作品根目录']))} /></Field>}
        {command === 'delete' && <><p className="text-destructive">将从磁盘永久删除这 {selected.length} 项，此操作无法撤销。</p><Label className="row"><input type="checkbox" checked={recursive} onChange={event => setRecursive(event.target.checked)} />一并删除文件夹中的全部内容</Label></>}
        {command === 'fix-gbk' && <div className="space-y-3">
          <h2>重命名预览</h2>
          {dryRun.isPending ? <Loading /> : dryRun.error ? <Failure error={dryRun.error} retry={() => dryRun.mutate(selected)} /> : !dryRun.data?.items.length ? '没有可修复的文件' : dryRun.data.items.map(item => <div key={item.from}>{item.currentName} → {item.proposedName}<div className="caption">{item.reason || item.status}</div></div>)}
        </div>}
        <div className="dialog-footer">
          <Button variant="outline" onClick={() => setCommand(undefined)}>取消</Button>
          <Button type="submit" variant={command === 'delete' ? 'destructive' : 'default'} disabled={change.isPending || (command === 'fix-gbk' && !dryRun.data?.items.some(item => item.status === 'ok'))}>{command === 'fix-gbk' ? '应用修复' : command && commands[command]}</Button>
        </div>
      </form>
    </Popup>
  </div>
}
