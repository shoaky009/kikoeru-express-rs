import { useState } from 'react'
import { Check, CloudDownload, Plus, Star, X } from 'lucide-react'
import { toast } from 'sonner'
import { api, refreshWorks, useAction, useApi } from '@/lib/api'
import { progressLabels, taxonomies, type LabelItem, type Taxon, type Work } from '@/lib/types'
import { cn } from '@/lib/utils'
import { Button, Confirm, Field, IconButton, Input, Label, Popup, Select, Switch, Textarea } from '@/components/ui'
import { Artwork, cover } from '../common'

interface Props { work: Work; close: () => void }

export function ReviewEditor({ work, close }: Props) {
  const [rating, setRating] = useState(work.userRating ?? 0)
  const [progress, setProgress] = useState(work.progress || 'none')
  const [text, setText] = useState(work.review_text || '')
  const [remove, setRemove] = useState(false)
  const save = useAction((deleting: boolean) => deleting ? api(`/review?work_id=${work.id}`, 'DELETE')
    : api('/review?starOnly=false&progressOnly=false', 'PUT', { work_id: work.id, rating: rating || null, progress: progress === 'none' ? null : progress, review_text: text }), (_, deleting) => {
    void refreshWorks(); toast.success(deleting ? '评价已删除' : '已保存至我的收藏'); close()
  })
  return <Popup open title="我的评价" onClose={close}>
    <div className="row justify-between">
      <div className="row gap-1" aria-label="我的评分">{[1, 2, 3, 4, 5].map(value => <IconButton key={value} title={`${value} 星`} onClick={() => setRating(value === rating ? 0 : value)}>
        <Star className={cn('size-6', value <= rating && 'fill-primary text-primary')} />
      </IconButton>)}</div>
      <Select label="收听进度" value={progress} options={{ none: '未标记', ...progressLabels }} onChange={setProgress} />
    </div>
    <Textarea placeholder="写下你的收听感受…" aria-label="评价内容" value={text} onChange={event => setText(event.target.value)} />
    <div className="dialog-footer">
      {(work.review_updated_at || work.progress || work.review_text || work.userRating) && <Button className="mr-auto text-destructive" variant="ghost" onClick={() => setRemove(true)}>删除评价</Button>}
      <Button disabled={save.isPending} onClick={() => save.mutate(false)}>保存评价</Button>
    </div>
    <Confirm open={remove} onClose={() => setRemove(false)} title="删除评价？" pending={save.isPending} onConfirm={() => save.mutate(true)}>将同时清除本作品的评分和收听标记。</Confirm>
  </Popup>
}

export function CoverEditor({ work, close, changed }: Props & { changed: () => void }) {
  const [type, setType] = useState('main')
  const [file, setFile] = useState<File>()
  const [recover, setRecover] = useState(false)
  const update = useAction(async (reset: boolean) => {
    if (reset) {
      const result = await api<{ success: boolean }>(`/edit/recover/img/${work.id}`, 'POST', { type })
      if (!result.success) throw new Error('找不到原封面')
      return
    }
    if (!file || file.type !== 'image/jpeg') throw new Error('请选择 JPEG 图片')
    const body = new FormData()
    body.set('type', type); body.set('file', file)
    return api(`/edit/img/${work.id}`, 'POST', body)
  }, () => { changed(); close(); toast.success('封面已更新') })
  return <Popup open title="编辑作品封面" onClose={close}>
    <Artwork src={cover(work.id, type)} className="mx-auto w-48" />
    <Field label="封面类型"><Select label="封面类型" value={type} onChange={setType} options={{ main: '主封面', sam: '列表封面', '240x240': '方形缩略图' }} /></Field>
    <Field label="上传 JPEG 图片"><Input type="file" accept="image/jpeg" onChange={event => setFile(event.target.files?.[0])} /></Field>
    <div className="toolbar justify-between"><Button variant="outline" onClick={() => setRecover(true)}>恢复原封面</Button><Button disabled={!file || update.isPending} onClick={() => update.mutate(false)}>上传</Button></div>
    <Confirm open={recover} title="恢复原封面？" onClose={() => setRecover(false)} confirm="恢复" pending={update.isPending} onConfirm={() => update.mutate(true)}>当前类型的自定义封面将被替换。</Confirm>
  </Popup>
}

const metadataKeys = ['title', 'circle', 'tags', 'vas', 'illustrators', 'release', 'nsfw', 'dl_count', 'price', 'review_count', 'rate_count', 'rate_average_2dp', 'rate_count_detail', 'rank', 'original_work_id'] as const
type Metadata = Pick<Work, typeof metadataKeys[number]>
function metadata(source: Partial<Metadata>): Partial<Metadata> {
  return Object.fromEntries(metadataKeys.filter(key => key in source).map(key => [key, source[key]]))
}
type PeopleKey = 'vas' | 'illustrators' | 'tags'

