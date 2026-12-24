//! Inbox Chat desktop: chat with your mailbox (classic Outlook, or an on-premises Exchange server over EWS)
//! through a local Ollama model or a cloud LLM (OpenAI ChatGPT, Anthropic Claude, Google Gemini, Moonshot Kimi).
//! It can never send email — replies and new messages are saved to Drafts only.

pub mod account;
pub mod agent;
pub mod autofill;
pub mod budget;
pub mod ews;
pub mod context;
pub mod followup;
pub mod learn;
pub mod llm;
pub mod profile;
pub mod mail;
pub mod rtf;
#[cfg(windows)]
pub mod outlook;
pub mod settings;
pub mod source;
pub mod store;
pub mod text;
pub mod tools;
pub mod transfer;
pub mod voice;
pub mod winsys;

/// Sample mailbox for tests and `--demo` (try the app without Outlook).
pub mod fake_mail;

use agent::{display_history, health_for, ChatAgent};
#[cfg(not(windows))]
use mail::MailError;
use mail::MailStore;
use serde_json::{json, Value};
use settings::Settings;
use std::sync::{Arc, Mutex};
use store::Store;
use tools::MailTools;

pub struct AppState {
    agent: ChatAgent,
    store: Arc<Store>,
    /// The mail source in use (`switch`, as the tools see it).
    mail: Arc<dyn MailStore>,
    /// Outlook or Exchange: swapped by signing in to Exchange or going back to Outlook.
    switch: Arc<source::MailSwitch>,
    /// One chat turn at a time (single-user desktop app).
    chat_lock: Mutex<()>,
    storage_warning: Option<String>,
    learner: Learner,
    /// --demo: sample mailbox, in-memory storage.
    demo: bool,
    /// The SQLite file in use (None in demo mode or when it could not be opened); shown in Help.
    data_file: Option<String>,
}

const KV_WELCOME_DONE: &str = "welcome_done";

/// Background job that learns reply examples and correspondents from Outlook.
#[derive(Default)]
struct Learner {
    progress: std::sync::atomic::AtomicUsize,
    running: std::sync::atomic::AtomicBool,
    last: Mutex<Option<Value>>,
    trigger: Mutex<Option<std::sync::mpsc::Sender<()>>>,
}

fn run_learning(st: &AppState) -> Value {
    use std::sync::atomic::Ordering;
    let ctx = &st.agent.tools.ctx;
    let p = ctx.profile();
    st.learner.running.store(true, Ordering::Relaxed);
    st.learner.progress.store(0, Ordering::Relaxed);
    let started = chrono::Local::now().format("%Y-%m-%d %H:%M").to_string();
    let result = (|| -> Result<Value, String> {
        let mut out = json!({"at": started});
        if p.learning.enabled {
            let r = learn::learn(st.mail.as_ref(), &st.store, &p.style, &p.learning, &st.learner.progress).map_err(|e| e.to_string())?;
            out["scanned"] = json!(r.scanned);
            out["added"] = json!(r.added);
        } else {
            // Still index who the user writes to (recipient lookup), without storing reply text.
            let mut off = 0;
            while let Ok((batch, more)) = st.mail.sent_items(off, 25) {
                for it in &batch {
                    for (n, e) in &it.recipients {
                        let _ = st.store.add_contact(&it.entry_id, n, e, it.sent_at.as_deref());
                    }
                }
                off += batch.len();
                if !more || batch.is_empty() || off >= 400 {
                    break;
                }
            }
        }
        out["senders_added"] = json!(learn::index_senders(st.mail.as_ref(), &st.store, p.learning.days_back, 1500).map_err(|e| e.to_string())?);
        Ok(out)
    })();
    st.learner.running.store(false, Ordering::Relaxed);
    let v = result.unwrap_or_else(|e| json!({"at": started, "error": e}));
    *st.learner.last.lock().unwrap_or_else(|e| e.into_inner()) = Some(v.clone());
    v
}

/// Learn shortly after start, then every 30 minutes or when asked.
fn start_learner(st: Shared) {
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    *st.learner.trigger.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    std::thread::Builder::new().name("learner".into()).spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(4));
        loop {
            run_learning(&st);
            match rx.recv_timeout(std::time::Duration::from_secs(30 * 60)) {
                Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => break,
            }
        }
    }).expect("spawn learner");
}

type Shared = Arc<AppState>;

/// Run blocking work (Outlook COM, HTTP to the LLM, SQLite) off the UI thread.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| format!("internal error: {e}"))
}

