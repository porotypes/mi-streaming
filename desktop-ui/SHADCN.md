# shadcn/ui components

The files in `src/components/ui/` are vendored from the official shadcn/ui New York v4 registry, retrieved on 2026-10-30:

- https://ui.shadcn.com/r/styles/new-york-v4/button.json
- https://ui.shadcn.com/r/styles/new-york-v4/card.json
- https://ui.shadcn.com/r/styles/new-york-v4/badge.json
- https://ui.shadcn.com/r/styles/new-york-v4/input.json
- https://ui.shadcn.com/r/styles/new-york-v4/label.json
- https://ui.shadcn.com/r/styles/new-york-v4/select.json
- https://ui.shadcn.com/r/styles/new-york-v4/switch.json
- https://ui.shadcn.com/r/styles/new-york-v4/separator.json

The only source transformation is changing the registry's `cn` import to the local `../../lib/utils` helper. Component behavior and variants are upstream code. Radix primitives are supplied by the pinned `radix-ui` package. The Neutral light/dark CSS variables follow https://ui.shadcn.com/docs/theming; destructive notices use monochrome treatment to match this application's requested black-and-white palette.

Upstream license: MIT, copyright shadcn. The upstream LICENSE is included in `SHADCN-LICENSE`.
