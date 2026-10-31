# Mi Stream desktop design QA

final result: passed

## Scope and visual truth

Existing `desktop-ui` code is the product target, not an external image clone. The user explicitly requested official shadcn/ui black/white styling and no unnecessary subtitles or small descriptions. The existing browser control flow was captured and retained; removal of colored artwork, marketing prose, and repeated labels is intentional.

- Iteration reference: `artifacts/desktop-streaming-before-qa.png`.
- Final native implementation: `artifacts/desktop-streaming-final.png`.
- Both opened together in one comparison input. Both are 1182 × 852 pixels, including Windows frame; app content is 1180 × 820 CSS pixels at 1×. No resampling or cropping was applied.
- Matching state: Windows desktop, light theme, overview, MiTV-MTEQ0, active 1440p60 preset, AMD AMF actually selected.
- Native app runs as `mi-stream-desktop.exe` with its own title bar and no browser address/tab bars. The blue cursor glow is the capture tool's pointer indicator, not an application color.

## Findings and fixes

- Fixed P2: success notice previously continued to say “waiting for TV” after a stream was active. It now says only “启动指令已发送。” and success notices expire after 4 seconds. Final capture confirms no stale banner or layout shift remains in the settled streaming state.
- Fixed P2: redundant page label in the top bar duplicated the H1. Removed it; status and theme action stay right-aligned.
- No remaining P0/P1/P2 findings in the checked states.

## Required surfaces

- Typography: Segoe UI / Microsoft YaHei UI fallback; readable 14px labels with clear H1/card/value hierarchy. No marketing subtitle or tiny decorative descriptions. IPs, units and diagnostic errors remain because they identify real settings and states.
- Layout: sidebar, title, primary TV action, target metrics and devices align consistently. Final comparison preserves component spacing, radii, and proportions while removing the redundant header label. Scroll exposes all content; no clipped action. Settings and diagnostics navigation work.
- Colors: neutral shadcn semantic tokens, light/dark black-white themes. No colored illustration/gradient remains. Focus, disabled, pending, error and selected states remain distinguishable by structure/text as well as tone.
- Assets: official Lucide icons and upstream shadcn components; no generated raster art or hand-drawn CSS device illustration is required. Icons are sharp at the native viewport.
- Copy: Chinese labels are direct. Target FPS/bitrate are labeled as targets; actual encoder comes from the backend probe, not fabricated metrics. Authorization and error guidance appears only when needed.

## Interaction evidence

- Browser preview: light/dark themes; settings dropdown 30→40→30 Mbps; unsaved state and save enablement; navigation.
- Native window: TV detection, actual start, streaming state, stop, normal close while streaming. No external browser was opened by the desktop launcher.
- Process/API integration: separate automated tests validate authentication and abnormal-exit cleanup; see `artifacts/desktop-smoke.json` and `docs/validation.md`.

## Residual limits

Not a pixel-identical clone of the former colored UI: those visual changes are explicitly requested. RTX 4070 Ti hardware performance and TV end-to-end latency remain unmeasured. No further visual changes are required for this handoff.