#[tauri::command]
async fn health(state: tauri::State<'_, Shared>) -> Result<Value, String> {
    let st = state.inner().clone();
    blocking(move || {
        // "outlook" is the mailbox, whichever source it is ("source" says which).
        let outlook = match st.mail.list_folders(1) {
            Ok(f) => json!({"ok": true, "folders": f.len()}),
            Err(e) => json!({"ok": false, "error": e.to_string()}),
        };
        json!({"outlook": outlook, "source": st.switch.label(), "llm": st.agent.health(), "storage_warning": st.storage_warning})
    }).await
}

#[tauri::command]
fn get_settings(state: tauri::State<'_, Shared>) -> Value {
    state.agent.settings.public()
}

/// Version, demo mode, and whether this is a new installation (nothing set up or imported yet).
#[tauri::command]
fn app_info(state: tauri::State<'_, Shared>) -> Value {
    let st = state.inner();
    let first_run = !st.demo && st.agent.settings.never_saved() && st.agent.tools.ctx.never_saved()
        && st.store.kv_get(KV_WELCOME_DONE).ok().flatten().is_none();
    json!({"version": env!("CARGO_PKG_VERSION"), "demo": st.demo, "first_run": first_run, "data_file": st.data_file})
}

#[tauri::command]
fn welcome_done(state: tauri::State<'_, Shared>) -> Result<(), String> {
    state.store.kv_set(KV_WELCOME_DONE, "1").map_err(|e| e.to_string())
}

/// Save the LLM settings and profile to a JSON file the user picks. None if they cancel.
#[tauri::command]
async fn export_settings(app: tauri::AppHandle, window: tauri::Window, state: tauri::State<'_, Shared>,
                         include_keys: bool) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let st = state.inner().clone();
    blocking(move || {
        let name = format!("inbox-chat-settings-{}.json", chrono::Local::now().format("%Y-%m-%d"));
        let Some(path) = app.dialog().file().set_parent(&window).set_title("Export settings")
            .add_filter("Inbox Chat settings", &["json"]).set_file_name(&name).blocking_save_file() else { return Ok(None) };
        let path = path.into_path().map_err(|e| e.to_string())?;
        let data = transfer::export(&st.agent.settings, &st.agent.tools.ctx, include_keys);
        let text = serde_json::to_string_pretty(&data).map_err(|e| e.to_string())?;
        std::fs::write(&path, text).map_err(|e| format!("Could not write {}: {e}", path.display()))?;
        Ok(Some(path.display().to_string()))
    }).await?
}

/// Load a settings file the user picks. None if they cancel.
#[tauri::command]
async fn import_settings(app: tauri::AppHandle, window: tauri::Window, state: tauri::State<'_, Shared>) -> Result<Option<Value>, String> {
    use tauri_plugin_dialog::DialogExt;
    let st = state.inner().clone();
    blocking(move || {
        let Some(path) = app.dialog().file().set_parent(&window).set_title("Import settings")
            .add_filter("Inbox Chat settings", &["json"]).blocking_pick_file() else { return Ok(None) };
        let path = path.into_path().map_err(|e| e.to_string())?;
        let size = std::fs::metadata(&path).map_err(|e| format!("Could not read {}: {e}", path.display()))?.len();
        if size > transfer::MAX_FILE_BYTES {
            return Err("That file is too large to be an Inbox Chat settings file.".into());
        }
        let text = std::fs::read_to_string(&path).map_err(|e| format!("Could not read {}: {e}", path.display()))?;
        let data: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|e| format!("The file is not valid JSON: {e}"))?;
        let mut report = transfer::import(&st.agent.settings, &st.agent.tools.ctx, &data)?;
        let _ = st.store.kv_set(KV_WELCOME_DONE, "1");
        report["file"] = json!(path.display().to_string());
        Ok(Some(report))
    }).await?
}

#[tauri::command]
async fn save_settings(state: tauri::State<'_, Shared>, patch: Value) -> Result<Value, String> {
    let st = state.inner().clone();
    blocking(move || st.agent.settings.update(&patch)).await?
}

/// Check a provider with unsaved form values and list its models.
#[tauri::command]
async fn test_settings(state: tauri::State<'_, Shared>, patch: Value) -> Result<Value, String> {
    let st = state.inner().clone();
    blocking(move || st.agent.settings.preview(&patch).map(|cfg| health_for(&cfg))).await?
}

