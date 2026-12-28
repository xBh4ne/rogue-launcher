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

1180px content wrap, fluid gutter, centered hero copy above a wide desktop
preview (up to 1400px wide, 16:9) with a plain `--bg` gradient fade over the
image, while a soft, diffuse circular lavender light gradient sits on the
hero layer behind the image rising from the bottom with a parabolic falloff
(masked out smoothly around the top half of the screen and clipped at the
section boundary so it never runs over the next section); the lower edge of
the image overlaps the top of the Desktop section by `--hero-overlap` for
depth. The fixed site header is transparent at the top of the page and
switches to a solid `--bg` bar with a hairline border once scrolled. It slides
out of view on downward scroll and returns on upward scroll, staying visible
near the top and while the mobile menu is open (instant under reduced motion).
Asymmetric
split section headers; sections are separated by background colour changes
(`--bg`, `--bg-deep`, `--surface`, accent) with no section divider borders.
Motion is handled by the bundled Motion
library (`motion`): the hero copy enters with a short stagger, then on desktop
fades up and out as the page scrolls so the preview takes focus; the desktop
hero fade, an un-scaled vertical parallax shift and a 16deg 3D tilt (top back,
bottom toward the viewer via a parent `perspective`) straighten flat in
roughly the first quarter of a viewport of scroll. At 900px and below the
hero scroll fade, tilt, parallax and copy fade are disabled so the preview
stays bright and flat and joins the next section without a gap or seam.
Content blocks fade, rise and (on media cards) settle
from a slight scale once via `inView` + `animate`, then fade away smoothly as
they pass through the top of the viewport (scroll-linked exit, reversible when
scrolling back up), plus the video controls, a 240ms panel fade on tab change,
and micro transitions on controls.

Every screenshot keeps the original uncropped 16:9 frame as a real window,
with a restrained `--window-radius` of 12px (10px on small screens) on the
hero, screenshot cards and viewer. All screenshots open in a fullscreen
dialog lightbox at their original source resolution (1600×900 JPEG, loaded
only on demand) with a visible Back button, previous/next controls, counter,
keyboard navigation (arrows, Home/End, Esc, Backspace), browser Back handling,
touch swipe and focus restore. Without JavaScript, triggers are plain links
that open the original image in a new tab.

Wheel scrolling is smoothed by Lenis (`lenis`) with anchor navigation routed
through it; it is destroyed under `prefers-reduced-motion: reduce`, where
native instant scrolling applies. The mobile menu panel spans the viewport
width minus the outer gutter and fades, lifts and scales from its top-right
corner when opened and reverses on close (including outside
clicks, Escape, link clicks and closing while animating); reduced motion and
no-JS toggle it instantly. All scroll and viewer effects are
progressive enhancement added by JavaScript; without JavaScript or with
`prefers-reduced-motion: reduce` all content is visible immediately and
animations are disabled.

## Components

- Buttons: pill-shaped, 44px minimum target, 52px large, primary/ghost/ink/
  outline-ink variants.
- Cards: screenshot cards without caption strips; no nested cards; each
  screenshot is a link-trigger with a small expand hint and opens the
  fullscreen original-resolution lightbox.
- Lightbox: native modal `<dialog>` filling the viewport, top bar with Back,
  label and counter, floating previous/next pills, original JPEG or desktop
  video loop, reduced-motion and no-JS fallbacks.
- Tabs: pill tablists that are hidden without JavaScript; all panels remain
  readable as a stacked list when JS is unavailable. Below 640px the wrapper
  drops its pill surface so tabs cannot distort it when wrapping: Big Picture
  becomes a balanced 3+2 grid of standalone pills, while install tabs wrap as
  centred standalone pills.
- Code blocks: dark inset panel with copy button that appears only with JS.
- Performance: an asymmetric metric layout with one oversized accent lead
  card (`~60 ms` launch to window) spanning three compact cards (idle wakeups,
  release binary, accounts/telemetry/services); one short footnote links the
  measured context and `AUDIT.md`. Each card carries one lavender gradient in
  its lower-right corner and a large, slightly rotated icon for its metric
  (timer, moon, package, shield) behind the text at low opacity, clipped by
  the card edge. Metric numbers
  count up from zero and scale in the first time each card enters the
  viewport; reduced motion and no-JS show the final values. On small screens
  the lead and last cards span the full width with the two middle cards side
  by side.
- FAQ: native `<details name="faq">` accordion, no JS required. With JS the
  open and close animate the answer height and opacity while the chevron
  rotates; reduced motion and no-JS toggle instantly.
- Video: silent WebM/MP4 loop over a responsive AVIF/WebP poster picture,
  with reduced-motion pause; sources load after initial paint/idle or user
  interaction, and the control is revealed by JS only.
- Footer mascot: the decorative roaring-lion PNG is part of the footer on
  the same `--bg-deep` floor, placed to the left of the footer content on
  desktop with its full artwork visible; below 760px it moves below the footer
  content, centred and still fully visible. Its base sits flush against the
  bottom edge of the page with no gap. Served as a lazy AVIF/WebP picture and
  hidden from assistive technology. The artwork is converted to grayscale and
  recolored with the site palette, from `--surface` through `--accent-ink`,
  `--accent-strong` and `--accent` to `--text`.
- Performance: stylesheet inlined, LCP poster preloaded with
  `fetchpriority="high"`, icons served through Astro `<Picture>`, and release
  metadata refreshed only on download intent (keeps Lighthouse
  100/100/100/100 on mobile and desktop).
