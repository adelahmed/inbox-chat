//! Profile → About me & department → "Fill in from my emails": the LLM reads a sample of recent received
//! emails (and the closing lines of the user's sent emails) and suggests the profile fields. Nothing is saved
//! here: the UI puts the suggestions in the form for the user to review, edit and save.

use crate::agent::strip_think;
use crate::context::UserContext;
use crate::llm::Backend;
use crate::mail::{split_recipients, MailStore};
use crate::settings::{Config, Settings};
use crate::text::{strip_quoted, truncate_chars};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;

/// Received emails read at most, and how much of each body goes into the prompt.
const MAX_EMAILS: usize = 40;
const BODY_CHARS: usize = 700;
const SENT_SAMPLES: usize = 15;

/// What the model suggested, cleaned up: the About me & department fields of `Profile`.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Suggestion {
    pub my_names: Vec<String>,
    pub my_mentions: Vec<String>,
    pub job_title: String,
    pub dept_name: String,
    pub dept_keywords: Vec<String>,
    pub dept_addresses: Vec<String>,
    pub background: String,
}

fn task(lang: &str) -> String {
    let lang = match lang.trim() { "" => "the language most of these emails are written in", l => l };
    format!("You help set up the profile of an email assistant. From the emails below, work out facts about the \
mailbox owner and their department. Return ONLY a JSON object (no prose, no code fence) with:
- \"my_names\": array — how the owner appears in To/CC lines (display names, other spellings or scripts of the same name); never a colleague;
- \"my_mentions\": array — short forms colleagues use for the owner inside email bodies, with any title (e.g. \"Dr. Sam\", \"د. سامي\");
- \"job_title\": the owner's job title, as written in their signature or by colleagues; \"\" if not shown;
- \"dept_name\": the owner's department or team; \"\" if not shown;
- \"dept_keywords\": array of 5–20 short terms that mark an email as being about the department: its names in each language, \
its projects, systems, services and recurring topics. No generic words such as \"meeting\", \"report\" or \"request\";
- \"dept_addresses\": array — distribution lists or shared mailboxes of the department seen in To/CC; [] if none;
- \"background\": 4–8 sentences in {lang} on what the department does: its responsibilities, projects, partners and the \
requests it usually receives. No personal data, no confidential figures, no names of individuals.
Use only what the emails show; never invent. Leave a field empty (\"\" or []) when the emails don't show it.")
}

/// The emails for the prompt, newest first, within `budget` characters. Returns (text, received emails used,
/// sent emails used).
pub fn sample(mail: &dyn MailStore, me: Option<&(String, String)>, budget: usize) -> (String, usize, usize) {
    let mut out = String::new();
    if let Some((name, smtp)) = me {
        out.push_str(&format!("Mailbox owner, as the mail server knows them: {name} <{smtp}>\n"));
    }
    let rows = mail.list_messages("inbox", Some(120), false, MAX_EMAILS * 2).unwrap_or_default();

    // Who keeps appearing in To/CC lines: the owner, their team and the department's lists.
    let mut seen: HashMap<String, usize> = HashMap::new();
    for r in &rows {
        for n in split_recipients(&r.to).into_iter().chain(split_recipients(&r.cc)) {
            *seen.entry(n).or_default() += 1;
        }
    }
    let mut common: Vec<(String, usize)> = seen.into_iter().filter(|(_, c)| *c >= 2).collect();
    common.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    if !common.is_empty() {
        out.push_str("\nNames that recur in the To/CC lines of received emails (times seen):\n");
        for (n, c) in common.iter().take(25) {
            out.push_str(&format!("- {n} ({c})\n"));
        }
    }

    // Closing lines of the owner's own emails: usually their name, title and department.
    let mut closings: Vec<String> = Vec::new();
    if let Ok((sent, _)) = mail.sent_items(0, SENT_SAMPLES) {
        for s in &sent {
            let own = strip_quoted(&s.body);
            let lines: Vec<&str> = own.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
            let tail = lines[lines.len().saturating_sub(6)..].join("\n");
            if !tail.is_empty() && !closings.contains(&tail) {
                closings.push(tail);
            }
        }
    }
    if !closings.is_empty() {
        out.push_str("\nLast lines of the owner's sent emails (signatures):\n");
        for c in closings.iter().take(5) {
            out.push_str(&format!("---\n{}\n", truncate_chars(c, 400)));
        }
    }

    out.push_str("\nReceived emails, newest first:\n");
    let mut used = 0;
    for r in rows.iter().take(MAX_EMAILS * 2) {
        if used >= MAX_EMAILS || out.chars().count() >= budget {
            break;
        }
        let Ok(m) = mail.get_message(&r.entry_id) else { continue };
        let body = truncate_chars(strip_quoted(&m.body).trim(), BODY_CHARS);
        let block = format!("\n### {}\nFrom: {} <{}>\nTo: {}\nCc: {}\nSubject: {}\n{}\n", used + 1, m.from_name, m.from, m.to,
                            if m.cc.is_empty() { "-" } else { &m.cc }, m.subject, body);
        if out.chars().count() + block.chars().count() > budget && used > 0 {
            break;
        }
        out.push_str(&block);
        used += 1;
    }
    (out, used, closings.len().min(5))
}

/// How many characters of email fit the model: a server with a prompt limit what fits in `room` estimated
/// tokens (2 characters to a token, as for Arabic); local models what their context window allows.
pub fn budget(cfg: &Config, room: Option<usize>) -> usize {
    if let Some(room) = room {
        return (room * 2).clamp(1500, 60_000);
    }
    if cfg.provider == "ollama" {
        ((cfg.num_ctx as usize).saturating_sub(3000) * 2).clamp(6000, 60_000)
    } else {
        60_000
    }
}

fn list(v: Option<&Value>, max_items: usize) -> Vec<String> {
    let raw: Vec<String> = match v {
        Some(Value::Array(a)) => a.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
        Some(Value::String(s)) => s.split(['\n', ';', '،']).map(String::from).collect(),
        _ => vec![],
    };
    let mut out: Vec<String> = Vec::new();
    for s in raw {
        let s: String = s.trim().trim_start_matches(['-', '•', '*']).trim().chars().take(100).collect();
        if !s.is_empty() && !out.iter().any(|o| o.eq_ignore_ascii_case(&s)) {
            out.push(s);
        }
    }
    out.truncate(max_items);
    out
}

/// Lenient parsing of the model's answer; `me` (the detected name and address) is left out of my_names,
/// since the app always adds it.
pub fn parse(content: &str, me: Option<&(String, String)>) -> Result<Suggestion, String> {
    let text = strip_think(content);
    let json_part = match (text.find('{'), text.rfind('}')) {
        (Some(a), Some(b)) if b > a => &text[a..=b],
        _ => return Err("The model did not return the profile fields. Try again, or try another model.".into()),
    };
    let v: Value = serde_json::from_str(json_part).map_err(|_| "The model's answer could not be read. Try again.".to_string())?;
    let s = |k: &str, n: usize| v.get(k).and_then(Value::as_str).unwrap_or("").trim().chars().take(n).collect::<String>();
    let mut my_names = list(v.get("my_names"), 10);
    if let Some((name, smtp)) = me {
        my_names.retain(|n| !n.eq_ignore_ascii_case(name) && !n.eq_ignore_ascii_case(smtp));
    }
    Ok(Suggestion {
        my_names,
        my_mentions: list(v.get("my_mentions"), 10),
        job_title: s("job_title", 100),
        dept_name: s("dept_name", 100),
        dept_keywords: list(v.get("dept_keywords"), 30),
        dept_addresses: list(v.get("dept_addresses"), 10),
        background: s("background", 3000),
    })
}

/// Read the sample, ask the model, and return the suggestions for the form.
pub fn suggest(settings: &Settings, mail: &dyn MailStore, ctx: &UserContext) -> Result<Value, String> {
    let cfg = settings.get();
    let backend = Backend::new(&cfg).map_err(|e| e.0)?;
    let me = ctx.detected();
    let task = task(&ctx.profile().language);
    let room = backend.prompt_budget().map(|r| r.saturating_sub(crate::budget::tokens(&task) + 30));
    let (emails, used, sent) = sample(mail, me.as_ref(), budget(&cfg, room));
    if used == 0 {
        return Err("No received emails to learn from: the Inbox is empty or the mailbox is not connected.".into());
    }
    let c = backend.complete_with(&task, &[json!({"role": "user", "content": emails})], &[], true);
    // A limit the server stated while refusing the prompt: saved, so the next prompts fit from the start.
    if let Some(limit) = backend.stated_limit() {
        let _ = settings.remember_prompt_limit(&backend.provider, backend.entered_url(), limit);
    }
    let c = c.map_err(|e| e.0)?;
    let fields = parse(&c.content, me.as_ref())?;
    Ok(json!({"fields": fields, "emails": used, "signatures": sent, "provider": backend.label, "model": backend.model}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_mail::FakeMail;
    use crate::store::Store;
    use std::sync::Arc;

    #[test]
    fn sample_has_recipients_signatures_and_bodies_within_budget() {
        let fake = FakeMail::demo();
        let me = ("Adel Ahmed".to_string(), "adel@example.com".to_string());
        let (text, used, _) = sample(&fake, Some(&me), 60_000);
        assert!(text.starts_with("Mailbox owner, as the mail server knows them: Adel Ahmed <adel@example.com>"));
        assert!(used > 3 && text.contains("### 1\nFrom: ") && text.contains("Received emails, newest first"), "{text}");
        assert!(text.contains("Names that recur in the To/CC lines"), "recurring recipients");
        let (small, few, _) = sample(&fake, None, 1500);
        assert!(few >= 1 && few < used && small.chars().count() < 1500 + BODY_CHARS + 300, "budget respected");
    }

    #[test]
    fn budget_follows_a_prompt_limit() {
        let cfg = crate::settings::Settings::load(Arc::new(Store::in_memory())).get();
        assert_eq!(budget(&cfg, Some(1000)), 2000, "2 characters to a token");
        assert_eq!(budget(&cfg, Some(10)), 1500, "room for at least one email");
        assert_eq!(budget(&cfg, Some(1_000_000)), 60_000);
    }

    #[test]
    fn parse_is_lenient_and_cleans_up() {
        let me = ("Adel Ahmed".to_string(), "adel@example.com".to_string());
        let answer = "<think>reading</think>Here you go:\n```json\n{\"my_names\": [\"Adel Ahmed\", \"عادل أحمد\", \"عادل أحمد\"], \
            \"my_mentions\": \"د. عادل\\nDr. Adel\", \"job_title\": \" Head of Customer Experience \", \"dept_name\": \"Customer Experience\", \
            \"dept_keywords\": [\"تجربة العملاء\", \"\", \"- Customer journey\"], \"dept_addresses\": [], \"background\": \"Runs research.\"}\n```";
        let s = parse(answer, Some(&me)).unwrap();
        assert_eq!(s.my_names, ["عادل أحمد"], "detected name left out, duplicates removed");
        assert_eq!(s.my_mentions, ["د. عادل", "Dr. Adel"], "a string becomes a list");
        assert_eq!((s.job_title.as_str(), s.dept_name.as_str()), ("Head of Customer Experience", "Customer Experience"));
        assert_eq!(s.dept_keywords, ["تجربة العملاء", "Customer journey"]);
        assert!(s.dept_addresses.is_empty() && s.background == "Runs research.");
        assert!(parse("I can't tell.", None).is_err());
        let many = json!({"dept_keywords": (0..50).map(|i| format!("k{i}")).collect::<Vec<_>>()}).to_string();
        assert_eq!(parse(&many, None).unwrap().dept_keywords.len(), 30, "capped");
    }

    #[test]
    fn suggest_asks_the_model_in_json_mode() {
        // A one-shot fake Ollama that records the request.
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}", server.server_addr().to_ip().unwrap().port());
        let seen = Arc::new(std::sync::Mutex::new(Value::Null));
        let s2 = seen.clone();
        std::thread::spawn(move || {
            if let Ok(mut req) = server.recv() {
                let mut body = String::new();
                let _ = req.as_reader().read_to_string(&mut body);
                *s2.lock().unwrap() = serde_json::from_str(&body).unwrap_or_default();
                let answer = json!({"message": {"role": "assistant", "content":
                    "{\"job_title\": \"Head of Customer Experience\", \"dept_name\": \"Customer Experience\", \"dept_keywords\": [\"تجربة العملاء\"], \"background\": \"x\"}"}});
                let _ = req.respond(tiny_http::Response::from_string(answer.to_string()));
            }
        });
        let store = Arc::new(Store::in_memory());
        let fake: Arc<dyn MailStore> = Arc::new(FakeMail::demo());
        let ctx = UserContext::load(store.clone(), fake.clone());
        let settings = crate::settings::Settings::load(store);
        settings.update(&json!({"providers": {"ollama": {"url": url}}})).unwrap();
        let r = suggest(&settings, fake.as_ref(), &ctx).unwrap();
        assert_eq!(r["fields"]["dept_name"], "Customer Experience");
        assert!(r["emails"].as_u64().unwrap() > 3);
        let req = seen.lock().unwrap().clone();
        assert_eq!(req["format"], "json", "JSON mode");
        assert!(req.get("tools").is_none());
        let sys = req["messages"][0]["content"].as_str().unwrap();
        assert!(sys.contains("dept_keywords") && sys.contains("never invent"));
        assert!(req["messages"][1]["content"].as_str().unwrap().contains("Received emails, newest first"));
    }
}
