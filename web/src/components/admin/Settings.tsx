import { useState } from 'react'
import { Braces, Copy, Eye, EyeOff, RefreshCw, Save, Shuffle } from 'lucide-react'
import { toast } from 'sonner'
import { api, refreshWorks, useAction } from '@/lib/api'
import { Button, Card, Confirm, Field, HelpTip, IconButton, Input, Label, Select, Switch, Textarea } from '@/components/ui'
import { type Config, useSaveConfig } from './config'

const groups = [
  { title: '扫描与文件监听', fields: { maxParallelism: '扫描并发数', workScanConcurrency: '文件分析并发数', scannerMaxRecursionDepth: '最大递归深度', fileWatcherDebounceMs: '监听防抖（毫秒）' }, switches: { enableFileWatcher: '启用文件监听' } },
  { title: '元数据与代理', fields: { kikoeruMetaServerUrl: 'KikoeruMeta 服务器', dlsiteTimeout: 'DLsite 超时（毫秒）', httpProxyHost: 'HTTP 代理地址', httpProxyPort: '代理端口', retry: '重试次数', retryDelay: '重试间隔（毫秒）' } },
  { title: '媒体与播放', fields: { rewindSeekTime: '快退（秒）', forwardSeekTime: '快进（秒）', transcodeKeepCount: '转码缓存数量', pageSize: '每页作品数', offloadStreamPath: '流媒体转发路径', offloadDownloadPath: '下载转发路径' }, switches: { offloadMedia: '启用媒体转发' } },
  { title: '服务与访问', fields: { listenPort: '监听端口', expiresIn: '登录有效期（秒）' }, switches: { auth: '登录验证', blockRemoteConnection: '仅本机访问', enableIPV6: 'IPv6', httpsEnabled: 'HTTPS' } },
]
const stringFields = ['kikoeruMetaServerUrl', 'httpProxyHost', 'offloadStreamPath', 'offloadDownloadPath', 'httpsCert', 'httpsPrivateKey']
function randomKey() {
  return Array.from(crypto.getRandomValues(new Uint8Array(32)), byte => byte.toString(16).padStart(2, '0')).join('')
}

