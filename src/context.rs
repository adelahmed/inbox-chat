//! Everything the app knows about the user, shared by the tools, the agent and the UI commands:
//! the saved profile, who they are in Outlook, styled drafts, relevance tags and learned examples.

use crate::learn::{format_examples, median_words, similar};
use crate::mail::{split_recipients, MailStore, Summary};
use crate::profile::{classify, name_matches, translit_matches, DraftText, Profile, Relevance};
use crate::store::{Contact, Example, Store};
use crate::text::truncate_chars;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex, RwLock};

const KV_PROFILE: &str = "profile";

/// How much of the profile goes into a prompt. `LEVELS[0]` is all of it; the others are for a server with a
/// small prompt limit (the agent takes the most detailed one that fits): the department background goes
/// first, then past replies, and the user's own writing instructions last. Sizes are in characters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Detail {
    pub background: usize,
    pub instructions: usize,
    pub examples: usize,
    pub example_chars: usize,
}

impl Detail {
    pub const LEVELS: [Detail; 4] = [
        Detail { background: 3500, instructions: crate::profile::INSTRUCTIONS_MAX, examples: 3, example_chars: 500 },
        Detail { background: 1500, instructions: 2000, examples: 2, example_chars: 300 },
        Detail { background: 600, instructions: 1000, examples: 1, example_chars: 200 },
        Detail { background: 0, instructions: 400, examples: 0, example_chars: 0 },
    ];
}

pub struct UserContext {
    pub store: Arc<Store>,
    pub mail: Arc<dyn MailStore>,
    profile: RwLock<Profile>,
    me: Mutex<Option<(String, String)>>,
}

impl UserContext {
    pub fn load(store: Arc<Store>, mail: Arc<dyn MailStore>) -> Self {
        let profile = store.kv_get(KV_PROFILE).ok().flatten()
            .and_then(|s| serde_json::from_str::<Profile>(&s).ok())
            .unwrap_or_default();
        UserContext { store, mail, profile: RwLock::new(profile), me: Mutex::new(None) }
    }

