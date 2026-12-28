# Third-party material in this repository

Liham itself is under the [MIT license](LICENSE). These files come from others:

- `crates/render/fonts/Inter-*.otf`: [Inter](https://rsms.me/inter/), SIL Open Font License 1.1, in [`crates/render/fonts/OFL.txt`](crates/render/fonts/OFL.txt).
- `crates/app/assets/star-filled.svg`: from [Lucide](https://lucide.dev), changed to be filled. License below.

Libraries come from crates.io under their own licenses. `cargo deny check licenses` checks them against [`deny.toml`](deny.toml). Whoever hands out built binaries must include the notices those licenses ask for.

## Lucide

```
ISC License

Copyright (c) 2026 Lucide Icons and Contributors

Permission to use, copy, modify, and/or distribute this software for any
purpose with or without fee is hereby granted, provided that the above
copyright notice and this permission notice appear in all copies.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.

```
