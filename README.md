# Assistant JV

A free, open-source voice assistant for Mac and Windows. Say its name, ask in your own words, and it looks at
your screen and does the clicking and typing. It thinks with your own ChatGPT account, and it speaks back.

![Assistant JV](docs/images/main.png)

> **Independent project.** Assistant JV is not made by, affiliated with, endorsed by or sponsored by OpenAI,
> Apple, Microsoft or anyone else named here.

**Status: new.** This is the first version. It was built and tested automatically on Mac and Windows machines, but has
had little use on real desks yet. Expect problems, watch it while it works, and please
[report what goes wrong](https://github.com/atoharo/assistant-jv/issues).

## What it can do

- Wake up when you say its name ("JV", or any name you type).
- Learn your voice from four sentences, if you like, so that you can leave out the name.
- Open apps and websites, click, type and scroll for you, while you watch.
- Read what is on the screen and tell you about it.
- Connect to services you choose through MCP, such as notes or calendars, and tell you about your day.
- Remember what you ask it to remember, on your computer.
- Listen to English, Tagalog and a mix of both. How well it understands depends on the microphone and the room.

## What it cannot do, or should not

- It makes mistakes. It is made to ask before sending, paying or deleting, but **that can fail**.
- Do not use it for passwords, banking, emergencies, or medical, legal or financial decisions.
- It cannot work without the internet and a ChatGPT account.
- On Windows it cannot control programs that run as administrator.
- Some services forbid automation. Check their rules first.

## Install

Get the newest version from [Releases](https://github.com/atoharo/assistant-jv/releases). A version marked
"Pre-release" is for testing.

### Mac (macOS 12 or newer, Apple or Intel chip)

1. Download `Assistant-JV-<version>-macos-universal.dmg` and open it.
2. Drag **Assistant JV** to **Applications**, and open it from there.
3. Unless the release notes say that the app is signed, macOS says it cannot check it for malware. To open it
   anyway: **System Settings > Privacy & Security**, scroll down to **Security**, click **Open Anyway**, and
   enter your password. The button is there for about an hour after you tried to open the app
   ([Apple's guide](https://support.apple.com/guide/mac-help/open-a-mac-app-from-an-unidentified-developer-mh40616/mac)).

Apple warns that opening apps it has not checked is a common way for Macs to get malware. Only do this for a file
from the Releases page above, and check it first if you can (see below).

### Windows (Windows 10 or 11, 64-bit)

1. Download `Assistant-JV-<version>-windows-x64.msi` and open it.
2. Windows SmartScreen may say "Windows protected your PC", because the installer is not signed. Choose
   **More info > Run anyway**, only for a file from the Releases page above.
3. Read the terms, and follow the steps.

### Check the download

Each release has a file `SHA256SUMS`. Compare it with your download:

```bash
shasum -a 256 Assistant-JV-*.dmg                  # Mac
certutil -hashfile Assistant-JV-1.0.0-windows-x64.msi SHA256   # Windows
```

This finds a damaged file. It is not a signature.

### First start

The app shows the terms and the privacy notice, asks for permissions, downloads the speech models (several
hundred megabytes, from GitHub and Hugging Face), and lets you choose **Continue with ChatGPT**. OpenAI decides
which ChatGPT plans can be used in other apps
([OpenAI's help page](https://help.openai.com/en/articles/20001542-using-your-chatgpt-plan-in-other-apps-and-sites)).
What you ask counts toward your plan's limits.

## Permissions, and why

| Permission | Why |
|---|---|
| Microphone | To hear its name and what you ask. It stays on until you mute it or quit. |
| Screen Recording (Mac) | To see the screen when you ask for something. It takes single pictures, not a video. |
| Accessibility (Mac) | To use the mouse and keyboard, and to notice Escape pressed twice. |

macOS may ask again after an update, as long as the app is not signed with a developer certificate. To take a
permission back, use System Settings > Privacy & Security.

**To stop it:** say "stop", press Escape twice, or use the stop button.

## Privacy in five lines

1. We receive nothing: no server, no account with us, no tracking.
2. Speech becomes text on your computer. The sound is not saved or sent.
3. Your requests, pictures of your screen, and what connected services answer go to OpenAI, through your account.
4. Memory, activity and settings stay in a folder on your computer. "Delete my data" removes them.
5. The microphone hears other people too. Tell them, or mute it.

The full text: [legal/PRIVACY.md](legal/PRIVACY.md).

## Build it yourself

You need the current stable [Rust](https://rustup.rs). The first build downloads the speech engine (sherpa-onnx, a few
hundred megabytes) from GitHub.

```bash
git clone https://github.com/atoharo/assistant-jv
cd assistant-jv
cargo run --release -p jv-app
```

On a Mac, the permissions belong to the program that starts the app, so build the bundle instead:

```bash
cargo build --release -p jv-app
packaging/macos/build-app.sh 1.0.0 target/release/assistant-jv dist
```

(The file name says "universal", but this one holds only the chip type of your Mac.) How the parts fit together:
[docs/JV-ARCHITECTURE.md](docs/JV-ARCHITECTURE.md). To help: [CONTRIBUTING.md](CONTRIBUTING.md).

## Credits

Assistant JV is built on [Veilrig](https://github.com/Samad126/veilrig) (MIT), which gives it its eyes, hands and
ears. The voice is [Kokoro-82M](https://huggingface.co/hexgrad/Kokoro-82M) by hexgrad (Apache-2.0). Speech runs
through [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx) (Apache-2.0) with
[Moonshine](https://github.com/moonshine-ai/moonshine) and [Whisper](https://github.com/openai/whisper) models
(MIT). The interface uses [egui](https://github.com/emilk/egui) and the
[Saira](https://github.com/Omnibus-Type/Saira) font (SIL OFL 1.1). Everyone else is in [NOTICE](NOTICE) and
[legal/THIRD_PARTY.md](legal/THIRD_PARTY.md).

## Legal

- [Terms of use](legal/TERMS.md)
- [Privacy](legal/PRIVACY.md)
- [Disclaimer](legal/DISCLAIMER.md)
- [Other people's work and licences](legal/THIRD_PARTY.md)
- [MIT License](LICENSE)

These texts were written carefully, but **no lawyer has reviewed them**. OpenAI and ChatGPT are trademarks of
OpenAI. Other names belong to their owners and are used only to say what the app works with.
