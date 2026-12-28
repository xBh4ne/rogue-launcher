const GITHUB_RELEASE_API = 'https://api.github.com/repos/xBh4ne/rogue-launcher/releases/latest';

interface ReleaseAsset {
  name: string;
  size: number;
  browser_download_url: string;
  digest?: string | null;
}

interface ReleasePayload {
  tag_name?: string;
  html_url?: string;
  published_at?: string;
  assets?: ReleaseAsset[];
}

function announce(message: string): void {
  const status = document.getElementById('copy-status');
  if (!status) return;
  status.textContent = '';
  window.setTimeout(() => {
    status.textContent = message;
  }, 20);
}

function updateRelease(): void {
  const controller = new AbortController();
  const timeout = window.setTimeout(() => controller.abort(), 7000);

  fetch(GITHUB_RELEASE_API, {
    headers: { Accept: 'application/vnd.github+json' },
    signal: controller.signal,
  })
    .then((response) => {
      if (!response.ok) throw new Error(`GitHub release request failed: ${response.status}`);
      return response.json() as Promise<ReleasePayload>;
    })
    .then((release) => {
      if (!release || typeof release !== 'object') return;

      if (typeof release.tag_name === 'string' && release.tag_name.trim()) {
        document.querySelectorAll<HTMLElement>('[data-release-tag]').forEach((node) => {
          node.textContent = release.tag_name!.trim();
        });
      }

      if (Array.isArray(release.assets)) {
        const assets = release.assets.filter((asset) => typeof asset?.name === 'string');
        const appImage =
          assets.find(
            (asset) =>
              asset.name.toLowerCase().endsWith('.appimage') &&
              /x86_64|amd64/i.test(asset.name),
          ) ?? assets.find((asset) => asset.name.toLowerCase().endsWith('.appimage'));

        if (appImage) {
          if (typeof appImage.browser_download_url === 'string') {
            document.querySelectorAll<HTMLAnchorElement>('[data-release-link]').forEach((link) => {
              link.href = appImage.browser_download_url;
            });
          }

          document.querySelectorAll<HTMLElement>('[data-release-asset]').forEach((node) => {
            node.textContent = appImage.name;
          });

          if (typeof appImage.size === 'number' && appImage.size > 0) {
            const size = `${(appImage.size / (1024 * 1024)).toFixed(1)} MiB`;
            document.querySelectorAll<HTMLElement>('[data-release-size]').forEach((node) => {
              node.textContent = size;
            });
          }

          const digest = typeof appImage.digest === 'string' ? appImage.digest : '';
          if (/^sha256:[0-9a-f]{64}$/i.test(digest)) {
            const sha = digest.slice('sha256:'.length).toLowerCase();
            document.querySelectorAll<HTMLElement>('[data-release-sha]').forEach((node) => {
              node.textContent = sha;
            });
          }
        }
      }

      if (typeof release.published_at === 'string') {
        const date = new Date(release.published_at);
        if (!Number.isNaN(date.getTime())) {
          const formatted = date.toLocaleDateString('en-GB', {
            day: 'numeric',
            month: 'short',
            year: 'numeric',
            timeZone: 'UTC',
          });
          document.querySelectorAll<HTMLTimeElement>('time[data-release-date]').forEach((node) => {
            node.dateTime = release.published_at!;
            node.textContent = formatted;
          });
        }
      }

      if (typeof release.html_url === 'string') {
        document.querySelectorAll<HTMLAnchorElement>('[data-release-page]').forEach((link) => {
          link.href = release.html_url!;
        });
      }
    })
    .catch(() => {
      /* Offline or rate-limited: the static release fallback stays in place. */
    })
    .finally(() => {
      window.clearTimeout(timeout);
    });
}

async function copyText(text: string): Promise<boolean> {
  if (navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      /* Fall through to the legacy path. */
    }
  }

  try {
    const area = document.createElement('textarea');
    area.value = text;
    area.setAttribute('readonly', '');
    area.style.position = 'fixed';
    area.style.top = '0';
    area.style.left = '-9999px';
    document.body.appendChild(area);
    area.select();
    const ok = document.execCommand('copy');
    area.remove();
    return ok;
  } catch {
    return false;
  }
}

function initCopyButtons(): void {
  const buttons = document.querySelectorAll<HTMLButtonElement>('[data-copy], [data-copy-sha]');

  buttons.forEach((button) => {
    const original = button.querySelector('span')?.textContent ?? '';
    let resetTimer = 0;

    button.addEventListener('click', async () => {
      let text = '';
      const selector = button.dataset.copy;
      if (selector) {
        const target = document.querySelector(selector);
        text = target?.textContent ?? '';
      } else if (button.hasAttribute('data-copy-sha')) {
        const sha = document.querySelector('[data-release-sha]');
        text = sha?.textContent ?? '';
      }

      if (!text) return;

      const ok = await copyText(text);
      const label = button.querySelector('span');

      if (!ok) {
        announce('Copy failed. Select the text and copy it manually.');
        return;
      }

      button.classList.add('is-copied');
      if (label) label.textContent = 'Copied';
      announce('Copied to clipboard.');

      window.clearTimeout(resetTimer);
      resetTimer = window.setTimeout(() => {
        button.classList.remove('is-copied');
        if (label) label.textContent = original;
      }, 1800);
    });
  });
}

