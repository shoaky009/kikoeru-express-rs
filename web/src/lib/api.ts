import { QueryClient, useMutation, useQuery } from '@tanstack/react-query'
import { createContext, useContext } from 'react'
import { toast } from 'sonner'
import type { Session } from './types'

export const client = new QueryClient({ defaultOptions: { queries: {
  staleTime: 30_000, retry: false, refetchOnWindowFocus: false,
} } })
export const SessionContext = createContext<Session>(null!)
export function useSession() {
  const session = useContext(SessionContext)
  return { ...session, admin: session.user.name === 'admin' || ['admin', 'administrator'].includes(session.user.group) }
}

export const tokenKey = 'kikoeru_token'
export class ApiError extends Error {
  constructor(message: string, public status: number) { super(message) }
}
type Params = Record<string, string | number | boolean | undefined | null>
export function withParams(path: string, params: Params) {
  const query = new URLSearchParams()
  for (const [key, value] of Object.entries(params)) {
    if (value != null) query.set(key, String(value))
  }
  return query.size ? `${path}${path.includes('?') ? '&' : '?'}${query}` : path
}

function apiUrl(path: string) {
  return new URL(path.startsWith('/api/') || /^https?:\/\//i.test(path) ? path : `/api${path}`, location.origin)
}

export function mediaUrl(path: string, params: Params = {}) {
  return resourceUrl(apiUrl(withParams(path, params)))
}

export function resourceUrl(path: string | URL) {
  const url = new URL(path, location.origin)
  if (!['http:', 'https:'].includes(url.protocol)) return ''
  if (url.origin !== location.origin) return url.href
  const token = localStorage.getItem(tokenKey)
  if (token) url.searchParams.set('token', token)
  return url.pathname.startsWith('//') ? url.href : url.pathname + url.search + url.hash
}

export async function request(path: string, method = 'GET', body?: unknown, options: RequestInit = {}) {
  const url = apiUrl(path)
  const token = localStorage.getItem(tokenKey)
  const headers = new Headers(options.headers)
  if (token && url.origin === location.origin) headers.set('Authorization', `Bearer ${token}`)
  if (body !== undefined && !(body instanceof FormData)) headers.set('Content-Type', 'application/json')
  const response = await fetch(url, {
    ...options, method, headers, body: body instanceof FormData ? body : JSON.stringify(body),
  })
  if (!response.ok) {
    if (response.status === 401 && token && token === localStorage.getItem(tokenKey) && path !== '/auth/me') {
      window.dispatchEvent(new Event('kikoeru:unauthorized'))
    }
    const detail = await response.json().catch(() => null)
    const message = detail?.message || detail?.error || detail?.errors?.[0]?.msg
    throw new ApiError(typeof message === 'string' ? message : `请求失败 (${response.status})`, response.status)
  }
  return response
}

export async function api<Result = void>(path: string, method = 'GET', body?: unknown, options?: RequestInit): Promise<Result> {
  const response = await request(path, method, body, options)
  const text = await response.text()
  if (!text) return undefined as Result
  if (text.startsWith('<')) throw new Error('服务器未返回 API 数据，请检查服务地址')
  return JSON.parse(text)
}

export function useApi<Result>(path: string, enabled = true, refetchInterval?: number) {
  return useQuery({
    queryKey: [path], queryFn: ({ signal }) => api<Result>(path, 'GET', undefined, { signal }),
    enabled, refetchInterval,
  })
}

export function refresh(...prefixes: string[]) {
  return client.invalidateQueries({ predicate: query => prefixes.some(prefix => String(query.queryKey[0]).startsWith(prefix)) })
}
export function refreshWorks() {
  return refresh('/work', '/search', '/circles/', '/tags/', '/vas/', '/illustrators/', '/review', '/histroy', '/playlists')
}

export function useAction<Input = void, Result = void>(
  action: (input: Input) => Promise<Result>, onSuccess?: (result: Result, input: Input) => void,
) {
  return useMutation({ mutationFn: action, onSuccess, onError: (error) => { toast.error(error.message) } })
}