#[tauri::command]
async fn chat(state: tauri::State<'_, Shared>, conversation_id: Option<String>, message: String,
              viewing: Option<String>) -> Result<Value, String> {
    let st = state.inner().clone();
    blocking(move || {
        let message = message.trim().to_string();
        if message.is_empty() {
            return Err("empty message".to_string());
        }
        // Only pass on an id the registry knows (it came from the UI's own lists).
        let viewing = viewing.filter(|v| st.store.entry_id(v).ok().flatten().is_some());
        let _turn = st.chat_lock.lock().unwrap_or_else(|e| e.into_inner());
        let db = |e: rusqlite::Error| format!("Storage error: {e}");
        let existing = match &conversation_id {
            Some(id) if st.store.conversation_exists(id).map_err(db)? => Some(id.clone()),
            _ => None,
        };
        let history = match &existing {
            Some(id) => st.store.load_history(id).map_err(db)?,
            None => vec![],
        };
        let id = match existing {
            Some(id) => id,
            None => st.store.create_conversation(&text::truncate_chars(&message, 60)).map_err(db)?,
        };
        match st.agent.run_turn(&history, &message, Some(&id), viewing.as_deref()) {
            Ok(r) => {
                st.store.append_messages(&id, &r.new_messages).map_err(db)?;
                Ok(json!({"conversation_id": id, "reply": r.reply, "steps": r.steps, "provider": r.provider, "model": r.model,
                          "followups": agent::followups_from(&r.new_messages)}))
            }
            Err(e) => {
                if history.is_empty() {
                    let _ = st.store.delete_conversation(&id); // don't keep an empty conversation
                }
                Err(e.0)
            }
        }
    }).await?
}

/// How the provider's model takes the temperature, for the Settings panel (it changes with the model).
#[tauri::command]
fn temperature_rule(provider: String, model: String) -> Value {
    settings::temperature_rule_json(&provider, &model)
}

/// The Ollama models that can turn speech into text, on the voice server of the (unsaved) Settings form.
#[tauri::command]
async fn voice_models(state: tauri::State<'_, Shared>, patch: Value) -> Result<Value, String> {
    let st = state.inner().clone();
    blocking(move || {
        let cfg = st.agent.settings.preview(&patch)?;
        let url = cfg.voice_ollama_url();
        let listed = llm::Backend::new(&voice::ollama_cfg(&cfg, "")).and_then(|b| b.list_audio_models());
        Ok(match listed {
            Ok(models) => json!({"ok": true, "url": url, "models": models.iter().map(|(n, _)| n).collect::<Vec<_>>(),
                                 "labels": models.iter().map(|(n, l)| (n.clone(), json!(l))).collect::<serde_json::Map<String, Value>>()}),
            Err(e) => json!({"ok": false, "url": url, "error": e.0}),
        })
    }).await?
}

/// Voice input: a recording from the chat panel (base64 WAV) as text, transcribed by the engine chosen in
/// Settings (an Ollama server or Google Gemini). The recording only lives for this request.
#[tauri::command]
async fn transcribe(state: tauri::State<'_, Shared>, audio: String) -> Result<Value, String> {
    use base64::Engine;
    let st = state.inner().clone();
    blocking(move || {
        if audio.len() > voice::MAX_BASE64 {
            return Err("Recordings can be 3 minutes at most.".to_string());
        }
        let wav = base64::engine::general_purpose::STANDARD.decode(audio.trim())
            .map_err(|_| "The recording could not be read.".to_string())?;
        drop(audio);
        let cfg = st.agent.settings.get();
        let hints = if cfg.voice.name_hints { st.agent.tools.ctx.voice_hints(50) } else { vec![] };
        let t = voice::transcribe(&cfg, &wav, &hints)?;
        Ok(json!({"text": t.text, "seconds": t.secs, "auto_send": cfg.voice.auto_send}))
    }).await?
}

#[tauri::command]
async fn list_conversations(state: tauri::State<'_, Shared>) -> Result<Value, String> {
    let st = state.inner().clone();
    blocking(move || st.store.list_conversations(200).map(|c| json!(c)).map_err(|e| e.to_string())).await?
}

#[tauri::command]
async fn load_conversation(state: tauri::State<'_, Shared>, id: String) -> Result<Value, String> {
    let st = state.inner().clone();
    blocking(move || {
        let h = st.store.load_history(&id).map_err(|e| e.to_string())?;
        let mut messages = display_history(&h);
        // Items dismissed since this conversation took place are hidden.
        for m in messages.iter_mut() {
            for key in ["open", "closed"] {
                if let Some(list) = m.pointer_mut(&format!("/followups/{key}")).and_then(Value::as_array_mut) {
                    list.retain(|i| i["id"].as_str().and_then(|s| st.store.entry_id(s).ok().flatten())
                        .is_none_or(|eid| !st.store.followup_dismissed(&eid).unwrap_or(false)));
                }
            }
        }
        Ok(json!({"id": id, "messages": messages}))
    }).await?
}

