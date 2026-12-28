import Lenis from 'lenis';
import { animate, inView, scroll } from 'motion';

const GITHUB_RELEASE_API = 'https://api.github.com/repos/xBh4ne/rogue-launcher/releases/latest';

let lenis: Lenis | null = null;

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

function initFaq(): void {
  const items = Array.from(document.querySelectorAll<HTMLDetailsElement>('.faq-item'));
  if (!items.length) return;

  const reduceMotion = window.matchMedia('(prefers-reduced-motion: reduce)');

  interface FaqState {
    animation: ReturnType<typeof animate> | null;
    closing: boolean;
    token: number;
    name: string | null;
  }

  const states = new Map<HTMLDetailsElement, FaqState>();
  items.forEach((item) => {
    states.set(item, {
      animation: null,
      closing: false,
      token: 0,
      name: item.getAttribute('name'),
    });
  });

  const clearBody = (body: HTMLElement | null): void => {
    if (!body) return;
    body.style.height = '';
    body.style.overflow = '';
    body.style.opacity = '';
  };

  const restoreName = (item: HTMLDetailsElement, state: FaqState): void => {
    if (state.name !== null && item.getAttribute('name') !== state.name) {
      item.setAttribute('name', state.name);
    }
  };

  const closeItem = (item: HTMLDetailsElement): void => {
    const state = states.get(item);
    if (!state) return;
    const body = item.querySelector<HTMLElement>('.faq-item__body');
    const fromHeight = body && item.open ? body.getBoundingClientRect().height : 0;
    const rawOpacity = body ? Number.parseFloat(getComputedStyle(body).opacity) : 1;
    const fromOpacity = Number.isFinite(rawOpacity) ? rawOpacity : 1;

    state.token += 1;
    const token = state.token;
    state.animation?.stop();
    state.animation = null;
    state.closing = true;
    item.removeAttribute('name');
    item.classList.add('is-closing');

    if (!item.open || !body) {
      if (item.open) item.open = false;
      clearBody(body);
      item.classList.remove('is-closing');
      state.closing = false;
      restoreName(item, state);
      return;
    }

    body.style.overflow = 'hidden';
    body.style.height = `${fromHeight}px`;
    body.style.opacity = `${fromOpacity}`;
    const animation = animate(
      body,
      { height: [`${fromHeight}px`, '0px'], opacity: [fromOpacity, 0] },
      { duration: 0.24, ease: [0.4, 0, 1, 1] },
    );
    state.animation = animation;
    animation.then(() => {
      if (state.token !== token) return;
      state.animation = null;
      state.closing = false;
      item.open = false;
      clearBody(body);
      item.classList.remove('is-closing');
      restoreName(item, state);
    });
  };

  const openItem = (item: HTMLDetailsElement): void => {
    const state = states.get(item);
    if (!state) return;
    const body = item.querySelector<HTMLElement>('.faq-item__body');
    const wasClosing = state.closing;
    let fromHeight = 0;
    let fromOpacity = 0;
    if (wasClosing && body) {
      fromHeight = body.getBoundingClientRect().height;
      const rawOpacity = Number.parseFloat(getComputedStyle(body).opacity);
      fromOpacity = Number.isFinite(rawOpacity) ? rawOpacity : 1;
    }

    state.token += 1;
    const token = state.token;
    state.animation?.stop();
    state.animation = null;
    state.closing = false;
    item.classList.remove('is-closing');

    if (!body) {
      item.open = true;
      restoreName(item, state);
      return;
    }

    items.forEach((other) => {
      if (other === item) return;
      const otherState = states.get(other);
      if (other.open && !otherState?.closing) closeItem(other);
    });

    restoreName(item, state);
    item.open = true;
    body.style.overflow = 'hidden';
    body.style.height = 'auto';
    body.style.opacity = '1';
    const targetHeight = body.getBoundingClientRect().height;

    if (targetHeight <= 0) {
      clearBody(body);
      return;
    }

    body.style.height = `${fromHeight}px`;
    body.style.opacity = `${fromOpacity}`;
    const animation = animate(
      body,
      { height: [`${fromHeight}px`, `${targetHeight}px`], opacity: [fromOpacity, 1] },
      { duration: 0.32, ease: [0.16, 1, 0.3, 1] },
    );
    state.animation = animation;
    animation.then(() => {
      if (state.token !== token) return;
      state.animation = null;
      clearBody(body);
    });
  };

  items.forEach((item) => {
    const summary = item.querySelector('summary');
    if (!summary) return;
    summary.addEventListener('click', (event) => {
      if (reduceMotion.matches) return;
      event.preventDefault();
      const state = states.get(item);
      if (item.open && !state?.closing) closeItem(item);
      else openItem(item);
    });
  });

  reduceMotion.addEventListener('change', () => {
    if (!reduceMotion.matches) return;
    items.forEach((item) => {
      const state = states.get(item);
      if (!state) return;
      const wasClosing = state.closing;
      state.token += 1;
      state.animation?.stop();
      state.animation = null;
      state.closing = false;
      if (wasClosing) item.open = false;
      clearBody(item.querySelector<HTMLElement>('.faq-item__body'));
      item.classList.remove('is-closing');
      restoreName(item, state);
    });
  });
}

