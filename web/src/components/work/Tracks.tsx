import { useState } from 'react'
import { AudioLines, Captions, ChevronRight, Download, File, FileText, Folder, FolderOpen, Image, Play } from 'lucide-react'
import { useQuery } from '@tanstack/react-query'
import { toast } from 'sonner'
import { api, refresh, request, resourceUrl, useAction, useApi } from '@/lib/api'
import { clock, cn } from '@/lib/utils'
import type { TreeNode } from '@/lib/types'
import { Button, IconButton, Popup } from '@/components/ui'
import { Empty, Failure, Loading } from '@/components/common'
import { audioTracks, usePlayer } from '@/components/player/store'

export const nodeIcons = { folder: Folder, audio: AudioLines, text: FileText, image: Image, other: File }
export interface PreviewFile { title: string; type: string; url: string }

function TextPreview({ url }: { url: string }) {
  const query = useQuery({ queryKey: ['preview', url], queryFn: async ({ signal }) => (await request(url, 'GET', undefined, { signal })).text() })
  if (query.error) return <Failure error={query.error} retry={query.refetch} />
  if (query.isPending) return <Loading />
  return <pre className="whitespace-pre-wrap break-words font-sans text-sm leading-7">{query.data}</pre>
}

export function FilePreview({ file, close }: { file?: PreviewFile; close: () => void }) {
  if (!file) return null
  return <Popup open title={file.title} className="max-w-4xl" onClose={close}>
    {file.type === 'text' ? <TextPreview url={file.url} /> : file.type === 'audio' ? <audio className="w-full" controls src={resourceUrl(file.url)} /> : <img className="mx-auto max-h-[74dvh] object-contain" alt={file.title} src={resourceUrl(file.url)} />}
  </Popup>
}

function TrackRows({ nodes, preview, nsfw }: { nodes: TreeNode[]; preview: (file: PreviewFile) => void; nsfw?: boolean }) {
  const current = usePlayer(state => state.queue[state.index]?.hash)
  const play = usePlayer(state => state.play)
  const translate = useAction((hash: string) => api(`/lyric/translate/${hash}`, 'PUT'), () => {
    toast.success('已添加至 AI 字幕任务'); void refresh('/lyric/translate', '/media/query-lrc/')
  })
  const tracks = audioTracks(nodes.filter(node => node.type === 'audio'), nsfw)
  return nodes.map((node, index) => {
    if (node.type === 'folder') {
      const children = node.children ?? []
      const queue = audioTracks(children, nsfw)
      return <div key={node.relPath || index} className="relative border-b last:border-none">
        <details open={node.important || nodes.length === 1} className="group/folder">
          <summary className={cn('row min-h-12 cursor-pointer list-none rounded-md py-2 pl-2 pr-12 font-medium hover:bg-muted [&::-webkit-details-marker]:hidden', node.important && 'text-primary')}>
            <ChevronRight size={15} className="transition-transform group-open/folder:rotate-90" />
            <FolderOpen size={18} /><span className="min-w-0 truncate">{node.title}</span><span className="caption ml-auto shrink-0">{children.length}</span>
          </summary>
          <div className="ml-2 border-l pl-1 sm:ml-5 sm:pl-3"><TrackRows nodes={children} preview={preview} nsfw={nsfw} /></div>
        </details>
        {!!queue.length && <IconButton title="播放此文件夹" className="absolute top-1.5 right-1" onClick={() => play(queue)}><Play /></IconButton>}
      </div>
    }
    const audio = node.type === 'audio' && !!node.hash
    const Icon = audio && current === node.hash ? AudioLines : audio ? Play : nodeIcons[node.type]
    const download = resourceUrl(node.mediaDownloadUrl || `/api/media/download/${node.hash}`)
    const content = <><Icon size={16} /><span className="min-w-0">{node.title}</span></>
    return <div key={node.hash || index} className={cn('row min-h-12 gap-0.5 rounded-md px-1 py-1 hover:bg-muted', current === node.hash && 'bg-accent text-accent-foreground')}>
      {node.type === 'other' ? <a className="row min-w-0 flex-1 px-2" href={download} download>{content}</a> :
        <button className="row min-w-0 flex-1 gap-3 px-2 py-2 text-left" onClick={() => audio ? play(tracks, tracks.findIndex(track => track.hash === node.hash)) : preview({ title: node.title, type: node.type, url: node.mediaStreamUrl || `/api/media/stream/${node.hash}` })}>{content}</button>}
      {!!node.duration && <span className="caption mr-1 shrink-0 tabular-nums">{clock(node.duration)}</span>}
      {audio && <IconButton title="生成 AI 字幕" disabled={translate.isPending} onClick={() => translate.mutate(node.hash!)}><Captions /></IconButton>}
      <IconButton asChild title="下载"><a href={download} download><Download /></a></IconButton>
    </div>
  })
}

export function Tracks({ id, nsfw }: { id: number; nsfw?: boolean }) {
  const query = useApi<TreeNode[]>(`/tracks/${id}`)
  const [file, setFile] = useState<PreviewFile>()
  if (query.error) return <Failure error={query.error} retry={query.refetch} />
  if (!query.data) return <Loading />
  return query.data.length ? <div className="rounded-lg border bg-card p-2 sm:p-3">
    <TrackRows nodes={query.data} preview={setFile} nsfw={nsfw} />
    <FilePreview file={file} close={() => setFile(undefined)} />
  </div> : <Empty>未找到音轨或附件<Button variant="outline" onClick={() => void query.refetch()}>刷新</Button></Empty>
}
