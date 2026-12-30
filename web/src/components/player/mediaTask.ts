import { mediaUrl, request } from '@/lib/api'

export interface Waveform {
  durationSec: number; sampleRate: number; bucketSizeSamples: number; channels: number
  flags: number; peaks: Float32Array; rms: Float32Array; posPeaks: Float32Array; negPeaks: Float32Array
}

export function decodeWaveform(buffer: ArrayBuffer): Waveform {
  const header = new DataView(buffer)
  if (buffer.byteLength < 40 || header.getUint32(0) !== 0x4b574156 || header.getUint8(4) !== 4 || header.getUint8(6) !== 8) {
    throw new Error('不支持的 KWAV 格式')
  }
  const buckets = header.getUint32(24, true)
  const floor = header.getFloat32(28, true)
  const ceiling = header.getFloat32(32, true)
  const flags = header.getUint8(5)
  const channels = Math.max(1, header.getUint8(7))
  const blockSize = channels * buckets
  if (!buckets || buffer.byteLength < 40 + blockSize || !(ceiling > floor)) throw new Error('波形数据不完整')
  let offset = 40
  function decode() {
    const bytes = new Uint8Array(buffer, offset, blockSize)
    offset += blockSize
    const levels = new Float32Array(buckets)
    for (let bucket = 0; bucket < buckets; bucket++) {
      let maximum = bytes[bucket]
      for (let channel = 1; channel < channels; channel++) maximum = Math.max(maximum, bytes[channel * buckets + bucket])
      levels[bucket] = floor + (maximum / 255) * (ceiling - floor)
    }
    return levels
  }
  const peaks = decode()
  const rms = flags & 2 || flags === 0 ? decode() : peaks
  const signed = (flags & 4) !== 0 || flags === 0
  return {
    flags, channels, durationSec: header.getFloat64(8, true),
    sampleRate: header.getUint32(16, true), bucketSizeSamples: header.getUint32(20, true),
    peaks, rms, posPeaks: signed ? decode() : peaks, negPeaks: signed ? decode() : peaks,
  }
}

export async function mediaTask(task: 'waveform' | 'loudnorm', hash: string, signal: AbortSignal, progress: (value: string) => void) {
  const base = `/media/task/${task}`
  const start = await request(`${base}/start/${hash}`, 'POST', undefined, { signal })
  const started = await start.json().catch(() => ({}))
  const deadline = Date.now() + 15 * 60 * 1000
  let source: EventSource | undefined
  let wake: (() => void) | undefined
  let failed = false
  const notify = (event: MessageEvent) => {
    let data
    try { data = JSON.parse(event.data) } catch { return }
    const state = data.status ?? data.type ?? data.state
    if (typeof data.percent === 'number') progress(`${data.percent}%`)
    if (typeof data.progress === 'number') progress(`${Math.round(data.progress <= 1 ? data.progress * 100 : data.progress)}%`)
    if (['error', 'failed'].includes(state)) failed = true
    if (failed || ['success', 'done', 'completed', 'finished', 'ready'].includes(state)) wake?.()
  }
  const stop = () => { source?.close(); wake?.() }
  signal.addEventListener('abort', stop, { once: true })
  try {
    while (!signal.aborted && !failed && Date.now() < deadline) {
      const result = await request(`${base}/result/${hash}${task === 'waveform' ? '?resolution=0.2' : ''}`, 'GET', undefined, { signal })
      if (result.status !== 202) return result
      const pending = await result.json().catch(() => ({}))
      if (signal.aborted) break
      if (!source && typeof EventSource !== 'undefined') {
        source = new EventSource(mediaUrl(pending.notifyUrl || started.notifyUrl || `${base}/stream_notify/${hash}`))
        source.onmessage = notify
        source.onerror = () => source?.close()
      }
      await new Promise<void>(resolve => {
        const timer = setTimeout(resolve, 4000)
        wake = () => { clearTimeout(timer); resolve() }
      })
    }
    throw new Error('音频分析已中止')
  } finally {
    stop(); signal.removeEventListener('abort', stop)
  }
}

export async function loadWaveform(hash: string, signal: AbortSignal, progress: (value: string) => void) {
  const response = await mediaTask('waveform', hash, signal, progress)
  return decodeWaveform(await response.arrayBuffer())
}
