import { lazy, Suspense, useEffect, useState } from 'react'
import { Navigate, Route, Routes, useLocation } from 'react-router-dom'
import { Toaster } from 'sonner'
import { ApiError, client, SessionContext, tokenKey, useApi, useSession } from '@/lib/api'
import { usePreference } from '@/lib/utils'
import { type Session, taxonomies, type Taxonomy } from '@/lib/types'
import { Failure, Loading } from '@/components/common'
import { Layout } from '@/components/Layout'
import { LoginPage } from '@/pages/LoginPage'
import { HomePage, BrowseTaxonomiesPage } from '@/pages/Library'

const WorkDetailPage = lazy(() => import('@/pages/WorkDetailPage'))
const FavouritesPage = lazy(() => import('@/pages/FavouritesPage'))
const PlaylistDetailPage = lazy(() => import('@/pages/PlaylistDetailPage'))
const TranslatePage = lazy(() => import('@/pages/TranslatePage'))
const AdminPage = lazy(() => import('@/pages/AdminPage'))

function AppRoutes() {
  const { admin } = useSession()
  const location = useLocation()
  useEffect(() => { window.scrollTo(0, 0) }, [location.pathname, location.search])
  return <Suspense fallback={<Loading />}>
    <Routes>
      {['/', '/works', '/search'].map(path => <Route key={path} path={path} element={<HomePage />} />)}
      {(Object.keys(taxonomies) as Taxonomy[]).flatMap(kind => [
        <Route key={kind} path={`/${kind}`} element={<BrowseTaxonomiesPage key={kind} kind={kind} />} />,
        <Route key={`${kind}/:id`} path={`/${kind}/:id`} element={<HomePage kind={kind} />} />,
      ])}
      <Route path="/work/:id" element={<WorkDetailPage key={location.pathname} />} />
      <Route path="/favourites/:tab?" element={<FavouritesPage />} />
      <Route path="/playlist/:id" element={<PlaylistDetailPage key={location.pathname} />} />
      <Route path="/translate" element={<TranslatePage />} />
      {admin && <Route path="/admin" element={<AdminPage />} />}
      <Route path="*" element={<Navigate to="/" replace />} />
    </Routes>
  </Suspense>
}

function AuthGate({ toggleTheme, dark }: { dark: boolean; toggleTheme: () => void }) {
  const location = useLocation()
  const [expired, setExpired] = useState(false)
  const session = useApi<Session>('/auth/me', !expired)
  function signOut() {
    localStorage.removeItem(tokenKey)
    setExpired(true)
    client.clear()
  }
  useEffect(() => {
    window.addEventListener('kikoeru:unauthorized', signOut)
    return () => window.removeEventListener('kikoeru:unauthorized', signOut)
  }, [])
  useEffect(() => {
    if (session.data?.auth === false) localStorage.removeItem(tokenKey)
  }, [session.data])
  if (expired || (session.error instanceof ApiError && session.error.status === 401) ||
    (session.data?.auth && !localStorage.getItem(tokenKey))) {
    if (location.pathname !== '/login') return <Navigate to="/login" state={{ from: location.pathname + location.search }} replace />
    return <LoginPage onLogin={() => { setExpired(false); void session.refetch() }} />
  }
  if (session.error) return <Failure error={session.error} retry={session.refetch} />
  if (!session.data) return <Loading />
  if (location.pathname === '/login') {
    const from = location.state?.from
    return <Navigate replace to={typeof from === 'string' && /^\/(?!\/)/.test(from) ? from : '/'} />
  }
  return <SessionContext.Provider value={session.data}>
    <Layout dark={dark} toggleTheme={toggleTheme} signOut={signOut}><AppRoutes /></Layout>
  </SessionContext.Provider>
}

export default function App() {
  const [theme, setTheme] = usePreference('kikoeru_theme', 'dark')
  const dark = theme !== 'light'
  useEffect(() => { document.documentElement.classList.toggle('dark', dark) }, [dark])
  return <>
    <AuthGate dark={dark} toggleTheme={() => setTheme(dark ? 'light' : 'dark')} />
    <Toaster theme={dark ? 'dark' : 'light'} position="top-center" closeButton />
  </>
}
