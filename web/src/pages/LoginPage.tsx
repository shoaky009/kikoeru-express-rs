import { useState } from 'react'
import { ArrowRight, Eye, EyeOff } from 'lucide-react'
import { api, tokenKey, useAction } from '@/lib/api'
import { Button, Card, Field, IconButton, Input } from '@/components/ui'

export function LoginPage({ onLogin }: { onLogin: () => void }) {
  const [visible, setVisible] = useState(false)
  const login = useAction((data: FormData) => api<{ token: string }>('/auth/me', 'POST', Object.fromEntries(data)), result => {
    localStorage.setItem(tokenKey, result.token)
    onLogin()
  })
  return <main className="grid min-h-dvh place-items-center bg-sidebar px-4">
    <Card className="w-full max-w-sm space-y-7 p-7 sm:p-9">
      <div className="row gap-3 text-xl font-semibold tracking-tight"><img src="/mark.svg" alt="" width={35} />Kikoeru</div>
      <h1>登录作品库</h1>
      <form className="space-y-5" onSubmit={event => { event.preventDefault(); login.mutate(new FormData(event.currentTarget)) }}>
        <Field label="用户名"><Input name="name" autoComplete="username" required autoFocus /></Field>
        <Field label="密码">
          <span className="relative"><Input name="password" className="pr-10" type={visible ? 'text' : 'password'} autoComplete="current-password" required />
            <IconButton className="absolute right-0 top-0" title={visible ? '隐藏密码' : '显示密码'} onClick={() => setVisible(!visible)}>{visible ? <EyeOff /> : <Eye />}</IconButton>
          </span>
        </Field>
        <Button type="submit" disabled={login.isPending} className="w-full" size="lg">{login.isPending ? '登录中…' : '登录'}<ArrowRight /></Button>
      </form>
    </Card>
  </main>
}
