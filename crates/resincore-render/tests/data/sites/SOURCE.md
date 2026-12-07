# Site snapshots (modern-css design §2)

Server-rendered snapshots of two ResinCore sites, used by `crates/resincore-render/tests/sites.rs`
to check that the modern CSS they use keeps laying out and painting.

| Directory | Page | Fetched |
|---|---|---|
| `resincore-ai/` | https://resincore.ai/ | 2026-12-08 |
| `rscraft/` | https://rscraft.resincore.tech/ | 2026-12-08 |

Each `index.html` is the page's HTML with every `<script>` element removed (the no-JS view);
nothing else is changed, so its `./_next/...` style sheet links resolve inside the directory.
The style sheets are copied unmodified. Images, web fonts (WOFF2 from the sites and Google
Fonts) and SVGs are not vendored: the test page shows their boxes without them.
