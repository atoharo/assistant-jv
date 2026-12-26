# Licences: how we keep the app clean

The code is MIT. Everything we ship with it, or download for the person, must have a licence that allows that.
This page says how it is checked and records the decisions.

## The rules

- `deny.toml` lists the licences a Rust crate may have. CI fails on any other. No GPL, LGPL-only, AGPL,
  non-commercial or unknown licence is accepted. A crate offered as "Apache-2.0 or GPL-2.0" is fine: we use it
  under Apache-2.0.
- `legal/THIRD_PARTY.md` holds the credits and licence texts. `scripts/third-party.sh` writes it, and the release
  workflow runs that script, so the installers carry a fresh one. CI does not compare it, because making it
  takes minutes and small dependency updates would break every pull request.
- `cargo deny` sees Rust crates only. The C++ code inside sherpa-onnx, the models and the fonts are listed by
  hand in `scripts/third-party-head.md`. Update that file when one of them changes.

## MPL-2.0

Eigen, inside sherpa-onnx and ONNX Runtime, is under the Mozilla Public License 2.0. That licence works file by
file. We use Eigen unchanged and say where its source is, which is what the licence asks for. If a Rust crate
under MPL-2.0 comes in, do the same: do not copy its files into this repository and change them.

## espeak-ng (GPL): not in the app

Many text-to-speech tools use espeak-ng, which is under the GNU General Public License version 3. A program that
contains it may only be given away under GPL terms as a whole. We do not ship it:

- **The code.** sherpa-onnx removed espeak-ng and piper-phonemize in version 2.0.0. We checked the version 2.0.4
  libraries for macOS and Windows: they contain no espeak-ng functions, only messages saying that the old options
  are ignored. **Never use a sherpa-onnx older than 2.0.0.**
- **The data.** The archive `kokoro-multi-lang-v1_0.tar.bz2` holds a folder `espeak-ng-data`. The app must not
  unpack it. Words are looked up in the lexicon files instead.
- We do not host that archive. The person downloads it from the sherpa-onnx project. Do not attach it to our
  releases: that would mean giving away the GPL data too, with its duties.

## The lexicon files

`lexicon-gb-en.txt` and `lexicon-us-en.txt` are made by sherpa-onnx's `scripts/kokoro/v1.0/generate_lexicon_en.py`
from `gb_gold.json`, `gb_silver.json`, `us_gold.json` and `us_silver.json` of
[misaki](https://github.com/hexgrad/misaki), whose licence is Apache-2.0. Misaki does not document where the
entries first came from. We rely on the licence its author gives, and record the gap here. If a problem is found,
the lexicon can be replaced without touching the rest of the app.

## Speech-to-text models

Only the English Moonshine models (tiny and base) and Whisper are offered; both are MIT. Older, non-streaming
Moonshine models for other languages are under a non-commercial licence. Do not add those.

## Names and logos

- No OpenAI or ChatGPT logo, and no other company's name in our name, icon or slogan.
- Say what the app works with in plain words. Do not write "powered by", "official", "partner" or "certified".
- Do not name the app, its default wake name, or its artwork after a character from a film, book or game.
