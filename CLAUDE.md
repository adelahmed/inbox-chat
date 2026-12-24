# CLAUDE.md — Inbox Chat (Rust + Tauri 2)

Windows desktop client for **classic Outlook** or an **on-premises Exchange server** (EWS, no Outlook needed) with an
LLM assistant: folder tree + message list | reading
pane (✨ insights panel, body, attachments, thread history) | chat. Public, MIT-licensed; see README.md.
Machine- or person-specific notes, if any, live in `CLAUDE.local.md` (gitignored, loaded automatically).

## Hard rules

1. **Never send email.** No `Send` anywhere; `Disp::invoke` refuses any method named `send` — keep that
   guard. Writes = reply / forward / new **drafts** via `.Save()`, plus **mark as read** when an email is
   opened in the reading pane or the assistant reads/drafts for it (`Profile.mark_read`, default on).
   `read_full`/`get_message` themselves never change `UnRead`. Any other write capability (move, flag,
   categorize, delete) must be proposed to the maintainer first; never add delete.
   - **Forwarding a meeting invitation** (Class 26/53–57) creates a normal email "FW: subject" with the
     invitation attached as an Outlook item (`Attachments.Add(item, olEmbeddeditem=5)`) and a details block
     (`text::invitation_details`, Arabic/RTL or English); never `MeetingItem.Forward()`. See `build_forward`.
   - Other drafts are written by `write_message`: HTMLBody for mail; items without HTMLBody via the hidden
     Word editor (`GetInspector.WordEditor`), closed after Save; plain Body as a last resort.
   - **Exchange (EWS):** `ews::soap::guard_request` allows only the read operations, `CreateItem`
     `MessageDisposition="SaveOnly"` into drafts, and `UpdateItem` of a draft's body or `IsRead`; it runs in
     `EwsClient::call` **and** in every transport right before bytes go out (keep both). Busy retries are for
     reads only; **writes are never retried** (a duplicate draft is worse than an error). Mark-as-read sends
     `SuppressReadReceipts="true"`. A meeting invitation is forwarded as a new message with the item attached
     (MIME → ItemAttachment, else an `.eml` file).
2. **Outlook not running:** `Conn::namespace` checks for OUTLOOK.EXE (Toolhelp) and, if absent, starts
   classic Outlook via ShellExecute `outlook.exe /recycle` (minimized, no focus), then polls `connect()` for
   up to 90 s; at most one relaunch every 2 min. Never rely on CoCreateInstance to start it (a hidden
   automation instance that dies with the app).
3. **Exchange sign-in: never retry a refused password** (it can lock the account). `WinHttp` sets `refused`
   and makes no further request; `account::forget_if_saved` deletes a refused saved password so no later start
   tries it; the Mailbox window never signs in by itself. Basic only over HTTPS; Negotiate > NTLM > Basic.
   The password is DPAPI-encrypted (`account::save_password`), never exported, never sent to the window.
   Untrusted certificates are shown (subject, issuer, dates, SHA-256) and trusted only by the user: the pin is
   the exact SHA-256, checked at `SENDING_REQUEST` and again before the body is written; a changed server or
   port clears it. The mail source is `source::MailSwitch` (Outlook / Exchange / Sample mailbox); switching
   to another mailbox clears learned data keyed by item ids (`Store::forget_mailbox_items`).
3a. **All COM goes through `OutlookMail::run`** (one STA thread, `CoInitializeEx`). Closures get `&Disp`
   (the Namespace) and return plain data — never let a `Disp` escape. **Writes use `run(false, …)`** so a
   reconnect can't duplicate a draft.
