import { create } from 'zustand'
import { toast } from 'sonner'
import { api, client } from '@/lib/api'
import type { PlayHistoryState, Track, TreeNode, Work } from '@/lib/types'

export function audioTracks(nodes: TreeNode[], nsfw?: boolean): Track[] {
  return nodes.flatMap(node => node.children ? audioTracks(node.children, nsfw) : node.type === 'audio' && node.hash ? [{ ...node, hash: node.hash, ...(nsfw !== undefined && { nsfw }) }] : [])
}

interface PlayerState extends PlayHistoryState {
  playing: boolean
  revision: number
  play: (queue: Track[], index?: number, currentTime?: number) => void
  jump: (index: number) => void
  next: () => boolean
  prev: () => boolean
  setPlaying: (playing: boolean) => void
}

export const usePlayer = create<PlayerState>((set, get) => ({
  queue: [],
  index: 0,
  currentTime: 0,
  playing: false,
  revision: 0,

  play: (queue, index = 0, currentTime = 0) => {
    if (!queue[index]) { toast.info('没有可播放的音轨'); return }
    set({ queue, index, currentTime, playing: true, revision: get().revision + 1 })
  },

  jump: index => {
    const { queue } = get()
    if (queue[index]) get().play(queue, index, 0)
  },

  next: () => {
    const { queue, index } = get()
    if (index < queue.length - 1) {
      get().play(queue, index + 1, 0)
      return true
    }
    set({ playing: false })
    return false
  },

  prev: () => {
    const { queue, index } = get()
    if (index > 0) {
      get().play(queue, index - 1, 0)
      return true
    }
    return false
  },

  setPlaying: playing => set({ playing }),
}))

export async function playWork(work: Work, resume = false) {
  const before = usePlayer.getState()
  try {
    const path = `/tracks/${work.id}`
    const tree = await client.fetchQuery({ queryKey: [path], queryFn: () => api<TreeNode[]>(path) })
    if (usePlayer.getState().revision !== before.revision) return
    const tracks = audioTracks(tree, !!work.nsfw)
    const history = resume ? work.state : null
    const saved = history?.queue?.[history.index]
    if (history && saved) {
      const indexed = new Map(tracks.map(track => [track.hash, track]))
      const restoredQueue = history.queue.map(item => indexed.get(item.hash)).filter((track): track is Track => !!track)
      const index = restoredQueue.findIndex(track => track.hash === saved.hash)
      if (index !== -1) { before.play(restoredQueue, index, history.seconds ?? history.currentTime ?? 0); return }
      toast.info('上次播放的音轨已变更，从头开始播放')
    }
    const important = tree.find(node => node.important && node.children)
    const preferred = important ? audioTracks(important.children!, !!work.nsfw) : []
    before.play(preferred.length ? preferred : tracks)
  } catch (error) { toast.error((error as Error).message) }
}
