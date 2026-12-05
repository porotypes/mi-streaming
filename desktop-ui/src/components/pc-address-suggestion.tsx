import { useEffect, useRef, useState } from 'react'
import { suggestPcAddress, validIPv4 } from '../api'
import { Button } from './ui'

type AddressProbe = { key: string } & (
  | { kind: 'loading' }
  | { kind: 'suggestion'; ip: string }
  | { kind: 'error'; message: string }
)

export function PcAddressSuggestion({ token, tvIp, pcIp, disabled, onApply }: {
  token: string; tvIp: string; pcIp: string; disabled: boolean; onApply: (ip: string) => void
}) {
  const key = JSON.stringify([token, tvIp, pcIp])
  const request = useRef<AbortController | null>(null)
  const [result, setResult] = useState<AddressProbe | null>(null)
  useEffect(() => {
    setResult(null)
    return () => {
      request.current?.abort()
      request.current = null
    }
  }, [key])
  const current = result?.key === key ? result : null

  async function lookup() {
    if (disabled || !validIPv4(tvIp) || request.current) return
    const controller = new AbortController()
    request.current = controller
    setResult({ key, kind: 'loading' })
    try {
      const ip = await suggestPcAddress(token, tvIp, controller.signal)
      if (!controller.signal.aborted) setResult({ key, kind: 'suggestion', ip })
    } catch (error) {
      if (!controller.signal.aborted) setResult({ key, kind: 'error', message: error instanceof Error ? error.message : '无法检测电脑地址。' })
    } finally {
      if (request.current === controller) request.current = null
    }
  }

  return <div className="pc-address-suggestion">
    <div className="pc-address-actions">
      <Button variant="outline" size="sm" disabled={disabled || !validIPv4(tvIp) || current?.kind === 'loading'} onClick={() => void lookup()}>
        {current?.kind === 'loading' ? '正在检测…' : '按电视地址检测'}
      </Button>
      {current?.kind === 'suggestion' && current.ip !== pcIp.trim() && <Button variant="secondary" size="sm" disabled={disabled} onClick={() => {
        onApply(current.ip)
        document.getElementById('pc-ip')?.focus()
      }}>填入建议地址</Button>}
    </div>
    <div className="field-hint" role="status">
      {current?.kind === 'error' ? current.message :
        current?.kind === 'suggestion' ? `电脑建议地址：${current.ip}${current.ip === pcIp.trim() ? '（与当前填写一致）' : ''}。未检测电视能否连接回电脑。` :
        '先填电视 IPv4。检测只建议电脑地址，不会自动保存。'}
    </div>
  </div>
}