    pub fn profile(&self) -> Profile {
        self.profile.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Never saved on this PC (a new installation).
    pub fn never_saved(&self) -> bool {
        self.store.kv_get(KV_PROFILE).ok().flatten().is_none()
    }

    pub fn save(&self, p: Profile) -> Result<(), String> {
        let p = Self::normalize(p)?;
        let s = serde_json::to_string(&p).map_err(|e| e.to_string())?;
        self.store.kv_set(KV_PROFILE, &s).map_err(|e| format!("Could not save the profile: {e}"))?;
        *self.profile.write().unwrap_or_else(|e| e.into_inner()) = p;
        Ok(())
    }

    /// Tidy a profile and check it, without saving (also used to validate an import first).
    pub fn normalize(mut p: Profile) -> Result<Profile, String> {
        let clean = |v: &mut Vec<String>| { v.iter_mut().for_each(|s| *s = s.trim().to_string()); v.retain(|s| !s.is_empty()); };
        clean(&mut p.my_names);
        clean(&mut p.my_mentions);
        clean(&mut p.dept_keywords);
        clean(&mut p.dept_addresses);
        p.style.special.retain(|s| !s.matches.trim().is_empty() && !s.greeting.trim().is_empty());
        if p.style.font_family.trim().is_empty() {
            p.style.font_family = "Calibri".into();
        }
        p.language = p.language.trim().chars().take(40).collect();
        p.style.instructions = p.style.instructions.trim().chars().take(crate::profile::INSTRUCTIONS_MAX).collect();
        p.style.font_size_pt = p.style.font_size_pt.clamp(8.0, 36.0);
        if !p.style.greeting_single.contains("{name}") {
            return Err("The single-recipient greeting must contain {name}.".into());
        }
        p.learning.min_examples = p.learning.min_examples.clamp(1, 500);
        p.learning.days_back = p.learning.days_back.clamp(7, 3650);
        p.learning.max_examples = p.learning.max_examples.clamp(50, 5000);
        Ok(p)
    }

    /// Outlook's (display name, SMTP) for the mailbox owner; fetched once, retried while Outlook is down.
    pub fn detected(&self) -> Option<(String, String)> {
        let mut me = self.me.lock().unwrap_or_else(|e| e.into_inner());
        if me.is_none() {
            *me = self.mail.whoami().ok().filter(|(n, s)| !n.is_empty() || !s.is_empty());
        }
        me.clone()
    }

    /// Forget the detected owner: the mailbox source changed (Outlook ↔ Exchange).
    pub fn reset_identity(&self) {
        *self.me.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Names/addresses that mean "the user" in To/CC lines.
    pub fn me(&self) -> Vec<String> {
        let mut v = self.profile().my_names;
        if let Some((n, s)) = self.detected() {
            v.extend([n, s].into_iter().filter(|x| !x.is_empty()));
        }
        v
    }

    pub fn draft(&self, body: &str, greeting_name: Option<String>) -> DraftText {
        let p = self.profile();
        DraftText { body: body.to_string(), greeting_name, style: Some(p.style), me: self.me() }
    }

    pub fn classify(&self, to: &str, cc: &str, subject: &str, body: &str) -> Relevance {
        classify(&self.profile(), &self.me(), to, cc, subject, body)
    }

    pub fn tag(&self, rows: &mut [Summary]) {
        let (p, me) = (self.profile(), self.me());
        for r in rows {
            r.tags = classify(&p, &me, &r.to, &r.cc, &r.subject, &r.body_head).tags;
        }
    }

    /// Correspondents matching `name` (every word in their name or address), most frequent first,
    /// excluding the user.
    pub fn match_contacts(&self, name: &str) -> Vec<Contact> {
        let me = self.me();
        self.store.contacts(5000).unwrap_or_default().into_iter()
            .filter(|c| !me.iter().any(|m| m.eq_ignore_ascii_case(&c.email) || name_matches(&c.name, m)))
            .filter(|c| name_matches(&c.name, name) || name_matches(c.email.split('@').next().unwrap_or(""), name)
                        || translit_matches(&c.name, name))
            .collect()
    }

    /// Turn names into addresses before Outlook resolves them: an address is kept; a name matching
    /// exactly one correspondent becomes their address; several matches are never guessed (the name is
    /// kept and the candidates returned); no match is left for Outlook's address book.
    pub fn resolve_recipients(&self, field: &str) -> (String, Vec<(String, Vec<Contact>)>) {
        let mut out = Vec::new();
        let mut ambiguous = Vec::new();
        for name in split_recipients(field) {
            if name.contains('@') {
                out.push(name);
                continue;
            }
            let m = self.match_contacts(&name);
            match m.len() {
                1 => out.push(m[0].email.clone()),
                0 => out.push(name),
                _ => {
                    ambiguous.push((name.clone(), m.into_iter().take(5).collect()));
                    out.push(name);
                }
            }
        }
        (out.join("; "), ambiguous)
    }

    /// For the find_recipient tool.
    pub fn find_recipient(&self, name: &str) -> Value {
        let hits = self.match_contacts(name);
        if !hits.is_empty() {
            return json!({"matches": hits.into_iter().take(8).collect::<Vec<_>>()});
        }
        // Not among correspondents (or they aren't indexed yet): ask Outlook's address book; only a
        // unique match counts.
        if let Ok(Some((n, e))) = self.mail.resolve_name(name) {
            return json!({"matches": [{"name": n, "email": e, "count": 0, "source": "address book"}]});
        }
        let me = self.me();
        let frequent: Vec<Contact> = self.store.contacts(40).unwrap_or_default().into_iter()
            .filter(|c| !me.iter().any(|m| m.eq_ignore_ascii_case(&c.email))).take(15).collect();
        json!({"matches": [], "frequent_contacts": frequent,
               "note": "No direct match; the name may be spelled differently (Arabic/English). Pick from \
                        frequent_contacts only if clearly the same person, otherwise ask the user."})
    }

    /// Names and terms that voice input should spell as the mailbox does: the department name and
    /// keywords, and the names (never addresses) of the `contacts` most frequent correspondents.
    pub fn voice_hints(&self, contacts: usize) -> Vec<String> {
        let p = self.profile();
        let mut out: Vec<String> = Vec::new();
        let mut push = |s: &str| {
            let s = s.trim();
            if !s.is_empty() && !s.contains('@') && s.chars().count() <= 60 && !out.iter().any(|o| o.eq_ignore_ascii_case(s)) {
                out.push(s.to_string());
            }
        };
        push(&p.dept_name);
        p.dept_keywords.iter().take(40).for_each(|k| push(k));
        let me = self.me();
        self.store.contacts(contacts + 10).unwrap_or_default().iter()
            .filter(|c| !me.iter().any(|m| m.eq_ignore_ascii_case(&c.email) || name_matches(&c.name, m)))
            .take(contacts)
            .for_each(|c| push(&c.name));
        out
    }

    pub fn example_count(&self) -> i64 {
        self.store.example_count().unwrap_or(0)
    }

    pub fn examples_for(&self, from: &str, subject: &str, text: &str, k: usize) -> Vec<Example> {
        let all = self.store.examples(self.profile().learning.max_examples).unwrap_or_default();
        similar(&all, from, subject, text, k)
    }

    /// The part of the system prompt about the user. `about` = (from, subject, text) of the email in
    /// focus, used to pick the most similar past replies.
    pub fn prompt_section(&self, about: Option<(&str, &str, &str)>) -> String {
        self.prompt_section_with(about, &Detail::LEVELS[0])
    }

    /// `prompt_section` with only as much of the profile as `detail` allows.
    pub fn prompt_section_with(&self, about: Option<(&str, &str, &str)>, detail: &Detail) -> String {
        let p = self.profile();
        let name = self.detected().map(|(n, _)| n).filter(|n| !n.is_empty()).unwrap_or_else(|| "the mailbox owner".into());
        let mut s = format!("\n\nAbout the user:\n- {name}{}{}.",
            if p.job_title.is_empty() { String::new() } else { format!(", {}", p.job_title) },
            if p.dept_name.is_empty() { String::new() } else { format!(", {}", p.dept_name) });
        if detail.background > 0 && !p.background.trim().is_empty() {
            s.push_str(&format!("\n\nDepartment background (use it to understand requests; don't recite it):\n{}",
                                truncate_chars(p.background.trim(), detail.background)));
        }
        s.push_str("\n\nPriorities: emails tagged to_you, mentions_you, department or request are addressed to the user or \
                    the department. When asked what needs attention, lead with those.");
        if p.style.enabled {
            let special: Vec<String> = p.style.special.iter()
                .map(|x| format!("«{}» for {}", x.greeting, x.matches.split('|').next().unwrap_or(""))).collect();
            s.push_str(&format!(
                "\n\nWriting style — the app adds these automatically to every draft, so do NOT write them yourself:\n\
                 - greeting «{single}» (one recipient), «{multi}» (several){special};\n\
                 - sign-off «{sign}»; font {font}{dir}.\n\
                 In create_*_draft `body`, write only the message itself: no greeting, no sign-off, no signature, and \
                 do not open with another salutation (such as «Dear …», «Hi …» or «السلام عليكم») — the greeting covers it.\n\
                 For one recipient pass `greeting_name`: how the user addresses them, with a title if the user uses one \
                 (e.g. \"Dr. Sara\", \"الأستاذ خالد\").",
                single = p.style.greeting_single.replace("{name}", "<name>"), multi = p.style.greeting_multi,
                special = if special.is_empty() { String::new() } else { format!(", {}", special.join(", ")) },
                sign = p.style.signoff.replace('\n', " "), font = p.style.font_family,
                dir = if p.style.rtl { ", right-to-left" } else { "" }));
        }
        s.push_str(&match p.language.trim() {
            "" => "\n\nWrite drafts in the language of the email being answered unless the user asks otherwise.".to_string(),
            lang => format!("\n\nWrite drafts in {lang} unless the user asks for another language."),
        });
        let rules = p.style.instructions.trim();
        if detail.instructions > 0 && !rules.is_empty() {
            s.push_str(&format!(
                "\n\nThe user's own writing instructions — follow them in every draft, reply and suggested reply you \
                 write for the user (they take precedence over the general guidance above):\n{}",
                truncate_chars(rules, detail.instructions.min(crate::profile::INSTRUCTIONS_MAX))));
        }
        if detail.examples > 0 && p.learning.enabled && self.example_count() > 0 {
            let (from, subject, text) = about.unwrap_or(("", "", ""));
            let ex = self.examples_for(from, subject, text, detail.examples);
            let all = self.store.examples(300).unwrap_or_default();
            s.push_str(&format!(
                "\n\nThe user's replies are usually about {} words. Past replies by the user (imitate tone, length and \
                 phrasing, never copy facts):\n{}", median_words(&all), format_examples(&ex, detail.example_chars)));
        }
        s
    }

    /// Profile for the UI, plus what was detected and learned.
    pub fn public(&self) -> Value {
        let detected = self.detected();
        json!({
            "profile": self.profile(),
            "defaults": Profile::default(),
            "detected_name": detected.as_ref().map(|d| d.0.clone()),
            "detected_email": detected.as_ref().map(|d| d.1.clone()),
            "examples": self.example_count(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake_mail::{sample_profile, FakeMail};

    #[test]
    fn voice_hints_spell_names_as_the_mailbox_does() {
        let ctx = UserContext::load(Arc::new(Store::in_memory()), Arc::new(FakeMail::seeded()));
        assert!(ctx.voice_hints(50).is_empty(), "nothing known yet");
        ctx.save(sample_profile()).unwrap();
        let s = &ctx.store;
        for (i, (name, email)) in [("Rania Saeed", "rania.saeed@example.com"), ("منى الخطيب", "mona.k@example.com"),
                                    ("Adel Ahmed", "adel@example.com"), ("", "noname@example.com"),
                                    ("rania saeed", "rania.h2@example.com")].iter().enumerate() {
            for n in 0..(5 - i) {
                s.add_contact(&format!("item{n}"), name, email, Some("2026-11-01")).unwrap();
            }
        }
        let hints = ctx.voice_hints(50);
        assert_eq!(hints, ["Customer Experience", "الخدمات المتميزة", "تجربة العملاء", "Rania Saeed", "منى الخطيب"],
                   "department name and keywords, then correspondents by frequency; not the user, no addresses, no duplicates");
        assert_eq!(ctx.voice_hints(1).last().map(String::as_str), Some("Rania Saeed"), "capped");
    }

    #[test]
    fn additional_instructions_reach_every_writing_prompt() {
        let ctx = UserContext::load(Arc::new(Store::in_memory()), Arc::new(FakeMail::seeded()));
        assert!(!ctx.prompt_section(None).contains("writing instructions"), "nothing when empty");
        let mut p = Profile::default();
        p.style.instructions = format!("  Avoid the passive voice.\n{}  ", "x".repeat(5000));
        ctx.save(p).unwrap();
        let saved = ctx.profile().style.instructions;
        assert!(saved.starts_with("Avoid the passive voice.") && saved.chars().count() == crate::profile::INSTRUCTIONS_MAX,
                "trimmed and capped");
        assert!(!ctx.profile().style.enabled, "style (greeting/sign-off) still off");
        let s = ctx.prompt_section(None);
        assert!(s.contains("writing instructions") && s.contains("Avoid the passive voice."), "used even with the style off");
        // Profiles saved before the field existed load with no instructions.
        let old: Profile = serde_json::from_value(json!({"style": {"enabled": true, "signoff": "Thanks"}})).unwrap();
        assert_eq!((old.style.instructions.as_str(), old.style.signoff.as_str()), ("", "Thanks"));
    }
}
