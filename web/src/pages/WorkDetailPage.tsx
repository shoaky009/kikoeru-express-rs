import { useState } from 'react'
import { Link, useNavigate, useParams } from 'react-router-dom'
import { ArrowDownToLine, AudioLines, Clock3, CloudDownload, Ellipsis, Eye, EyeOff, FileCog, FolderOpen, ImagePlus, ListPlus, Pencil, Play, RefreshCw, Star, Trash2 } from 'lucide-react'
import { toast } from 'sonner'
import { api, refresh, refreshWorks, useAction, useApi, useSession } from '@/lib/api'
import { progressLabels, type LabelItem, type Taxonomy, type Work } from '@/lib/types'
import { clock, code } from '@/lib/utils'
import { Badge, Button, Confirm, DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger, IconButton, Label, Popup, Select, Separator, Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui'
import { Artwork, cover, Failure, Loading } from '@/components/common'
import { useBlurR18 } from '@/components/CardDisplay'
import { playWork } from '@/components/player/store'
import { Tracks } from '@/components/work/Tracks'
import { FileManager } from '@/components/work/FileManager'
import { CoverEditor, MetadataEditor, ReviewEditor } from '@/components/work/Editors'
import { AddToPlaylist } from '@/components/Playlists'

const creditStyles: Partial<Record<Taxonomy, string>> = {
  circles: 'text-amber-700 hover:text-amber-800 dark:text-amber-300/90 dark:hover:text-amber-200',
  vas: 'text-sky-700 hover:text-sky-800 dark:text-sky-300/90 dark:hover:text-sky-200',
  illustrators: 'text-violet-700 hover:text-violet-800 dark:text-violet-300/90 dark:hover:text-violet-200',
}

function Credits({ items, kind, label }: { kind: Taxonomy; items: LabelItem[]; label: string }) {
  if (!items?.length) return null
  const tone = creditStyles[kind] ?? 'hover:text-primary'
  return <div className="flex gap-4 text-[13px] leading-6">
    <span className="shrink-0 text-muted-foreground">{label}</span>
    <div className="toolbar gap-x-3 gap-y-1">{items.map(item => <Link key={item.id} className={`transition-colors hover:underline underline-offset-2 ${tone}`} to={`/${kind}/${encodeURIComponent(item.id)}`}>{item.name}</Link>)}</div>
  </div>
}

function WorkInfo({ id }: { id: number }) {
  const file = useApi<{ fullPath: string; writable: boolean }>(`/work/${id}/fileinfo`)
  const track = useApi<{ summary: unknown; trackTableReady: boolean }>(`/work/${id}/trackinfo`)
  return <>
    {file.error ? <Failure error={file.error} retry={file.refetch} /> : <p>{file.data?.fullPath} · {file.data?.writable ? '可写' : '只读'}</p>}
    {track.error ? <Failure error={track.error} retry={track.refetch} /> : <pre className="whitespace-pre-wrap rounded-md bg-muted p-4 text-xs">{JSON.stringify(track.data?.summary, null, 2)}</pre>}
  </>
}

export default function WorkDetailPage() {
  const id = Number(useParams().id)
  const { admin } = useSession()
  const navigate = useNavigate()
  const query = useApi<Work>(`/work/${id}`)
  const [dialog, setDialog] = useState('')
  const [deleteFiles, setDeleteFiles] = useState(false)
  const [version, setVersion] = useState<number>()
  const [revealCover, setRevealCover] = useState(false)
  const blurR18 = useBlurR18()
  const close = () => setDialog('')
  const trigger = useAction((path: string) => api<{ message?: string; workScanQueued?: boolean }>(path, 'POST'), result => {
    toast.success(result?.message || (result?.workScanQueued ? '已加入扫描队列' : '操作完成'))
    void refresh(`/tracks/${id}`, `/work/${id}`, `/files/${id}`); setVersion(Date.now()); close()
  })
  const remove = useAction(() => api<{ success: boolean; message: string; remoteFilesKept: boolean }>(`/work/${id}?deleteFiles=${deleteFiles}`, 'DELETE'), result => {
    if (!result.success) { toast.error(result.message); return }
    toast.success(result.remoteFilesKept ? '作品已移除，远程文件已保留' : result.message || '作品已删除')
    navigate('/', { replace: true }); void refreshWorks()
  })
  if (query.error) return <Failure error={query.error} retry={query.refetch} />
  const work = query.data
  if (!work) return <Loading />
  const editing = { work, close }
  const versions = work.relatedWorks?.filter(entry => entry.id !== id) ?? []
  const canBlur = blurR18 && !!work.nsfw
  const coverBlurred = canBlur && !revealCover
  return <>
    <div className="grid items-start gap-5 md:grid-cols-[240px_minmax(0,1fr)] lg:grid-cols-[minmax(260px,34%)_minmax(0,1fr)] lg:gap-8">
      <div className="relative mx-auto w-full max-w-md">
        <button
          className="block w-full"
          title={coverBlurred ? '点击显示封面' : '点击查看大图'}
          onClick={() => coverBlurred ? setRevealCover(true) : setDialog('image')}
        >
          <Artwork src={cover(id, 'main', version)} alt={work.title} blur={coverBlurred} eager />
        </button>
        {canBlur && <IconButton
          variant="outline"
          className="absolute bottom-2 left-2 bg-card/85 backdrop-blur-sm"
          title={coverBlurred ? '暂时显示封面' : '重新模糊封面'}
          onClick={() => setRevealCover(v => !v)}
        >{coverBlurred ? <Eye /> : <EyeOff />}</IconButton>}
        {admin && <IconButton variant="outline" className="absolute right-2 bottom-2" title="编辑封面" onClick={() => setDialog('cover')}><ImagePlus /></IconButton>}
      </div>
      <div className="min-w-0 space-y-4">
        <div className="toolbar text-xs text-muted-foreground">
          <Badge>{code(id)}</Badge>{work.nsfw && <Badge className="bg-accent text-accent-foreground">R18</Badge>}{work.release?.slice(0, 10)} 发售
          {work.remote && <Badge>远程</Badge>}
          {!!versions.length && <Select label="切换版本" className="h-7 max-w-48 text-xs" value={String(id)} onChange={value => navigate(`/work/${value}`)} options={{ [id]: '切换版本', ...Object.fromEntries(versions.map(entry => [entry.id, entry.name || code(entry.id)])) }} />}
        </div>
        <h1 className="text-xl leading-snug sm:text-2xl">{work.title}</h1>
        <div className="toolbar gap-4 text-[13px] tabular-nums">
          <span className="row gap-1"><Star size={15} className="fill-primary text-primary" />{work.rate_average_2dp?.toFixed(2)} <span className="caption">({work.rate_count})</span></span>
          <span className="row gap-1" title="下载量"><ArrowDownToLine size={15} />{work.dl_count?.toLocaleString()}</span>
          <span>¥{work.price?.toLocaleString()}</span>
          {!!work.memo?.totalDuration && <span className="row gap-1"><Clock3 size={15} />{clock(work.memo.totalDuration)}</span>}
        </div>
        <div className="space-y-1">
          <Credits items={work.circle ? [work.circle] : []} kind="circles" label="社团" />
          <Credits items={work.vas} kind="vas" label="声优" />
          <Credits items={work.illustrators} kind="illustrators" label="画师" />
        </div>
        <div className="toolbar gap-1.5">{work.tags?.map(tag => <Link key={tag.id} to={`/tags/${tag.id}`}><Badge className="hover:bg-accent hover:text-accent-foreground">{tag.name}</Badge></Link>)}</div>
        <div className="toolbar">
          <Button onClick={() => void playWork(work, !!work.state)}><Play className="fill-current" />{work.state ? '继续收听' : '立即播放'}</Button>
          <Button variant="outline" onClick={() => setDialog('review')}><Star className={work.userRating ? 'fill-primary text-primary' : ''} />{work.userRating || ''} {work.progress ? progressLabels[work.progress] : '评价'}</Button>
          <Button variant="outline" onClick={() => setDialog('playlist')}><ListPlus />加入播放列表</Button>
          {admin && <DropdownMenu>
            <DropdownMenuTrigger asChild><IconButton variant="outline" title="作品操作" disabled={trigger.isPending}><Ellipsis /></IconButton></DropdownMenuTrigger>
            <DropdownMenuContent>
              <DropdownMenuItem onSelect={() => trigger.mutate(`/work/scan/${id}`)}><RefreshCw />重新扫描音轨</DropdownMenuItem>
              <DropdownMenuItem onSelect={() => trigger.mutate(`/work/${id}/cover`)}><CloudDownload />获取封面</DropdownMenuItem>
              <DropdownMenuItem onSelect={() => setDialog('edit')}><Pencil />编辑作品信息</DropdownMenuItem>
              <DropdownMenuItem onSelect={() => setDialog('info')}><FileCog />文件与音轨信息</DropdownMenuItem>
              <Separator />
              <DropdownMenuItem className="text-destructive" onSelect={() => { setDeleteFiles(false); setDialog('delete') }}><Trash2 />删除作品</DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>}
        </div>
        {work.review_text && <blockquote className="border-l-2 border-primary pl-3 whitespace-pre-wrap text-muted-foreground">{work.review_text}</blockquote>}
      </div>
    </div>
    <Tabs defaultValue="tracks">
      <TabsList><TabsTrigger value="tracks"><AudioLines size={17} />音轨与附件</TabsTrigger>{admin && <TabsTrigger value="files"><FolderOpen size={17} />文件管理</TabsTrigger>}</TabsList>
      <TabsContent value="tracks"><Tracks id={id} nsfw={!!work.nsfw} /></TabsContent>
      {admin && <TabsContent value="files"><FileManager id={id} /></TabsContent>}
    </Tabs>
    {dialog === 'review' && <ReviewEditor {...editing} />}
    {dialog === 'edit' && <MetadataEditor {...editing} />}
    {dialog === 'cover' && <CoverEditor {...editing} changed={() => setVersion(Date.now())} />}
    {dialog === 'playlist' && <AddToPlaylist work={work} close={close} />}
    <Popup title={work.title} open={dialog === 'image'} onClose={close} className="max-w-5xl"><img src={cover(id, 'main', version)} alt={work.title} className="mx-auto max-h-[75dvh]" /></Popup>
    <Popup title="文件与音轨信息" open={dialog === 'info'} onClose={close}><WorkInfo id={id} /></Popup>
    <Confirm title={`删除 ${code(id)}？`} open={dialog === 'delete'} onClose={close} pending={remove.isPending} onConfirm={() => remove.mutate()}>
      <p>将从作品库移除《{work.title}》。</p>
      {work.remote ? <p>远程媒体库中的文件将保留。</p> : <Label className="row text-destructive"><input type="checkbox" checked={deleteFiles} onChange={event => setDeleteFiles(event.target.checked)} />同时永久删除磁盘上的文件（无法撤销）</Label>}
    </Confirm>
  </>
}
