import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react'
import {
  Activity, ArrowDownToLine, ArrowRight, AudioLines, Check, CheckCircle2,
  ChevronRight, Cpu, LayoutDashboard, LoaderCircle, Monitor,
  Network, Play, RefreshCw, Save, Settings2, ShieldCheck, Square,
  Tv, X, XCircle,
} from 'lucide-react'
import {
  Badge, Button, Card, CardContent, CardHeader, CardTitle, Input, Label,
  Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Switch,
} from './components/ui'
import { defaultSettings, editSettings, normalizeSettings, parseAdbPort, readToken, requestStatus, validIPv4, type CaptureDisplay, type Settings, type SettingsForm, type Status } from './api'
import { cn } from './lib/utils'
import { Titlebar } from './components/titlebar'
import { PcAddressSuggestion } from './components/pc-address-suggestion'

type Action = 'connect' | 'install' | 'start' | 'stop' | 'settings'
type View = 'overview' | 'settings' | 'diagnostics'
type Notice = { kind: 'success' | 'error'; text: string }
const views: { id: View; label: string; icon: typeof Activity }[] = [
  { id: 'overview', label: '串流概览', icon: LayoutDashboard },
  { id: 'settings', label: '串流设置', icon: Settings2 },
  { id: 'diagnostics', label: '连接诊断', icon: Activity },
]
const corners: { value: Settings['statsCorner']; label: string }[] = [
  { value: 'top-left', label: '左上角' }, { value: 'top-right', label: '右上角' },
  { value: 'bottom-left', label: '左下角' }, { value: 'bottom-right', label: '右下角' },
]
const actionLabels: Record<Action, string> = {
  connect: '正在连接电视…', install: '正在安装电视端…', start: '正在启动串流…',
  stop: '正在停止串流…', settings: '正在保存设置…',
}
function errorMessage(error: unknown) {
  return error instanceof Error ? error.message : '操作未完成，请重试。'
}
function savedTheme() {
  try { return localStorage.getItem('mi-stream-theme') === 'dark' } catch { return false }
}

function CaptureDisplaySummary({ source, mapped }: { source: CaptureDisplay; mapped: boolean }) {
  if (source.state === 'unsupported') return null
  const output = `适配器 ${source.adapter} / 输出 ${source.monitor}`
  return <Card className="capture-display">
    <Monitor size={18} aria-hidden="true" />
    <div>
      <h3>{source.state === 'test_pattern' ? '测试画面' : '配置的显示输出'}</h3>
      {source.state === 'test_pattern' ? <p>使用合成画面，不采集桌面，也不调整显示器刷新率。</p>
        : <>
          <p>
            {output}{source.state === 'active' && <> · <span className="display-device">{source.device}</span></>}
            {source.state === 'active' && source.mode && <> · {source.mode.width} × {source.mode.height}{source.mode.hz && ` · ${source.mode.hz} Hz`}</>}
            {source.state === 'active' && !source.mode && ' · 读不到当前显示模式'}
            {source.state === 'not_attached' && ' · 未找到已连接到桌面的输出'}
            {source.state === 'unavailable' && ' · 暂时无法读取 Windows 显示输出'}
          </p>
          {source.state === 'active' && <p>
            {!mapped && '这是 Windows 的输出信息，不代表编码后端已确认采集该屏。'}
            开播时可能临时调整此屏刷新率，正常停止后恢复。
          </p>}
        </>}
    </div>
  </Card>
}

