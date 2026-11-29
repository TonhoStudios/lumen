# Lumen WPT Non-JS Reftest Conformance Dashboard (`v0.12.0`)

- **Overall Pass Rate:** `60/60` (`100.00%`)
- **Viewport:** `400x300` RGBA8 deterministic CPU rasterization

## Pass Rate by Specification Area

| Area | Passed | Total | Pass Rate |
| :--- | ---: | ---: | ---: |
| `html/syntax` | 5 | 5 | `100.00%` |
| `css/css-box` | 5 | 5 | `100.00%` |
| `css/css-flexbox` | 5 | 5 | `100.00%` |
| `css/css-grid` | 5 | 5 | `100.00%` |
| `css/selectors` | 5 | 5 | `100.00%` |
| `css/media-vars` | 5 | 5 | `100.00%` |
| `dom/nodes` | 5 | 5 | `100.00%` |
| `css/canvas-math` | 5 | 5 | `100.00%` |
| `svg/transforms-storage` | 5 | 5 | `100.00%` |
| `css/animations-shadows-dom` | 5 | 5 | `100.00%` |
| `web/live-interactivity` | 5 | 5 | `100.00%` |
| `web/modern-apps` | 5 | 5 | `100.00%` |

## Individual Cases

| Area | Case | Status | Diff Pixels | Test FNV-1a | Ref FNV-1a |
| :--- | :--- | :---: | ---: | :--- | :--- |
| `html/syntax` | `01-implicit-p-close` | PASS | 0 / 120000 | `0x169339f6be50fa25` | `0x169339f6be50fa25` |
| `html/syntax` | `02-character-entities` | PASS | 0 / 120000 | `0x96cf27a937b18607` | `0x96cf27a937b18607` |
| `html/syntax` | `03-fragment-implicit-body` | PASS | 0 / 120000 | `0x663ce2f88cf4aa25` | `0x663ce2f88cf4aa25` |
| `html/syntax` | `04-table-cell-implicit-close` | PASS | 0 / 120000 | `0x04c4928a0c87afe5` | `0x04c4928a0c87afe5` |
| `html/syntax` | `05-comment-and-script-ignored` | PASS | 0 / 120000 | `0xd655ce90319c9525` | `0xd655ce90319c9525` |
| `css/css-box` | `01-border-box-sizing` | PASS | 0 / 120000 | `0x6fcbd595e0cf1925` | `0x6fcbd595e0cf1925` |
| `css/css-box` | `02-margin-collapse` | PASS | 0 / 120000 | `0x9cea81144b490ae5` | `0x9cea81144b490ae5` |
| `css/css-box` | `03-percent-width` | PASS | 0 / 120000 | `0xaadd3cc1e78bc3b5` | `0xaadd3cc1e78bc3b5` |
| `css/css-box` | `04-overflow-hidden-clip` | PASS | 0 / 120000 | `0x4bdff84123e5d325` | `0x4bdff84123e5d325` |
| `css/css-box` | `05-relative-position` | PASS | 0 / 120000 | `0x56cfa6d2e19dfcd5` | `0x56cfa6d2e19dfcd5` |
| `css/css-flexbox` | `01-flex-row-gap` | PASS | 0 / 120000 | `0xbedacbe44388a725` | `0xbedacbe44388a725` |
| `css/css-flexbox` | `02-flex-grow-ratio` | PASS | 0 / 120000 | `0x3217930f65616b75` | `0x3217930f65616b75` |
| `css/css-flexbox` | `03-flex-justify-center` | PASS | 0 / 120000 | `0x1cd38cae70040b25` | `0x1cd38cae70040b25` |
| `css/css-flexbox` | `04-flex-align-end` | PASS | 0 / 120000 | `0x819cffe465046c65` | `0x819cffe465046c65` |
| `css/css-flexbox` | `05-flex-wrap-lines` | PASS | 0 / 120000 | `0x7d1e35578e33b525` | `0x7d1e35578e33b525` |
| `css/css-grid` | `01-grid-repeat-fr-columns` | PASS | 0 / 120000 | `0x256c640efe62ad25` | `0x256c640efe62ad25` |
| `css/css-grid` | `02-grid-mixed-px-fr-gap` | PASS | 0 / 120000 | `0x6fb680938c141715` | `0x6fb680938c141715` |
| `css/css-grid` | `03-grid-column-span` | PASS | 0 / 120000 | `0xf779a1d4ec92e445` | `0xf779a1d4ec92e445` |
| `css/css-grid` | `04-grid-explicit-row-tracks` | PASS | 0 / 120000 | `0x2ddd8d307e046e25` | `0x2ddd8d307e046e25` |
| `css/css-grid` | `05-grid-percent-tracks` | PASS | 0 / 120000 | `0x03e9400a467490e5` | `0x03e9400a467490e5` |
| `css/selectors` | `01-next-sibling-combinator` | PASS | 0 / 120000 | `0x843308e0366b6425` | `0x843308e0366b6425` |
| `css/selectors` | `02-subsequent-sibling-combinator` | PASS | 0 / 120000 | `0xbf747d90066b8c25` | `0xbf747d90066b8c25` |
| `css/selectors` | `03-attribute-selectors` | PASS | 0 / 120000 | `0xf535f9c11a1557e5` | `0xf535f9c11a1557e5` |
| `css/selectors` | `04-structural-pseudo-classes` | PASS | 0 / 120000 | `0x11eea27293934462` | `0x11eea27293934462` |
| `css/selectors` | `05-specificity-and-z-index` | PASS | 0 / 120000 | `0x5cf4d7ffffe9f6a5` | `0x5cf4d7ffffe9f6a5` |
| `css/media-vars` | `01-css-variables-root-and-inheritance` | PASS | 0 / 120000 | `0x7d78573091b1b9b0` | `0x7d78573091b1b9b0` |
| `css/media-vars` | `02-css-variables-fallback-and-nested` | PASS | 0 / 120000 | `0x8eeda5dc046e4227` | `0x8eeda5dc046e4227` |
| `css/media-vars` | `03-media-query-min-and-max-width` | PASS | 0 / 120000 | `0x7f3a625256f291fc` | `0x7f3a625256f291fc` |
| `css/media-vars` | `04-media-query-orientation-and-not` | PASS | 0 / 120000 | `0x7666d9eec643a880` | `0x7666d9eec643a880` |
| `css/media-vars` | `05-script-set-property-and-zero-timeout` | PASS | 0 / 120000 | `0xc529a3374bd19245` | `0xc529a3374bd19245` |
| `dom/nodes` | `01-get-element-by-id-text-and-style` | PASS | 0 / 120000 | `0x54c82743102071d5` | `0x54c82743102071d5` |
| `dom/nodes` | `02-class-list-add-remove-toggle` | PASS | 0 / 120000 | `0x0782452712be9b25` | `0x0782452712be9b25` |
| `dom/nodes` | `03-query-selector-all-iteration` | PASS | 0 / 120000 | `0x63307a154c6b41dd` | `0x63307a154c6b41dd` |
| `dom/nodes` | `04-create-element-and-append-child` | PASS | 0 / 120000 | `0x07334c9a235f1d38` | `0x07334c9a235f1d38` |
| `dom/nodes` | `05-script-fuel-limit-recovery` | PASS | 0 / 120000 | `0xbf62c1ff8b853e09` | `0xbf62c1ff8b853e09` |
| `css/canvas-math` | `01-css-calc-and-min-max-clamp` | PASS | 0 / 120000 | `0xc31b4b19e28067a5` | `0xc31b4b19e28067a5` |
| `css/canvas-math` | `02-css-linear-gradient-horizontal-and-vertical` | PASS | 0 / 120000 | `0x1aa615a19a564345` | `0x1aa615a19a564345` |
| `css/canvas-math` | `03-canvas-2d-fill-stroke-and-clear-rect` | PASS | 0 / 120000 | `0xc1b2c74319f9fe9d` | `0xc1b2c74319f9fe9d` |
| `css/canvas-math` | `04-json-parse-stringify-and-dom-render` | PASS | 0 / 120000 | `0xc6515c050228f485` | `0xc6515c050228f485` |
| `css/canvas-math` | `05-fetch-data-json-and-canvas-bars` | PASS | 0 / 120000 | `0xfb638b2bc8123fc5` | `0xfb638b2bc8123fc5` |
| `svg/transforms-storage` | `01-inline-svg-rect-and-viewbox` | PASS | 0 / 120000 | `0xb44491f92891ee95` | `0xb44491f92891ee95` |
| `svg/transforms-storage` | `02-inline-svg-path-and-polygon` | PASS | 0 / 120000 | `0x910d26b4d16493f5` | `0x910d26b4d16493f5` |
| `svg/transforms-storage` | `03-css-transform-translate-and-scale` | PASS | 0 / 120000 | `0x11589f22a9a26145` | `0x11589f22a9a26145` |
| `svg/transforms-storage` | `04-script-localstorage-and-dataset` | PASS | 0 / 120000 | `0xcbda0853732fcc65` | `0xcbda0853732fcc65` |
| `svg/transforms-storage` | `05-script-bounding-client-rect-and-children` | PASS | 0 / 120000 | `0xc0c6ff9c02c0b595` | `0xc0c6ff9c02c0b595` |
| `css/animations-shadows-dom` | `01-css-keyframes-initial-and-reverse` | PASS | 0 / 120000 | `0x8b5f2c18daa50aad` | `0x8b5f2c18daa50aad` |
| `css/animations-shadows-dom` | `02-css-box-shadow-offset-and-spread` | PASS | 0 / 120000 | `0x471d31fb7e300a95` | `0x471d31fb7e300a95` |
| `css/animations-shadows-dom` | `03-css-text-shadow-offset` | PASS | 0 / 120000 | `0xc74171b7f609a759` | `0xc74171b7f609a759` |
| `css/animations-shadows-dom` | `04-script-url-and-search-params` | PASS | 0 / 120000 | `0xe95bbe0c64181065` | `0xe95bbe0c64181065` |
| `css/animations-shadows-dom` | `05-script-mutation-observer-and-history` | PASS | 0 / 120000 | `0x3ac0257930629425` | `0x3ac0257930629425` |
| `web/live-interactivity` | `01-async-await-promises` | PASS | 0 / 120000 | `0xccb1217d5e119e25` | `0xccb1217d5e119e25` |
| `web/live-interactivity` | `02-try-catch-finally-throw` | PASS | 0 / 120000 | `0xa2b8257edd778235` | `0xa2b8257edd778235` |
| `web/live-interactivity` | `03-pseudo-before-after-content` | PASS | 0 / 120000 | `0x9fd260fb70eda5a3` | `0x9fd260fb70eda5a3` |
| `web/live-interactivity` | `04-font-face-data-url` | PASS | 0 / 120000 | `0x31eeab4afe7f3625` | `0x31eeab4afe7f3625` |
| `web/live-interactivity` | `05-fetch-headers-response` | PASS | 0 / 120000 | `0x9c00f4bcfdee7225` | `0x9c00f4bcfdee7225` |
| `web/modern-apps` | `01-css-not-is-nth-child` | PASS | 0 / 120000 | `0xa743dcf6f73ff7a5` | `0xa743dcf6f73ff7a5` |
| `web/modern-apps` | `02-css-radial-gradient-and-object-fit` | PASS | 0 / 120000 | `0xecc1ee988123a60d` | `0xecc1ee988123a60d` |
| `web/modern-apps` | `03-forms-select-and-radio` | PASS | 0 / 120000 | `0x71679d01ce5e97e9` | `0x71679d01ce5e97e9` |
| `web/modern-apps` | `04-script-class-destructuring-map-set` | PASS | 0 / 120000 | `0xccb1217d5e119e25` | `0xccb1217d5e119e25` |
| `web/modern-apps` | `05-script-innerhtml-custom-event-cookie` | PASS | 0 / 120000 | `0xbdade7e42f7854e5` | `0xbdade7e42f7854e5` |
