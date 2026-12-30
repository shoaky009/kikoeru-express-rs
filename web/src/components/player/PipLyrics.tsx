import { useCallback, useEffect, useRef, useState } from 'react'
import { toast } from 'sonner'

interface DocumentPipApi {
  requestWindow: (options?: { width?: number; height?: number }) => Promise<Window>
  window: Window | null
}

type PipMode = 'closed' | 'doc-pip' | 'video-pip' | 'popup'

interface PipLyricsOptions {
  currentLine: string
  nextLine: string
  trackTitle: string
  playing: boolean
  fontSize: number
  onFontSizeChange: (next: number) => void
  onTogglePlay: () => void
  onRewind: () => void
  onForward: () => void
}

function getDocumentPip(): DocumentPipApi | undefined {
  return (window as unknown as { documentPictureInPicture?: DocumentPipApi }).documentPictureInPicture
}

function readIsDark() {
  return document.documentElement.classList.contains('dark')
}

function renderDocWindow(
  win: Window,
  data: { currentLine: string; nextLine: string; trackTitle: string; playing: boolean; fontSize: number; dark: boolean },
) {
  const doc = win.document
  doc.documentElement.dataset.theme = data.dark ? 'dark' : 'light'
  const curEl = doc.getElementById('k-cur')
  const nextEl = doc.getElementById('k-next')
  const titleEl = doc.getElementById('k-title')
  const playEl = doc.getElementById('k-play')
  if (curEl) {
    curEl.textContent = data.currentLine || '♪ 暂无当前字幕'
    curEl.style.fontSize = `${Math.max(13, Math.round(data.fontSize * 16))}px`
    curEl.style.opacity = data.currentLine ? '1' : '0.5'
  }
  if (nextEl) {
    nextEl.textContent = data.nextLine || ''
    nextEl.style.display = data.nextLine ? 'block' : 'none'
  }
  if (titleEl) titleEl.textContent = data.trackTitle || 'Kikoeru'
  if (playEl) {
    playEl.textContent = data.playing ? '❚❚' : '▶'
    playEl.setAttribute('aria-label', data.playing ? '暂停' : '播放')
  }
}

function mountDocWindow(
  win: Window,
  handlers: { onTogglePlay: () => void; onRewind: () => void; onForward: () => void; onSmaller: () => void; onLarger: () => void },
) {
  const doc = win.document
  doc.title = 'Kikoeru 字幕'
  doc.head.innerHTML = `<meta charset="utf-8"><style>
    :root{--bg:#fcfbf9;--fg:#242322;--muted:#706c67;--primary:#b74617;--border:#e5e2dd;--btn:#eeece9}
    :root[data-theme="dark"]{--bg:#151516;--fg:#f3f1ee;--muted:#a6a4a2;--primary:#ff996c;--border:#303033;--btn:#272729}
    *{box-sizing:border-box;margin:0;padding:0}
    html,body{height:100%;overflow:hidden;background:var(--bg);color:var(--fg);font-family:-apple-system,BlinkMacSystemFont,'Segoe UI','PingFang SC','Hiragino Sans GB','Microsoft YaHei',sans-serif;-webkit-font-smoothing:antialiased}
    body{display:flex;flex-direction:column;padding:10px 14px 12px;gap:8px;user-select:none}
    .bar{display:flex;align-items:center;gap:6px;min-height:24px}
    .title{flex:1;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;font-size:11.5px;color:var(--muted)}
    .acts{display:flex;align-items:center;gap:4px;flex-shrink:0}
    button{border:1px solid var(--border);background:var(--btn);color:var(--fg);border-radius:6px;height:24px;min-width:26px;padding:0 6px;font-size:11.5px;cursor:pointer;line-height:1}
    button:hover{border-color:var(--primary);color:var(--primary)}
    .body{flex:1;min-height:0;display:flex;flex-direction:column;align-items:center;justify-content:center;gap:5px;text-align:center;overflow-y:auto}
    #k-cur{font-weight:700;line-height:1.38;white-space:pre-line;word-break:break-word;color:var(--fg)}
    #k-next{font-size:12.5px;line-height:1.35;color:var(--muted);white-space:pre-line;word-break:break-word}
  </style>`
  doc.body.innerHTML = `
    <div class="bar">
      <span id="k-title" class="title"></span>
      <div class="acts">
        <button id="k-rew" title="后退">«</button>
        <button id="k-play" title="播放/暂停">▶</button>
        <button id="k-fwd" title="前进">»</button>
        <button id="k-dec" title="缩小字号">A-</button>
        <button id="k-inc" title="放大字号">A+</button>
      </div>
    </div>
    <div class="body">
      <div id="k-cur"></div>
      <div id="k-next"></div>
    </div>
  `
  doc.getElementById('k-play')?.addEventListener('click', () => handlers.onTogglePlay())
  doc.getElementById('k-rew')?.addEventListener('click', () => handlers.onRewind())
  doc.getElementById('k-fwd')?.addEventListener('click', () => handlers.onForward())
  doc.getElementById('k-dec')?.addEventListener('click', () => handlers.onSmaller())
  doc.getElementById('k-inc')?.addEventListener('click', () => handlers.onLarger())
}