function initTabs(): void {
  document.querySelectorAll<HTMLElement>('[data-tabset]').forEach((tabset) => {
    const tabs = Array.from(tabset.querySelectorAll<HTMLButtonElement>('[role="tab"]'));
    if (!tabs.length) return;

    const panels = tabs.map((tab) => {
      const id = tab.getAttribute('aria-controls');
      return id ? document.getElementById(id) : null;
    });

    const activate = (index: number, focus = false): void => {
      tabs.forEach((tab, i) => {
        const selected = i === index;
        tab.setAttribute('aria-selected', selected ? 'true' : 'false');
        tab.tabIndex = selected ? 0 : -1;
        panels[i]?.classList.toggle('is-active', selected);
      });
      if (focus) tabs[index]?.focus();
    };

    const initial = Math.max(
      0,
      tabs.findIndex((tab) => tab.getAttribute('aria-selected') === 'true'),
    );
    activate(initial, false);

    tabs.forEach((tab, index) => {
      tab.addEventListener('click', () => activate(index));
      tab.addEventListener('keydown', (event) => {
        let next = index;
        if (event.key === 'ArrowRight') next = (index + 1) % tabs.length;
        else if (event.key === 'ArrowLeft') next = (index - 1 + tabs.length) % tabs.length;
        else if (event.key === 'Home') next = 0;
        else if (event.key === 'End') next = tabs.length - 1;
        else return;

        event.preventDefault();
        activate(next, true);
      });
    });

    tabset.classList.add('tabs-ready');
  });
}

function initVideo(): void {
  const video = document.querySelector<HTMLVideoElement>('#grid-video');
  if (!video) return;

  const shell = video.closest<HTMLElement>('.video-shell');
  const toggle = shell?.querySelector<HTMLButtonElement>('[data-video-toggle]');
  if (!shell || !toggle) return;

  const reduceMotion = window.matchMedia('(prefers-reduced-motion: reduce)');
  let userPaused = reduceMotion.matches;
  let inView = true;

  const updateButton = (): void => {
    const playing = !video.paused && !video.ended;
    shell.classList.toggle('is-playing', playing);
    toggle.setAttribute(
      'aria-label',
      playing ? 'Pause animated desktop preview' : 'Play animated desktop preview',
    );
  };

  const syncPlayback = (): void => {
    const shouldPlay = !userPaused && inView && !document.hidden;
    if (shouldPlay) {
      if (video.paused) {
        video.play().catch(() => {
          /* Autoplay rejected: leave the poster and play button visible. */
        });
      }
    } else if (!video.paused) {
      video.pause();
    }
  };

  toggle.hidden = false;
  updateButton();

  toggle.addEventListener('click', () => {
    if (video.paused) {
      userPaused = false;
      video.play().catch(() => {
        updateButton();
      });
    } else {
      userPaused = true;
      video.pause();
    }
  });

  video.addEventListener('play', updateButton);
  video.addEventListener('playing', updateButton);
  video.addEventListener('pause', updateButton);
  video.addEventListener('ended', updateButton);

  video.addEventListener('error', () => {
    toggle.hidden = true;
  });

  const sources = video.querySelectorAll('source');
  const lastSource = sources[sources.length - 1];
  lastSource?.addEventListener('error', () => {
    toggle.hidden = true;
  });

  if ('IntersectionObserver' in window) {
    const observer = new IntersectionObserver(
      (entries) => {
        const entry = entries[0];
        if (!entry) return;
        inView = entry.isIntersecting;
        syncPlayback();
      },
      { threshold: 0.15 },
    );
    observer.observe(video);
  }

  document.addEventListener('visibilitychange', syncPlayback);

  reduceMotion.addEventListener('change', (event) => {
    if (event.matches) {
      userPaused = true;
      video.pause();
    } else if (!video.paused) {
      updateButton();
    }
  });

  syncPlayback();
}

function initMobileMenu(): void {
  const menus = document.querySelectorAll<HTMLDetailsElement>('.mobile-menu');
  if (!menus.length) return;

  menus.forEach((menu) => {
    menu.querySelectorAll('a').forEach((link) => {
      link.addEventListener('click', () => {
        menu.open = false;
      });
    });

    document.addEventListener('click', (event) => {
      if (!menu.open) return;
      const target = event.target;
      if (target instanceof Node && !menu.contains(target)) {
        menu.open = false;
      }
    });

  });

  document.addEventListener('keydown', (event) => {
    if (event.key !== 'Escape') return;
    menus.forEach((menu) => {
      if (!menu.open) return;
      menu.open = false;
      menu.querySelector('summary')?.focus();
    });
  });

  window.addEventListener('resize', () => {
    if (window.innerWidth > 1100) {
      menus.forEach((menu) => {
        menu.open = false;
      });
    }
  });
}

function init(): void {
  initTabs();
  initVideo();
  initCopyButtons();
  initMobileMenu();
  document.documentElement.classList.add('enhanced');
  updateRelease();
}

if (document.readyState === 'loading') {
  document.addEventListener('DOMContentLoaded', init, { once: true });
} else {
  init();
}
