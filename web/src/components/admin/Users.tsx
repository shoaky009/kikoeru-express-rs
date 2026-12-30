import { useState } from 'react'
import { KeyRound, Trash2, UserPlus } from 'lucide-react'
import { toast } from 'sonner'
import { api, useAction, useApi, useSession } from '@/lib/api'
import type { User } from '@/lib/types'
import { Badge, Button, Card, Confirm, Field, IconButton, Input, Popup, Select } from '@/components/ui'
import { Failure, Loading } from '@/components/common'

const groups: Record<string, string> = { administrator: '管理员', admin: '管理员', user: '用户', guest: '访客' }

export function Users() {
  const { user } = useSession()
  const query = useApi<{ users: User[] }>('/credentials/users')
  const [edit, setEdit] = useState<User | 'new'>()
  const [remove, setRemove] = useState<User>()
  const [group, setGroup] = useState('user')
  const change = useAction(({ method, body }: { method: string; body: unknown }) => api('/credentials/user', method, body), () => {
    setEdit(undefined); setRemove(undefined); void query.refetch(); toast.success('用户信息已更新')
  })
  const creating = edit === 'new'
  return <Card>
    <div className="row justify-between"><h2>用户管理</h2><Button onClick={() => { setGroup('user'); setEdit('new') }}><UserPlus />新建用户</Button></div>
    {query.error ? <Failure error={query.error} retry={query.refetch} /> : !query.data ? <Loading /> : <div className="divide-y">
      {query.data.users.map(item => <div className="row gap-3 py-3" key={item.name}>
        <span className="grid size-9 shrink-0 place-items-center rounded-full bg-muted font-medium">{item.name[0].toUpperCase()}</span>
        <div className="toolbar mr-auto font-medium">{item.name}<Badge>{groups[item.group] || item.group}</Badge></div>
        <IconButton title="修改密码" onClick={() => setEdit(item)}><KeyRound /></IconButton>
        <IconButton title="删除用户" disabled={item.name === user.name || item.name === 'admin'} onClick={() => setRemove(item)}><Trash2 /></IconButton>
      </div>)}
    </div>}
    <Popup open={!!edit} onClose={() => setEdit(undefined)} title={creating ? '新建用户' : `修改 ${edit?.name} 的密码`}>
      <form className="space-y-4" onSubmit={event => {
        event.preventDefault()
        const data = new FormData(event.currentTarget)
        const password = data.get('password')
        if (creating) change.mutate({ method: 'POST', body: { name: data.get('name'), password, group } })
        else change.mutate({ method: 'PUT', body: { name: edit?.name, newPassword: password } })
      }}>
        {creating && <>
          <Field label="用户名"><Input name="name" autoComplete="off" required /></Field>
          <Field label="用户组"><Select label="用户组" value={group} onChange={setGroup} options={{ user: '用户', guest: '访客' }} /></Field>
        </>}
        <Field label="新密码"><Input type="password" autoComplete="new-password" name="password" required /></Field>
        <div className="dialog-footer"><Button disabled={change.isPending} type="submit">{creating ? '创建用户' : '保存密码'}</Button></div>
      </form>
    </Popup>
    <Confirm title="删除用户？" open={!!remove} onClose={() => setRemove(undefined)} pending={change.isPending} onConfirm={() => change.mutate({ method: 'DELETE', body: { users: [{ name: remove?.name }] } })}>
      将永久删除用户「{remove?.name}」，此操作不可撤销。
    </Confirm>
  </Card>
}
