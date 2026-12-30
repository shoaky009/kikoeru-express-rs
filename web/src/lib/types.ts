export interface User { name: string; group: string }
export interface Session { user: User; auth: boolean }
export interface Version {
  current: string; latest_stable: string; latest_release: string; update_available: boolean
  notifyUser: boolean; lockFileExists: boolean; lockReason: string
}
export interface LabelItem<Id = string | number> { id: Id; name: string }
export interface Taxon extends LabelItem { count: number }
export const taxonomies = { circles: '社团', vas: '声优', illustrators: '画师', tags: '标签' }
export type Taxonomy = keyof typeof taxonomies
export const progressLabels = {
  marked: '想听', listening: '在听', listened: '听过', replay: '重听', postponed: '搁置',
}
export type ListeningProgress = keyof typeof progressLabels
export interface Work {
  id: number
  title: string
  circle_id: number
  name: string
  circle: LabelItem<number>
  nsfw: boolean
  release: string
  dl_count: number
  price: number
  review_count: number
  rate_count: number
  rate_average_2dp: number
  rate_count_detail: { review_point: number; count: number; ratio: number }[]
  rank: { term: string; category: string; rank: number; rank_date: string }[] | null
  lyric_status: string
  original_work_id: number
  root_folder: string
  remote: boolean
  vas: LabelItem<string>[]
  illustrators: LabelItem<string>[]
  tags: LabelItem<number>[]
  relatedWorks: LabelItem<number>[]
  memo: { totalDuration: number }
  created_at?: string
  updated_at?: string
  userRating?: number | null
  review_text?: string | null
  progress?: ListeningProgress | null
  review_updated_at?: string | null
  state?: PlayHistoryState | null
  play_updated_at?: string | null
  playlistPosition?: number
  addedAt?: string
}
export interface Pagination { currentPage: number; pageSize: number; totalCount: number }
export interface WorksPage { works: Work[]; pagination: Pagination }
export interface TreeNode {
  type: 'folder' | 'audio' | 'text' | 'image' | 'other'
  title: string
  subtitle?: string
  hash?: string
  relPath?: string
  duration?: number
  workTitle?: string
  mediaStreamUrl?: string
  mediaDownloadUrl?: string
  children?: TreeNode[]
  important?: boolean
  size?: number
  untracked?: boolean
}
export type Track = TreeNode & { hash: string; nsfw?: boolean }
export interface PlayHistoryState { queue: Track[]; index: number; currentTime: number; seconds?: number }
export interface Playlist {
  id: number; name: string; description: string; workCount: number; containsWork?: boolean
  coverVersion?: string; coverType: 'custom' | 'work' | 'none'; coverWorkId?: number
}
