# Third-Party Notices

Algorave-authored source code is MIT licensed. Built binaries embed and link the following third-party components:

## Strudel & Superdough

- Project: <https://codeberg.org/uzu/strudel>
- Packages: `@strudel/core`, `@strudel/mini`, `@strudel/tonal`, `@strudel/webaudio`, `superdough`, `supradough`
- License: AGPL-3.0-or-later
- Embedded bundle: `engine/dist/engine.js` and `engine/dist/superdough-worklets.js`

## Acorn

- Project: <https://github.com/acornjs/acorn>
- License: MIT

## omui, Strata & Lucide

- `omui`: <https://github.com/ferdousbhai/omui> (MIT)
- Strata: <https://github.com/lgse/strata> — Copyright (c) 2026 LGSE Ltd. (MIT)
- Lucide Icons: <https://github.com/lucide-icons/lucide> — Copyright Lucide Icons and Contributors; Feather derivatives Cole Bemis (ISC / MIT)

## Sample Manifests

Pinned data-only manifests in `data/manifests/` reference commit-addressed audio assets from `tidalcycles/Dirt-Samples`, `felixroos/dough-samples`, `ritchse/tidal-drum-machines`, and `todepond/samples`. Audio files are fetched on demand into `$XDG_CACHE_HOME/algorave/samples/`.
