# Design

<!-- impeccable:design-schema 1 -->

## Direction

Rogue Launcher's own dark, game-art-led UI, extended to one calm landing page.
Deep ink ground, flat surfaces with hairline borders, and a lavender-iris accent
taken straight from the launcher icon. Real product screenshots carry the page;
type and spacing do the rest. No decorative glow, glass, gradient text or
fabricated UI.

## Palette

- `--bg: #0b0a11` — page ground.
- `--bg-deep: #07060c` — Big Picture and footer floor.
- `--surface: #13111b`, `--surface-2: #1b1826` — cards, tabs, code chrome.
- `--text: #f3effa`, `--text-muted: #b5aec7`, `--text-dim: #9690a8` — all AA on
  every surface they are used on.
- `--accent: #c7b5ff`, hover `#d8cbff`, strong `#a98bf5`, ink `#1b102f` —
  lavender from the icon; primary buttons use accent fill with ink text.
- `--line` / `--line-strong` — translucent lavender-white hairlines.
- The closing CTA inverts to a solid lavender block with ink text.

## Typography

Self-hosted Google Sans static instances (Regular 400, Medium 500, SemiBold 600,
Bold 700), woff2, `font-display: swap`, Regular and SemiBold preloaded.
Display headings are SemiBold with tight tracking (-0.03em to -0.04em) and
never exceed two lines on desktop. Body copy is 16–17px at 1.6 line-height,
measure capped near 65ch. Code uses the system monospace stack.

## Layout and motion

1180px content wrap, fluid gutter, asymmetric split headers, hairline section
dividers. Motion is limited to a single hero mosaic entrance, the video
play/pause control, a 240ms panel fade on tab change, and micro transitions on
controls; everything collapses under `prefers-reduced-motion: reduce`.

## Components

- Buttons: pill-shaped, 44px minimum target, 52px large, primary/ghost/ink/
  outline-ink variants.
- Cards: screenshot cards with a one-line caption strip; no nested cards.
- Tabs: pill tablists that are hidden without JavaScript; all panels remain
  readable as a stacked list when JS is unavailable.
- Code blocks: dark inset panel with copy button that appears only with JS.
- FAQ: native `<details name="faq">` accordion, no JS required.
- Video: silent WebM/MP4 loop with poster and reduced-motion pause; control is
  revealed by JS only.