export function Settings({ config }: { config: Config }) {
  const [draft, setDraft] = useState(config)
  const [raw, setRaw] = useState<string>()
  const [visible, setVisible] = useState(false)
  const [confirm, setConfirm] = useState(false)
  const save = useSaveConfig(() => { setVisible(false); setRaw(undefined) })
  const tags = useAction((uncensor: boolean) => api<{ message?: string }>(uncensor ? '/uncensor/tags' : '/config/admin/refresh-tags', 'POST'), result => {
    setConfirm(false); toast.success(result.message || '标签已更新'); void refreshWorks()
  })
  function update(key: string, value: unknown) { setDraft(previous => ({ ...previous, [key]: value })) }
  function parse(): Config | undefined {
    try {
      const result: Config = raw === undefined ? draft : JSON.parse(raw)
      if (!Array.isArray(result.rootFolders) || result.rootFolders.some(root => !root.name || (root.type === 'openlist' ? !root.url || !root.basePath : !root.path || (root.type && root.type !== 'local')))) throw new Error('媒体库配置无效')
      if (new Set(result.rootFolders.map(root => root.name)).size !== result.rootFolders.length) throw new Error('媒体库名称不能重复')
      return result
    } catch (error) { toast.error(`配置格式错误：${(error as Error).message}`) }
  }
  const key = draft.scanApiKey || ''
  return <form className="space-y-5" onSubmit={event => {
    event.preventDefault()
    const value = parse()
    if (value) save.mutate(value)
  }}>
    <div className="toolbar justify-between">
      <Button variant="outline" onClick={() => {
        if (raw === undefined) setRaw(JSON.stringify(draft, null, 2))
        else { const value = parse(); if (value) { setDraft(value); setRaw(undefined) } }
      }}><Braces />{raw === undefined ? '编辑 config.json' : '返回表单'}</Button>
      <Button type="submit" disabled={save.isPending}><Save />保存配置</Button>
    </div>
    {raw !== undefined ? <Field label="完整配置 · 保留 ****** 表示不修改已保存的凭据"><Textarea className="h-[58dvh] font-mono text-xs leading-5" spellCheck={false} value={raw} onChange={event => setRaw(event.target.value)} /></Field> : <>
      <Card>
        <div className="row gap-1.5">
          <h2>外部扫描密钥</h2>
          <HelpTip label="外部扫描密钥说明">
            仅用于 <code className="font-mono text-foreground">/api/scan</code>（配合「登录验证」开启后生效）。若部署环境设置了 <code className="font-mono text-foreground">KIKOERU_SCAN_API_KEY</code> 环境变量，则优先以环境变量为准。保存前请复制新密钥，保存后只显示 ******。
          </HelpTip>
        </div>
        <div className="toolbar">
          <Input type={visible ? 'text' : 'password'} autoComplete="off" className="min-w-28 flex-1 font-mono" aria-label="scanApiKey" value={key} placeholder="未设置" onFocus={event => event.target.select()} onChange={event => update('scanApiKey', event.target.value)} />
          <IconButton title="显示或隐藏密钥" onClick={() => setVisible(!visible)}>{visible ? <EyeOff /> : <Eye />}</IconButton>
          <IconButton title="复制密钥" disabled={!key || key === '******'} onClick={async () => {
            try { await navigator.clipboard.writeText(key); toast.success('密钥已复制') } catch { setVisible(true); toast.info('请手动复制密钥') }
          }}><Copy /></IconButton>
          <Button variant="outline" onClick={() => { update('scanApiKey', randomKey()); setVisible(true) }}><Shuffle />随机生成</Button>
        </div>
      </Card>
      <Card>
        <h2>标签语言</h2>
        <div className="toolbar">
          <Select label="标签语言" value={draft.tagLanguage || 'zh-cn'} options={{ 'zh-cn': '简体中文', 'zh-tw': '繁體中文', 'ja-jp': '日本語', 'en-us': 'English' }} onChange={value => update('tagLanguage', value)} />
          <Button variant="outline" disabled={tags.isPending || draft.tagLanguage !== config.tagLanguage} onClick={() => tags.mutate(false)}><RefreshCw />刷新标签</Button>
          <Button variant="outline" disabled={tags.isPending} onClick={() => setConfirm(true)}>解除标签屏蔽</Button>
        </div>
      </Card>
      <div className="grid gap-4 xl:grid-cols-2">
        {groups.map(group => <Card key={group.title}>
          <h2>{group.title}</h2>
          <div className="form-grid">{Object.entries(group.fields).map(([field, label]) => {
            const numeric = !stringFields.includes(field)
            return <Field label={label} key={field}><Input type={numeric ? 'number' : 'text'} min={numeric ? 0 : undefined} value={String(draft[field] ?? '')} onChange={event => update(field, numeric ? Number(event.target.value) : event.target.value)} /></Field>
          })}</div>
          {group.switches && <div className="toolbar gap-4 pt-2">{Object.entries(group.switches).map(([field, label]) => <Label key={field} className="row"><Switch checked={!!draft[field]} disabled={field === 'auth' && draft.production} onCheckedChange={value => update(field, value)} />{label}</Label>)}</div>}
          {group.title === '服务与访问' && !!draft.httpsEnabled && <div className="space-y-3 border-t pt-3">
            <div className="row gap-1.5 text-xs font-medium text-muted-foreground">
              <span>HTTPS 证书配置</span>
              <HelpTip label="HTTPS 证书路径说明">支持绝对路径，或相对于数据目录 / config 目录的路径（如将 <code className="font-mono text-foreground">kikoeru.crt</code> 与 <code className="font-mono text-foreground">kikoeru.key</code> 放入 config 卷）；修改后重启服务生效。</HelpTip>
            </div>
            <div className="form-grid">
              <Field label="HTTPS 端口"><Input type="number" min={1} max={65535} value={String(draft.httpsPort ?? 8443)} onChange={event => update('httpsPort', Number(event.target.value))} /></Field>
              <Field label="证书路径 (PEM)"><Input value={String(draft.httpsCert ?? 'kikoeru.crt')} onChange={event => update('httpsCert', event.target.value)} /></Field>
              <Field label="私钥路径 (PEM)" className="sm:col-span-2"><Input value={String(draft.httpsPrivateKey ?? 'kikoeru.key')} onChange={event => update('httpsPrivateKey', event.target.value)} /></Field>
            </div>
          </div>}
        </Card>)}
      </div>
    </>}
    <div className="dialog-footer"><Button type="submit" disabled={save.isPending}>保存配置</Button></div>
    <Confirm title="解除标签屏蔽？" open={confirm} onClose={() => setConfirm(false)} pending={tags.isPending} confirm="确认更新" onConfirm={() => tags.mutate(true)}>将更新整个作品库中的标签名称。</Confirm>
  </form>
}
