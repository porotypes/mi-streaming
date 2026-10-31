import { useEffect, useState } from 'react'
import { Gamepad2, Maximize2, Minus, Moon, PanelsTopLeft, Sun, X } from 'lucide-react'
import type { ReactNode } from 'react'

declare global {
  interface Window {
    __MI_DESKTOP__?: boolean
    __MI_MAXIMIZED__?: boolean
    ipc?: { postMessage(message: string): void }
  }
}

const directions = ['n', 's', 'e', 'w', 'ne', 'nw', 'se', 'sw'] as const
const send = (message: string) => window.ipc?.postMessage(message)

export function Titlebar({ dark, toggleTheme, status }: { dark: boolean; toggleTheme(): void; status: ReactNode }) {
  const native = !!window.__MI_DESKTOP__
  const [maximized, setMaximized] = useState(!!window.__MI_MAXIMIZED__)
  useEffect(() => {
    const update = () => setMaximized(!!window.__MI_MAXIMIZED__)
    window.addEventListener('mi-window-state', update)
    return () => window.removeEventListener('mi-window-state', update)
  }, [])
  return <>
    <header className="titlebar" aria-label="窗口标题栏">
      <div className="titlebar-drag" onMouseDown={event => {
        if (!native || event.button !== 0) return
        event.preventDefault()
        send(event.detail === 2 ? 'maximize' : 'drag')
      }}>
        <span className="titlebar-logo"><Gamepad2 size={19} strokeWidth={1.8} /></span>
        <span className="titlebar-name">Mi Stream</span><span className="titlebar-caption">桌面串流</span>
      </div>
      <div className="titlebar-status">{status}</div>
      <button className="window-button theme-button" aria-label={dark ? '切换浅色模式' : '切换深色模式'} title={dark ? '切换浅色模式' : '切换深色模式'} onClick={toggleTheme}>{dark ? <Sun size={16} /> : <Moon size={16} />}</button>
      {native && <div className="window-controls">
        <button className="window-button" onClick={() => send('minimize')} aria-label="最小化" title="最小化"><Minus size={15} /></button>
        <button className="window-button" onClick={() => send('maximize')} aria-label={maximized ? '还原窗口' : '最大化'} title={maximized ? '还原窗口' : '最大化'}>{maximized ? <PanelsTopLeft size={14} /> : <Maximize2 size={14} />}</button>
        <button className="window-button window-close" onClick={() => send('close')} aria-label="关闭窗口" title="关闭窗口"><X size={17} /></button>
      </div>}
    </header>
    {native && !maximized && <div className="window-resizers" aria-hidden="true">{directions.map(direction => <div key={direction} className={`window-resize resize-${direction}`} onMouseDown={event => {
      if (event.button !== 0) return
      event.preventDefault()
      send(`resize:${direction}`)
    }} />)}</div>}
  </>
}
