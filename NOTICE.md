# Third-party software

jekyll-local itself is under the [Apache License 2.0](LICENSE). It includes, adapts or comes with work by others.

## Separate programs in the release bundle

These are unmodified and run as programs of their own.

| | License | Source code |
|---|---|---|
| [Rustyll](https://crates.io/crates/rustyll) | AGPL-3.0 | `https://crates.io/api/v1/crates/rustyll/<version>/download` |
| [Cobalt](https://cobalt-org.github.io/) | MIT or Apache-2.0 | `https://crates.io/api/v1/crates/cobalt-bin/<version>/download` |
| [Sveltia CMS](https://sveltiacms.app/) (fonts: see below) | MIT | `https://www.npmjs.com/package/@sveltia/cms` |

`jekyll-local doctor` shows the versions; `versions.env` in the source code lists them too. `LICENSES-RUST.txt` in the bundle has the license texts of all Rust packages that are part of the three programs.

The editor's address of its fonts is changed so that it works offline. The fonts are Source Sans 3 (SIL Open Font License 1.1), Noto Mono (SIL Open Font License 1.1) and Material Symbols (Apache-2.0), as packaged by [Fontsource](https://fontsource.org/).

## Themes in the release bundle

The themes GitHub Pages offers, unmodified: minima (MIT), jekyll-swiss (MIT), jekyll-theme-primer (MIT) and the other `jekyll-theme-*` themes (CC0-1.0). Each comes with its license file.

## Parts of this source code

`vendor/grass_compiler` is version 0.13.4 of [grass](https://github.com/connorskees/grass) by Connor Skees with one fix, under the MIT License in that folder.

- The templates in `src/assets/plugins` are adapted from [jekyll-feed](https://github.com/jekyll/jekyll-feed), [jekyll-seo-tag](https://github.com/jekyll/jekyll-seo-tag), [jekyll-sitemap](https://github.com/jekyll/jekyll-sitemap) and [jekyll-redirect-from](https://github.com/jekyll/jekyll-redirect-from).
- `src/assets/emoji.txt` is a list from [gemoji](https://github.com/github/gemoji).

These are under the MIT License:

```
Copyright (c) 2015-present Ben Balter and jekyll-feed contributors
Copyright (c) 2015-present Ben Balter and the jekyll-seo-tag contributors
Copyright (c) 2014-present, GitHub, inc. and the jekyll-sitemap contributors
Copyright (c) 2013-present Parker Moore and jekyll-redirect-from contributors
Copyright (c) 2019 GitHub, Inc.

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in
all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
THE SOFTWARE.
```