#[tauri::command]
async fn delete_conversation(state: tauri::State<'_, Shared>, id: String) -> Result<(), String> {
    let st = state.inner().clone();
    blocking(move || st.store.delete_conversation(&id).map_err(|e| e.to_string())).await?
}

// ------------------------------------------------------------------------------ three-pane UI
fn resolve(st: &AppState, id: &str) -> Result<String, String> {
    st.agent.tools.long(&json!(id))
}

#[tauri::command]
async fn folders(state: tauri::State<'_, Shared>) -> Result<Value, String> {
    let st = state.inner().clone();
    blocking(move || st.mail.folder_tree(6).map(|t| json!(t)).map_err(|e| e.to_string())).await?
}

#[tauri::command]
async fn messages(state: tauri::State<'_, Shared>, folder: String, offset: Option<usize>) -> Result<Value, String> {
    let st = state.inner().clone();
    blocking(move || {
        let (mut rows, more) = st.mail.page(&folder, offset.unwrap_or(0), 50).map_err(|e| e.to_string())?;
        st.agent.tools.ctx.tag(&mut rows);
        Ok(json!({"folder": folder, "items": st.agent.tools.shorten(&rows)?, "has_more": more}))
    }).await?
}

#[tauri::command]
async fn open_message(state: tauri::State<'_, Shared>, id: String) -> Result<Value, String> {
    let st = state.inner().clone();
    blocking(move || {
        let eid = resolve(&st, &id)?;
        let full = st.mail.read_full(&eid).map_err(|e| e.to_string())?;
        let rel = st.agent.tools.ctx.classify(&full.to, &full.cc, &full.subject, &full.text);
        // Viewing marks the email read in Outlook (Profile → Learning & behaviour; on by default).
        let marked = full.unread && !full.is_draft && st.agent.tools.ctx.profile().mark_read
            && st.mail.mark_read(&eid).unwrap_or(false);
        let mut v = st.agent.tools.shorten(&[full])?.remove(0);
        v["tags"] = json!(rel.tags);
        v["matched"] = json!(rel.matched);
        if marked {
            v["unread"] = json!(false);
            v["marked_read"] = json!(true);
        }
        Ok(v)
    }).await?
}

// ------------------------------------------------------------------------------ profile, learning, insights
#[tauri::command]
async fn get_profile(state: tauri::State<'_, Shared>) -> Result<Value, String> {
    let st = state.inner().clone();
    blocking(move || st.agent.tools.ctx.public()).await
}

#[tauri::command]
async fn save_profile(state: tauri::State<'_, Shared>, profile: Value) -> Result<Value, String> {
    let st = state.inner().clone();
    blocking(move || {
        let p: profile::Profile = serde_json::from_value(profile).map_err(|e| format!("Invalid profile: {e}"))?;
        st.agent.tools.ctx.save(p)?;
        Ok(st.agent.tools.ctx.public())
    }).await?
}

/// Profile → "Fill in from my emails": the LLM's suggestions for the About me & department fields, from a
/// sample of recent emails. Nothing is saved; the dialog shows them for review.
#[tauri::command]
async fn profile_autofill(state: tauri::State<'_, Shared>) -> Result<Value, String> {
    let st = state.inner().clone();
    blocking(move || autofill::suggest(&st.agent.settings, st.mail.as_ref(), &st.agent.tools.ctx)).await?
}

// ------------------------------------------------------------------------------------------ mailbox source
/// The mailbox settings for the Mailbox window (never the password: only whether one is saved).
#[tauri::command]
fn get_mailbox(state: tauri::State<'_, Shared>) -> Value {
    let st = state.inner();
    let acc = account::Account::load(&st.store);
    let has_password = st.store.secret_get(account::PASSWORD_SECRET).ok().flatten().is_some();
    json!({"account": acc.public(has_password), "active": st.switch.label(), "demo": st.demo})
}

/// Put a new mail source in place: no chat turn runs meanwhile; learned data keyed by the old source's item
/// ids is forgotten when the mailbox changed, then learning starts again.
fn switch_source(st: &AppState, mail: Arc<dyn MailStore>, label: &str, mailbox_changed: bool) {
    let _turn = st.chat_lock.lock().unwrap_or_else(|e| e.into_inner());
    st.switch.set(mail, label);
    st.agent.tools.ctx.reset_identity();
    if mailbox_changed {
        let _ = st.store.forget_mailbox_items();
    }
    if let Some(tx) = &*st.learner.trigger.lock().unwrap_or_else(|e| e.into_inner()) {
        let _ = tx.send(());
    }
}