function drawCanvasLyric(canvas: HTMLCanvasElement, text: string, dark: boolean) {
  const ctx = canvas.getContext('2d')
  if (!ctx) return
  const w = canvas.width
  const h = canvas.height
  ctx.clearRect(0, 0, w, h)
  ctx.fillStyle = dark ? '#1a1a1c' : '#fcfbf9'
  ctx.fillRect(0, 0, w, h)

  const display = (text || '♪ 暂无当前字幕').replace(/\r/g, '')
  const padX = Math.max(16, Math.round(w * 0.04))
  const padY = Math.max(10, Math.round(h * 0.12))
  const maxWidth = w - padX * 2
  const baseFont = Math.max(18, Math.min(48, Math.round(Math.sqrt((w * h) / 36) * 0.72)))

  ctx.font = `600 ${baseFont}px -apple-system, BlinkMacSystemFont, "Segoe UI", "PingFang SC", "Hiragino Sans GB", "Microsoft YaHei", sans-serif`
  ctx.textAlign = 'center'
  ctx.textBaseline = 'middle'
  ctx.fillStyle = text ? (dark ? '#ff996c' : '#b74617') : (dark ? '#888582' : '#8a8680')

  const maxLines = Math.max(1, Math.floor((h - padY * 2) / (baseFont * 1.28)))
  const wrapped: string[] = []
  for (const para of display.split('\n')) {
    let line = ''
    for (const ch of para) {
      const test = line + ch
      if (ctx.measureText(test).width > maxWidth && line) {
        wrapped.push(line)
        line = ch
        if (wrapped.length >= maxLines) break
      } else {
        line = test
      }
    }
    if (wrapped.length >= maxLines) break
    if (line) wrapped.push(line)
  }
  const shown = wrapped.slice(0, maxLines)
  const lineHeight = baseFont * 1.28
  const startY = h / 2 - ((shown.length - 1) * lineHeight) / 2
  shown.forEach((line, idx) => ctx.fillText(line, w / 2, startY + idx * lineHeight))
}