export default function App() {
  const [token] = useState(readToken)
  const [status, setStatus] = useState<Status | null>(null)
  const [form, setForm] = useState<SettingsForm>(() => editSettings(defaultSettings))
  const [action, setAction] = useState<Action | null>(null)
  const [notice, setNotice] = useState<Notice | null>(null)
  const [pollError, setPollError] = useState<string | null>(null)
  const [initialLoading, setInitialLoading] = useState(true)
  const [view, setView] = useState<View>('overview')
  const [addressToFocus, setAddressToFocus] = useState<'tv-ip' | 'pc-ip' | 'adb-port' | null>(null)
  const [dark, setDark] = useState(savedTheme)
  const dirtyRef = useRef(false)
  const mounted = useRef(true)
  const sequence = useRef(0)
  const actionRef = useRef(false)

  useEffect(() => {
    if (notice?.kind !== 'success') return
    const timer = setTimeout(() => setNotice(null), 4000)
    return () => clearTimeout(timer)
  }, [notice])

  useEffect(() => {
    document.documentElement.classList.toggle('dark', dark)
    try { localStorage.setItem('mi-stream-theme', dark ? 'dark' : 'light') } catch { /* Optional preference. */ }
  }, [dark])

  const applyStatus = useCallback((next: Status) => {
    if (!mounted.current) return
    setStatus(next)
    setPollError(null)
    if (!dirtyRef.current) setForm(editSettings(next.settings))
    setInitialLoading(false)
  }, [])

  useEffect(() => {
    mounted.current = true
    let timer: ReturnType<typeof setTimeout>
    let cancelled = false
    async function tick() {
      if (!token) {
        setPollError('连接凭据缺失，请重新打开 Mi Stream。')
        setInitialLoading(false)
        return
      }
      if (!actionRef.current) {
        const request = ++sequence.current
        try {
          const next = await requestStatus(token)
          if (!cancelled && request === sequence.current) applyStatus(next)
        } catch (error) {
          if (!cancelled && request === sequence.current) {
            setPollError(errorMessage(error))
            setInitialLoading(false)
          }
        }
      }
      if (!cancelled) timer = setTimeout(tick, 2000)
    }
    void tick()
    return () => { cancelled = true; mounted.current = false; clearTimeout(timer) }
  }, [token, applyStatus])

  useEffect(() => {
    if (view !== 'settings' || !addressToFocus) return
    document.getElementById(addressToFocus)?.focus()
    setAddressToFocus(null)
  }, [view, addressToFocus])

  const adbPort = parseAdbPort(form.adb_port)
  const parsedForm: Settings = { ...form, adb_port: adbPort }
  const dirty = !!status && JSON.stringify(normalizeSettings(parsedForm)) !== JSON.stringify(normalizeSettings(status.settings))
  const tvValid = validIPv4(form.tv_ip)
  const pcValid = validIPv4(form.pc_ip)
  const portValid = Number.isInteger(form.port) && form.port >= 1024 && form.port <= 65535
  const valid = tvValid && pcValid && portValid && !!adbPort
  const busy = !!status?.busy || action !== null
  const unavailable = !token || !status || !!pollError || initialLoading
  const adbReady = !!status?.adb_available
  const apkReady = !!status?.apk_available
  const state = status?.device?.state?.toLowerCase() || ''
  const authorized = ['device', 'online', 'connected'].includes(state)
  const unauthorized = state.includes('unauthor') || /unauthorized|未授权|授权/i.test(status?.error || '')
  const streaming = !!status?.streaming
  const deviceName = status?.device?.model?.replace(/_/g, ' ') || 'Android TV'
  const display = status?.settings || form
  const encoderName = status?.encoder || (initialLoading ? '正在检测' : '自动检测')
  const statusText = streaming ? '串流中' : busy ? '正在处理' : authorized ? '已连接' : unauthorized ? '等待授权' : '未连接'
  const error = pollError || (notice?.kind === 'error' ? notice.text : null) || status?.error || status?.encoder_error

  function openAddress(id: 'tv-ip' | 'pc-ip' | 'adb-port') {
    setView('settings')
    setAddressToFocus(id)
  }
  const blockers: { text: string; label?: string; resolve?: () => void }[] = []
  if (!initialLoading && unavailable) {
    blockers.push({ text: '电脑端服务未连接。请确认 Mi Stream 正在运行，必要时重新打开。', label: '查看连接诊断', resolve: () => setView('diagnostics') })
  } else if (!initialLoading && status) {
    if (!tvValid) blockers.push({ text: '请填写电视的局域网 IPv4 地址。可在电视的网络设置中查看。', label: '填写电视地址', resolve: () => openAddress('tv-ip') })
    if (!pcValid) blockers.push({ text: '请填写与电视同一局域网的电脑 IPv4 地址。', label: '填写电脑地址', resolve: () => openAddress('pc-ip') })
    if (!adbPort) blockers.push({ text: '电视 ADB 连接端口无效。', label: '填写 ADB 连接端口', resolve: () => openAddress('adb-port') })
    if (!portValid) blockers.push({ text: '串流端口无效。请用 --port 1024–65535 范围内的端口重新启动电脑端。' })
    if (!adbReady || !apkReady) blockers.push({ text: `缺少${!adbReady && !apkReady ? ' ADB 工具和电视端安装包' : !adbReady ? ' ADB 工具' : '电视端安装包'}。请完整解压发布包后重新打开。`, label: '查看安装组件', resolve: () => setView('diagnostics') })
    if (status.encoder_error) blockers.push({ text: '硬件编码器未就绪。请在诊断中查看具体错误。', label: '查看编码器诊断', resolve: () => setView('diagnostics') })
  }

  function change<K extends keyof SettingsForm>(key: K, value: SettingsForm[K]) {
    dirtyRef.current = true
    setForm(previous => ({ ...previous, [key]: value }))
    setNotice(null)
  }
  async function perform(nextAction: Action) {
    if (actionRef.current || busy || unavailable) return
    if (!valid && nextAction !== 'stop') {
      setNotice({ kind: 'error', text: '请检查电脑、电视 IPv4 地址和电视 ADB 连接端口。' })
      setView('settings')
      return
    }
    actionRef.current = true
    ++sequence.current
    setAction(nextAction)
    setNotice(null)
    try {
      if ((dirty || nextAction === 'settings') && nextAction !== 'stop') {
        const settings = { ...parsedForm, tv_ip: form.tv_ip.trim(), pc_ip: form.pc_ip.trim() }
        const saved = await requestStatus(token, '/api/settings', settings)
        dirtyRef.current = false
        ++sequence.current
        applyStatus(saved)
      }
      if (nextAction !== 'settings') {
        const next = await requestStatus(token, `/api/${nextAction}`, {})
        ++sequence.current
        applyStatus(next)
      }
      const messages: Record<Action, string> = {
        settings: '设置已保存。', connect: '连接状态已更新。', install: '电视端安装完成。',
        start: '启动指令已发送。', stop: '停止指令已发送。',
      }
      if (mounted.current) setNotice({ kind: 'success', text: messages[nextAction] })
    } catch (error) {
      if (mounted.current) setNotice({ kind: 'error', text: errorMessage(error) })
    } finally {
      if (mounted.current) setAction(null)
      actionRef.current = false
    }
  }

  const connectButton = <Button variant="outline" disabled={busy || unavailable || !adbReady || !valid || streaming && dirty} onClick={() => void perform('connect')}>
    {action === 'connect' ? <LoaderCircle className="animate-spin" /> : <RefreshCw />}检测连接
  </Button>
  const installButton = <Button variant="outline" disabled={busy || unavailable || !adbReady || !apkReady || !valid || streaming} onClick={() => void perform('install')}>
    {action === 'install' ? <LoaderCircle className="animate-spin" /> : <ArrowDownToLine />}{action === 'install' ? '正在安装' : '安装电视端'}
  </Button>

  return <div className="app-frame">
    <Titlebar dark={dark} toggleTheme={() => setDark(!dark)} status={<Badge variant="outline" className="host-badge">{initialLoading ? <LoaderCircle className="animate-spin" /> : pollError ? <XCircle /> : <CheckCircle2 />}{initialLoading ? '正在连接' : pollError ? '主机离线' : '主机就绪'}</Badge>} />
    <div className="app-shell">
    <aside className="sidebar">
      <nav className="nav-list" aria-label="主导航">
        {views.map(item => <button key={item.id} className={cn('nav-item', view === item.id && 'active')} aria-label={item.label} aria-current={view === item.id ? 'page' : undefined} onClick={() => setView(item.id)}><item.icon size={18} /><span>{item.label}</span>{item.id === 'settings' && dirty && <span className="unsaved-dot" aria-label="有未保存的更改" />}</button>)}
      </nav>
      <div className="sidebar-footer"><Monitor size={17} /><span>Windows</span><span className="version">v{status?.version || '0.1.0'}</span></div>
    </aside>
    <div className="workspace">
      <main className="main-content">
        <div className="page-heading"><h1>{views.find(item => item.id === view)?.label}</h1>{view === 'settings' && dirty && <Badge variant="secondary">未保存</Badge>}{view === 'diagnostics' && connectButton}</div>
        {(error || notice) && <div role={error ? 'alert' : 'status'} className={cn('notice', error && 'notice-error')}>
          {error ? <XCircle size={18} /> : <CheckCircle2 size={18} />}<span>{error || notice?.text}</span>
          {notice && !error && <Button variant="ghost" size="icon-sm" onClick={() => setNotice(null)} aria-label="关闭提示"><X /></Button>}
        </div>}
        {unauthorized && <div className="notice" role="status"><ShieldCheck size={19} /><span>请在电视上允许本电脑的调试连接，然后点击「检测连接」。</span></div>}
        {view !== 'overview' && status && (!adbReady || !apkReady) && <div className="notice" role="alert"><XCircle size={19} /><span>{!adbReady && '缺少 ADB 工具。'}{!apkReady && '缺少电视端安装包。'}请完整解压发布包后重新打开。</span></div>}

        {view === 'overview' && <>
          <Card className={cn('session-card', streaming && 'is-streaming')}><CardContent className="session-content">
            <div className="session-summary"><div className="session-icon"><Tv size={30} strokeWidth={1.5} /></div><div><div className="session-title"><h2>{deviceName}</h2><Badge variant="outline">{streaming && <Activity size={13} />}{statusText}</Badge></div><span className="device-address">{display.tv_ip || '尚未设置电视地址'}</span></div></div>
            <div className="session-actions">{streaming
              ? <Button size="lg" disabled={busy || unavailable} onClick={() => void perform('stop')}>{action === 'stop' ? <LoaderCircle className="animate-spin" /> : <Square />}停止串流</Button>
              : <Button size="lg" aria-describedby={blockers.length ? 'readiness-title' : undefined} disabled={busy || unavailable || blockers.length > 0} onClick={() => void perform('start')}>{action === 'start' ? <LoaderCircle className="animate-spin" /> : <Play />}{action === 'start' ? '正在启动' : dirty ? '保存并开始串流' : '开始串流'}</Button>}
            </div>
          </CardContent></Card>
          {!streaming && blockers.length > 0 && <Card className="readiness-card">
            <CardHeader><CardTitle><h2 id="readiness-title">开始前还需要完成</h2></CardTitle></CardHeader>
            <CardContent><ul className="readiness-list">
              {blockers.map(item => <li key={item.text}><span>{item.text}</span>{item.resolve && <Button variant="outline" size="sm" onClick={item.resolve} disabled={busy}>{item.label}<ArrowRight /></Button>}</li>)}
            </ul></CardContent>
          </Card>}
          <section className="preset-section" aria-label="串流目标预设">
            <div className="section-heading"><h2>串流预设</h2><Button variant="ghost" size="sm" onClick={() => setView('settings')}>调整<ChevronRight /></Button></div>
            <div className="metric-grid"><Metric label="目标分辨率" value={display.height === 1440 ? '2K' : '1080p'} /><Metric label="目标帧率" value={String(display.fps)} unit="FPS" /><Metric label="目标码率" value={String(display.bitrate_mbps)} unit="Mbps" /><Metric label="视频编码" value="HEVC" /></div>
          </section>
          {!unavailable && status?.capture_display && <CaptureDisplaySummary source={status.capture_display} mapped={status.encoder_id === 'nvenc'} />}
          <Card className="devices-card"><CardHeader className="section-card-header"><CardTitle><h2>连接设备</h2></CardTitle><Button variant="ghost" size="sm" onClick={() => setView('settings')}>编辑<ChevronRight /></Button></CardHeader><CardContent className="device-list">
            <DeviceRow icon={<Monitor />} title="这台电脑" detail={display.pc_ip || '尚未设置'} trailing={<Badge variant="secondary">{unavailable ? '离线' : '在线'}</Badge>} />
            <DeviceRow icon={<Tv />} title={deviceName} detail={display.tv_ip || '尚未设置'} trailing={connectButton} />
          </CardContent></Card>
          {!streaming && <Card>
            <CardHeader><CardTitle><h2>也可以用电视遥控器开播</h2></CardTitle></CardHeader>
            <CardContent><p className="setting-description">{unavailable
              ? '先让电脑端服务上线。电视已安装并保存连接配置后，可从电视发起串流。'
              : '电视已安装并保存连接配置？保持此窗口打开，在电视端按「开始串流」。这个方式不需要 ADB 调试；电视使用自己保存的画质设置。'}</p></CardContent>
          </Card>}
          <Card className="encoder-summary"><CardContent><div><Cpu size={19} /><span>{encoderName}</span><Badge variant="secondary">硬件编码</Badge></div><Button variant="ghost" size="sm" onClick={() => setView('diagnostics')}>诊断<ChevronRight /></Button></CardContent></Card>
          {action && <div className="current-action" role="status"><LoaderCircle size={16} className="animate-spin" />{actionLabels[action]}</div>}
        </>}

        {view === 'settings' && <>
          <div className="settings-grid">
            <Card><CardHeader><CardTitle><h2>电视与网络</h2></CardTitle></CardHeader><CardContent className="fields">
              <div className="field"><Label htmlFor="tv-ip">电视 IP 地址</Label><Input id="tv-ip" value={form.tv_ip} onChange={e => change('tv_ip', e.target.value)} placeholder="192.168.31.184" spellCheck={false} autoComplete="off" inputMode="decimal" aria-invalid={form.tv_ip.trim() !== '' && !tvValid} aria-describedby={!tvValid ? 'tv-ip-help' : undefined} disabled={busy || streaming} />{!tvValid && <span id="tv-ip-help" className="setting-description">请输入四段 IPv4 地址，例如 192.168.1.20。</span>}</div>
              <div className="field"><Label htmlFor="pc-ip">电脑局域网 IP</Label><Input id="pc-ip" value={form.pc_ip} onChange={e => change('pc_ip', e.target.value)} placeholder="192.168.31.241" spellCheck={false} autoComplete="off" inputMode="decimal" aria-invalid={form.pc_ip.trim() !== '' && !pcValid} aria-describedby={!pcValid ? 'pc-ip-help' : undefined} disabled={busy || streaming} />{!pcValid && <span id="pc-ip-help" className="setting-description">请输入本机与电视同一局域网的 IPv4 地址。</span>}</div>
              <div className="field">
                <Label htmlFor="adb-port">电视 ADB 连接端口</Label>
                <Input id="adb-port" value={form.adb_port} onChange={e => change('adb_port', e.target.value)} placeholder="5555" inputMode="numeric" autoComplete="off" aria-invalid={!adbPort} aria-describedby="adb-port-help" disabled={busy || streaming} />
                <span id="adb-port-help" className="setting-description">{adbPort ? '留空使用 5555。无线调试填写电视页面「IP 地址和端口」的端口，不是配对端口。' : '请输入 1–65535 的整数，或留空使用 5555。'}</span>
              </div>
              <div className="field"><Label htmlFor="port">串流端口</Label><Input id="port" value={form.port} readOnly title="通过电脑端启动参数 --port 修改" /></div>
              <PcAddressSuggestion token={token} tvIp={form.tv_ip} pcIp={form.pc_ip} disabled={busy || streaming || unavailable} onApply={ip => change('pc_ip', ip)} />
            </CardContent></Card>
            <Card><CardHeader><CardTitle><h2>画质与声音</h2></CardTitle></CardHeader><CardContent className="fields">
              <div className="field"><Label htmlFor="resolution">分辨率</Label><Select value={String(form.height)} disabled={busy || streaming} onValueChange={value => { dirtyRef.current = true; setForm(previous => ({ ...previous, width: value === '1440' ? 2560 : 1920, height: Number(value) })); setNotice(null) }}><SelectTrigger id="resolution"><SelectValue /></SelectTrigger><SelectContent><SelectItem value="1440">2K · 2560 × 1440</SelectItem><SelectItem value="1080">1080p · 1920 × 1080</SelectItem></SelectContent></Select></div>
              <div className="field"><Label htmlFor="bitrate">视频码率</Label><Select value={String(form.bitrate_mbps)} disabled={busy || streaming} onValueChange={value => change('bitrate_mbps', Number(value))}><SelectTrigger id="bitrate"><SelectValue /></SelectTrigger><SelectContent>{[20, 30, 40, 50].map(rate => <SelectItem value={String(rate)} key={rate}>{rate} Mbps{rate === 30 ? ' · 推荐' : ''}</SelectItem>)}</SelectContent></Select></div>
              <div className="setting-row"><Label>帧率</Label><Badge variant="secondary">{form.fps} FPS</Badge></div>
              <div className="setting-row"><Label htmlFor="audio"><AudioLines size={17} />同步电脑声音</Label><Switch id="audio" checked={form.audio} onCheckedChange={value => change('audio', value)} disabled={busy || streaming} /></div>
            </CardContent></Card>
          </div>
          <Card className="stats-card"><CardHeader><CardTitle><h2>电视推流信息</h2></CardTitle><p className="setting-description">在电视画面上显示分辨率、实际帧率、网络往返延迟、解码 / 队列耗时和视频丢包估计。</p></CardHeader><CardContent className="stats-settings">
            <div className="stats-options">
              <div className="setting-row"><Label htmlFor="stats-visible">显示推流信息</Label><Switch id="stats-visible" checked={form.statsVisible} onCheckedChange={value => change('statsVisible', value)} disabled={busy || streaming} /></div>
              <fieldset className="corner-field" disabled={busy || streaming || !form.statsVisible}><legend>显示位置</legend><div className="corner-options" role="radiogroup" aria-label="电视信息显示位置">{corners.map(corner => <label key={corner.value} className={cn('corner-option', form.statsCorner === corner.value && 'selected')}><input type="radio" name="stats-corner" value={corner.value} checked={form.statsCorner === corner.value} onChange={() => change('statsCorner', corner.value)} /><span>{corner.label}</span></label>)}</div></fieldset>
              <p className="setting-description">延迟分项显示，不代表完整端到端延迟。保存后将在下次串流时应用。</p>
            </div>
            <div className="tv-preview" aria-label={`位置预览：${form.statsVisible ? corners.find(corner => corner.value === form.statsCorner)?.label : '不显示'}`}><Tv className="preview-tv" size={40} strokeWidth={1} /><span className="preview-caption">电视画面预览</span>{form.statsVisible && <div className={`preview-stats ${form.statsCorner}`}><span>{form.width} × {form.height} · {form.fps} FPS</span><span>RTT — ms · 丢包 — %</span></div>}</div>
          </CardContent></Card>
          <div className="settings-actions">{streaming && <span>停止串流后可修改设置。</span>}<Button disabled={busy || unavailable || !valid || !dirty || streaming} onClick={() => void perform('settings')}>{action === 'settings' ? <LoaderCircle className="animate-spin" /> : <Save />}保存设置</Button></div>
          <Card><CardContent className="install-row"><div><ArrowDownToLine size={20} /><h2>电视接收端</h2></div>{installButton}</CardContent></Card>
        </>}

        {view === 'diagnostics' && <>
          <Card><CardHeader><CardTitle><h2>设备状态</h2></CardTitle></CardHeader><CardContent className="diagnostic-list">
            <Diagnostic icon={<Monitor />} label="电脑端服务" value={initialLoading ? '正在连接' : pollError ? '连接异常' : '运行中'} detail={display.pc_ip} good={!initialLoading && !pollError} />
            <Diagnostic icon={<Tv />} label="电视" value={statusText} detail={authorized ? `${deviceName}${status?.device?.api ? ` · API ${status.device.api}` : ''}` : display.tv_ip || '尚未设置地址'} good={authorized} />
            <Diagnostic icon={<Cpu />} label="硬件编码器" value={encoderName} detail={status?.encoder_error || 'HEVC / H.265'} good={!!status?.encoder && !status.encoder_error} />
            <Diagnostic icon={<Network />} label="ADB 与电视安装包" value={adbReady && apkReady ? '准备就绪' : '需要检查'} detail={`ADB ${adbReady ? '已找到' : '缺失'} · APK ${apkReady ? '已找到' : '缺失'}`} good={adbReady && apkReady} />
          </CardContent></Card>
          <Card className="activity-card"><CardHeader><CardTitle><h2>最近活动</h2></CardTitle></CardHeader><CardContent><div className="activity-text" role="status">{busy ? <LoaderCircle size={18} className="animate-spin" /> : <Activity size={18} />}<span>{action ? actionLabels[action] : status?.activity || '等待主机状态'}</span></div></CardContent></Card>
        </>}
      </main>
    </div>
    </div>
  </div>
}

function Metric({ label, value, unit }: { label: string; value: string; unit?: string }) {
  return <Card className="metric"><CardContent><span>{label}</span><div>{value}{unit && <span>{unit}</span>}</div></CardContent></Card>
}
function DeviceRow({ icon, title, detail, trailing }: { icon: ReactNode; title: string; detail: string; trailing: ReactNode }) {
  return <div className="device-row"><span className="device-icon">{icon}</span><div className="device-info"><strong>{title}</strong><span>{detail}</span></div>{trailing}</div>
}
function Diagnostic({ icon, label, value, detail, good }: { icon: ReactNode; label: string; value: string; detail: string; good: boolean }) {
  return <div className="diagnostic"><span className="diagnostic-icon">{icon}</span><div className="diagnostic-label">{label}</div><div className="diagnostic-value"><strong>{value}{good && <Check size={16} />}</strong><span>{detail}</span></div></div>
}
