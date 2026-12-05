export interface Settings {
  tv_ip: string
  adb_port: number
  pc_ip: string
  port: number
  width: number
  height: number
  fps: number
  bitrate_mbps: number
  audio: boolean
  statsVisible: boolean
  statsCorner: 'top-left' | 'top-right' | 'bottom-left' | 'bottom-right'
}

export type CaptureDisplay = { adapter: number; monitor: number } & (
  | { state: 'active'; device: string; mode: { width: number; height: number; hz: number | null } | null }
  | { state: 'not_attached' | 'unavailable' | 'unsupported' | 'test_pattern' }
)

export interface Status {
  version: string
  settings: Settings
  adb_available: boolean
  apk_available: boolean
  busy: boolean
  activity: string
  device?: { state: string; model?: string; api?: string | number } | null
  error?: string | null
  streaming: boolean
  capture_display?: CaptureDisplay
  encoder_id?: string | null
  encoder?: string
  encoder_error?: string | null
}

export const defaultSettings: Settings = {
  tv_ip: '', pc_ip: '', port: 47990, adb_port: 5555,
  width: 2560, height: 1440, fps: 60, bitrate_mbps: 30, audio: true,
  statsVisible: true, statsCorner: 'top-left',
}

export function readToken() {
  const token = new URLSearchParams(window.location.hash.slice(1)).get('token')
  try {
    if (token) {
      sessionStorage.setItem('mi-stream-control-token', token)
      history.replaceState(null, '', window.location.pathname + window.location.search)
      return token
    }
    return sessionStorage.getItem('mi-stream-control-token') || ''
  } catch {
    // The URL hash remains available if browser storage has been disabled.
    return token || ''
  }
}

async function panelJson(token: string, path: string, body?: object, signal?: AbortSignal) {
  const response = await fetch(path, {
    method: body === undefined ? 'GET' : 'POST',
    headers: { 'X-Mi-Token': token, ...(body === undefined ? {} : { 'Content-Type': 'application/json' }) },
    cache: 'no-store',
    signal,
    ...(body === undefined ? {} : { body: JSON.stringify(body) }),
  })
  if (response.status === 401 || response.status === 403) {
    throw new Error('连接凭据已过期，请重新打开 Mi Stream。')
  }
  const data = await response.json().catch(() => { throw new Error('电脑端没有返回有效响应，请确认 Mi Stream 正在运行。') })
  if (!response.ok) throw new Error(typeof data?.error === 'string' ? data.error : '操作未完成，请重试。')
  return data
}

export async function requestStatus(token: string, path = '/api/status', body?: Settings | Record<string, never>): Promise<Status> {
  const data = await panelJson(token, path, body)
  if (!data?.settings || typeof data.streaming !== 'boolean') throw new Error('电脑端状态不完整，请重新打开控制台。')
  return data as Status
}

export async function suggestPcAddress(token: string, tvIp: string, signal: AbortSignal): Promise<string> {
  const data = await panelJson(token, '/api/pc-address', { tv_ip: tvIp.trim() }, signal)
  if (typeof data?.pc_ip !== 'string' || !validIPv4(data.pc_ip)) {
    throw new Error('电脑端没有返回有效的 IPv4 建议。')
  }
  return data.pc_ip
}

export function validIPv4(value: string) {
  const parts = value.trim().split('.')
  return parts.length === 4 && parts.every(p => /^\d{1,3}$/.test(p) && Number(p) <= 255)
}

export function normalizeSettings(settings: Settings): Settings {
  return {
    tv_ip: settings.tv_ip, pc_ip: settings.pc_ip, port: settings.port, adb_port: settings.adb_port ?? 5555,
    width: settings.width, height: settings.height, fps: settings.fps,
    bitrate_mbps: settings.bitrate_mbps, audio: settings.audio,
    statsVisible: settings.statsVisible ?? true,
    statsCorner: ['top-left', 'top-right', 'bottom-left', 'bottom-right'].includes(settings.statsCorner)
      ? settings.statsCorner : 'top-left',
  }
}

export type SettingsForm = Omit<Settings, 'adb_port'> & { adb_port: string }

export function editSettings(settings: Settings): SettingsForm {
  return { ...normalizeSettings(settings), adb_port: String(settings.adb_port ?? 5555) }
}

export function parseAdbPort(input: string): number {
  const text = input.trim()
  if (!text) return 5555
  if (!/^\d{1,5}$/.test(text)) return 0
  const port = Number(text)
  return port >= 1 && port <= 65535 ? port : 0
}