/// Sign in to Exchange with the Mailbox window's values and, if it works, use Exchange from now on.
/// `password`: typed now (else the saved one, for the same server and user). `trust`: the SHA-256 of the
/// certificate the user chose to trust after seeing it. A refused sign-in is reported, never retried.
fn connect_exchange(st: &AppState, form: &Value, password: Option<String>, trust: Option<String>) -> Result<Value, String> {
    use ews::EwsErr;
    let saved = account::Account::load(&st.store);
    let mut acc = saved.with_file_section(form)?;
    acc.source = "exchange".into();
    if let Some(pin) = trust.map(|t| ews_pin(&t)).filter(|t| t.len() == 64) {
        acc.security = "tls_trusted".into();
        acc.pinned_sha256 = pin;
    }
    acc.validate_exchange()?;
    let same_login = saved.server.trim() == acc.server.trim() && saved.port == acc.port && saved.login() == acc.login();
    let typed = password.filter(|p| !p.is_empty());
    let had_saved = account::load_password(&st.store).is_some();
    let password = typed.or_else(|| (acc.auth == "password" && same_login).then(|| account::load_password(&st.store)).flatten());
    if acc.auth == "password" && password.is_none() {
        return Err("Enter your password.".into());
    }
    let mail = source::exchange(&acc, password.as_deref(), account::forget_if_saved(st.store.clone(), password.clone()))?;
    let (name, email) = match mail.sign_in() {
        Ok(me) => me,
        Err(EwsErr::Certificate(c)) => return Ok(json!({"ok": false, "certificate": *c})),
        Err(EwsErr::Auth(m)) => {
            // A refused saved password has been forgotten by `account::forget_if_saved`: trying it again could lock the account.
            let forgotten = had_saved && account::load_password(&st.store).is_none();
            return Ok(json!({"ok": false, "auth": true, "error": m, "password_forgotten": forgotten}));
        }
        Err(e) => return Ok(json!({"ok": false, "error": e.to_string()})),
    };
    acc.display_name = if name.trim() == email.trim() { String::new() } else { name.trim().to_string() };
    let changed = !saved.is_exchange() || !saved.email.eq_ignore_ascii_case(&acc.email) || saved.endpoint().ok() != acc.endpoint().ok();
    acc.save(&st.store)?;
    match (&password, acc.auth.as_str()) {
        (Some(p), "password") => account::save_password(&st.store, p)?,
        _ => account::forget_password(&st.store),
    }
    switch_source(st, Arc::new(mail), "Exchange", changed);
    Ok(json!({"ok": true, "display_name": name, "email": email}))
}

fn ews_pin(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_hexdigit()).map(|c| c.to_ascii_lowercase()).collect()
}

#[tauri::command]
async fn mailbox_connect(state: tauri::State<'_, Shared>, account: Value, password: Option<String>,
                         trust: Option<String>) -> Result<Value, String> {
    let st = state.inner().clone();
    if st.demo {
        return Err("Demo mode uses the sample mailbox; restart the app without --demo to connect a mailbox.".into());
    }
    blocking(move || connect_exchange(&st, &account, password, trust)).await?
}

/// Go back to classic Outlook. `forget_password`: also delete the saved Exchange password.
#[tauri::command]
async fn mailbox_use_outlook(state: tauri::State<'_, Shared>, forget_password: Option<bool>) -> Result<Value, String> {
    let st = state.inner().clone();
    if st.demo {
        return Err("Demo mode uses the sample mailbox; restart the app without --demo to connect a mailbox.".into());
    }
    blocking(move || {
        let mut acc = account::Account::load(&st.store);
        let was_exchange = acc.is_exchange();
        acc.source = "outlook".into();
        acc.save(&st.store)?;
        if forget_password.unwrap_or(false) {
            account::forget_password(&st.store);
        }
        if was_exchange || st.switch.label() != "Outlook" {
            switch_source(&st, mail_store(), "Outlook", was_exchange);
        }
        Ok(json!({"ok": true}))
    }).await?
}

/// The mail source to start with: Exchange when chosen (offline until signed in if no password is saved).
fn initial_source(store: &Arc<Store>) -> (Arc<dyn MailStore>, &'static str) {
    let acc = account::Account::load(store);
    if !acc.is_exchange() {
        return (mail_store(), "Outlook");
    }
    let password = account::load_password(store);
    match source::exchange(&acc, password.as_deref(), account::forget_if_saved(store.clone(), password.clone())) {
        Ok(m) => (Arc::new(m), "Exchange"),
        Err(e) => (Arc::new(source::Offline(e)), "Exchange"),
    }
}