export function usePipLyrics(options: PipLyricsOptions) {
  const [mode, setMode] = useState<PipMode>('closed')
  const [dark, setDark] = useState(readIsDark)
  const winRef = useRef<Window | null>(null)
  const canvasRef = useRef<HTMLCanvasElement | null>(null)
  const videoRef = useRef<HTMLVideoElement | null>(null)
  const pipWinRef = useRef<PictureInPictureWindow | null>(null)
  const latestRef = useRef(options)
  latestRef.current = options

  // 跟随主页面深浅色切换
  useEffect(() => {
    const observer = new MutationObserver(() => setDark(readIsDark()))
    observer.observe(document.documentElement, { attributes: true, attributeFilter: ['class'] })
    return () => observer.disconnect()
  }, [])

  const close = useCallback(() => {
    if (winRef.current) {
      try { winRef.current.close() } catch { /* ignore */ }
      winRef.current = null
    }
    if (document.pictureInPictureElement && document.pictureInPictureElement === videoRef.current) {
      void document.exitPictureInPicture().catch(() => {})
    }
    if (videoRef.current) {
      const stream = videoRef.current.srcObject as MediaStream | null
      stream?.getTracks().forEach(track => track.stop())
      videoRef.current.srcObject = null
      videoRef.current.remove()
      videoRef.current = null
    }
    if (canvasRef.current) {
      canvasRef.current.remove()
      canvasRef.current = null
    }
    pipWinRef.current = null
    setMode('closed')
  }, [])

  const drawVideoFrame = useCallback((text: string, isDark: boolean) => {
    const canvas = canvasRef.current
    const video = videoRef.current
    if (!canvas || !video) return
    drawCanvasLyric(canvas, text, isDark)
    const stream = video.srcObject as MediaStream | null
    stream?.getVideoTracks().forEach(track => {
      const canvasTrack = track as MediaStreamTrack & { requestFrame?: () => void }
      canvasTrack.requestFrame?.()
    })
  }, [])

  const open = useCallback(async () => {
    if (mode !== 'closed') { close(); return }
    const cur = latestRef.current
    const handlers = {
      onTogglePlay: () => latestRef.current.onTogglePlay(),
      onRewind: () => latestRef.current.onRewind(),
      onForward: () => latestRef.current.onForward(),
      onSmaller: () => latestRef.current.onFontSizeChange(Math.max(0.85, +(latestRef.current.fontSize - 0.15).toFixed(2))),
      onLarger: () => latestRef.current.onFontSizeChange(Math.min(2.4, +(latestRef.current.fontSize + 0.15).toFixed(2))),
    }

    // 1. 优先：原生 Document Picture-in-Picture（HTTPS / localhost 下的 Chrome / Edge，置顶清晰无视频解码开销）
    const docPip = getDocumentPip()
    if (docPip?.requestWindow) {
      try {
        const pipWin = await docPip.requestWindow({ width: 520, height: 156 })
        winRef.current = pipWin
        mountDocWindow(pipWin, handlers)
        renderDocWindow(pipWin, { ...cur, dark: readIsDark() })
        pipWin.addEventListener('pagehide', () => {
          winRef.current = null
          setMode('closed')
        }, { once: true })
        setMode('doc-pip')
        return
      } catch { /* fall through to Video PiP */ }
    }

    // 2. 次选：Canvas → Video Picture-in-Picture（兼容局域网明文 HTTP NAS + Safari）
    const canVideoPip = typeof document !== 'undefined'
      && document.pictureInPictureEnabled
      && typeof HTMLCanvasElement !== 'undefined'
      && typeof HTMLCanvasElement.prototype.captureStream === 'function'
    if (canVideoPip) {
      try {
        const dpr = Math.min(2, window.devicePixelRatio || 1)
        const canvas = document.createElement('canvas')
        canvas.width = Math.round(560 * dpr)
        canvas.height = Math.round(112 * dpr)
        canvas.style.cssText = 'position:fixed;left:-9999px;top:-9999px;width:560px;height:112px;pointer-events:none;opacity:0'
        document.body.appendChild(canvas)

        const video = document.createElement('video')
        video.muted = true
        video.playsInline = true
        video.style.cssText = 'position:fixed;left:-9999px;top:-9999px;width:560px;height:112px;pointer-events:none;opacity:0'
        document.body.appendChild(video)

        canvasRef.current = canvas
        videoRef.current = video
        drawCanvasLyric(canvas, cur.currentLine, readIsDark())

        const stream = canvas.captureStream(2)
        video.srcObject = stream
        await video.play()
        const pipWindow = await video.requestPictureInPicture()
        pipWinRef.current = pipWindow

        const onResize = () => {
          if (!canvasRef.current || !pipWinRef.current) return
          const scale = Math.min(2, window.devicePixelRatio || 1)
          canvasRef.current.width = Math.max(240, Math.round(pipWinRef.current.width * scale))
          canvasRef.current.height = Math.max(64, Math.round(pipWinRef.current.height * scale))
          drawVideoFrame(latestRef.current.currentLine, readIsDark())
        }
        pipWindow.addEventListener('resize', onResize)
        video.addEventListener('leavepictureinpicture', () => {
          pipWindow.removeEventListener('resize', onResize)
          close()
        }, { once: true })
        setMode('video-pip')
        return
      } catch {
        close()
      }
    }

    // 3. 兜底：独立小窗 Popup（Firefox 等不支持画中画的桌面浏览器）
    const popup = window.open('', 'kikoeru_lyrics_window', 'popup=yes,width=540,height=168,resizable=yes')
    if (popup) {
      winRef.current = popup
      mountDocWindow(popup, handlers)
      renderDocWindow(popup, { ...cur, dark: readIsDark() })
      popup.addEventListener('beforeunload', () => {
        winRef.current = null
        setMode('closed')
      }, { once: true })
      setMode('popup')
      return
    }

    toast.info('当前浏览器不支持独立字幕窗口（或弹窗被拦截），请直接使用页面内悬浮字幕')
  }, [mode, close, drawVideoFrame])

  // 实时把最新字幕、播放状态、字号与主题同步到独立窗口
  useEffect(() => {
    if (mode === 'doc-pip' || mode === 'popup') {
      const win = winRef.current
      if (!win || win.closed) { setMode('closed'); return }
      renderDocWindow(win, {
        currentLine: options.currentLine,
        nextLine: options.nextLine,
        trackTitle: options.trackTitle,
        playing: options.playing,
        fontSize: options.fontSize,
        dark,
      })
    } else if (mode === 'video-pip') {
      drawVideoFrame(options.currentLine, dark)
    }
  }, [mode, options.currentLine, options.nextLine, options.trackTitle, options.playing, options.fontSize, dark, drawVideoFrame])

  // 主页面卸载或组件销毁时关闭独立窗口
  useEffect(() => {
    const onUnload = () => close()
    window.addEventListener('beforeunload', onUnload)
    return () => {
      window.removeEventListener('beforeunload', onUnload)
      close()
    }
  }, [close])

  return { open: mode !== 'closed', toggle: open, close }
}