4. **Mail content goes only to the LLM provider chosen in Settings.** API keys stay in Rust:
   `Settings::public()` masks them; stored DPAPI-encrypted in SQLite. Settings files include keys only when
   the user ticks *Include API keys* (plain text; the UI warns).
   - **Custom LLM** (`settings::CUSTOM` = `"custom"`, added 24-Dec-2026 at the maintainer's request): an
     organisation's own OpenAI-compatible server (sovereign-AI platform, vLLM, gateway). **No default URL or
     model** (rule 7): the user enters both; `check_ready` refuses a save (and an import) that chooses it
     without them, while `preview` allows it so the form can list models. The key is optional (no
     `Authorization` header without one). `local: false`; Settings shows its own warning naming the host,
     the header a **server** badge.
   - **Voice input** (`voice.rs`) is the one other destination: the recording goes to the engine chosen in
     *Settings → Voice input*, whatever the chat provider — **an Ollama server** (`voice.engine = "ollama"`,
     added 21-Dec-2026 at the maintainer's request: `voice.ollama_url`, empty = the Ollama provider's
     server and proxy settings; `voice.ollama_model`, a model whose capabilities include "audio") or
     **Google Gemini** (`"gemini"`, approved 02-Dec-2026: the Gemini provider's key/URL/proxy) — with name
     hints (department name + keywords, ≤50 frequent correspondents' names, never addresses) unless
     `voice.name_hints` is off. The recording is never stored (memory, one request); only the transcript
     becomes the user's message. The page never calls a speech service itself: base64 WAV → `transcribe`
     command (CSP stays IPC-only). `voice.engine = "off"` hides the 🎤 button.
   - **No organisation's server in code, defaults, tests, docs or the exe** (see rule 7): examples use
     `localhost` or `gpu-server`; Ollama model names in fixtures are public library names.
5. **Reading pane safety:** email HTML renders in `<iframe sandbox="allow-same-origin">` (never add
   `allow-scripts`) with an inner CSP `img-src data:` (no remote pictures). Attachments opened with
   ShellExecute get a Zone.Identifier (MOTW, ZoneId=3); `BLOCKED_EXT` (Outlook's Level-1 list) is never
   launched. Keep tables at their own widths: no `overflow-wrap:anywhere` or `table{max-width}` in the
   frame CSS (they squeeze columns to a letter each); wide content scrolls sideways.
6. **Tests:** `cargo test --lib` must pass; extend `fake_mail.rs` + tests for every change. Real-Outlook
   checks go in `src/bin/outlook-selftest.rs` and must stay **read-only and print no mail content**
   (counts, lengths, yes/no only); `--ews` runs the same `mailbox_checks` on the Exchange account saved in
   the app. EWS is tested against `ews/fake.rs` (a fake Exchange that also runs the guard) and the WinHTTP
   transport against local `tiny_http` servers. UI checks: `--demo` only, so no real mail appears in screenshots.
7. **Nobody's personal or organisation data in code, defaults, tests or fixtures.** Defaults are neutral
   (writing style off, empty profile, Ollama on localhost). Tests and `--demo` use the fictional
   `fake_mail::sample_profile()` and sample mailbox. Personal setups belong in a user's settings file.
8. **The user's writing style is applied by code** (`profile::DraftText::render`, `text::insert_styled`),
   never left to the model. Greeting from the draft's real To recipients: 1 → `greeting_single` with
   `{name}` (Arabic «ل{name}» joins: ل+ال → لل), ≥2 → `greeting_multi`, a sole recipient matching a
   `special` entry → its greeting; then the sign-off; font, size and direction. Model-written greetings,
   salaam openers and sign-offs are stripped (`strip_own_greeting_signoff`).
9. **Recipients: never guess.** `UserContext::resolve_recipients`: address → as is; exactly one
   correspondent match (name, address local part, or Arabic↔Latin `translit_matches`) → their address;
   several → keep the name and return `candidates`; none → Outlook `Resolve()`. "Hassan ≠ حسين" is a test.
10. **Learning** is read-only on Outlook and local-only in SQLite (`reply_examples`, `contacts`). Examples
    go to the LLM only inside a prompt the user triggered (chat) or the ✨ panel (auto unless turned off).
11. **The open email is the chat's default context.** `ChatAgent::open_email` puts its header and body
    (quoted history stripped, ≤3000 chars) in the system prompt ("OPEN EMAIL — the default subject of
    every instruction"). User messages store `viewing`/`viewing_subject`; the wire prefixes them
    `[About open email [mN] «subject»]`. `MailTools::call_with(.., viewing)` → `target()` uses the open
    email when the model gives no id or "this/current"; an explicit id is never overridden.
12. **What the user did with an email:** `MailStore::related` = PR_LAST_VERB_EXECUTED/TIME (replied /
    replied to all / forwarded) + Sent Items & Drafts items with the same `thread-topic` (fallback: subject
    LIKE) dated after it. Exposed as the `find_related` tool and `last_action` in `read_full`.
13. **Follow-ups** (`followup.rs`): Sent Items requests (`is_request`: whole-word ask verbs with و/ف
    prefixes, request phrases, '?' outside links — no bare nouns, no substrings) still waiting for a reply
    from a To recipient; shown for the last 10 days, still-waiting only, no status labels. Closed and
    dismissed rows are never re-checked.
14. **Settings files** (`transfer.rs`): `{"format": "inbox-chat-settings", "version": 1, "llm", "profile", "account"}`
    (`account` = Exchange server settings: never the password, the pin or the display name; importing it doesn't
    switch the source, signing in does).
    Import validates everything before saving anything; unknown providers are skipped with a note; a newer
    `version` is refused; missing keys keep the saved ones. The saved settings themselves get the same
    treatment on load (`settings::known_providers_only`): settings saved by a newer exe still load, minus its
    new providers (0.5.0 lacks this, so it loads settings saved by 0.6 only in part). New installations get a welcome dialog
    (`app_info.first_run`) offering import.
15. **Help stays current, in English and Arabic.** Every feature or behaviour change updates the matching
    page in `ui/help/` (English) **and** `ui/help/ar/` (Arabic, RTL) in the same change — introduction, user
    guide, configuration, data & privacy, troubleshooting, about: new options, buttons, defaults, data
    stored, what leaves the PC. Pages are plain HTML + the shared `help.css` (logical properties, so it works
    RTL), no scripts (CSP), same nav block on every page with a link to the other language's same page; web
    links open via `open_url` (handled in `app.js`). The UI is English, so Arabic pages name buttons in
    English inside `<span class="ui">` (an LTR island); Latin runs next to punctuation go in `<span class="en">`.
    Arabic wording: active voice (no المبني للمجهول; تم/يتم + مصدر is fine). Help opens in the language last
    read (`localStorage` `helpLang`), else Arabic when the Profile language is Arabic. Pictures in
    `ui/help/img/` come from `--demo` only. The Help footer shows `app_info.data_file`.

## Layout

```
src/lib.rs              Tauri commands (async → spawn_blocking), AppState, --demo, settings import/export dialogs
src/outlook/mod.rs      OutlookMail: COM thread + MailStore impl (folder tree, paging, read_full: HTMLBody or
                        RTFBody→HTML, inline cid images, attachments, forwards with Recipients.Resolve)
src/outlook/dispatch.rs Late-bound IDispatch (GetIDsOfNames/Invoke), OwnedVariant (VariantClear on drop), byte arrays
src/ews/mod.rs          EwsMail: MailStore over Exchange Web Services (port of the mobile edition); errors → MailError
src/ews/soap.rs         Envelope, XML helpers, guard_request (the never-send guard), EwsClient (busy retries for reads)
src/ews/requests.rs     Request bodies (FindItem paging, AQS search, GetConversationItems, ResolveNames, drafts, IsRead)
src/ews/parse.rs        Responses → Item / folders / attachments / names; ews/http.rs = WinHTTP transport (proxy, sign-in,
                        pinning); ews/fake.rs + ews/tests.rs = fake Exchange and its tests
src/account.rs          Exchange account (security tls / tls_trusted / none, auth password / windows), DPAPI password
src/source.rs           MailSwitch (the current mail source) + Offline store; exchange() builds the EWS store
src/autofill.rs         Profile → "Fill in from my emails" (40 received + 15 sent closings → suggested About-me fields)
src/winsys.rs           Windows helpers: installed fonts A→Z, microphone privacy (incl. IT policy), shell_open
src/rtf.rs              RTFBody → HTML: \fromhtml de-encapsulation ([MS-OXRTFEX] 2.2.3.2), plain RTF conversion
src/mail.rs             MailStore trait + data types; dasl_filter, split_recipients, safe_file_name
src/fake_mail.rs        Sample mailbox + sample_profile() (tests + --demo); address book with an ambiguous "Rania"
src/tools.rs            Tool specs (incl. find_recipient, find_related, find_followups) + dispatcher; short ids
src/profile.rs          Profile/Style/Learning, greeting rules, norm(), translit_matches(), classify() tags
src/context.rs          UserContext: profile store, whoami cache, draft(), tag(), resolve_recipients(), prompt_section()
src/learn.rs            parse_sent() (reply ↔ quoted original), learn(), index_senders(), similar()
src/followup.rs         Follow-up scan and list
src/llm.rs, agent.rs    Backends (Ollama native, Anthropic Messages, OpenAI-compatible incl. Custom LLM; JSON mode) + tool loop;
                        insights(); `openai_base` (full …/chat/completions URL → API base)
src/budget.rs           Prompt limits: token estimate, fit_history, shrink_result, limit_refusal (server messages)
src/settings.rs         Provider list + defaults, validation (`check_ready` on save), DPAPI, export; per-provider temperature + `temperature_rule`;
                        `VoiceCfg`; store.rs = SQLite schema
src/voice.rs            Voice input: WAV checks (length, silence), instruction, clean() (one line, «أم 3» → m3, no
                        "[silence]"), transcribe(): Ollama via Backend::transcribe_wav (/v1/audio/transcriptions,
                        multipart) or Gemini via Backend::complete_audio (OpenAI-compatible input_audio)
src/transfer.rs         Settings files (export / validated import)
src/bin/outlook-selftest.rs  read-only real-Outlook checks (--bodies, --followups, --related, --llm …)
ui/                     index.html, app.css, app.js (vanilla; esc() everything; dir="auto")
                        Settings dialog: tabs Chat model / Voice input / General (one Save; `showTab` keeps each
                        dialog's tabs to itself; save errors show in the footer, `#settings-msg`)
ui/help/                Help pages shown in the Help dialog (iframe; F1): index, guide, config, data,
                        troubleshooting, about + help.css, img/; ui/help/ar/ = the same six pages in Arabic.
                        Embedded in the exe with the rest of ui/
```

## Outlook COM notes

- Classic Outlook only (the new Outlook has no COM). Folder names are localized: resolve default folders
  with `GetDefaultFolder` / match by **EntryID** (`FolderNode.special`), never by name.
- `folder.Items` returns a **new collection on each access**: keep it in a variable before
  `Sort`/`Restrict`/`GetFirst`. COM collections are 1-based (`Disp::items`).
- **Don't `Restrict` on dates** (locale-dependent strings break on non-English Windows): sort newest
  first and stop at the cutoff in code. Keyword search uses DASL `@SQL=... LIKE '%term%'`, `'` → `''`.
- Exchange senders have X.500 addresses: resolve SMTP via GetExchangeUser → PR_SMTP_ADDRESS.
- `ReceivedTime` carries a misleading tz; drafts have the sentinel date 4501-01-01 (treated as none).
- Folders contain meeting items (Class 53–57) and others: filter supported classes.
- `Body` can be empty for HTML-only/protected mail → `body_text()` falls back to `html_to_text(HTMLBody)`.
  **Meeting items have no `HTMLBody`**: `html_body()` reads `RTFBody` (a byte array; usually `\fromhtml1`
  wrapping the original HTML) through `rtf::to_html`. `outlook-selftest --bodies` measures this.
- Reply drafts: `Reply()/ReplyAll()`, then the styled block goes at the top of HTMLBody with
  `font-family` **and** `mso-bidi-font-family` (Word takes Arabic text's font from the bidi properties).
  Signatures are not added by COM unless the draft is displayed.
- "Already replied": `PR_LAST_VERB_EXECUTED` (0x10810003) = 102/103, 104 = forwarded.
- `INSERT OR IGNORE` burns AUTOINCREMENT values in SQLite — `short_id` selects first.
- Outlook's object-model guard may show a security prompt on some machines — IT policy, not a bug.

## LLM notes

- History is stored in a neutral format and converted per provider (`llm.rs` header), so a conversation can
  switch provider. Every tool call gets an id, even from Ollama. On an LLM error the whole turn is rolled
  back (no assistant tool call without its results).
- **Within a turn, requests only append:** the system prompt (it contains the time) and the compacted
  history prefix are computed once per turn. Claude's thinking blocks are bound to everything before
  them, so they are echoed back unchanged (`raw`) within the turn and dropped from earlier turns.
  Exception: a provider with a **prompt limit** (below) — each request is fitted to it.
- **Prompt limit** (`ProviderCfg.prompt_limit`, tokens, 0 = not known; UI and `CUSTOM_LLM_PROMPT_LIMIT` for
  Custom LLM only; added 24-Dec-2026 after a gateway refused a 9,345-token prompt over its 8,000 limit).
  `budget.rs` estimates tokens from characters (no tokenizer: Latin ¼, Arabic ½, punctuation ½, digits 0.4
  per char; tools and per-message overhead counted), fills `usable()` = 85% of the limit, and
  `fit_history` shortens messages in order: earlier turns' tool results → earlier turns, oldest first and
  whole (keep the last one) → this turn's tool results (`shrink_result`: JSON stays JSON, long strings cut
  to a common cap, then list items from the end, plus a `shortened` note) → the last earlier turn → the
  user message itself. Callers size the system prompt: `ChatAgent::system_within` picks the most detailed
  `context::Detail::LEVELS` level (background, writing instructions, examples, open email 3000→600 chars)
  that, with the tools, fills ≤60% of the budget; the ✨ panel ≤40% and `fit_thread` for the email and its
  thread; autofill reads `room × 2` characters. **Learning:** a custom server's 400/413/422 that
  `budget::limit_refusal` recognises (gateway "Tokens in prompt: [N]. Maximum tokens: [L]", vLLM, OpenAI,
  TGI, "context_length_exceeded") → `Backend::learn`: the stated limit becomes the limit, the server's
  count ÷ our estimate becomes `scale` (0.5–4), and the request is refitted and resent (2 retries). The
  scale and limit are kept for the session in `llm::LEARNED` (by API base + model); callers save a newly
  stated limit with `Settings::remember_prompt_limit` (only for the same URL, never before the first save).
  When the limit changes mid-request, chat and the ✨ panel rebuild the system prompt and send once more.
- **Anthropic:** native Messages API, `anthropic-version: 2026-10-21` (sampling parameters are rejected:
  no temperature), `max_tokens` 16000, thinking left at the model default. `fallbacks: "default"` (beta
  `server-side-fallback-2026-07-01`) only for models that take it, only on api.anthropic.com. A
  `refusal` stop reason becomes an error. Tool ids are sanitized to `[A-Za-z0-9_-]`.
- **Temperature is per provider** (`ProviderCfg.temperature`, default 0.2, clamped to `ProviderInfo.temp_max`)
  and sent only when `settings::temperature_rule(provider, model)` says `Range`: `Fixed` (never sent) for
  Anthropic, Kimi (its current K3/K2.x models accept only their own value, "do not pass it" — Moonshot docs,
  Dec-2026), OpenAI GPT-5 / o-series and Gemini ≥ 3. The UI asks the `temperature_rule` command on every
  model change and greys the field out. A top-level `temperature` (settings saved or exported by ≤0.4) is
  applied to every provider on load/import; a provider's own value in the same patch wins.
- **OpenAI:** tool messages carry no `name`; `/models` is filtered to chat models.
- **Custom LLM:** OpenAI wire format; tool messages carry no `name` (strict OpenAI schema); temperature sent
  (`Range(2.0)`). The URL is stored as typed; `Backend::new` derives the API base with `openai_base` for every
  OpenAI-compatible provider. Errors: an empty URL fails in `Backend::new`, an empty model in `complete_with`;
  a 400 that refuses tools (vLLM without `--enable-auto-tool-choice`, see `tools_refused`) and a 404 get hints.
  `health()`: when `/models` is 404/405 it POSTs `{}` to `/chat/completions` (400/422 = the endpoint exists →
  `no_model_list: true`, the user types the model; 404 = "Nothing answers at …"). To check a real server,
  save it in the app and run `outlook-selftest --llm-tools` (no mail sent).
- **Gemini:** tool-call `extra_content` (thought signatures) must be echoed back (`extra`); empty tool
  schemas are dropped. **Kimi:** `reasoning_content` is passed back within the turn.
- **Ollama:** small models mangle long ids → short ids (`m1`…); `num_ctx` set explicitly; bodies are
  truncated and older tool results shortened (`compact`); `<think>…</think>` is stripped.
- Tool errors are returned as `{"error": ...}` JSON, never raised, so the model can recover. Keep the tool
  count small and descriptions short — local models degrade with many/verbose tools.
- **Voice input (Gemini):** Gemini's OpenAI-compatible `/chat/completions` takes
  `{"type": "input_audio", "input_audio": {"data": <base64>, "format": "wav"}}` (checked against the real API
  02-Dec-2026; `gemini-2.5-flash`, ~1.7 s for 10 s of speech, mixed Arabic/English kept as spoken). The page
  records with MediaRecorder (webm/opus) and converts to 16 kHz mono 16-bit WAV (decodeAudioData +
  OfflineAudioContext): WAV is in every Gemini audio format list, webm is not in all of them. The model
  writes «أم 3» for "m3" only some of the time, so `voice::clean` converts it; it also splits language
  switches onto new lines, so the text is joined. Name hints fix misheard names (a name that lost a letter
  came out right with the hint). The microphone is allowed for the app's own page (`tauri.localhost`) by
  `on_permission_request` in `lib.rs`, so WebView2 shows no prompt; Windows' microphone privacy switch
  still applies.
- **Voice input (Ollama):** `POST {voice server}/v1/audio/transcriptions`, multipart (`model`, `file` =
  the WAV, `response_format=json`, `temperature=0`, `language` only for "ar"/"en", `prompt` = the same
  instruction as Gemini's) → `{"text"}`; Ollama splits audio longer than the model's 30-s window. Per
  Ollama's docs `prompt` is used only by models without their own transcription instructions, so Gemma
  may ignore name hints; `voice::clean` still fixes m-ids. The model list (`voice_models` command,
  `llm::ollama_audio_models`) keeps models whose `/api/tags` capabilities include both "audio" and
  "completion" (embedding models may list "audio" too). 404 = no such model / Ollama too old, 400 = the
  model takes no audio: `voice::ollama_error` turns these into actionable messages. Not yet checked
  against a real server from the maintainer's personal PC (the Ollama server is on another network).

## Commands

```
cargo test --lib                         # all unit tests (no Outlook needed)
cargo run -- --demo                      # sample mailbox
cargo run --bin outlook-selftest [-- --bodies | --followups | --llm]   # read-only, counts only
cargo run --bin outlook-selftest -- --ews  # the same read-only checks on the Exchange account saved in the app
cargo run --bin outlook-selftest -- --voice clip.wav ["name; name"]  # transcribe a test WAV with the saved voice settings
cargo run --bin outlook-selftest -- --llm-tools  # saved chat provider: model list, a tool call, the tool result (made-up question)
cargo build --release                    # release exe; CI builds and publishes it on a v* tag
```

CI (`ci.yml`) runs on every push and pull request; a push to a branch other than `main` also uploads the debug
`inbox-chat.exe` + `outlook-selftest.exe` as the `InboxChat-debug` artifact (14 days), for PCs that can't build.

UI screenshots: launch with `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9333` and
Playwright `connect_over_cdp`, always with `--demo`. The page's CSP blocks Playwright's `wait_for_function`
(it evaluates strings): poll with `page.evaluate`. To fake backend answers (e.g. the Mailbox window's
certificate and refused-password flows), replace `window.__TAURI__` with `Object.defineProperty` (Tauri freezes
`__TAURI__.core`); `app.js` looks `invoke` up on every call. Voice input in the UI: add
`--use-fake-device-for-media-stream --use-file-for-fake-audio-capture=<clip.wav>%noloop` (no fake-UI flag: the
app's own permission handler must grant the microphone), point Gemini at a fake server with `save_settings` or
Ollama with `OLLAMA_URL` (a fake answering `/api/tags` and `/v1/audio/transcriptions`),
and set `WEBVIEW2_USER_DATA_FOLDER` to a scratch folder when another copy of the app is running (WebView2
refuses a second instance with different browser arguments on the same data folder). Native file dialogs (import/export) can be driven with
window messages to the dialog (WM_SETTEXT on edit 1001/1148, WM_COMMAND IDOK) — never with global
keystrokes or screen captures, which can reach other applications.

**Releasing:** bump `version` in `Cargo.toml` and `tauri.conf.json` (and the version and "what's new" line
under **Download** in `README.md`; its link always serves the latest release), then push tag `v<version>`;
`.github/workflows/release.yml` tests, builds and attaches `InboxChat.exe` (+ SHA-256) to the release.
