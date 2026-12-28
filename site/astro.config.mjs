import { defineConfig } from 'astro/config';
import sitemap from '@astrojs/sitemap';

// GitHub Pages project site: https://xbh4ne.github.io/rogue-launcher/
export default defineConfig({
  site: 'https://xbh4ne.github.io',
  base: '/rogue-launcher/',
  output: 'static',
  trailingSlash: 'ignore',
  integrations: [sitemap()],
  devToolbar: { enabled: false },
  build: {
    inlineStylesheets: 'always',
  },
});
