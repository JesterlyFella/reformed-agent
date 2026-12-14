import {themes as prismThemes} from 'prism-react-renderer';
import type {Options as DocsOptions} from '@docusaurus/plugin-content-docs';
import type {UserThemeConfig} from '@docusaurus/theme-common';
import type {Options as ThemeOptions} from '@docusaurus/theme-classic';
import type {Config, ThemeConfig} from '@docusaurus/types';

const isProd = process.env.NODE_ENV === 'production';

// Doc ids of pages for upstream features this port lacks. They are left out of
// the build and the sidebar until the port gains the feature.
const portLacks = [
  'developer-guide/browser-supervisor',
  'developer-guide/context-engine-plugin',
  'developer-guide/environments',
  'developer-guide/image-gen-provider-plugin',
  'developer-guide/memory-provider-plugin',
  'developer-guide/model-provider-plugin',
  'developer-guide/plugin-llm-access',
  'guides/build-a-hermes-plugin',
  'guides/python-library',
  'user-guide/features/batch-processing',
  'user-guide/features/rl-training',
  'user-guide/messaging/google_chat',
  'user-guide/messaging/line',
  'user-guide/messaging/msgraph-webhook',
  'user-guide/messaging/teams',
  'user-guide/messaging/yuanbao',
  'user-guide/profile-distributions',
  'user-stories',
];

const config: Config = {
  title: 'Reformed Agent',
  tagline: 'A Rust port of Hermes Agent that runs without Python or Node.js',
  favicon: 'img/favicon.ico',

  url: 'https://yungsnat.github.io',
  baseUrl: '/reformed-agent/',

  organizationName: 'yungSNAT',
  projectName: 'reformed-agent',

  onBrokenLinks: 'throw',

  markdown: {
    mermaid: true,
    hooks: {
      onBrokenMarkdownLinks: 'throw',
    },
  },

  // English only: the zh-Hans translations in i18n/ cover 3 upstream pages and
  // break the locale's link check. Restore the locale once they are revised.
  i18n: {
    defaultLocale: 'en',
    locales: ['en'],
  },

  // The classic preset's plugins and theme without @docusaurus/plugin-svgr: no
  // page imports an SVG as a component, and svgr's plugin-svgo pulls in
  // deepmerge (GHSA-gcqx-w48m-w2h4, no fixed release). Same order as the preset.
  plugins: [
    [
      '@docusaurus/plugin-content-docs',
      {
        routeBasePath: '/',  // Docs at the root of baseUrl
        sidebarPath: './sidebars.ts',
        editUrl: 'https://github.com/yungSNAT/reformed-agent/edit/main/website/',
        exclude: [
          // Docusaurus's default exclusions.
          '**/_*.{js,jsx,ts,tsx,md,mdx}',
          '**/_*/**',
          '**/*.test.{js,jsx,ts,tsx}',
          '**/__tests__/**',
          // Pages for upstream features this port lacks; see the docs-site inventory.
          ...portLacks.map((id) => `${id}.{md,mdx}`),
        ],
      } satisfies DocsOptions,
    ],
    '@docusaurus/plugin-content-pages',
    isProd ? '@docusaurus/plugin-sitemap' : '@docusaurus/plugin-debug',
  ],

  themes: [
    [
      '@docusaurus/theme-classic',
      {
        customCss: './src/css/custom.css',
      } satisfies ThemeOptions,
    ],
    '@docusaurus/theme-mermaid',
    [
      require.resolve('@easyops-cn/docusaurus-search-local'),
      /** @type {import("@easyops-cn/docusaurus-search-local").PluginOptions} */
      ({
        hashed: true,
        language: ['en'],
        indexBlog: false,
        docsRouteBasePath: '/',
        // Disabled: appends ?_highlight=... to URLs (before the #anchor),
        // which makes copy/pasted doc links ugly. Ctrl+F on the page is fine.
        highlightSearchTermsOnTargetPage: false,
        // Exclude the auto-generated per-skill catalog pages from search.
        // There are hundreds of them and they dominate results for generic
        // terms, drowning out the real user-guide / reference docs.
        // The two human-written catalog indexes (reference/skills-catalog,
        // reference/optional-skills-catalog) remain indexed.
        //
        // Note: ignoreFiles matches `route` (baseUrl stripped, no leading
        // slash): `/reformed-agent/user-guide/skills/bundled/x` becomes
        // 'user-guide/skills/bundled/x'.
        ignoreFiles: [
          /^user-guide\/skills\/bundled\//,
          /^user-guide\/skills\/optional\//,
        ],
      }),
    ],
  ],

  themeConfig: {
    colorMode: {
      defaultMode: 'dark',
      respectPrefersColorScheme: true,
    },
    docs: {
      sidebar: {
        hideable: true,
        autoCollapseCategories: true,
      },
    },
    navbar: {
      title: 'Reformed Agent',
      items: [
        {
          type: 'docSidebar',
          sidebarId: 'docs',
          position: 'left',
          label: 'Docs',
        },
        {
          to: '/skills',
          label: 'Skills',
          position: 'left',
        },
        {
          href: 'https://github.com/yungSNAT/reformed-agent',
          label: 'GitHub',
          position: 'right',
        },
      ],
    },
    footer: {
      style: 'dark',
      links: [
        {
          title: 'Docs',
          items: [
            { label: 'Getting Started', to: '/getting-started/quickstart' },
            { label: 'User Guide', to: '/user-guide/cli' },
            { label: 'Developer Guide', to: '/developer-guide/architecture' },
            { label: 'Reference', to: '/reference/cli-commands' },
          ],
        },
        {
          title: 'Community',
          items: [
            { label: 'Issues', href: 'https://github.com/yungSNAT/reformed-agent/issues' },
            { label: 'Releases', href: 'https://github.com/yungSNAT/reformed-agent/releases' },
            { label: 'Skills Hub', href: 'https://agentskills.io' },
          ],
        },
        {
          title: 'More',
          items: [
            { label: 'GitHub', href: 'https://github.com/yungSNAT/reformed-agent' },
            { label: 'Upstream Hermes Agent', href: 'https://github.com/NousResearch/hermes-agent' },
          ],
        },
      ],
      copyright: `Reformed Agent, a Rust port of <a href="https://github.com/NousResearch/hermes-agent">Hermes Agent</a> by Nous Research · MIT Licence · ${new Date().getFullYear()}`,
    },
    prism: {
      theme: prismThemes.github,
      darkTheme: prismThemes.dracula,
      additionalLanguages: ['bash', 'yaml', 'json', 'python', 'toml'],
    },
    mermaid: {
      theme: {light: 'neutral', dark: 'dark'},
    },
  } satisfies ThemeConfig & UserThemeConfig,
};

export default config;