#[tauri::command]
fn learning_status(state: tauri::State<'_, Shared>) -> Value {
    use std::sync::atomic::Ordering;
    let st = state.inner();
    json!({
        "running": st.learner.running.load(Ordering::Relaxed),
        "scanned": st.learner.progress.load(Ordering::Relaxed),
        "examples": st.store.example_count().unwrap_or(0),
        "contacts": st.store.contact_count().unwrap_or(0),
        "last": *st.learner.last.lock().unwrap_or_else(|e| e.into_inner()),
    })
}

#[tauri::command]
fn learn_now(state: tauri::State<'_, Shared>) -> Result<(), String> {
    match &*state.learner.trigger.lock().unwrap_or_else(|e| e.into_inner()) {
        Some(tx) => tx.send(()).map_err(|_| "The learner has stopped.".to_string()),
        None => Err("Learning is not running.".into()),
    }
}

#[tauri::command]
async fn forget_learning(state: tauri::State<'_, Shared>) -> Result<(), String> {
    let st = state.inner().clone();
    blocking(move || st.store.forget_learning().map_err(|e| e.to_string())).await?
}

#[tauri::command]
async fn insights(state: tauri::State<'_, Shared>, id: String, force: Option<bool>) -> Result<Value, String> {
    let st = state.inner().clone();
    blocking(move || {
        let eid = resolve(&st, &id)?;
        st.agent.insights(&eid, force.unwrap_or(false)).map(|i| json!(i))
    }).await?
}

/// Hide a follow-up item from all future follow-up lists (or bring it back).
#[tauri::command]
async fn dismiss_followup(state: tauri::State<'_, Shared>, id: String, dismissed: Option<bool>) -> Result<Value, String> {
    let st = state.inner().clone();
    blocking(move || {
        let eid = resolve(&st, &id)?;
        st.store.set_followup_dismissed(&eid, dismissed.unwrap_or(true)).map_err(|e| e.to_string())?;
        Ok(json!({"dismissed_count": st.store.dismissed_followup_count().unwrap_or(0)}))
    }).await?
}

#[tauri::command]
async fn restore_followups(state: tauri::State<'_, Shared>) -> Result<usize, String> {
    let st = state.inner().clone();
    blocking(move || st.store.restore_all_followups().map_err(|e| e.to_string())).await?
}

/// Save the (possibly edited) suggested reply as a draft in the user's style.
#[tauri::command]
async fn save_reply(state: tauri::State<'_, Shared>, id: String, body: String, greeting_name: Option<String>,
                    reply_all: Option<bool>) -> Result<Value, String> {
    let st = state.inner().clone();
    blocking(move || {
        if body.trim().is_empty() {
            return Err("The reply is empty.".to_string());
        }
        let eid = resolve(&st, &id)?;
        let ctx = &st.agent.tools.ctx;
        let text = ctx.draft(&body, greeting_name.filter(|g| !g.trim().is_empty()));
        let d = st.mail.create_reply_draft(&eid, &text, reply_all.unwrap_or(false)).map_err(|e| e.to_string())?;
        st.agent.tools.processed(&eid);
        let sid = st.store.short_id(&d.entry_id).map_err(|e| e.to_string())?;
        let _ = st.store.log_draft(None, "suggested", &sid, &d.subject, &d.to);
        Ok(json!({"id": sid, "subject": d.subject, "to": d.to}))
    }).await?
}

#[tauri::command]
async fn message_thread(state: tauri::State<'_, Shared>, id: String) -> Result<Value, String> {
    let st = state.inner().clone();
    blocking(move || {
        let msgs = st.mail.get_thread(&resolve(&st, &id)?, 30, 20_000).map_err(|e| e.to_string())?;
        Ok(json!(st.agent.tools.shorten(&msgs)?))
    }).await?
}

#[tauri::command]
async fn open_in_outlook(state: tauri::State<'_, Shared>, id: String) -> Result<(), String> {
    let st = state.inner().clone();
    blocking(move || st.mail.display(&resolve(&st, &id)?).map_err(|e| e.to_string())).await?
}

fn attachment_dir(short_id: &str) -> std::path::PathBuf {
    std::env::temp_dir().join("InboxChat").join("attachments").join(mail::safe_file_name(short_id))
}

