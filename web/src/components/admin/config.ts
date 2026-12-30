import { toast } from 'sonner'
import { api, refresh, useAction } from '@/lib/api'

export interface RootFolder {
  name: string; type: 'local' | 'openlist'; path?: string; url?: string; basePath?: string
  username?: string; password?: string; requestTimeoutMs?: number; rawUrlCacheTtlMs?: number
}
export interface Config {
  rootFolders: RootFolder[]; scanApiKey?: string; tagLanguage?: string; production?: boolean
  [key: string]: unknown
}

export function useSaveConfig(done: () => void) {
  return useAction(async (config: Partial<Config>) => {
    const result = await api<{ message: string }>('/config/admin', 'PUT', { config })
    await refresh('/config/admin', '/config/shared', '/tags/', '/scan/orphan-works')
    return result
  }, result => { toast.success(result.message || '配置已保存'); done() })
}
