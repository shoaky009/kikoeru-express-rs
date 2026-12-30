import { useLayoutEffect, useState, type ReactNode } from 'react'
import { Link, useLocation, useNavigate } from 'react-router-dom'
import { AudioLines, Captions, ChevronLeft, ChevronRight, Disc3, Heart, KeyRound, ListMusic, LogOut, Menu, Mic2, Moon, PanelLeft, PenTool, Settings2, Sun, Tags, UsersRound, type LucideIcon } from 'lucide-react'
import { toast } from 'sonner'
import { api, useAction, useApi, useSession } from '@/lib/api'
import { cn, usePreference } from '@/lib/utils'
import type { Version } from '@/lib/types'
import { Button, DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger, Field, IconButton, Input, Popup, Separator, Sheet, Tooltip } from './ui'
import { SearchBox } from './SearchBox'
import { Player } from './player/Player'

type NavItem = [string, string, LucideIcon]
const library: NavItem[] = [
  ['/', '作品库', Disc3], ['/circles', '社团', UsersRound], ['/vas', '声优', Mic2],
  ['/illustrators', '画师', PenTool], ['/tags', '标签', Tags],
]
const personal: NavItem[] = [
  ['/favourites', '我的收藏', Heart], ['/favourites/playlists', '播放列表', ListMusic], ['/translate', 'AI 字幕', Captions],
]
const adminLink: NavItem = ['/admin', '管理后台', Settings2]

function NavLink({ item, small, mobile, onClick }: { item: NavItem; small?: boolean; mobile?: boolean; onClick?: () => void }) {
  const [to, label, Icon] = item
  const { pathname } = useLocation()
  const active = to === '/' ? ['/', '/works', '/search'].includes(pathname) || pathname.startsWith('/work/')
    : to === '/favourites' ? pathname.startsWith(to) && pathname !== '/favourites/playlists'
    : pathname.startsWith(to) || (to.endsWith('playlists') && pathname.startsWith('/playlist/'))
  const link = <Link to={to} aria-current={active ? 'page' : undefined} onClick={onClick} aria-label={label} className={cn(
    'row h-10 gap-3 rounded-lg px-3 font-medium transition-colors', active ? 'bg-accent text-accent-foreground' : 'text-muted-foreground hover:bg-secondary hover:text-foreground',
    small && 'justify-center px-0', mobile && 'h-12 flex-1 flex-col justify-center gap-1 bg-transparent px-0 text-[11px]',
  )}><Icon size={mobile ? 20 : 18} />{!small && label}</Link>
  return small ? <Tooltip text={label}>{link}</Tooltip> : link
}

function Navigation({ small, close }: { small?: boolean; close?: () => void }) {
  const { admin } = useSession()
  const { data } = useApi<Version>('/version')
  return <nav className="flex min-h-0 flex-1 flex-col overflow-y-auto px-3 pb-4">
    {[library, personal].map((items, index) => <div key={index} className="space-y-1">
      {small ? <Separator className="my-3" /> : <div className="px-3 pb-1 pt-6 text-xs font-medium text-muted-foreground">{index ? '个人空间' : '浏览'}</div>}
      {items.map(item => <NavLink key={item[0]} item={item} small={small} onClick={close} />)}
    </div>)}
    <div className="mt-auto pt-8">
      {admin && <NavLink item={adminLink} small={small} onClick={close} />}
      {!small && data && <div className="row mt-3 border-t px-3 pt-4 text-xs text-muted-foreground" title={data.lockReason || data.latest_stable}>
        <AudioLines size={15} />Kikoeru {data.current}{data.update_available && <span className="text-primary">可更新</span>}
      </div>}
    </div>
  </nav>
}

function Account({ signOut }: { signOut: () => void }) {
  const { user, auth } = useSession()
  const [edit, setEdit] = useState(false)
  const change = useAction((newPassword: string) => api('/credentials/user', 'PUT', { name: user.name, newPassword }), () => {
    toast.success('密码已更新'); setEdit(false)
  })
  return <>
    <DropdownMenu>
      <DropdownMenuTrigger asChild><button className="grid size-8 shrink-0 place-items-center rounded-full border bg-secondary text-sm font-semibold" aria-label="用户菜单">{user.name.slice(0, 1).toUpperCase()}</button></DropdownMenuTrigger>
      <DropdownMenuContent>
        <div className="max-w-60 px-3 py-2 font-medium">{user.name}<div className="caption">{auth ? user.group : '免登录模式'}</div></div>
        <Separator />
        <DropdownMenuItem onSelect={() => setEdit(true)}><KeyRound />修改密码</DropdownMenuItem>
        {auth && <DropdownMenuItem onSelect={signOut}><LogOut />退出登录</DropdownMenuItem>}
      </DropdownMenuContent>
    </DropdownMenu>
    <Popup open={edit} onClose={() => setEdit(false)} title="修改密码">
      <form className="space-y-4" onSubmit={event => { event.preventDefault(); change.mutate(String(new FormData(event.currentTarget).get('password'))) }}>
        <Field label="新密码"><Input type="password" required name="password" autoComplete="new-password" /></Field>
        <Button type="submit" disabled={change.isPending}>保存密码</Button>
      </form>
    </Popup>
  </>
}