/// File types Outlook itself blocks (Level 1): never launched from this app.
const BLOCKED_EXT: &[&str] = &[
    "ade", "adp", "app", "application", "appref-ms", "asp", "aspx", "asx", "bas", "bat", "bgi", "cab", "cer", "chm",
    "cmd", "cnt", "com", "cpl", "crt", "csh", "der", "diagcab", "exe", "fxp", "gadget", "grp", "hlp", "hpj", "hta",
    "htc", "inf", "ins", "isp", "its", "jar", "jnlp", "js", "jse", "ksh", "lnk", "mad", "maf", "mag", "mam", "maq",
    "mar", "mas", "mat", "mau", "mav", "maw", "mcf", "mda", "mdb", "mde", "mdt", "mdw", "mdz", "msc", "msh", "msh1",
    "msh2", "mshxml", "msh1xml", "msh2xml", "msi", "msix", "msixbundle", "msp", "mst", "msu", "ops", "osd", "pcd",
    "pif", "pl", "plg", "prf", "prg", "printerexport", "ps1", "ps1xml", "ps2", "ps2xml", "psc1", "psc2", "psd1",
    "psdm1", "pst", "py", "pyc", "pyo", "pyw", "pyz", "pyzw", "reg", "scf", "scr", "sct", "settingcontent-ms", "shb",
    "shs", "theme", "tmp", "url", "vb", "vbe", "vbp", "vbs", "vhd", "vhdx", "vsmacros", "vsw", "webpnp", "website",
    "ws", "wsb", "wsc", "wsf", "wsh", "xbap", "xll", "xnk",
];

fn extension(path: &std::path::Path) -> String {
    path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// Mark the saved file as downloaded from the internet, as Outlook does, so Office opens it in
/// Protected View and Windows SmartScreen applies.
fn mark_of_the_web(path: &std::path::Path) {
    let ads = format!("{}:Zone.Identifier", path.display());
    let _ = std::fs::write(ads, "[ZoneTransfer]\r\nZoneId=3\r\n");
}

fn save_attachment(st: &AppState, id: &str, index: i64) -> Result<std::path::PathBuf, String> {
    let path = st.mail.save_attachment(&resolve(st, id)?, index, &attachment_dir(id)).map_err(|e| e.to_string())?;
    mark_of_the_web(&path);
    Ok(path)
}

#[tauri::command]
async fn attachment_open(state: tauri::State<'_, Shared>, id: String, index: i64) -> Result<(), String> {
    let st = state.inner().clone();
    blocking(move || {
        let path = save_attachment(&st, &id, index)?;
        let ext = extension(&path);
        if BLOCKED_EXT.contains(&ext.as_str()) {
            let _ = std::fs::remove_file(&path);
            return Err(format!(".{ext} files can run code, so this app won't open them. Open the email in Outlook if you trust it."));
        }
        winsys::shell_open(&path.display().to_string())
    }).await?
}

#[tauri::command]
async fn attachment_preview(state: tauri::State<'_, Shared>, id: String, index: i64) -> Result<Value, String> {
    use base64::Engine;
    let st = state.inner().clone();
    blocking(move || {
        let path = save_attachment(&st, &id, index)?;
        let ext = extension(&path);
        let mime = match ext.as_str() {
            "png" => "image/png", "jpg" | "jpeg" => "image/jpeg", "gif" => "image/gif", "bmp" => "image/bmp",
            "webp" => "image/webp", "pdf" => "application/pdf",
            "txt" | "csv" | "log" | "md" | "json" | "xml" | "ics" | "vcf" | "tsv" => "text/plain",
            _ => return Ok(json!({"previewable": false, "name": path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()})),
        };
        let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
        if bytes.len() > 25 * 1024 * 1024 {
            return Ok(json!({"previewable": false, "name": path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default(),
                             "reason": "Too large to preview."}));
        }
        Ok(json!({"previewable": true, "mime": mime,
                  "name": path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default(),
                  "data": base64::engine::general_purpose::STANDARD.encode(bytes)}))
    }).await?
}

/// Open a web link from an email in the default browser (http/https only).
#[tauri::command]
async fn open_url(url: String) -> Result<(), String> {
    let lower = url.trim().to_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://")) {
        return Err("Only web links (http/https) can be opened.".into());
    }
    blocking(move || winsys::shell_open(url.trim())).await?
}

/// Fonts installed on this PC, A→Z (the Font list in Profile → Writing style).
#[tauri::command]
async fn system_fonts() -> Result<Vec<String>, String> {
    blocking(winsys::system_fonts).await
}

/// The Windows privacy switches that decide whether the app may use the microphone (Microphone check).
#[tauri::command]
fn mic_privacy() -> winsys::MicPrivacy {
    winsys::mic_privacy()
}

/// Open one of the Windows Settings pages the Microphone check links to ("microphone", "sound").
#[tauri::command]
async fn open_windows_settings(page: String) -> Result<(), String> {
    let target = winsys::settings_page(&page).ok_or("Unknown Settings page.")?;
    blocking(move || winsys::shell_open(target)).await?
}

