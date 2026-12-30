import { useSearchParams } from 'react-router-dom'
import { useApi } from '@/lib/api'
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui'
import { Failure, Loading, PageHeading } from '@/components/common'
import { Scanner } from '@/components/admin/Scanner'
import { Libraries } from '@/components/admin/Libraries'
import { Users } from '@/components/admin/Users'
import { Syncer } from '@/components/admin/Syncer'
import { Settings } from '@/components/admin/Settings'
import type { Config } from '@/components/admin/config'

const tabs = { scanner: '扫描控制台', libraries: '媒体库', syncer: '同步器', users: '用户管理', settings: '系统设置' }
export default function AdminPage() {
  const [params, setParams] = useSearchParams()
  const tab = params.get('tab') || 'scanner'
  const query = useApi<{ config: Config }>('/config/admin')
  const roots = query.data?.config.rootFolders ?? []
  return <>
    <PageHeading title="管理后台" />
    <Tabs value={Object.hasOwn(tabs, tab) ? tab : 'scanner'} onValueChange={value => setParams({ tab: value })}>
      <TabsList>{Object.entries(tabs).map(([value, label]) => <TabsTrigger value={value} key={value}>{label}</TabsTrigger>)}</TabsList>
      {tab === 'users' ? <TabsContent value="users"><Users /></TabsContent> : query.error ? <Failure error={query.error} retry={query.refetch} /> : !query.data ? <Loading /> : <>
        <TabsContent value="scanner"><Scanner roots={roots} /></TabsContent>
        <TabsContent value="libraries"><Libraries roots={roots} /></TabsContent>
        <TabsContent value="syncer"><Syncer roots={roots} /></TabsContent>
        <TabsContent value="settings"><Settings key={query.dataUpdatedAt} config={query.data.config} /></TabsContent>
      </>}
    </Tabs>
  </>
}
