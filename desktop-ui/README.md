# Mi Stream desktop interface

React + TypeScript + Vite, Tailwind CSS 4 and actual shadcn/ui New York components backed by Radix. Uses the Neutral black/white palette, with a light default and a persisted dark-mode toggle. Components are editable source in `src/components/ui/`; see `SHADCN.md` and `SHADCN-LICENSE` for exact upstream provenance. All assets are local; no fonts, CDN resources, mock telemetry or packages are downloaded at runtime.

The Rust desktop app renders this interface inside its own Windows WebView2 window. The native caption is disabled: a local React titlebar provides dragging, double-click maximize/restore, minimize, close and eight resize edges. Window commands use an origin-checked, allowlisted Wry IPC bridge; browser previews omit the native window buttons. Closing the window stops the host and active stream and allows up to eight seconds for display-mode restoration. Normal use does not open a browser.

```powershell
cd desktop-ui
npm ci
npm run build
```

Production output: `dist/index.html` and hashed JavaScript/CSS under `dist/assets/`. The Rust host embeds these files. Node 22.12+ is required to build, not to run the packaged app. `components.json` and the `@/` alias allow upstream shadcn components to be maintained with standard tooling.

Views:

- Overview: start/stop, saved target presets, connected devices, hardware encoder.
- Settings: LAN addresses, 1440p60/1080p60, bitrate, audio, TV receiver install, TV statistics visibility and four-corner placement with a position preview. Statistics settings are saved with the other preferences and applied on the next stream. The preview uses target values and placeholders, not live measurements.
- Diagnostics: host/TV/encoder/tools status and recent activity.

The local URL carries a per-run authorization token in its fragment. The UI reads it into session storage, clears the fragment and submits it only in `X-Mi-Token` headers on same-origin `/api/*` calls. No pairing secret is shown. Status polls every two seconds; polling pauses during an action so an older response cannot overwrite a completed action. Edited settings are saved before start/connect/install. The interface consumes real host responses rather than simulated device or performance data. Target FPS/bitrate are explicitly labeled as presets.

For development, `npm run dev` proxies `/api` to `127.0.0.1:47989`. Open the dev URL with the running host's UI token fragment. A packaged build needs no development server.

The UI includes missing authorization, TV authorization, missing tools, action progress, validation failure, streaming and host-disconnected states. All inputs use native or Radix keyboard behavior, focus-visible styles and labels. Icons use Lucide, the upstream shadcn icon family.
