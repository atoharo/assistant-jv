# Assistant JV: how it is put together

Assistant JV is a free, open-source voice assistant for macOS and Windows, in Rust. It is built on
Veilrig (MIT, https://github.com/Samad126/veilrig): the `veilrig-*` crates see the screen, use the mouse
and keyboard, run the agent loop, ask before risky actions and listen.

New crates:

| Crate | Job |
|---|---|
| `jv-chatgpt` | Sign in with ChatGPT (open-source flow) and `ModelProvider` over the Responses API |
| `jv-speak` | The voice: Kokoro `bm_george` through sherpa-onnx, the can effect, playback, download |
| `jv-connect` | MCP connections (Notion, or any other the person adds), local memory, daily briefing |
| `jv-app` | The desktop app: `contract.rs` (UI <-> engine), hologram UI, engine, setup, legal |

Rules for every crate
- Rust only. No API keys. No telemetry. Nothing leaves the computer except: requests to OpenAI for the
  signed-in person, the connections the person turned on, downloads from GitHub / Hugging Face, and the
  update check on GitHub.
- Never log tokens, screen pictures, what was said, or file contents.
- Errors shown to people are plain sentences that say what to do next.
- Files live in `veilrig_core::paths` style folders under the app name `assistant-jv`; private files 0600.
- Default assistant name is "JV". Do not put "Jarvis", "J.A.R.V.I.S.", "Iron Man", "Stark" or "Marvel"
  in the app, its docs, tests or repository. The person can type any name they like.
- Do not use OpenAI or ChatGPT logos. Words only: "Continue with ChatGPT", "Using ChatGPT plan".
- No real client, company or personal names in code, tests, samples or docs.
