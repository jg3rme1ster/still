# still. 0.0.17 for Windows x64

Copyright © 2026 jg3rme1ster and contributors. This program is free software. You may modify and redistribute it under the GNU General Public License version 3 only. It comes without warranty, including without any implied warranty of merchantability or fitness for a particular purpose. See LICENSE for the full terms.

## Obtain the sources

Download the Windows x64 player and extract it to a writable folder. [release.zip](https://github.com/jg3rme1ster/still/releases/download/v0.0.17/release.zip)

* [Player source code and build files](https://github.com/jg3rme1ster/still/archive/refs/tags/v0.0.17.zip) include the [build instructions](https://github.com/jg3rme1ster/still/blob/v0.0.17/README.md#build-and-test) and [Cargo.lock](https://github.com/jg3rme1ster/still/blob/v0.0.17/Cargo.lock).
* **Rust dependencies** — Extract the player source, open the folder containing Cargo.toml and run `cargo fetch --locked`. Cargo downloads the pinned crates and verifies their checksums. Run `cargo vendor --locked` to unpack them into a local source tree. Individual source archives are available from `https://static.crates.io/crates/{name}/{name}-{version}.crate` using the name and version in Cargo.lock.
* **Runtime source downloads** — [mpv](https://codeload.github.com/mpv-player/mpv/tar.gz/bcde6b93cc), [FFmpeg](https://codeload.github.com/FFmpeg/FFmpeg/tar.gz/cd4e96eb3), [Windows build scripts and patches](https://codeload.github.com/shinchiro/mpv-winbuild-cmake/tar.gz/bda10a2816ce9908d419b3f4b564227330457e76), [yt-dlp](https://codeload.github.com/yt-dlp/yt-dlp/tar.gz/2026.10.26) and [Deno](https://codeload.github.com/denoland/deno/tar.gz/v2.9.8).
* [License texts and notices](https://raw.githubusercontent.com/jg3rme1ster/still/v0.0.17/third-party-notices.zip) are also available offline under **Settings → Export licenses**.

## Additional crate notices

The crates below declare MIT in their package metadata. Their source archives omit a separate license file. The listed authors come from each published Cargo.toml.

* block 0.1.6 — Steven Sheldon
* convert_case 0.4.0 — David Purdum
* seahash 4.1.0 — ticki and Tom Almeida
* simd_helpers 0.1.0 — Luca Barbato

Copyright belongs to the respective authors and contributors.

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

For crates offering Apache-2.0 as an option, see [the Apache 2.0 license text](licenses/Apache-2.0.txt). For hexf-parse 0.2.1 see the CC0 text in crates/imgref-1.12.3/LICENSE-CC0. Each crate's Cargo.toml records the applicable license expression.

## Runtime components

The Windows package contains only still.exe. The player obtains the following files from the upstream release pages after confirmation. For manual setup, create a lib folder next to the executable and place the three files below in it. Use the exact versions shown. The player checks the SHA-256 digests listed in src/setup.rs.

* Extract libmpv-2.dll from [mpv-dev-x86_64-20261111-git-bcde6b93cc.7z](https://github.com/shinchiro/mpv-winbuild-cmake/releases/download/20261111/mpv-dev-x86_64-20261111-git-bcde6b93cc.7z). [mpv](https://github.com/mpv-player/mpv/tree/bcde6b93cc) is used under GPLv3 with [FFmpeg](https://github.com/FFmpeg/FFmpeg/tree/cd4e96eb3). The [Windows build scripts and patches](https://github.com/shinchiro/mpv-winbuild-cmake/tree/bda10a2816ce9908d419b3f4b564227330457e76) and [x86_64 job](https://github.com/shinchiro/mpv-winbuild-cmake/actions/runs/42927840447/job/130218793202) document the build. Some secondary dependencies use moving branches. The scripts alone do not identify every historical revision.
* Download [yt-dlp.exe](https://github.com/yt-dlp/yt-dlp/releases/download/2026.10.26/yt-dlp.exe) from [yt-dlp 2026.10.26](https://github.com/yt-dlp/yt-dlp/tree/2026.10.26). Its separate Windows PyInstaller executable is GPL-3.0-or-later. See the upstream README, build workflows and yt-dlp/THIRD_PARTY_LICENSES.txt for bundled components, licenses and source locations.
* Extract deno.exe from [deno-x86_64-pc-windows-msvc.zip](https://github.com/denoland/deno/releases/download/v2.9.8/deno-x86_64-pc-windows-msvc.zip). [Deno 2.9.8](https://github.com/denoland/deno/tree/v2.9.8) runs as a separate process under the MIT license. See deno/LICENSE.md and the upstream lockfiles for its dependencies.

If a source is missing, please [report the component](https://github.com/jg3rme1ster/still/issues/new).
