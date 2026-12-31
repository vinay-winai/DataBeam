# Third-Party Notices

This project uses and/or redistributes third-party software.  
The license notices below are provided to satisfy attribution requirements.

## 1) croc

- Project: [schollz/croc](https://github.com/schollz/croc)
- Copyright: (c) 2017-2025 Zack and contributors to `croc`
- License: MIT
- License text: [LICENSES/CROC-MIT.txt](LICENSES/CROC-MIT.txt), unchanged upstream notice
- Bundled desktop engine: upstream v11.7.5 plus DataBeam's patch stack configured in [patches/croc-engine.json](patches/croc-engine.json) (`croc-v11.6.8-databeam.patch`, `croc-v11.6.8-android-local-route.patch`, `croc-v11.6.8-databeam-receive.patch`, `croc-v11.6.8-databeam-downloads.patch`, `croc-v11.6.8-databeam-revisions.patch`, `croc-v11.6.8-android-tailcat.patch`, and `croc-v11.7.5-local-relay-pass.patch`), labeled `11.7.5-databeam`.

- Bundled Android engine: upstream v11.7.5 plus DataBeam's patch stack configured in [android/croc-engine.json](android/croc-engine.json) (the desktop patches above plus `croc-v11.6.8-android-sources.patch` and `croc-v11.6.8-android-source-fds.patch`), labeled `11.7.5-databeam`, built with `-tags croc_no_tailcat` or with the in-process Tailcat transport.

## 2) sendme (official upstream reference)

- Project: [n0-computer/sendme](https://github.com/n0-computer/sendme)
- Copyright: Contributors to `sendme`
- License: Apache-2.0 OR MIT
- License texts:
  - [LICENSES/Apache-2.0.txt](LICENSES/Apache-2.0.txt)
  - [LICENSES/MIT.txt](LICENSES/MIT.txt)

## 3) alt-sendme (vendored)

- Project: [tonyantony300/alt-sendme](https://github.com/tonyantony300/alt-sendme)
- Path in this repo: `third_party/sendme`
- License: AGPL-3.0
- License texts:
  - [LICENSES/AGPL-3.0.txt](LICENSES/AGPL-3.0.txt)
  - [LICENSE](LICENSE)

## 4) iroh &amp; iroh-relay

- Project: [n0-computer/iroh](https://github.com/n0-computer/iroh)
- Crates / Version: `iroh` `1.7.0`, `iroh-relay` `1.7.0`
- License: MIT OR Apache-2.0
- License texts:
  - [LICENSES/Apache-2.0.txt](LICENSES/Apache-2.0.txt)
  - [LICENSES/MIT.txt](LICENSES/MIT.txt)

## 5) iroh-blobs (vendored & patched)

- Project: [n0-computer/iroh-blobs](https://github.com/n0-computer/iroh-blobs)
- Version: `0.105.0`
- Path in this repo: `third_party/iroh-blobs`
- Patches: [patches/iroh-blobs-v0.105.0-android-sources.patch](patches/iroh-blobs-v0.105.0-android-sources.patch), [patches/iroh-blobs-v0.105.0-shared-runtime.patch](patches/iroh-blobs-v0.105.0-shared-runtime.patch)
- License: MIT OR Apache-2.0
- License texts:
  - [third_party/iroh-blobs/LICENSE-APACHE](third_party/iroh-blobs/LICENSE-APACHE)
  - [third_party/iroh-blobs/LICENSE-MIT](third_party/iroh-blobs/LICENSE-MIT)
  - [LICENSES/Apache-2.0.txt](LICENSES/Apache-2.0.txt)
  - [LICENSES/MIT.txt](LICENSES/MIT.txt)

## 6) Google English No-Swears Wordlist

- Source: Derived from the Google Web Trillion Word Corpus (Thorsten Brants and Alex Franz), distributed by the Linguistic Data Consortium (`LDC2006T13`), with subsets distributed by Peter Norvig and cleaned by Josh Kaufman; bundled to stay compatible with [croc v11.6.8 wordlists](https://github.com/schollz/croc/tree/v11.6.8/src/codephrase/wordlists).
- Paths in this repo: `assets/wordlists/google-english-no-swears.txt` and `assets/wordlists/google-LICENSE.md`
- License and notice: See [assets/wordlists/google-LICENSE.md](assets/wordlists/google-LICENSE.md). Educational and personal/research use is permitted under the LDC license, Norvig's MIT license for his contributions, and US fair use doctrine.

## Notes

- The DataBeam project license text (AGPL-3.0) is stored at repository root in `LICENSE`.
- If distributed artifacts bundle third-party binaries, include this file and the referenced license texts with the distribution.
