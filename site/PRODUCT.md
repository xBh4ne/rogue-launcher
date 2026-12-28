# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

## Stack

Astro 7 static output, TypeScript and vanilla CSS, deployed to GitHub Pages
(project site under `/rogue-launcher/`) by a GitHub Actions workflow. The site
lives in `site/` next to the Rust launcher. Inferred from the approved brief;
no interactive backend.

## Users

Linux players who already own games across Steam, Epic Games and DRM-free or
online-fix folders, and want one fast local launcher for both desktop and
controller play. Secondary audience: Linux users evaluating or installing the
app from GitHub. (Inferred from `README.md` and `AGENTS.md`.)

## Product Purpose

Rogue Launcher gathers installed Steam, Epic Games and DRM-free games into one
GTK 4 grid, launches them through the right path (store client, native Linux
executable, umu-launcher with a system Proton, or its own online-fix Proton
path), and offers a controller-first Big Picture view over the same library.
Success for the site means a visitor understands the product in seconds and
can download the latest release or find install instructions without chasing
links. (Inferred from `README.md`.)

## Positioning

One local library for Steam, Epic and DRM-free games — no accounts, no
telemetry, no background service — with online-fix support implemented in the
launcher itself and a controller-first Big Picture mode that shares the same
library and launch code.

## Operating Context

Desktop Linux (GTK 4.22+ / Libadwaita 1.9+), keyboard and mouse, and gamepads
through the Linux joystick API. Installed from the AppImage on GitHub Releases,
a local Arch package (`packaging/aur`, not yet published to the AUR), or from
source. Reviewers read the README and `AUDIT.md`. The site is a single landing
page; no docs subsite, pricing, login or checkout exists. (Inferred.)

## Capabilities and Constraints

- Real product facts only: no invented benchmarks, testimonials, pricing,
  customer logos or download counts.
- Download path always works without JavaScript: the primary links point
  directly at the published `v1.1.7` AppImage asset URL (and the release notes
  link at `/releases/latest`); a progressive enhancement fetches the latest
  GitHub release on download intent (hover, focus or pointer press) to fill
  the AppImage name, size, checksum and direct asset URL without making a
  request during initial page load.
- Performance baseline: Lighthouse 100/100/100/100 on mobile and desktop. CSS
  is inlined, the hero poster is a preloaded responsive AVIF/WebP picture,
  icons are optimized through Astro, and the grid video plus release metadata
  are deferred until after initial paint or user intent.
- Runtime honesty: the AppImage does not bundle GTK 4 or Libadwaita and needs
  FUSE (or `--appimage-extract-and-run`); Windows games need `umu-launcher`
  and Steam with a Proton build; the AUR package is prepared in the repo but
  not published, so the site must not present `yay -S rogue-launcher` as live.
- Existing assets are reused: launcher icon, Google Sans static fonts (SIL
  OFL 1.1, licence shipped), real desktop and Big Picture screenshots, the
  desktop grid recording (converted to silent WebM/MP4, with a responsive
  AVIF/WebP poster picture), and the decorative roaring-lion illustration
  peeking from below the footer (`site/src/assets/brand/roaring-lion.png`).
- Public repository and site text are in English.
- Base path is `/rogue-launcher/`; every internal link and asset must respect
  the Astro `base` setting.

## Brand Commitments

- Product name: Rogue Launcher.
- Bundled launcher icon (rounded purple square with the lavender cat-dragon head) is the brand mark.
- Google Sans is the typeface, consistent with the app.
- The launcher is GPL-3.0-or-later; source is at
  `https://github.com/xBh4ne/rogue-launcher`.
- The app's own UIs are dark, game-art-led and controller-friendly; the site
  should feel like the same product world, not a generic SaaS template.

## Evidence on Hand

- `README.md` — features, install commands, requirements, limitations.
- `AUDIT.md` — measured startup and idle numbers (30 Nov 2026 release build).
- `docs/screenshots/` — 7 real JPG screenshots at 1600×900 and one 960×540
  desktop grid GIF used to derive the hero loop and poster.
- `assets/icons/hicolor/scalable/apps/io.github.xBh4ne.RogueLauncher.svg` —
  the launcher icon (embedded PNG), also reused for the site header, favicons,
  manifest icons and OG card.
- `assets/fonts/GoogleSans-{Regular,Medium,SemiBold,Bold}.ttf` and `OFL.txt`.
- `packaging/aur/PKGBUILD`, `scripts/install.sh`, `scripts/build-appimage.sh`.
- Absent: testimonials, customer logos, press coverage, traffic or download
  counts, roadmaps. Do not fabricate them.

## Product Principles

1. The real library is the hero: show real screenshots and real app states
   rather than abstract illustrations.
2. Fast and quiet: no bloated hero, no autoplay noise, no fabricated motion;
   the site should load fast and read calmly.
3. Earn trust with specifics: measured numbers, exact commands, stated
   limitations and working links.
4. Local-first respect: self-hosted fonts, no third-party requests, no
   analytics or tracking; the only network call is the optional GitHub API
   release lookup.
5. The primary action is always one click away: download the Linux release.

## Accessibility & Inclusion

Target WCAG 2.2 AA: keyboard-operable controls, visible focus, semantic
landmarks, text contrast of at least 4.5:1, 44 px touch targets on mobile,
reduced-motion support for the demo loop and transitions, and no content or
function hidden behind JavaScript.