#[cfg(windows)]
fn mail_store() -> Arc<dyn MailStore> {
    Arc::new(outlook::OutlookMail::start())
}

#[cfg(not(windows))]
fn mail_store() -> Arc<dyn MailStore> {
    struct NoOutlook;
    impl MailStore for NoOutlook {
        fn list_folders(&self, _: usize) -> mail::MailResult<Vec<mail::Folder>> { Err(no()) }
        fn list_messages(&self, _: &str, _: Option<i64>, _: bool, _: usize) -> mail::MailResult<Vec<mail::Summary>> { Err(no()) }
        fn search(&self, _: &str, _: &str, _: &[String], _: Option<i64>, _: usize) -> mail::MailResult<Vec<mail::Summary>> { Err(no()) }
        fn get_message(&self, _: &str) -> mail::MailResult<mail::Message> { Err(no()) }
        fn get_thread(&self, _: &str) -> mail::MailResult<Vec<mail::ThreadMsg>> { Err(no()) }
        fn list_drafts(&self, _: usize) -> mail::MailResult<Vec<mail::DraftInfo>> { Err(no()) }
        fn create_reply_draft(&self, _: &str, _: &str, _: bool) -> mail::MailResult<mail::SavedDraft> { Err(no()) }
        fn create_new_draft(&self, _: &str, _: &str, _: &str, _: &str) -> mail::MailResult<mail::SavedDraft> { Err(no()) }
    }
    fn no() -> MailError {
        MailError::Outlook("Outlook is only available on Windows.".into())
    }
    Arc::new(NoOutlook)
}

pub fn run() {
    // --demo (or INBOX_CHAT_DEMO=1): sample mailbox, nothing saved, real Outlook untouched.
    let demo = std::env::args().any(|a| a == "--demo") || std::env::var("INBOX_CHAT_DEMO").as_deref() == Ok("1");
    let path = Store::default_path();
    let (store, storage_warning, data_file) = if demo {
        (Store::memory().expect("in-memory SQLite"),
         Some("Demo mode: a sample mailbox, not your Outlook. Nothing is saved.".to_string()), None)
    } else {
        match Store::open(&path) {
            Ok(s) => (s, None, Some(path.display().to_string())),
            Err(e) => (
                Store::memory().expect("in-memory SQLite"),
                Some(format!("Could not open {} ({e}). Nothing will be saved this session.", path.display())),
                None,
            ),
        }
    };
    let store = Arc::new(store);
    let (first, label): (Arc<dyn MailStore>, &str) =
        if demo { (Arc::new(fake_mail::FakeMail::demo()), "Sample mailbox") } else { initial_source(&store) };
    let switch = Arc::new(source::MailSwitch::new(first, label));
    let mail: Arc<dyn MailStore> = switch.clone();
    let settings = Arc::new(Settings::load(store.clone()));
    let agent = ChatAgent::new(MailTools::new(mail.clone(), store.clone()), settings);
    if demo {
        // The sample user's profile, so the demo shows greetings, sign-off and relevance tags.
        let _ = agent.tools.ctx.save(fake_mail::sample_profile());
    }
    let state: Shared = Arc::new(AppState { agent, store, mail, switch, chat_lock: Mutex::new(()), storage_warning,
                                            learner: Learner::default(), demo, data_file });
    start_learner(state.clone());

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(state)
        // Voice input: the app's own page may use the microphone without WebView2 asking each time; it
        // records only after the user clicks 🎤 (or presses Ctrl+Space). Other permissions, and any other
        // page, get WebView2's normal handling. Email HTML can't ask: its iframe runs no scripts.
        .on_permission_request(|webview, kind| {
            use tauri::webview::{PermissionKind, PermissionResponse};
            let own_page = webview.url().ok().is_some_and(|u| u.host_str() == Some("tauri.localhost"));
            if kind == PermissionKind::Microphone && own_page { PermissionResponse::Allow } else { PermissionResponse::Default }
        })
        .invoke_handler(tauri::generate_handler![
            health, get_settings, save_settings, test_settings, temperature_rule, voice_models, chat, transcribe, app_info, welcome_done, export_settings, import_settings,
            list_conversations, load_conversation, delete_conversation,
            folders, messages, open_message, message_thread, open_in_outlook,
            attachment_open, attachment_preview, open_url, system_fonts, mic_privacy, open_windows_settings,
            get_profile, save_profile, profile_autofill, learning_status, learn_now, forget_learning, insights, save_reply,
            get_mailbox, mailbox_connect, mailbox_use_outlook,
            dismiss_followup, restore_followups
        ])
        .run(tauri::generate_context!())
        .expect("error while running Inbox Chat");
}