function initSmoothScroll(): void {
  const reduceMotion = window.matchMedia('(prefers-reduced-motion: reduce)');
  let anchorHandler: ((event: MouseEvent) => void) | null = null;

  const teardown = (): void => {
    lenis?.destroy();
    lenis = null;
    if (anchorHandler) {
      document.removeEventListener('click', anchorHandler);
      anchorHandler = null;
    }
  };

  const setup = (): void => {
    teardown();
    if (reduceMotion.matches) return;

    lenis = new Lenis({
      autoRaf: true,
      autoResize: true,
      lerp: 0.1,
      smoothWheel: true,
    });

    anchorHandler = (event: MouseEvent): void => {
      if (
        event.defaultPrevented ||
        event.button !== 0 ||
        event.metaKey ||
        event.ctrlKey ||
        event.shiftKey ||
        event.altKey
      ) {
        return;
      }
      const targetElement = event.target;
      const link =
        targetElement instanceof Element
          ? targetElement.closest<HTMLAnchorElement>('a[href^="#"]')
          : null;
      if (!link) return;
      const hash = link.getAttribute('href');
      if (!hash || hash === '#') return;
      let target: HTMLElement | null = null;
      try {
        target = document.querySelector<HTMLElement>(hash);
      } catch {
        return;
      }
      if (!target) return;

      event.preventDefault();
      lenis?.scrollTo(target, { duration: 1.1 });
      if (window.location.hash !== hash) {
        window.history.pushState(null, '', hash);
      }
    };
    document.addEventListener('click', anchorHandler);
  };

  setup();
  reduceMotion.addEventListener('change', setup);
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
  let started = false;
  let startTimer = 0;

  const updateButton = (): void => {
    const playing = !video.paused && !video.ended;
    shell.classList.toggle('is-playing', playing);
    toggle.setAttribute(
      'aria-label',
      playing ? 'Pause animated desktop preview' : 'Play animated desktop preview',
    );
  };

  const markFrame = (): void => {
    shell.classList.add('has-frame');
  };

  const syncPlayback = (): void => {
    const shouldPlay = started && !userPaused && inView && !document.hidden;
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

  const start = (): void => {
    if (started) return;
    started = true;
    window.clearTimeout(startTimer);
    syncPlayback();
  };

  const scheduleStart = (): void => {
    startTimer = window.setTimeout(start, 2200);
    window.addEventListener('pointerdown', start, { once: true, passive: true });
    window.addEventListener('keydown', start, { once: true });
    window.addEventListener('scroll', start, { once: true, passive: true });
  };

  toggle.hidden = false;
  updateButton();

  toggle.addEventListener('click', () => {
    started = true;
    window.clearTimeout(startTimer);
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

  video.addEventListener('loadeddata', markFrame);
  video.addEventListener('playing', markFrame);
  if (video.readyState >= 2) markFrame();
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

  if (document.readyState === 'complete') {
    scheduleStart();
  } else {
    window.addEventListener('load', scheduleStart, { once: true });
  }
}

function initReveals(): void {
  const items = Array.from(document.querySelectorAll<HTMLElement>('[data-reveal]'));
  if (!items.length) return;

  const reduceMotion = window.matchMedia('(prefers-reduced-motion: reduce)');
  const observers: Array<() => void> = [];
  const animations = new Set<{ stop: () => void }>();
  const exitCleanups: Array<() => void> = [];
  const exitOffset: ['start 16%', 'end 16%'] = ['start 16%', 'end 16%'];

  const attachExit = (item: HTMLElement): void => {
    if (reduceMotion.matches || item.dataset.revealExit === 'on') return;
    item.dataset.revealExit = 'on';
    const exitAnimation = animate(item, { opacity: [1, 0] }, { ease: 'linear' });
    const cancel = scroll(exitAnimation, { target: item, offset: exitOffset });
    exitCleanups.push(() => {
      cancel();
      exitAnimation.stop();
      item.style.opacity = '';
      item.style.transform = '';
      delete item.dataset.revealExit;
    });
  };

  const clearAll = (): void => {
    observers.forEach((stop) => stop());
    observers.length = 0;
    animations.forEach((animation) => animation.stop());
    animations.clear();
    exitCleanups.forEach((cleanup) => cleanup());
    exitCleanups.length = 0;
    items.forEach((item) => {
      item.style.opacity = '';
      item.style.transform = '';
    });
  };

  const setup = (): void => {
    if (reduceMotion.matches) return;

    const fold = window.innerHeight * 0.9;
    const pending = items.filter((item) => item.getBoundingClientRect().top > fold);
    const pendingSet = new Set(pending);

    pending.forEach((item) => {
      const siblings = item.parentElement
        ? Array.from(item.parentElement.children).filter((child) =>
            child.hasAttribute('data-reveal'),
          )
        : [];
      const order = Math.max(0, siblings.indexOf(item));
      const delay = Math.min(order, 4) * 0.065;
      const visual = item.matches('.shot-card, .bp-figure, .download-card, .tabset');
      const travel = visual ? 32 : 24;

      item.style.opacity = '0';
      item.style.transform = visual
        ? `translate3d(0, ${travel}px, 0) scale(0.975)`
        : `translate3d(0, ${travel}px, 0)`;

      let shown = false;
      const stop = inView(
        item,
        () => {
          if (shown) return;
          shown = true;
          stop();
          const options = {
            duration: visual ? 0.78 : 0.74,
            ease: [0.16, 1, 0.3, 1] as [number, number, number, number],
            delay,
          };
          const animation = visual
            ? animate(item, { opacity: [0, 1], y: [travel, 0], scale: [0.975, 1] }, options)
            : animate(item, { opacity: [0, 1], y: [travel, 0] }, options);
          animations.add(animation);
          animation.then(() => {
            animations.delete(animation);
            item.style.opacity = '';
            item.style.transform = '';
            attachExit(item);
          });
        },
        { amount: 0.08, margin: '0px 0px -8% 0px' },
      );
      observers.push(stop);
    });

    items.forEach((item) => {
      if (!pendingSet.has(item)) attachExit(item);
    });
  };

  setup();
  reduceMotion.addEventListener('change', () => {
    clearAll();
    if (!reduceMotion.matches) setup();
  });
}

function initCounters(): void {
  const numbers = Array.from(document.querySelectorAll<HTMLElement>('[data-count-to]'));
  if (!numbers.length) return;
  if (window.matchMedia('(prefers-reduced-motion: reduce)').matches) return;

  numbers.forEach((element) => {
    const target = Number(element.dataset.countTo ?? '0');
    const decimals = Math.max(0, Number(element.dataset.countDecimals ?? '0'));
    if (!Number.isFinite(target)) return;
    if (target > 0) {
      element.textContent = (0).toFixed(decimals);
    }

    let stop = (): void => {};
    stop = inView(
      element,
      () => {
        stop();
        animate(
          element,
          { scale: [0.86, 1], opacity: [0.35, 1] },
          { duration: 0.55, ease: [0.16, 1, 0.3, 1] },
        );
        if (target <= 0) return;
        const duration = 1100;
        const started = window.performance.now();
        const tick = (now: number): void => {
          const progress = Math.min(1, (now - started) / duration);
          const eased = 1 - Math.pow(1 - progress, 3);
          element.textContent = (target * eased).toFixed(decimals);
          if (progress < 1) {
            window.requestAnimationFrame(tick);
          } else {
            element.textContent = target.toFixed(decimals);
          }
        };
        window.requestAnimationFrame(tick);
      },
      { amount: 0.6, margin: '0px 0px -8% 0px' },
    );
  });
}

function initHeroIntro(): void {
  const copy = document.querySelector<HTMLElement>('.hero__copy');
  if (!copy) return;
  if (window.matchMedia('(prefers-reduced-motion: reduce)').matches) return;

  const parts = [
    copy.querySelector('h1'),
    copy.querySelector('.hero__lead'),
    copy.querySelector('.hero__actions'),
    copy.querySelector('.hero__meta'),
  ].filter((part): part is HTMLElement => part instanceof HTMLElement);

  parts.forEach((part, index) => {
    part.style.opacity = '0';
    part.style.transform = 'translate3d(0, 20px, 0)';
    const animation = animate(
      part,
      { opacity: [0, 1], y: [20, 0] },
      { duration: 0.7, ease: [0.16, 1, 0.3, 1], delay: 0.04 + index * 0.07 },
    );
    animation.then(() => {
      part.style.opacity = '';
      part.style.transform = '';
    });
  });
}

function initHeroMotion(): void {
  const stage = document.querySelector<HTMLElement>('[data-hero-stage]');
  const preview = stage?.querySelector<HTMLElement>('.hero__preview');
  const fade = preview?.querySelector<HTMLElement>('[data-hero-fade]');
  const copy = document.querySelector<HTMLElement>('.hero__copy');
  if (!stage || !preview || !fade) return;

  const reduceMotion = window.matchMedia('(prefers-reduced-motion: reduce)');
  const narrowViewport = window.matchMedia('(max-width: 900px)');
  const controls = Array.from(preview.querySelectorAll<HTMLElement>('[data-hero-control]'));
  let cleanups: Array<() => void> = [];
  let resizeTimer = 0;

  const teardown = (): void => {
    cleanups.forEach((cleanup) => cleanup());
    cleanups = [];
    preview.classList.remove('is-motion');
    preview.style.transform = '';
    fade.style.opacity = '0';
    if (copy) {
      copy.style.opacity = '';
      copy.style.transform = '';
      copy.style.pointerEvents = '';
      copy.style.visibility = '';
    }
    controls.forEach((control) => {
      control.style.opacity = '';
      control.style.pointerEvents = '';
      control.style.visibility = '';
    });
  };

  const setup = (): void => {
    teardown();
    if (reduceMotion.matches || narrowViewport.matches) return;

    const viewport = window.innerHeight || 1;
    const stageTop = stage.getBoundingClientRect().top + window.scrollY;
    const start = Math.min(92, Math.max(0, (stageTop / viewport) * 100));
    const startLabel = `start ${Number(start.toFixed(2))}%` as const;
    const revealOffset: [`start ${number}%`, 'start 0%'] = [startLabel, 'start 0%'];
    const tiltOffset: [`start ${number}%`, 'start 30%'] = [startLabel, 'start 30%'];

    preview.classList.add('is-motion');
    fade.style.opacity = '1';
    controls.forEach((control) => {
      control.style.opacity = '0';
      control.style.pointerEvents = 'none';
      control.style.visibility = 'hidden';
    });

    const fadeAnimation = animate(fade, { opacity: [1, 0] }, { ease: 'linear' });
    const shiftAnimation = animate(
      preview,
      { y: [0, -84], rotateX: [16, 0] },
      { ease: 'linear' },
    );
    cleanups.push(scroll(fadeAnimation, { target: stage, offset: revealOffset }));
    cleanups.push(scroll(shiftAnimation, { target: stage, offset: tiltOffset }));
    cleanups.push(() => fadeAnimation.stop());
    cleanups.push(() => shiftAnimation.stop());

    if (copy) {
      const copyAnimation = animate(
        copy,
        { opacity: [1, 0], y: [0, -22] },
        { ease: 'linear' },
      );
      cleanups.push(scroll(copyAnimation, { target: stage, offset: tiltOffset }));
      cleanups.push(() => copyAnimation.stop());
      cleanups.push(
        scroll(
          (progress) => {
            copy.style.pointerEvents = progress > 0.5 ? 'none' : '';
            copy.style.visibility = progress > 0.98 ? 'hidden' : '';
          },
          { target: stage, offset: tiltOffset },
        ),
      );
    }

    controls.forEach((control) => {
      const controlAnimation = animate(control, { opacity: [0, 1] }, { ease: 'linear' });
      cleanups.push(scroll(controlAnimation, { target: stage, offset: revealOffset }));
      cleanups.push(() => controlAnimation.stop());
    });

    cleanups.push(
      scroll(
        (progress) => {
          const interactive = progress > 0.45;
          controls.forEach((control) => {
            control.style.pointerEvents = interactive ? '' : 'none';
            control.style.visibility = interactive ? '' : 'hidden';
          });
        },
        { target: stage, offset: revealOffset },
      ),
    );
  };

  setup();
  reduceMotion.addEventListener('change', () => {
    if (reduceMotion.matches) {
      teardown();
    } else {
      setup();
    }
  });
  window.addEventListener(
    'resize',
    () => {
      window.clearTimeout(resizeTimer);
      resizeTimer = window.setTimeout(setup, 150);
    },
    { passive: true },
  );
}

interface LightboxItem {
  type: 'image' | 'video';
  src: string;
  poster?: string;
  webm?: string;
  mp4?: string;
  alt: string;
  label: string;
}

function initLightbox(): void {
  const dialog = document.getElementById('lightbox');
  if (!(dialog instanceof HTMLDialogElement)) return;
  const image = dialog.querySelector<HTMLImageElement>('[data-lightbox-img]');
  const video = dialog.querySelector<HTMLVideoElement>('[data-lightbox-video]');
  const title = dialog.querySelector<HTMLElement>('[data-lightbox-title]');
  const count = dialog.querySelector<HTMLElement>('[data-lightbox-count]');
  const stage = dialog.querySelector<HTMLElement>('[data-lightbox-stage]');
  const backButton = dialog.querySelector<HTMLButtonElement>('[data-lightbox-close]');
  const prevButton = dialog.querySelector<HTMLButtonElement>('[data-lightbox-prev]');
  const nextButton = dialog.querySelector<HTMLButtonElement>('[data-lightbox-next]');
  const triggers = Array.from(document.querySelectorAll<HTMLAnchorElement>('[data-lightbox-trigger]'));
  if (!image || !video || !title || !count || !stage || !backButton || !prevButton || !nextButton) {
    return;
  }
  if (!triggers.length) return;

  const items: LightboxItem[] = triggers.map((trigger) => {
    const innerImage = trigger.querySelector<HTMLImageElement>('img');
    const type = trigger.dataset.lightboxType === 'video' ? 'video' : 'image';
    return {
      type,
      src: trigger.dataset.lightboxSrc || trigger.getAttribute('href') || innerImage?.src || '',
      poster: trigger.dataset.lightboxPoster,
      webm: trigger.dataset.lightboxWebm,
      mp4: trigger.dataset.lightboxMp4,
      alt: trigger.dataset.lightboxAlt || innerImage?.alt || trigger.getAttribute('aria-label') || '',
      label:
        trigger.dataset.lightboxLabel ||
        innerImage?.alt ||
        trigger.getAttribute('aria-label') ||
        'Image',
    };
  });

  const reduceMotion = window.matchMedia('(prefers-reduced-motion: reduce)');
  let current = -1;
  let lastTrigger: HTMLElement | null = null;
  let pushedHistory = false;

  const animateMedia = (media: HTMLElement, index: number): void => {
    if (reduceMotion.matches) {
      media.style.opacity = '';
      media.style.transform = '';
      return;
    }
    const animation = animate(
      media,
      { opacity: [0, 1], y: [14, 0], scale: [0.985, 1] },
      { duration: 0.42, ease: [0.16, 1, 0.3, 1] },
    );
    animation.then(() => {
      if (current === index) {
        media.style.opacity = '';
        media.style.transform = '';
      }
    });
  };

  const show = (index: number): void => {
    const next = ((index % items.length) + items.length) % items.length;
    const item = items[next];
    current = next;

    title.textContent = item.label;
    count.textContent = `${next + 1} / ${items.length}`;
    image.style.opacity = '';
    image.style.transform = '';
    video.style.opacity = '';
    video.style.transform = '';

    if (item.type === 'video') {
      image.hidden = true;
      video.hidden = false;
      video.poster = item.poster ?? '';
      const key = `${item.webm ?? ''}|${item.mp4 ?? ''}`;
      if (video.dataset.key !== key) {
        video.pause();
        video.replaceChildren();
        if (item.webm) {
          const source = document.createElement('source');
          source.src = item.webm;
          source.type = 'video/webm';
          video.append(source);
        }
        if (item.mp4) {
          const source = document.createElement('source');
          source.src = item.mp4;
          source.type = 'video/mp4';
          video.append(source);
        }
        video.dataset.key = key;
        video.load();
      }
      video.currentTime = 0;
      video.play().catch(() => {
        /* Autoplay can be rejected; the poster and controls remain. */
      });
      animateMedia(video, next);
      return;
    }

    video.pause();
    video.hidden = true;
    image.hidden = false;
    image.alt = item.alt;
    if (!reduceMotion.matches) {
      image.style.opacity = '0';
      image.style.transform = 'translate3d(0, 14px, 0) scale(0.985)';
    }
    image.src = item.src;
    const revealImage = (): void => {
      if (current !== next || !dialog.open) return;
      animateMedia(image, next);
    };
    image.decode().then(revealImage).catch(revealImage);
  };

  const close = (fromHistory = false): void => {
    if (!dialog.open) return;
    video.pause();
    dialog.close();
    document.documentElement.classList.remove('lightbox-open');
    lenis?.start();
    if (!fromHistory && pushedHistory) {
      pushedHistory = false;
      history.back();
    } else {
      pushedHistory = false;
    }
    const trigger = lastTrigger;
    lastTrigger = null;
    if (trigger) {
      window.requestAnimationFrame(() => trigger.focus({ preventScroll: true }));
    }
  };

  const open = (index: number, opener?: HTMLElement | null): void => {
    if (dialog.open) {
      show(index);
      return;
    }
    lastTrigger = opener ?? null;
    dialog.showModal();
    document.documentElement.classList.add('lightbox-open');
    lenis?.stop();
    const state =
      typeof history.state === 'object' && history.state ? history.state : {};
    history.pushState({ ...state, lightbox: true }, '');
    pushedHistory = true;
    show(index);
    backButton.focus({ preventScroll: true });
  };

  triggers.forEach((trigger, index) => {
    trigger.addEventListener('click', (event) => {
      if (
        event.defaultPrevented ||
        event.button !== 0 ||
        event.metaKey ||
        event.ctrlKey ||
        event.shiftKey ||
        event.altKey
      ) {
        return;
      }
      event.preventDefault();
      open(index, trigger);
    });
  });

  const heroPreview = document.querySelector<HTMLElement>('.hero__preview');
  const heroTrigger = heroPreview?.querySelector<HTMLAnchorElement>('.hero__expand');
  if (heroPreview && heroTrigger) {
    const heroIndex = triggers.indexOf(heroTrigger);
    heroPreview.addEventListener('click', (event) => {
      const target = event.target;
      if (!(target instanceof Element) || target.closest('button, a')) return;
      if (heroIndex >= 0) open(heroIndex, heroTrigger);
    });
  }

  backButton.addEventListener('click', () => close(false));
  prevButton.addEventListener('click', () => show(current - 1));
  nextButton.addEventListener('click', () => show(current + 1));
  stage.addEventListener('click', (event) => {
    if (event.target === stage) close(false);
  });
  dialog.addEventListener('cancel', (event) => {
    event.preventDefault();
    close(false);
  });
  dialog.addEventListener('close', () => {
    document.documentElement.classList.remove('lightbox-open');
  });
  dialog.addEventListener('keydown', (event) => {
    if (event.key === 'ArrowRight') {
      event.preventDefault();
      show(current + 1);
    } else if (event.key === 'ArrowLeft') {
      event.preventDefault();
      show(current - 1);
    } else if (event.key === 'Home') {
      event.preventDefault();
      show(0);
    } else if (event.key === 'End') {
      event.preventDefault();
      show(items.length - 1);
    } else if (event.key === 'Backspace') {
      event.preventDefault();
      close(false);
    }
  });

  window.addEventListener('popstate', () => {
    if (dialog.open) close(true);
  });

  let touchX = 0;
  let touchY = 0;
  stage.addEventListener(
    'touchstart',
    (event) => {
      if (event.touches.length !== 1) return;
      touchX = event.touches[0].clientX;
      touchY = event.touches[0].clientY;
    },
    { passive: true },
  );
  stage.addEventListener(
    'touchend',
    (event) => {
      const touch = event.changedTouches[0];
      if (!touch) return;
      const dx = touch.clientX - touchX;
      const dy = touch.clientY - touchY;
      if (Math.abs(dx) > 50 && Math.abs(dx) > Math.abs(dy)) {
        show(current + (dx < 0 ? 1 : -1));
      } else if (dy > 80 && Math.abs(dy) > Math.abs(dx)) {
        close(false);
      }
    },
    { passive: true },
  );
}

function initMobileMenu(): void {
  const menus = Array.from(document.querySelectorAll<HTMLDetailsElement>('.mobile-menu'));
  if (!menus.length) return;

  interface MenuState {
    animation: Animation | null;
    closing: boolean;
    token: number;
  }

  const OPEN_TRANSFORM = 'matrix(1, 0, 0, 1, 0, 0)';
  const CLOSED_TRANSFORM = 'matrix(0.96, 0, 0, 0.96, 0, -8)';
  const states = new Map<HTMLDetailsElement, MenuState>();
  menus.forEach((menu) => {
    states.set(menu, { animation: null, closing: false, token: 0 });
  });
  const reduceMotion = window.matchMedia('(prefers-reduced-motion: reduce)');

  const readPanel = (panel: HTMLElement): { opacity: number; transform: string } => {
    const style = getComputedStyle(panel);
    const opacity = Number.parseFloat(style.opacity);
    return {
      opacity: Number.isFinite(opacity) ? opacity : 1,
      transform: style.transform === 'none' ? OPEN_TRANSFORM : style.transform,
    };
  };

  const resetMenu = (menu: HTMLDetailsElement): void => {
    const state = states.get(menu);
    if (!state) return;
    state.token += 1;
    state.animation?.cancel();
    state.animation = null;
    state.closing = false;
    menu.classList.remove('is-closing');
    menu.open = false;
  };

  const openMenu = (menu: HTMLDetailsElement): void => {
    const state = states.get(menu);
    const panel = menu.querySelector<HTMLElement>('.mobile-menu__panel');
    if (!state || !panel) return;

    const from = menu.open
      ? readPanel(panel)
      : { opacity: 0, transform: CLOSED_TRANSFORM };

    state.token += 1;
    const token = state.token;
    state.animation?.cancel();
    state.closing = false;
    menu.classList.remove('is-closing');
    menu.open = true;

    const animation = panel.animate(
      [
        { opacity: from.opacity, transform: from.transform },
        { opacity: 1, transform: OPEN_TRANSFORM },
      ],
      { duration: 220, easing: 'cubic-bezier(0.16, 1, 0.3, 1)', fill: 'both' },
    );
    state.animation = animation;
    animation.finished.then(
      () => {
        if (state.token !== token || state.animation !== animation) return;
        state.animation = null;
        animation.cancel();
      },
      () => {},
    );
  };

  const closeMenu = (menu: HTMLDetailsElement): void => {
    const state = states.get(menu);
    const panel = menu.querySelector<HTMLElement>('.mobile-menu__panel');
    if (!state || !panel || !menu.open || state.closing) return;

    const from = readPanel(panel);
    state.token += 1;
    const token = state.token;
    state.animation?.cancel();
    state.closing = true;
    menu.classList.add('is-closing');

    const animation = panel.animate(
      [
        { opacity: from.opacity, transform: from.transform },
        { opacity: 0, transform: CLOSED_TRANSFORM },
      ],
      { duration: 160, easing: 'cubic-bezier(0.4, 0, 1, 1)', fill: 'both' },
    );
    state.animation = animation;
    animation.finished.then(
      () => {
        if (state.token !== token || state.animation !== animation) return;
        state.animation = null;
        state.closing = false;
        menu.classList.remove('is-closing');
        menu.open = false;
        animation.cancel();
      },
      () => {},
    );
  };

  menus.forEach((menu) => {
    const state = states.get(menu);
    const summary = menu.querySelector('summary');
    if (!state || !summary) return;

    summary.addEventListener('click', (event) => {
      if (reduceMotion.matches) return;
      event.preventDefault();
      if (menu.open && !state.closing) closeMenu(menu);
      else openMenu(menu);
    });

    menu.querySelectorAll('a').forEach((link) => {
      link.addEventListener('click', () => {
        if (reduceMotion.matches) resetMenu(menu);
        else closeMenu(menu);
      });
    });

    document.addEventListener('click', (event) => {
      if (!menu.open || state.closing) return;
      const target = event.target;
      if (target instanceof Node && !menu.contains(target)) {
        if (reduceMotion.matches) resetMenu(menu);
        else closeMenu(menu);
      }
    });
  });

  document.addEventListener('keydown', (event) => {
    if (event.key !== 'Escape') return;
    menus.forEach((menu) => {
      if (!menu.open) return;
      if (reduceMotion.matches) resetMenu(menu);
      else closeMenu(menu);
      menu.querySelector('summary')?.focus();
    });
  });

  window.addEventListener('resize', () => {
    if (window.innerWidth <= 1100) return;
    menus.forEach(resetMenu);
  });

  reduceMotion.addEventListener('change', () => {
    if (!reduceMotion.matches) return;
    menus.forEach((menu) => {
      const state = states.get(menu);
      if (!state) return;
      const wasClosing = state.closing;
      state.token += 1;
      state.animation?.cancel();
      state.animation = null;
      state.closing = false;
      menu.classList.remove('is-closing');
      if (wasClosing) menu.open = false;
    });
  });
}

function initHeader(): void {
  const header = document.querySelector<HTMLElement>('.site-header');
  if (!header) return;

  const HIDE_AFTER = 72;
  let ticking = false;
  let lastY = Math.max(0, window.scrollY);

  const update = (): void => {
    ticking = false;
    const y = Math.max(0, window.scrollY);
    header.classList.toggle('is-scrolled', y > 8);

    if (y <= HIDE_AFTER) {
      header.classList.remove('is-hidden');
      lastY = y;
      return;
    }

    if (header.querySelector('.mobile-menu[open]')) {
      header.classList.remove('is-hidden');
      lastY = y;
      return;
    }

    const delta = y - lastY;
    if (delta > 6) {
      header.classList.add('is-hidden');
      lastY = y;
    } else if (delta < -4) {
      header.classList.remove('is-hidden');
      lastY = y;
    }
  };

  const onScroll = (): void => {
    if (ticking) return;
    ticking = true;
    window.requestAnimationFrame(update);
  };

  header.querySelectorAll('.mobile-menu summary').forEach((summary) => {
    summary.addEventListener('click', () => {
      header.classList.remove('is-hidden');
    });
  });

  update();
  window.addEventListener('scroll', onScroll, { passive: true });
}

function initReleaseRefresh(): void {
  let requested = false;
  const refresh = (): void => {
    if (requested) return;
    requested = true;
    updateRelease();
  };
  document
    .querySelectorAll<HTMLElement>('[data-release-link], [data-release-page]')
    .forEach((link) => {
      link.addEventListener('pointerenter', refresh, { passive: true });
      link.addEventListener('pointerdown', refresh, { passive: true });
      link.addEventListener('focus', refresh);
    });
}

function init(): void {
  document.documentElement.classList.add('enhanced');
  initHeader();
  initSmoothScroll();
  initTabs();
  initFaq();
  initVideo();
  initHeroIntro();
  initHeroMotion();
  initReveals();
  initCounters();
  initLightbox();
  initCopyButtons();
  initMobileMenu();
  initReleaseRefresh();
}

if (document.readyState === 'loading') {
  document.addEventListener('DOMContentLoaded', init, { once: true });
} else {
  init();
}