function Credits({ kind, items, onChange }: { kind: PeopleKey; items: LabelItem[]; onChange: (items: LabelItem[]) => void }) {
  const [focused, setFocused] = useState(false)
  const query = useApi<Taxon[]>(`/${kind}/`, focused)
  const label = taxonomies[kind]
  const numeric = kind === 'tags'
  function update(index: number, item: LabelItem) {
    onChange(items.map((existing, position) => index === position ? item : existing))
  }
  return <div className="space-y-2">
    <div className="row justify-between"><Label>{label}</Label><Button size="sm" variant="ghost" onClick={() => onChange([...items, { id: '', name: '' }])}><Plus />添加{label}</Button></div>
    {items.map((item, index) => <div key={index} className="row">
      <Input aria-label={`${label}名称`} placeholder="名称" required list={`edit-${kind}`} value={item.name} onFocus={() => setFocused(true)} onChange={event => {
        const name = event.target.value
        update(index, { name, id: query.data?.find(entry => entry.name === name)?.id ?? '' })
      }} />
      <Input aria-label={`${label} ID`} placeholder="ID（自动）" type={numeric ? 'number' : 'text'} value={item.id} onChange={event => update(index, { ...item, id: numeric && event.target.value ? Number(event.target.value) : event.target.value })} />
      <IconButton title={`移除${label}`} onClick={() => onChange(items.filter((_, position) => position !== index))}><X /></IconButton>
    </div>)}
    <datalist id={`edit-${kind}`}>{query.data?.map(entry => <option key={entry.id} value={entry.name} />)}</datalist>
  </div>
}

export function MetadataEditor({ work, close }: Props) {
  const [draft, setDraft] = useState<Metadata>(work)
  const [preview, setPreview] = useState<Partial<Metadata>>()
  const load = useAction(() => api<Metadata | { work: Metadata }>(`/edit/work/${work.id}/dlsite`), data => setPreview(metadata('work' in data ? data.work : data)))
  const save = useAction(() => api(`/edit/work/${work.id}`, 'POST', metadata(draft)), () => {
    void refreshWorks(); toast.success('作品信息已更新'); close()
  })
  const numbers = { dl_count: '下载量', price: '价格（日元）', review_count: '评价数', rate_count: '评分人数', rate_average_2dp: '平均评分', original_work_id: '原作 ID' }
  return <Popup open title="编辑作品信息" onClose={close} className="max-w-2xl">
    <Button variant="outline" disabled={load.isPending} onClick={() => load.mutate()}><CloudDownload />{load.isPending ? '正在获取…' : '预览 DLsite 最新信息'}</Button>
    {preview && <div className="space-y-2 rounded-lg bg-muted p-4">
      <h2>{preview.title}</h2><div>{preview.circle?.name} · {preview.release} · ¥{preview.price} · {preview.dl_count} 次下载</div>
      {(['vas', 'illustrators', 'tags'] as const).map(kind => <p key={kind}>{taxonomies[kind]}：{preview[kind]?.map(item => item.name).join('、') || '—'}</p>)}
      <Button variant="accent" onClick={() => { setDraft({ ...draft, ...preview }); setPreview(undefined) }}><Check />填入编辑表单</Button>
    </div>}
    <form className="space-y-4" onSubmit={event => { event.preventDefault(); save.mutate() }}>
      <Field label="作品标题"><Input value={draft.title} required onChange={event => setDraft({ ...draft, title: event.target.value })} /></Field>
      <div className="form-grid">
        <Field label="社团"><Input required value={draft.circle.name} onChange={event => setDraft({ ...draft, circle: { id: 0, name: event.target.value } })} /></Field>
        <Field label="社团 ID"><Input type="number" required value={draft.circle.id} onChange={event => setDraft({ ...draft, circle: { ...draft.circle, id: Number(event.target.value) } })} /></Field>
        <Field label="发售日期"><Input type="date" value={draft.release?.slice(0, 10)} onChange={event => setDraft({ ...draft, release: event.target.value })} /></Field>
        <Label className="row"><Switch checked={draft.nsfw} onCheckedChange={nsfw => setDraft({ ...draft, nsfw })} />R18</Label>
        {Object.entries(numbers).map(([key, label]) => <Field key={key} label={label}><Input type="number" min="0" step={key === 'rate_average_2dp' ? '0.01' : 1} value={draft[key as keyof typeof numbers]} onChange={event => setDraft({ ...draft, [key]: Number(event.target.value) })} /></Field>)}
      </div>
      {(['vas', 'illustrators', 'tags'] as const).map(kind => <Credits key={kind} kind={kind} items={draft[kind] ?? []} onChange={items => setDraft({ ...draft, [kind]: items })} />)}
      <div className="dialog-footer"><Button type="submit" disabled={save.isPending}>保存更改</Button></div>
    </form>
  </Popup>
}