interface LayoutProps { children: ReactNode; dark: boolean; toggleTheme: () => void; signOut: () => void }
export function Layout({ children, dark, toggleTheme, signOut }: LayoutProps) {
  const [sidebarPref, setSidebarPref] = usePreference('kikoeru_sidebar', 'auto')
  const [padExpanded, setPadExpanded] = useState(false)
  const [drawer, setDrawer] = useState(false)
  const navigate = useNavigate()
  // Phone (<768px): 底部标签栏 + 抽屉
  // Pad (768px~1279px): 默认 72px 紧凑图标栏，点左上角可临时展开完整导航抽屉，不挤占内容区
  // Desktop (>=1280px): 默认 210px 完整侧栏，可记忆收起到 72px
  const desktopCompact = sidebarPref === 'yes'
  useLayoutEffect(() => {
    document.documentElement.classList.toggle('sidebar-compact', desktopCompact)
    return () => document.documentElement.classList.remove('sidebar-compact')
  }, [desktopCompact])
  function handleSidebarToggle() {
    if (window.innerWidth < 1280) setPadExpanded(open => !open)
    else setSidebarPref(desktopCompact ? 'no' : 'yes')
  }
  return <div className="min-h-dvh pb-[calc(var(--player-h)+var(--mobile-nav-h))] transition-[padding-left] duration-200 md:pl-(--sidebar-w)">
    <aside className="fixed inset-y-0 left-0 z-30 hidden w-(--sidebar-w) flex-col border-r bg-sidebar transition-[width] duration-200 md:flex">
      <Link to="/" className={cn('row h-16 shrink-0 justify-center gap-2.5 text-xl font-semibold tracking-tight', !desktopCompact && 'xl:justify-start xl:px-5')} aria-label="Kikoeru 首页">
        <img src="/mark.svg" width={32} alt="" />
        {!desktopCompact && <span className="hidden xl:inline">Kikoeru</span>}
      </Link>
      <div className={cn('flex min-h-0 flex-1 flex-col', !desktopCompact && 'xl:hidden')}>
        <Navigation small />
      </div>
      {!desktopCompact && <div className="hidden min-h-0 flex-1 flex-col xl:flex">
        <Navigation small={false} />
      </div>}
    </aside>
    <header className="row sticky top-0 z-30 h-14 border-b bg-background/95 px-3 backdrop-blur-md md:h-16 md:gap-4 md:px-5 lg:px-6 xl:px-8">
      <div className="hidden items-center md:flex">
        <IconButton title="展开或收起侧栏" onClick={handleSidebarToggle}><PanelLeft className="size-[18px]" /></IconButton>
        <Separator orientation="vertical" className="mx-3 hidden h-4 lg:block" />
        <IconButton className="hidden lg:inline-flex" title="后退" onClick={() => navigate(-1)}><ChevronLeft className="size-5" /></IconButton>
        <IconButton className="hidden lg:inline-flex" title="前进" onClick={() => navigate(1)}><ChevronRight className="size-5" /></IconButton>
      </div>
      <Link to="/" className="shrink-0 md:hidden"><img src="/mark.svg" width={30} alt="Kikoeru" /></Link>
      <SearchBox />
      <IconButton className="ml-auto" title={dark ? '切换到浅色' : '切换到深色'} onClick={toggleTheme}>{dark ? <Sun className="size-[19px]" /> : <Moon className="size-[19px]" />}</IconButton>
      <Account signOut={signOut} />
    </header>
    <main className="mx-auto max-w-[1780px] space-y-5 px-3.5 py-4 pb-[calc(1rem+var(--card-float-pad))] sm:px-5 sm:py-5 md:px-6 lg:px-8 lg:py-7 lg:pb-[calc(1.75rem+var(--card-float-pad))]">{children}</main>
    <Player />
    <nav className="fixed inset-x-0 bottom-0 z-30 flex h-(--mobile-nav-h) border-t bg-sidebar px-2 pt-1 pb-[env(safe-area-inset-bottom)] md:hidden">
      {[library[0], personal[0], personal[1], personal[2]].map(item => <NavLink mobile key={item[0]} item={item} />)}
      <button className="flex h-12 flex-1 flex-col items-center justify-center gap-1 text-[11px] text-muted-foreground" onClick={() => setDrawer(true)}><Menu size={20} />更多</button>
    </nav>
    <Sheet title="导航菜单" className="left-0 right-auto w-64 bg-sidebar" open={drawer || padExpanded} onClose={() => { setDrawer(false); setPadExpanded(false) }}><Navigation close={() => { setDrawer(false); setPadExpanded(false) }} /></Sheet>
  </div>
}
