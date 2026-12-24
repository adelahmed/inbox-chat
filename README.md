# Inbox Chat

A Windows desktop app that puts an AI assistant next to your work mailbox: through **classic Outlook**,
or straight from your organisation's **on-premises Exchange server** when Outlook isn't installed. It shows
your folders, messages and a reading pane like Outlook does, and adds a chat where you can ask about your
mail and have replies, forwards and new emails prepared for you.

**It never sends email.** Everything it writes is saved in your mailbox's **Drafts** folder; you review and
send from Outlook yourself.

You choose the model: a local [Ollama](https://ollama.com) model (mail stays on your network), a cloud
LLM (OpenAI ChatGPT, Anthropic Claude, Google Gemini or Moonshot Kimi), or your organisation's own
OpenAI-compatible AI server — see [Custom LLM](#custom-llm-your-organisations-own-ai-server).

## Download

**[⬇ InboxChat.exe — version 0.5.0](../../releases/latest/download/InboxChat.exe)** ·
[what's new](../../releases/tag/v0.5.0) · [all releases](../../releases)

New in 0.5.0: **[voice input with Ollama](#voice-input)** — speech to text on your own Ollama server
(e.g. Gemma 4), so recordings stay in-house and no Google key is needed; **a temperature for each
provider** (Moonshot Kimi and other models that fix their own are left alone); and a **Settings** window in
three tabs: *Chat model*, *Voice input* and *General*.

- Windows 10 or 11 with the WebView2 runtime (built into Windows 11 and current Windows 10).
- **Classic** Outlook (the desktop app), **or** an account on an on-premises Exchange server with Exchange
  Web Services (EWS) — see [Exchange without Outlook](#exchange-without-outlook). The *new* Outlook can't be
  automated, so it isn't supported.
- No installer and no admin rights: the `.exe` runs as is. It isn't code-signed, so Windows SmartScreen
  may warn the first time: *More info → Run anyway*.
- For voice input (optional): a microphone, and either an Ollama server with a model that takes audio or a
  Google Gemini API key — see [Voice input](#voice-input).

Try it without touching your mailbox: `InboxChat.exe --demo` opens a sample mailbox and saves nothing.

## First start

On a new installation a welcome window offers two ways in:

1. **Import a settings file** — a JSON file exported from another PC or handed to you by a colleague
   (see [Settings files](#settings-files)).
2. **Set up manually** — open **Settings** (*Chat model* tab), pick a provider and model (and paste an API key for a cloud
   provider), then open **Profile** and describe yourself: how you appear in To/CC, your team, its
   keywords, the language you write in and, if you like, your greeting and sign-off.
   **✨ Fill in from my emails** suggests the About-me fields from your recent mail for you to review.

Without classic Outlook on the PC, click **Mailbox** (or *Connect to Exchange…* in the welcome window)
and sign in to your Exchange server.

Nothing about any particular person or organisation is built in; every user starts from neutral defaults.

**Help** (top right, or <kbd>F1</kbd>) is built into the app, in **English and Arabic**: an introduction, a
user guide, a configuration guide, data & privacy (including where the data file is) and troubleshooting.
The pages are in [`ui/help/`](ui/help/) (Arabic: [`ui/help/ar/`](ui/help/ar/)) and can also be read in a
browser.

## What it does

| Pane                   |                                                                                                                                                                                                                                                |
| ---------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Folders**      | Your folder tree with unread counts.                                                                                                                                                                                                           |
| **Messages**     | Newest first, 50 at a time. Badges show mail **to you**, **CC**, **mentions you**, for your **department** and **requests**; *For me* hides the rest.                                                          |
| **Reading pane** | The email as Outlook shows it — HTML, tables and formatting, inline pictures, meeting invitations (their rich-text body is recovered from Outlook's RTF) — then attachments and the conversation history.                                    |
| **Assistant**    | Chat about the open email or the whole mailbox: "summarize this thread", "reply that Wednesday works", "forward to Sara", "what needs my action this week?", "what do I need to follow up on?". Answers cite emails as `m12`; click to open. |

- **✨ panel.** For each email you open: a short summary, what you need to do, and a suggested reply in
  your style, editable and saved to Drafts with one click.
- **Your writing style, applied by code.** Greeting (one recipient / several / special people), sign-off,
  font (any font installed on the PC) and direction are added to every draft whatever the model writes.
  Arabic greetings join correctly (ل + ال → لل).
- **Additional instructions.** Your own rules for everything the assistant writes for you — e.g. «don't
  use the passive voice; write تم / يتم + the verbal noun» — applied to drafts, replies and suggestions.
- **Profile auto-fill.** *✨ Fill in from my emails* reads your recent mail and suggests how you appear in
  To/CC, how colleagues mention you, your job title, department, keywords, mailing lists and background.
  Nothing is saved until you review it and click Save.
- **Learning.** The app reads Sent Items in the background and keeps, on this PC only, your past replies
  (as examples of tone and length) and who you write to (so "Sara" or «سارة» resolves to the right
  address; when several people match, it asks instead of guessing).
- **Voice input.** Click 🎤 (or press Ctrl+Space) and speak Arabic, English or both in one sentence; your
  Ollama server (a model that takes audio, such as Gemma 4) or Google Gemini turns it into text in the chat
  box, without translating, with "m twelve" written `m12`. Check it and press Enter, or have it sent at
  once. See [Voice input](#voice-input).
- **Follow-ups.** Requests you sent in the last 10 days that nobody on the To line has answered yet.
- **Safe reading pane.** Email HTML is sandboxed (scripts never run), external pictures aren't
  downloaded, links ask before opening, risky attachment types are refused, and opened attachments are
  marked as downloaded from the internet so Office uses Protected View.

## Exchange without Outlook

**Mailbox** (top bar) chooses where mail comes from: **classic Outlook** on this PC (the default) or an
**Exchange server**, reached directly over Exchange Web Services (EWS) — the same reading, drafts and
learning, without Outlook installed. On-premises Exchange (2013 SP1 or later) only; Exchange Online
(Microsoft 365) works through classic Outlook.

- **Sign-in:** user name and password (Negotiate/Kerberos, NTLM, or Basic over HTTPS only), or the PC's
  Windows sign-in. The password is encrypted with Windows DPAPI for your account, never shown again and
  never written to a settings file.
- **A refused password is never retried** — not by the app, not in the background — because repeated
  attempts can lock the account. A saved password the server refuses is deleted.
- **Certificates:** HTTPS is checked by Windows. If the server uses a certificate Windows doesn't trust
  (an in-house certificate authority), the window shows its subject, issuer, dates and SHA-256
  fingerprint; after you confirm it with IT, the app trusts **exactly that certificate** for that server
  and refuses any other.
- **Never sends, moves or deletes.** Every request is checked before it leaves the PC: only reads, saving
  drafts (`SaveOnly` in Drafts) and marking emails as read (no read receipts) get through. Writes are
  never retried, so a slow server can't produce duplicate drafts.
- Connections go through the Windows proxy settings, like the rest of Windows. *Open in Outlook on the web*
  opens an email in your browser.

## LLM providers

| Provider                   | Default URL                                                 | Default model            | Key                   |
| -------------------------- | ----------------------------------------------------------- | ------------------------ | --------------------- |
| Ollama (local or intranet) | `http://localhost:11434`                                  | `qwen3:8b`             | —                    |
| OpenAI ChatGPT             | `https://api.openai.com/v1`                               | `gpt-5.1`              | `OPENAI_API_KEY`    |
| Anthropic Claude           | `https://api.anthropic.com/v1`                            | `claude-opus-5-5`      | `ANTHROPIC_API_KEY` |
| Google Gemini              | `https://generativelanguage.googleapis.com/v1beta/openai` | `gemini-2.5-flash`     | `GEMINI_API_KEY`    |
| Moonshot Kimi              | `https://api.moonshot.ai/v1`                              | `kimi-k3`              | `MOONSHOT_API_KEY`  |
| Custom LLM (your server)   | the one you enter                                           | from the server's list   | `CUSTOM_LLM_API_KEY` (optional) |

The **Model** box lists the models the server offers (for Ollama: chat models only, with their size and
whether they can call tools — the assistant needs tools). API keys are encrypted with Windows DPAPI for
your Windows account and never shown to the window.

**Temperature** is set per provider (default 0.2), within the range each service accepts: 0–2 for Ollama,
OpenAI, Gemini and Custom LLM, 0–1 for Kimi. Where the service or model fixes it, the field is greyed out with the
reason and no temperature is sent: Claude, Moonshot Kimi (its current models accept only 1), OpenAI's
GPT-5 and o-series, and Gemini 3 and later. Settings from 0.4 and earlier had one temperature for all
providers; it carries over to each.

> **Privacy.** With a cloud provider, the emails the assistant reads to answer you — and, if automatic
> suggestions are on, each email you open — are sent to that provider. Settings shows a warning and the
> header a **cloud** badge. Check your organisation's data policy before using a cloud provider with
> work mail; use Ollama to keep mail on your network. With **Custom LLM**, the same goes to the server
> you entered and nowhere else; the header shows a **server** badge (its address on hover).
>
> **Voice input** goes to the speech-to-text service chosen under *Settings → Voice input*, whichever
> provider answers the chat: your Ollama server (in-house) or Google Gemini (cloud). See
> [Voice input](#voice-input).

### Custom LLM: your organisation's own AI server

Organisations that run their own AI platform — on premises or in a national (sovereign) cloud — usually
give staff an inference URL and an API key. **Custom LLM** connects to any server that speaks the OpenAI
chat API (`/chat/completions` with tools and a Bearer key): vLLM, an enterprise AI gateway, LiteLLM and
most sovereign-AI platforms.

- **Server URL:** paste it as you received it — the full endpoint (`https://ai.example.com/v1/chat/completions`)
  or its base (`https://ai.example.com/v1`). The model list comes from `…/models`; a server without one
  still works if you type the model name.
- **API key:** optional; with none, no `Authorization` header is sent. Stored like the other keys.
- **The model must support tool calling** — the assistant reads mail through tools. On vLLM that means
  `--enable-auto-tool-choice` with the model's `--tool-call-parser`; a server that refuses tools gets a
  message saying so. `outlook-selftest --llm-tools` checks a saved setup with a made-up question (no
  mail is sent).
- **Prompt limit:** gateways often cap a request at a few thousand tokens. The app fits every request to
  the limit: older turns go first, then long emails and tool results are shortened (JSON stays JSON), and
  the system prompt carries less of the profile and the open email. You don't need to enter the number:
  when the server refuses a prompt as too long (gateway, vLLM, OpenAI-style and TGI messages are
  understood), the app reads the limit and the server's own token count, sends a shorter request at once
  and saves the limit in *Settings → Chat model → Prompt limit*.
- There is no default address or model. Administrators can preset them with `CUSTOM_LLM_URL`,
  `CUSTOM_LLM_MODEL`, `CUSTOM_LLM_PROMPT_LIMIT` and `CUSTOM_LLM_API_KEY`, or hand out a
  [settings file](#settings-files).

## Voice input

Click **🎤** next to Send (or press <kbd>Ctrl</kbd>+<kbd>Space</kbd>), speak, then click it again (or press
<kbd>Ctrl</kbd>+<kbd>Space</kbd>) to finish; <kbd>Esc</kbd> cancels. A few seconds later the text is in the
chat box: check it and press <kbd>Enter</kbd>. A recording can last up to 3 minutes.

- Speak Arabic, English or both in one sentence: each word is written in the language you said it in,
  and nothing is translated.
- Say email ids as you see them — "m twelve", «إم ١٢» — and they are written `m12`.
- The names of the people you write to most come out spelled as in your mailbox (with Gemini; Ollama
  passes them only to models without transcription instructions of their own).

**Who turns speech into text** — chosen on the *Settings → Voice input* tab, separately from the chat model:

| Speech to text | Runs | Needs |
| --- | --- | --- |
| **Ollama** | your PC or network | An Ollama server, recent enough to answer `/v1/audio/transcriptions`, with a model that takes audio — Ollama lists `audio` in its capabilities, e.g. `gemma4:e2b` (`ollama pull gemma4:e2b`). **No API key.** The recording goes only to that server. |
| **Google Gemini** (default) | cloud | A Gemini API key **even if another provider answers the chat** — create one in [Google AI Studio](https://aistudio.google.com/app/apikey) and add it on the *Chat model* tab under *Google Gemini* (or set `GEMINI_API_KEY`). The PC must reach `generativelanguage.googleapis.com` (on a corporate network, tick *Use proxy* for Google Gemini). |
| **Off** | — | Hides the microphone button. |

**Either way, a microphone:** built-in, headset or USB. Windows must let desktop apps use it: *Settings →
Privacy & security → Microphone* → *Microphone access* and *Let desktop apps access your microphone* (IT
policy may lock this on company PCs). Inbox Chat itself shows no permission prompt: it allows the
microphone for its own window only.

**Settings → Voice input**

| Option | Default | |
| --- | --- | --- |
| Speech to text | Google Gemini | *Ollama*, *Google Gemini* or *Off* (hides the microphone button). |
| Server (Ollama) | empty | Empty uses the Ollama server of the *Chat model* tab; or type another, e.g. `http://gpu-server:11434`. |
| Model (Ollama) | the first one listed | Lists only the server's models that take audio (embedding models are left out). Ollama splits recordings longer than 30 seconds and transcribes them piece by piece. |
| Model (Gemini) | empty | Empty uses the model chosen for Google Gemini. A Flash model takes a few seconds. |
| I speak | Arabic, English or both | *Mostly Arabic* or *Mostly English* if you rarely mix them (with Ollama, this tells the model the language). |
| Send the message as soon as I stop speaking | off | Off: the text waits in the box until you press <kbd>Enter</kbd>. |
| Spell names right | on | Sends the names (never the addresses) of your 50 most frequent correspondents, and your department name and keywords, with each recording. |

> **Privacy.** With **Ollama**, each recording goes only to your Ollama server and nothing reaches a cloud
> service. With **Gemini**, each recording goes to Google to be turned into text, under Google's
> [Gemini API terms](https://ai.google.dev/gemini-api/terms). On Google's **free tier** those terms let Google
> use what you send to improve its products, and people may review it; this doesn't apply to a key from a
> Google Cloud project with billing turned on (paid tier). Recordings are never saved: only the text is kept,
> as your message.

## Settings files

**Settings → General → Import / export** saves the LLM settings (voice input included), your Profile (department,
keywords, language, writing style, learning options) and your Exchange server settings, if any, as one JSON
file, and loads such a file on another PC or for another user. API keys are left out unless you tick
*Include API keys* (they are then in plain text — keep that file private). Learned replies,
conversations, caches, the Exchange password and a trusted certificate are never exported; imported
Exchange settings are used once you sign in under **Mailbox**.

```json
{
  "format": "inbox-chat-settings",
  "version": 1,
  "llm": { "provider": "ollama", "num_ctx": 16384,
           "providers": { "ollama": { "url": "http://gpu-server:11434", "model": "qwen3:14b", "use_proxy": false, "temperature": 0.2 } },
           "voice": { "engine": "ollama", "ollama_model": "gemma4:e2b", "language": "auto" } },
  "profile": { "dept_name": "Customer Experience", "language": "English",
               "style": { "enabled": true, "greeting_single": "Dear {name},", "greeting_multi": "Dear all,",
                          "signoff": "Best regards\nSam", "font_family": "Calibri", "font_size_pt": 11, "rtl": false } },
  "account": { "email": "sam@example.com", "username": "", "server": "mail.example.com", "port": 443,
               "security": "tls", "auth": "password" }
}
```

Any part may be left out; missing fields keep their defaults. A file is checked completely before
anything is saved, so a bad file changes nothing. This is a handy way for a team to share one starting
setup (server address, model, department background) — each person then adds their own name and style.

## Where data is kept

One SQLite file per Windows user: `%APPDATA%\InboxChat\inbox-chat.db`, usually
`C:\Users\<you>\AppData\Roaming\InboxChat\inbox-chat.db` (set `INBOX_CHAT_DB` to use another). It holds
the settings, encrypted API keys and Exchange password, conversations, the short email ids (`m12`), a log of drafts the
assistant saved, your profile, learned replies, correspondents, follow-ups and cached ✨ panels.
**Don't delete it**: the app would start over as if newly installed. To back it up, close the app and
copy the file. Help → Data & privacy shows the exact path on your PC.

Nothing is written to your mailbox except drafts and, if enabled in Profile, marking an email read when
you open it. Switching mailboxes (Outlook ↔ Exchange, or another account) clears what was learned from the
previous one.

Environment variables can preset defaults (saved settings take precedence): `INBOX_CHAT_PROVIDER`,
`OLLAMA_URL`, `OLLAMA_MODEL`, `OLLAMA_NUM_CTX`, `OLLAMA_THINK`, `OLLAMA_USE_PROXY`, `CUSTOM_LLM_URL`,
`CUSTOM_LLM_MODEL`, `CUSTOM_LLM_PROMPT_LIMIT`, the API key variables above, `INBOX_CHAT_USER`, `INBOX_CHAT_CA_BUNDLE` (a PEM root CA for TLS-inspecting proxies)
and `INBOX_CHAT_DEMO=1` (same as `--demo`).

## Build from source

Requirements: Rust (stable, MSVC toolchain) and the Visual Studio C++ build tools.

```
cargo test --lib                          # unit tests: sample mailbox + fake LLM servers, no Outlook needed
cargo run -- --demo                       # the app on the sample mailbox
cargo build --release                     # target\release\inbox-chat.exe
cargo run --bin outlook-selftest          # read-only checks against your real Outlook (prints counts only)
cargo run --bin outlook-selftest -- --bodies   # what the reading pane gets for recent Inbox items (counts only)
cargo run --bin outlook-selftest -- --ews     # the same read-only checks on the Exchange mailbox signed in under Mailbox
cargo run --bin outlook-selftest -- --voice clip.wav   # transcribe a 16-bit PCM WAV with your saved voice settings
cargo run --bin outlook-selftest -- --llm-tools  # can the saved chat provider use tools? (a made-up question, no mail)
```

**CI.** Every push runs [`.github/workflows/ci.yml`](.github/workflows/ci.yml) (tests and a build); on a
branch other than `main` the run also keeps the debug `inbox-chat.exe` and `outlook-selftest.exe` for 14
days (*Actions → the run → Artifacts*), to try a change on a PC that can't build it.

**Releases.** Pushing a tag that matches the version in `Cargo.toml` (e.g. `v0.5.0`) runs
[`.github/workflows/release.yml`](.github/workflows/release.yml): tests, a release build, and a GitHub
Release with `InboxChat.exe` and its SHA-256 checksum attached. The download link above always points
to the newest one.

| Path                                                                          |                                                                                                                                                    |
| ----------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------- |
| `src/outlook/`                                                              | Classic Outlook over COM on one dedicated thread. `dispatch.rs` is a small late-binding IDispatch helper that refuses any method named `Send`. |
| `src/ews/`                                                                  | Exchange Web Services: SOAP requests and parsing, the send/move/delete guard, and the WinHTTP transport (sign-in, proxy, certificate pinning) |
| `src/account.rs`, `src/source.rs`                                         | The Exchange account (DPAPI password) and the switch between Outlook, Exchange and the sample mailbox                                           |
| `src/mail.rs`, `src/fake_mail.rs`                                         | The mailbox interface, and the sample mailbox used by tests and `--demo`                                                                         |
| `src/rtf.rs`                                                                | Rich-text bodies (meeting invitations): recovers HTML wrapped in RTF, converts plain RTF                                                           |
| `src/tools.rs`                                                              | The tools the LLM can call, and short email ids                                                                                                    |
| `src/llm.rs`, `src/agent.rs`                                              | Provider backends (Ollama, Anthropic, OpenAI-compatible) and the tool-calling loop                                                                 |
| `src/profile.rs`, `src/context.rs`, `src/learn.rs`, `src/followup.rs` | Profile and writing style, relevance badges, Arabic/Latin name matching, learning, follow-ups                                                      |
| `src/autofill.rs`, `src/winsys.rs`                                        | Profile auto-fill from recent mail; Windows helpers (installed fonts, microphone privacy, opening links)                                         |
| `src/settings.rs`, `src/transfer.rs`, `src/store.rs`                    | Settings with DPAPI-encrypted keys, settings files, the SQLite store                                                                               |
| `src/lib.rs`                                                                | The commands the window calls                                                                                                                      |
| `ui/`                                                                       | The window: `index.html`, `app.css`, `app.js` (no frameworks)                                                                                |
| `ui/help/`                                                                  | The Help pages, English and Arabic (`ar/`): plain HTML + `help.css`, no scripts, embedded in the exe                                           |

## Troubleshooting

- **Outlook isn't open:** the app starts classic Outlook minimized and connects once it has loaded. If
  it still can't connect, finish any Outlook prompt (profile, password) and click ⟳ in Folders.
- **Exchange sign-in fails:** check the user name (`DOMAIN\name` or `name@domain`) and type the password
  again — the app won't retry on its own. *HTTP 404* means EWS isn't at that address (ask IT for the EWS
  URL); *HTTP 403* that EWS may be off for your account. Help → Troubleshooting lists every message.
- **"A program is trying to access e-mail…"**: Outlook's object-model guard, set by IT policy.
- **LLM status is red:** start Ollama or fix its URL; for cloud providers check the key and, on a
  corporate network, tick *Use proxy* (a PAC-only proxy needs its address typed in). For TLS errors
  behind an inspecting proxy, set `INBOX_CHAT_CA_BUNDLE`. For Custom LLM, *Nothing answers at …* means
  the address is wrong and *HTTP 401* the key; *"the server doesn't accept tool calls"* means tool calling
  is off on the server (see [Custom LLM](#custom-llm-your-organisations-own-ai-server)). If a "too many
  tokens" refusal still shows after the app's own retry, lower *Prompt limit* in Settings.
- **The microphone doesn't work:** Settings → Voice input → *Check the microphone…* checks Windows' privacy switches
  (and IT policy), lets you pick the microphone to use and tests the sound level without recording.
  Windows Settings → Privacy & security → Microphone: turn on *Microphone access* and *Let desktop apps
  access your microphone* (IT policy may lock this on company PCs).
- **"No sound reached the microphone":** Windows is recording from another input (or a muted one):
  Windows Settings → System → Sound → Input.
- **"Voice input is set to use Google Gemini, which needs a Gemini API key":** add the key, or choose
  Ollama under Settings → Voice input — see [Voice input](#voice-input). *API key rejected* or *Cannot
  reach Google Gemini* have the same causes as a red LLM light.
- **Voice input with Ollama:** an empty model list means no model on the server takes audio (pull one,
  e.g. `gemma4:e2b`); *"This Ollama server can't turn speech into text"* means its Ollama is too old for
  `/v1/audio/transcriptions`. A failed recording offers *Voice settings…* to go straight to the tab.

## Author

|                              |                                                        |
| ---------------------------- | ------------------------------------------------------ |
| **Author / Developer** | Adel F. Ahmed                                          |
| **Email**              | [adel.f.ahmed@gmail.com](mailto:adel.f.ahmed@gmail.com) |
| **Website**            | [www.adelahmed.com](https://www.adelahmed.com)          |
| **Issues**             | [Report a problem or suggest a feature](../../issues)   |

## License

[MIT](LICENSE) © 2026 Adel F. Ahmed. Not affiliated with Microsoft, OpenAI, Anthropic, Google or Moonshot.
