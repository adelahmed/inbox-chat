//! The mailbox over **Exchange Web Services** (on-premises Exchange), without Outlook: the same `MailStore` as
//! `outlook::OutlookMail`, ported from the mobile edition (`lib/core/mail/ews/ews_mail_store.dart`).
//!
//! * Nothing here sends, moves or deletes. The only writes save drafts (`SaveOnly`, into Drafts) and mark email
//!   as read with read receipts suppressed; the guard in `soap.rs` refuses anything else.
//! * Writes are never retried; reads are retried only when the server says it is busy (`EwsClient::call`).
//! * Default folders are found by distinguished id ("inbox", "sentitems"), never by (localized) name.
//! * Times come from the server in UTC and are returned in local time, like Outlook's.

pub mod parse;
pub mod requests;
pub mod soap;

#[cfg(windows)]
pub mod http;

#[cfg(test)]
pub mod fake;
#[cfg(test)]
mod tests;

use crate::mail::*;
use crate::text::{char_len, clean_text, escape_html, has_arabic, html_to_text, insert_styled, invitation_details, strip_quoted, truncate_chars};
use parse::*;
use requests::{self as rq, Find, NewAttachment, Recipient};
use serde::Serialize;
use soap::{EwsClient, Transport};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The server's certificate, shown to the user when Windows doesn't trust it (or it changed after the user
/// trusted it).
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct CertInfo {
    pub host: String,
    pub subject: String,
    pub issuer: String,
    /// Local dates "YYYY-MM-DD".
    pub not_before: String,
    pub not_after: String,
    /// SHA-256 of the certificate (DER), lowercase hex: what "Trust this certificate" pins.
    pub sha256: String,
    /// Why it isn't trusted, in words.
    pub problem: String,
}

#[derive(Debug, Clone)]
pub enum EwsErr {
    /// Connection, HTTP or answer problems (the text says which).
    Server(String),
    /// An EWS error response code.
    Ews { code: String, detail: String, backoff_ms: Option<u64> },
    /// The never-send guard refused the request: nothing went to the server.
    Refused(String),
    /// The server refused the sign-in. Never retried (a retried wrong password can lock the account).
    Auth(String),
    /// The server's certificate isn't trusted, or isn't the one the user trusted.
    Certificate(Box<CertInfo>),
    Mail(MailError),
}

impl From<MailError> for EwsErr {
    fn from(e: MailError) -> Self {
        EwsErr::Mail(e)
    }
}

/// An EWS response code in words, as a `MailError` the model and the user can act on.
fn describe(code: &str, detail: &str) -> MailError {
    let d = detail.trim();
    let d = if d.is_empty() { String::new() } else { format!(" ({})", truncate_chars(d, 200)) };
    if code == "ErrorFolderNotFound" {
        return MailError::NotFound("Folder not found.".into());
    }
    if code == "ErrorAttachmentNotFound" || code.starts_with("ErrorInvalidAttachmentId") {
        return MailError::NotFound("Attachment not found.".into());
    }
    if code.contains("NotFound") || code.starts_with("ErrorInvalidId") || code == "ErrorItemCorrupt" {
        return MailError::NotFound("Email not found (it may have been moved or deleted).".into());
    }
    match code {
        "ErrorServerBusy" => MailError::Outlook("The Exchange server is busy. Try again in a moment.".into()),
        "ErrorAccessDenied" => MailError::Outlook("Exchange denied access to this item.".into()),
        "ErrorIrresolvableConflict" | "ErrorStaleObject" | "ErrorChangeKeyRequiredForWriteOperations" =>
            MailError::Outlook("The item changed on the server. Try again.".into()),
        "ErrorInvalidRecipients" | "ErrorInvalidRecipientSubfilter" => MailError::Invalid(format!("A recipient is not valid.{d}")),
        "ErrorMessageSizeExceeded" => MailError::Invalid("The message is too large for the server.".into()),
        "ErrorQuotaExceeded" => MailError::Outlook("The mailbox is full.".into()),
        "ErrorMailboxStoreUnavailable" | "ErrorMailboxMoveInProgress" | "ErrorConnectionFailed" =>
            MailError::Outlook("The mailbox is not available right now. Try again later.".into()),
        _ => MailError::Outlook(format!("Exchange error {code}{d}")),
    }
}

impl From<EwsErr> for MailError {
    fn from(e: EwsErr) -> Self {
        match e {
            EwsErr::Mail(m) => m,
            EwsErr::Server(m) | EwsErr::Auth(m) => MailError::Outlook(m),
            EwsErr::Ews { code, detail, .. } => describe(&code, &detail),
            EwsErr::Refused(r) => MailError::Invalid(format!("Refused: {r}. The assistant never sends, moves or deletes email.")),
            EwsErr::Certificate(c) => MailError::Outlook(format!(
                "The Exchange server's certificate is not trusted ({}). Open Mailbox to check it.", c.problem)),
        }
    }
}

impl std::fmt::Display for EwsErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&MailError::from(self.clone()).to_string())
    }
}

type R<T> = Result<T, EwsErr>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Default folder names the tools accept (as with Outlook) → distinguished ids.
fn distinguished_of(name: &str) -> Option<&'static str> {
    Some(match name.trim().to_lowercase().as_str() {
        "inbox" => "inbox",
        "drafts" => "drafts",
        "sent" | "sent items" | "sentitems" => "sentitems",
        "deleted" | "deleted items" | "deleteditems" => "deleteditems",
        "outbox" => "outbox",
        "junk" | "junk email" | "junkemail" => "junkemail",
        _ => return None,
    })
}

/// `FolderNode::special` by distinguished id, in the order the folder list shows them.
const SPECIAL_NAMES: &[(&str, &str)] =
    &[("inbox", "inbox"), ("drafts", "drafts"), ("sentitems", "sent"), ("deleteditems", "deleted"), ("junkemail", "junk"), ("outbox", "outbox")];

const MAX_INLINE_BYTES: i64 = 15 * 1024 * 1024;
const BATCH: usize = 50;
const FOLDERS_FRESH: Duration = Duration::from_secs(120);

static BARE_ADDRESS: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^[^\s@<>]+@[^\s@<>]+\.[^\s@<>]+$").unwrap());
static NAMED_ADDRESS: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"^(.*?)\s*<([^\s@<>]+@[^\s@<>]+\.[^\s@<>]+)>$").unwrap());

/// The AQS query for a search. `words`: match all of them instead of the exact phrase.
pub fn aqs_query(q: &SearchQuery, words: Option<&[String]>) -> String {
    let quote = |s: &str| format!("\"{}\"", s.replace('"', " ").trim());
    let mut parts = Vec::new();
    match words {
        Some(ws) => parts.extend(ws.iter().map(|w| quote(w))),
        None if !q.query.trim().is_empty() => parts.push(quote(q.query.trim())),
        None => {}
    }
    if !q.sender.trim().is_empty() {
        parts.push(format!("from:{}", quote(q.sender.trim())));
    }
    if !q.recipient.trim().is_empty() {
        let r = quote(q.recipient.trim());
        parts.push(format!("(to:{r} OR cc:{r})"));
    }
    parts.join(" AND ")
}

/// "2026-11-18 10:00 – 11:00" (local), as the Outlook store writes a meeting's time.
fn meeting_when(start: Option<Time>, end: Option<Time>) -> Option<String> {
    let s = start?.with_timezone(&chrono::Local);
    let tail = end.map(|e| format!(" – {}", e.with_timezone(&chrono::Local).format("%H:%M"))).unwrap_or_default();
    Some(format!("{}{tail}", s.format("%Y-%m-%d %H:%M")))
}

fn image_mime(content_type: &str, name: &str) -> String {
    let ct = content_type.trim().to_ascii_lowercase();
    if ct.starts_with("image/") {
        return ct;
    }
    match name.rsplit('.').next().map(|e| e.to_ascii_lowercase()).as_deref() {
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("bmp") => "image/bmp",
        Some("webp") => "image/webp",
        _ => "image/png",
    }.into()
}

fn b64(s: &str) -> R<Vec<u8>> {
    use base64::Engine;
    let clean: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    base64::engine::general_purpose::STANDARD.decode(clean).map_err(|_| EwsErr::Server("The server sent an attachment that can't be decoded.".into()))
}

/// "Name <address>", or the address alone.
fn shown(r: &Recipient) -> String {
    if r.0.is_empty() || r.0 == r.1 { r.1.clone() } else { format!("{} <{}>", r.0, r.1) }
}

/// Replace `cid:` (any case) with `uri`.
fn replace_cid(html: &str, cid: &str, uri: &str) -> String {
    let re = regex::RegexBuilder::new(&format!("cid:{}", regex::escape(cid))).case_insensitive(true).build();
    match re {
        Ok(re) => re.replace_all(html, regex::NoExpand(uri)).into_owned(),
        Err(_) => html.replace(&format!("cid:{cid}"), uri),
    }
}

struct FolderIndex {
    /// Distinguished id → folder id.
    special: HashMap<String, String>,
    by_id: HashMap<String, EwsFolder>,
    /// Parent id ("" = top level) → mail folders, specials first, then by name.
    children: HashMap<String, Vec<String>>,
    loaded: Instant,
}

impl FolderIndex {
    fn new(special: HashMap<String, String>, all: Vec<EwsFolder>) -> Self {
        let all_ids: HashSet<String> = all.iter().map(|f| f.id.clone()).collect();
        let root = special.get("msgfolderroot").cloned().unwrap_or_default();
        let by_id: HashMap<String, EwsFolder> = all.into_iter().filter(|f| f.is_mail() && !f.id.is_empty()).map(|f| (f.id.clone(), f)).collect();
        let mut children: HashMap<String, Vec<String>> = HashMap::new();
        for f in by_id.values() {
            // A folder whose parent is not in the (deep) listing is a child of the root.
            let top = f.parent_id == root || !all_ids.contains(&f.parent_id);
            children.entry(if top { String::new() } else { f.parent_id.clone() }).or_default().push(f.id.clone());
        }
        let rank = |id: &str| SPECIAL_NAMES.iter().position(|(d, _)| special.get(*d).map(String::as_str) == Some(id)).unwrap_or(SPECIAL_NAMES.len());
        for list in children.values_mut() {
            list.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| by_id[a].name.to_lowercase().cmp(&by_id[b].name.to_lowercase())));
        }
        FolderIndex { special, by_id, children, loaded: Instant::now() }
    }

    fn kids(&self, id: &str) -> Vec<&EwsFolder> {
        self.children.get(id).map(|l| l.iter().filter_map(|i| self.by_id.get(i)).collect()).unwrap_or_default()
    }

    fn special_of(&self, id: &str) -> Option<String> {
        SPECIAL_NAMES.iter().find(|(d, _)| self.special.get(*d).map(String::as_str) == Some(id)).map(|(_, n)| n.to_string())
    }
}

/// Opens a web address in the user's browser (`display` opens the item in Outlook on the web).
pub type Opener = Box<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

pub struct EwsMail {
    client: EwsClient,
    /// The account's SMTP address.
    email: String,
    display_name: Mutex<String>,
    specials: Mutex<Option<HashMap<String, String>>>,
    folders: Mutex<Option<Arc<FolderIndex>>>,
    /// X.500 address → SMTP ("" when unknown).
    ex_smtp: Mutex<HashMap<String, String>>,
    /// Outlook on the web ("https://host/owa/"), for links the server gives relative to it.
    owa: String,
    open: Opener,
}

const SUMMARY_DETAIL: &[&str] = &["item:Body", "item:Attachments"];

const FULL_FIELDS: &[&str] = &[
    "item:Subject", "item:ItemClass", "item:DateTimeReceived", "item:DateTimeSent", "item:LastModifiedTime", "item:Importance",
    "item:Body", "item:TextBody", "item:Attachments", "item:ParentFolderId", "item:DisplayTo", "item:DisplayCc",
    "item:ConversationId", "message:From", "message:ToRecipients", "message:CcRecipients", "message:IsRead",
];

const DRAFT_FIELDS: &[&str] =
    &["item:Subject", "item:Body", "item:Attachments", "item:DisplayTo", "item:DisplayCc", "message:ToRecipients", "message:CcRecipients"];

impl EwsMail {
    pub fn new(transport: Box<dyn Transport>, email: &str, display_name: &str, owa: &str, open: Opener) -> Self {
        EwsMail {
            client: EwsClient::new(transport),
            email: email.trim().to_string(),
            display_name: Mutex::new(display_name.trim().to_string()),
            specials: Mutex::new(None),
            folders: Mutex::new(None),
            ex_smtp: Mutex::new(HashMap::new()),
            owa: owa.to_string(),
            open,
        }
    }

    /// Checks the connection and the sign-in (GetFolder Inbox) and reads the display name.
    /// Returns (display name, email). Errors keep their kind (`Auth`, `Certificate`, …) for the sign-in window.
    pub fn sign_in(&self) -> R<(String, String)> {
        let text = self.client.call(&rq::get_folder(&["inbox"]), false)?;
        soap::with_response(&text, |r| soap::first_message(r).map(|_| ()))?;
        lock(&self.display_name).clear();
        self.me()
    }

    fn call(&self, body: &str) -> R<String> {
        self.client.call(body, false)
    }

    fn write(&self, body: &str) -> R<String> {
        self.client.call(body, true)
    }

    // ============================================================================================ folders
    fn special_ids(&self) -> R<HashMap<String, String>> {
        if let Some(s) = lock(&self.specials).as_ref() {
            return Ok(s.clone());
        }
        let msgs = per_message(&self.call(&rq::get_folder(rq::DISTINGUISHED))?, folders_of)?;
        let mut out = HashMap::new();
        let mut inbox_err = None;
        for (i, m) in msgs.into_iter().enumerate().take(rq::DISTINGUISHED.len()) {
            match m {
                Ok(fs) => {
                    if let Some(f) = fs.into_iter().next().filter(|f| !f.id.is_empty()) {
                        out.insert(rq::DISTINGUISHED[i].to_string(), f.id);
                    }
                }
                Err(e) if rq::DISTINGUISHED[i] == "inbox" => inbox_err = Some(e),
                Err(_) => {}
            }
        }
        if !out.contains_key("inbox") {
            return Err(inbox_err.unwrap_or_else(|| EwsErr::Server("Exchange did not return the Inbox.".into())));
        }
        *lock(&self.specials) = Some(out.clone());
        Ok(out)
    }

    fn index(&self, refresh: bool) -> R<Arc<FolderIndex>> {
        if !refresh {
            if let Some(i) = lock(&self.folders).as_ref().filter(|i| i.loaded.elapsed() < FOLDERS_FRESH) {
                return Ok(i.clone());
            }
        }
        let special = self.special_ids()?;
        let mut all = Vec::new();
        loop {
            let page = find_folders(&self.call(&rq::find_folder(all.len(), 500))?)?;
            let (n, last) = (page.items.len(), page.includes_last);
            all.extend(page.items);
            if last || n == 0 || all.len() >= 5000 {
                break;
            }
        }
        let idx = Arc::new(FolderIndex::new(special, all));
        *lock(&self.folders) = Some(idx.clone());
        Ok(idx)
    }

    /// A folder path ("Inbox", "Inbox/Projects", "sent", "علبة الوارد/…") → a folder reference for requests
    /// (a distinguished id or a folder id).
    fn folder_ref(&self, path: &str) -> R<String> {
        let parts: Vec<&str> = path.split(['/', '\\']).map(str::trim).filter(|p| !p.is_empty()).collect();
        if parts.is_empty() {
            return Ok("inbox".into());
        }
        let dist = distinguished_of(parts[0]);
        if let (Some(d), 1) = (dist, parts.len()) {
            return Ok(d.into());
        }
        for refresh in [false, true] {
            let idx = self.index(refresh)?;
            let (mut cur, mut cur_name, mut rest) = (String::new(), "the mailbox".to_string(), &parts[..]);
            if let Some(d) = dist {
                let id = idx.special.get(d).ok_or_else(|| MailError::NotFound(format!("Folder '{}' not found.", parts[0])))?;
                cur = id.clone();
                cur_name = idx.by_id.get(id).map(|f| f.name.clone()).unwrap_or_else(|| parts[0].to_string());
                rest = &parts[1..];
            }
            let mut missing = None;
            for name in rest {
                match idx.kids(&cur).into_iter().find(|k| k.name.to_lowercase() == name.to_lowercase()) {
                    Some(hit) => {
                        cur = hit.id.clone();
                        cur_name = hit.name.clone();
                    }
                    None => {
                        missing = Some(*name);
                        break;
                    }
                }
            }
            match missing {
                None => return Ok(if cur.is_empty() { "msgfolderroot".into() } else { cur }),
                Some(m) if refresh => {
                    let names: Vec<String> = idx.kids(&cur).iter().map(|k| k.name.clone()).collect();
                    let avail = if names.is_empty() { "(none)".into() } else { names.join(", ") };
                    return Err(MailError::NotFound(format!("Folder '{m}' not found under '{cur_name}'. Available: {avail}")).into());
                }
                Some(_) => {}
            }
        }
        Err(MailError::NotFound(format!("Folder '{path}' not found.")).into())
    }

    fn is_drafts(&self, folder_ref: &str) -> R<bool> {
        Ok(folder_ref == "drafts" || self.special_ids()?.get("drafts").map(String::as_str) == Some(folder_ref))
    }

    // ============================================================================================ lists
    /// Text bodies and attachment lists of `ids`, in batches; None where an item is gone.
    fn details(&self, ids: &[String], extra: &[&str]) -> R<Vec<Option<Item>>> {
        let fields: Vec<&str> = SUMMARY_DETAIL.iter().chain(extra).copied().collect();
        let mut out = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(BATCH) {
            let refs: Vec<&str> = chunk.iter().map(String::as_str).collect();
            let msgs = per_message(&self.call(&rq::get_item(&refs, &fields, &[], Some("Text"), false))?, items_of)?;
            for j in 0..chunk.len() {
                out.push(msgs.get(j).and_then(|m| m.as_ref().ok()).and_then(|v| v.first().cloned()));
            }
        }
        Ok(out)
    }

    /// The SMTP address of a mailbox: as given, or (X.500 addresses) looked up once in the address book.
    fn smtp(&self, m: Option<&Mailbox>) -> String {
        let Some(m) = m else { return String::new() };
        let s = m.smtp();
        if !s.is_empty() || !m.is_ex() || m.address.is_empty() {
            return s;
        }
        if let Some(hit) = lock(&self.ex_smtp).get(&m.address) {
            return hit.clone();
        }
        let smtp = self.resolve(&m.address).ok().and_then(|r| r.unique()).map(|u| u.1).unwrap_or_default();
        lock(&self.ex_smtp).insert(m.address.clone(), smtp.clone());
        smtp
    }

    fn summaries(&self, items: Vec<Item>, drafts: bool, folder: Option<&str>) -> R<Vec<Summary>> {
        let items: Vec<Item> = items.into_iter().filter(|i| is_supported_class(&i.item_class)).collect();
        let details = self.details(&items.iter().map(|i| i.id.clone()).collect::<Vec<_>>(), &[])?;
        Ok(items.into_iter().zip(details).map(|(it, d)| {
            let body = d.as_ref().map(|d| clean_text(&d.plain_text())).unwrap_or_default();
            Summary {
                kind: it.kind(),
                subject: it.subject_or_none(),
                from_name: if drafts { format!("To: {}", it.display_to) } else { it.from_name() },
                from: self.smtp(it.from.as_ref()),
                received: iso_opt(if drafts { it.modified.or(it.received) } else { it.received }),
                unread: !it.is_read,
                importance: it.importance_lower(),
                attachments: match &d {
                    Some(d) => d.visible_attachments().count() as i64,
                    None => it.has_attachments as i64,
                },
                preview: truncate_chars(&strip_quoted(&body), PREVIEW_CHARS),
                folder: folder.map(String::from),
                tags: vec![],
                to: it.display_to.clone(),
                cc: it.display_cc.clone(),
                body_head: truncate_chars(&body, 4000),
                entry_id: it.id,
            }
        }).collect())
    }

    fn search_with(&self, aqs: &str, folders: &[String], days: Option<i64>, limit: usize) -> R<Vec<Summary>> {
        let cut = days.map(|d| chrono::Utc::now() - chrono::Duration::days(d));
        let mut results = Vec::new();
        for name in folders {
            let folder = self.folder_ref(name)?;
            let page = find_items(&self.call(&Find { max: (limit.max(1) * 2).min(100), query: Some(aqs.into()), ..Find::new(&folder) }.xml())?)?;
            let items: Vec<Item> = page.items.into_iter()
                .filter(|i| is_supported_class(&i.item_class) && match (cut, i.received) { (Some(c), Some(r)) => r >= c, _ => true })
                .take(limit).collect();
            results.extend(self.summaries(items, false, Some(name))?);
        }
        results.sort_by(|a, b| b.received.cmp(&a.received));
        results.truncate(limit);
        Ok(results)
    }

    // ============================================================================================ items
    fn get_one(&self, id: &str, fields: &[&str], ext: &[rq::ExtProp], body_type: Option<&str>, mime: bool) -> R<Item> {
        if id.trim().is_empty() {
            return Err(MailError::Invalid("No email id given.".into()).into());
        }
        single_item(&self.call(&rq::get_item(&[id], fields, ext, body_type, mime))?)?
            .filter(|i| !i.id.is_empty())
            .ok_or_else(|| MailError::NotFound("Email not found (it may have been moved or deleted).".into()).into())
    }

    /// `cid:` pictures → `data:` URIs from the item's attachments (at most 15 MB per email), so the reading pane
    /// shows them without any network access.
    fn inline_images(&self, html: String, atts: &[Attachment]) -> R<String> {
        let lower = html.to_lowercase();
        if !lower.contains("cid:") {
            return Ok(html);
        }
        let mut budget = MAX_INLINE_BYTES;
        let mut wanted = Vec::new();
        for a in atts {
            if a.is_item || a.content_id.is_empty() || a.id.is_empty() || a.size > budget
                || !lower.contains(&format!("cid:{}", a.content_id.to_lowercase())) {
                continue;
            }
            budget -= a.size;
            wanted.push(a);
        }
        if wanted.is_empty() {
            return Ok(html);
        }
        let ids: Vec<&str> = wanted.iter().map(|a| a.id.as_str()).collect();
        let got = attachments(&self.call(&rq::get_attachment(&ids, false))?)?;
        let mut out = html;
        for (want, got) in wanted.iter().zip(got) {
            let Some(g) = got.filter(|g| !g.content.is_empty()) else { continue };
            let mime = image_mime(if g.content_type.is_empty() { &want.content_type } else { &g.content_type }, &want.name);
            let data: String = g.content.chars().filter(|c| !c.is_whitespace()).collect();
            out = replace_cid(&out, &want.content_id, &format!("data:{mime};base64,{data}"));
        }
        Ok(out)
    }

    fn meeting_when_where(&self, it: &Item) -> (Option<String>, Option<String>) {
        let c = it.item_class.to_ascii_lowercase();
        if !(c.starts_with("ipm.schedule.meeting.request") || c.starts_with("ipm.schedule.meeting.canceled") || c.starts_with("ipm.appointment")) {
            return (None, None);
        }
        match self.get_one(&it.id, &["calendar:Start", "calendar:End", "calendar:Location"], &[], None, false) {
            Ok(m) => (meeting_when(m.start, m.end), Some(m.location).filter(|l| !l.is_empty())),
            Err(_) => (None, None),
        }
    }

    // ============================================================================================ conversations
    fn conversation(&self, conversation_id: &str, fields: &[&str]) -> R<Vec<Item>> {
        conversation_items(&self.call(&rq::get_conversation_items(conversation_id, fields, 100))?)
    }

    fn by_subject(&self, folder: &str, topic: &str, fields: &'static [&'static str], sort: &'static str) -> R<Vec<Item>> {
        if topic.trim().is_empty() {
            return Ok(vec![]);
        }
        let f = Find { fields, max: 50, sort, restriction: Some(rq::contains("item:Subject", topic)), ..Find::new(folder) };
        Ok(find_items(&self.call(&f.xml())?)?.items)
    }

    fn thread_text(it: &Item) -> String {
        let u = if it.unique_body.trim().is_empty() {
            String::new()
        } else if it.unique_body_type.eq_ignore_ascii_case("HTML") {
            html_to_text(&it.unique_body)
        } else {
            clean_text(&it.unique_body)
        };
        strip_quoted(&if u.is_empty() { clean_text(&it.plain_text()) } else { u })
    }

    // ============================================================================================ names
    fn resolve(&self, name: &str) -> R<Resolved> {
        resolve_names(&self.call(&rq::resolve_names(name))?)
    }

    /// Typed names: an address is used as typed (with its directory name when exactly one person has it); a name
    /// only when exactly one person matches. The others come back unresolved, never guessed.
    fn resolve_all(&self, names: &[String]) -> R<(Vec<Recipient>, Vec<String>)> {
        let (mut ok, mut bad) = (Vec::new(), Vec::new());
        for raw in names {
            let named = NAMED_ADDRESS.captures(raw);
            let address = named.as_ref().map(|c| c[2].to_string()).or_else(|| BARE_ADDRESS.is_match(raw).then(|| raw.clone()));
            if let Some(address) = address {
                let mut display = named.as_ref().map(|c| c[1].trim().replace('"', "")).unwrap_or_default();
                if display.is_empty() {
                    display = self.resolve(&address).ok().and_then(|r| r.unique()).map(|u| u.0).unwrap_or_default();
                }
                ok.push((if display.is_empty() { address.clone() } else { display }, address));
                continue;
            }
            match self.resolve(raw)?.unique() {
                Some(u) => ok.push(u),
                None => bad.push(raw.clone()),
            }
        }
        Ok((ok, bad))
    }

    fn me(&self) -> R<(String, String)> {
        let mut name = lock(&self.display_name).clone();
        if name.is_empty() && !self.email.is_empty() {
            name = self.resolve(&self.email).ok().and_then(|r| r.unique()).map(|u| u.0).unwrap_or_default();
            *lock(&self.display_name) = name.clone();
        }
        Ok((if name.is_empty() { self.email.clone() } else { name }, self.email.clone()))
    }

    // ============================================================================================ drafts (never sent)
    fn created_id(text: &str) -> R<String> {
        single_item(text)?.map(|i| i.id).filter(|id| !id.is_empty())
            .ok_or_else(|| EwsErr::Server("The draft was saved in Drafts, but the server did not say which one it is.".into()))
    }

    fn set_body(&self, draft: &Item, html: &str, what: &str) -> R<()> {
        let tag = if draft.element.is_empty() { "Message" } else { &draft.element };
        match self.write(&rq::update_body(&draft.id, &draft.change_key, html, tag)).and_then(|t| check_ok(&t)) {
            Ok(()) => Ok(()),
            Err(e @ EwsErr::Certificate(_)) => Err(e),
            Err(e) => Err(EwsErr::Server(format!("The {what} was saved in Drafts, but adding your text failed: {}", MailError::from(e)))),
        }
    }

    fn create_reply(&self, entry_id: &str, text: &DraftText, reply_all: bool) -> R<SavedDraft> {
        if text.body.trim().is_empty() {
            return Err(MailError::Invalid("Reply body is empty.".into()).into());
        }
        let orig = self.get_one(entry_id, &["item:ItemClass"], &[], None, false)?; // a fresh ChangeKey
        let id = Self::created_id(&self.write(&rq::create_reply(&orig.id, &orig.change_key, reply_all))?)?;
        // The server built the recipients and the quoted original: render the text for those recipients.
        let draft = self.get_one(&id, DRAFT_FIELDS, &[], Some("HTML"), false)?;
        let names: Vec<String> = draft.to.iter().map(Mailbox::label).filter(|n| !n.is_empty()).collect();
        self.set_body(&draft, &insert_styled(Some(&draft.body), &text.render(&names), &text.block_style()), "reply")?;
        Ok(SavedDraft {
            entry_id: draft.id.clone(),
            subject: draft.subject.clone(),
            to: if draft.display_to.is_empty() { names.join("; ") } else { draft.display_to.clone() },
            cc: if draft.display_cc.is_empty() { draft.cc.iter().map(Mailbox::label).collect::<Vec<_>>().join("; ") } else { draft.display_cc.clone() },
        })
    }

    fn create_new(&self, to: &str, subject: &str, text: &DraftText, cc: &str) -> R<ForwardDraft> {
        let (to_in, cc_in) = (split_recipients(to), split_recipients(cc));
        if to_in.is_empty() {
            return Err(MailError::Invalid("A draft needs at least one recipient in 'to'.".into()).into());
        }
        let (ok_to, bad_to) = self.resolve_all(&to_in)?;
        let (ok_cc, bad_cc) = self.resolve_all(&cc_in)?;
        let greet: Vec<String> = ok_to.iter().map(|r| r.0.clone()).chain(bad_to.iter().cloned()).collect();
        let html = insert_styled(Some("<html><body></body></html>"), &text.render(&greet), &text.block_style());
        let id = Self::created_id(&self.write(&rq::create_message(subject, &html, &ok_to, &ok_cc, &[]))?)?;
        Ok(ForwardDraft {
            entry_id: id,
            subject: subject.to_string(),
            recipients: ok_to.iter().map(shown).chain(ok_cc.iter().map(|r| format!("CC: {}", shown(r)))).collect(),
            attachments: 0,
            unresolved: bad_to.into_iter().chain(bad_cc).collect(),
        })
    }

    fn create_forward(&self, entry_id: &str, to: &str, text: &DraftText, cc: &str) -> R<ForwardDraft> {
        let (to_in, cc_in) = (split_recipients(to), split_recipients(cc));
        if to_in.is_empty() {
            return Err(MailError::Invalid("A forward needs at least one recipient in 'to'.".into()).into());
        }
        let orig = self.get_one(entry_id, &["item:ItemClass", "item:Subject"], &[], None, false)?;
        let (ok_to, bad_to) = self.resolve_all(&to_in)?;
        let (ok_cc, bad_cc) = self.resolve_all(&cc_in)?;
        let greet: Vec<String> = ok_to.iter().map(|r| r.0.clone()).chain(bad_to.iter().cloned()).collect();
        let recipients: Vec<String> = ok_to.iter().map(shown).chain(ok_cc.iter().map(|r| format!("CC: {}", shown(r)))).collect();
        let unresolved: Vec<String> = bad_to.into_iter().chain(bad_cc).collect();
        let style = text.block_style();

        if is_meeting_like(&orig.item_class) {
            // Never ForwardItem on an invitation: a new email with the invitation attached and its details.
            let full = self.get_one(entry_id, &["item:Subject"], &[], None, true)?;
            if full.mime.is_empty() {
                return Err(EwsErr::Server("Could not read the invitation to attach it.".into()));
            }
            let (when, place) = self.meeting_when_where(&orig);
            let details = invitation_details(&orig.subject, when.as_deref(), place.as_deref(), has_arabic(&text.body) || style.rtl, &style.font_family);
            let base = format!("<html><body>{details}</body></html>");
            let html = if text.body.trim().is_empty() { base } else { insert_styled(Some(&base), &text.render(&greet), &style) };
            let subject = format!("FW: {}", orig.subject);
            let name = if orig.subject.trim().is_empty() { "Invitation".to_string() } else { orig.subject.trim().to_string() };
            let as_item = [NewAttachment::ItemFromMime { name: name.clone(), mime_base64: full.mime.clone() }];
            let id = match self.write(&rq::create_message(&subject, &html, &ok_to, &ok_cc, &as_item)).and_then(|t| Self::created_id(&t)) {
                Ok(id) => id,
                // The server answered that it can't build the item attachment (so nothing was saved): attach the
                // invitation as an .eml file instead. Not a retry of the same write.
                Err(EwsErr::Ews { .. }) => {
                    let as_file = [NewAttachment::EmlFile { name, mime_base64: full.mime }];
                    Self::created_id(&self.write(&rq::create_message(&subject, &html, &ok_to, &ok_cc, &as_file))?)?
                }
                Err(e) => return Err(e),
            };
            return Ok(ForwardDraft { entry_id: id, subject, recipients, attachments: 1, unresolved });
        }

        let id = Self::created_id(&self.write(&rq::create_forward(&orig.id, &orig.change_key, &ok_to, &ok_cc))?)?;
        let draft = self.get_one(&id, DRAFT_FIELDS, &[], Some("HTML"), false)?;
        if !text.body.trim().is_empty() {
            self.set_body(&draft, &insert_styled(Some(&draft.body), &text.render(&greet), &style), "forward")?;
        }
        Ok(ForwardDraft {
            entry_id: draft.id.clone(),
            subject: draft.subject.clone(),
            recipients,
            attachments: draft.visible_attachments().count() as i64,
            unresolved,
        })
    }

    // ============================================================================================ trait bodies
    fn folder_tree_r(&self, max_depth: usize) -> R<Vec<FolderNode>> {
        let idx = self.index(true)?;
        fn walk(idx: &FolderIndex, parent: &str, prefix: &str, depth: usize, max: usize) -> Vec<FolderNode> {
            idx.kids(parent).into_iter().map(|f| {
                let path = if prefix.is_empty() { f.name.clone() } else { format!("{prefix}/{}", f.name) };
                FolderNode {
                    children: if depth < max { walk(idx, &f.id, &path, depth + 1, max) } else { vec![] },
                    path,
                    name: f.name.clone(),
                    special: idx.special_of(&f.id),
                    unread: f.unread,
                    total: f.total,
                }
            }).collect()
        }
        Ok(walk(&idx, "", "", 1, max_depth))
    }

    fn page_r(&self, folder: &str, offset: usize, limit: usize) -> R<(Vec<Summary>, bool)> {
        let f = self.folder_ref(folder)?;
        let drafts = self.is_drafts(&f)?;
        let find = Find {
            offset, max: limit.max(1),
            sort: if drafts { "item:LastModifiedTime" } else { "item:DateTimeReceived" },
            restriction: Some(rq::supported_classes()), ..Find::new(&f)
        };
        let page = find_items(&self.call(&find.xml())?)?;
        Ok((self.summaries(page.items, drafts, None)?, !page.includes_last))
    }

    fn list_messages_r(&self, folder: &str, days: Option<i64>, unread_only: bool, limit: usize) -> R<Vec<Summary>> {
        let f = self.folder_ref(folder)?;
        let mut conditions = vec![rq::supported_classes()];
        if unread_only {
            conditions.push(rq::equals("message:IsRead", "false"));
        }
        if let Some(d) = days {
            conditions.push(rq::at_least("item:DateTimeReceived", &rq::ews_time(chrono::Utc::now() - chrono::Duration::days(d))));
        }
        let page = find_items(&self.call(&Find { max: limit.max(1), restriction: Some(rq::and(&conditions)), ..Find::new(&f) }.xml())?)?;
        self.summaries(page.items, false, None)
    }

    fn search_r(&self, q: &SearchQuery, folders: &[String], days: Option<i64>, limit: usize) -> R<Vec<Summary>> {
        if q.query.trim().is_empty() && q.sender.trim().is_empty() && q.recipient.trim().is_empty() {
            return Err(MailError::Invalid("Give a search query, a sender and/or a recipient.".into()).into());
        }
        let folders: Vec<String> = if folders.is_empty() { vec!["inbox".into(), "sent".into()] } else { folders.to_vec() };
        let found = self.search_with(&aqs_query(q, None), &folders, days, limit)?;
        let words = fallback_words(&q.query);
        // The exact phrase found nothing: try all its (stable) words, e.g. موائمة vs مواءمة.
        if found.is_empty() && !words.is_empty() {
            return self.search_with(&aqs_query(q, Some(&words)), &folders, days, limit);
        }
        Ok(found)
    }

    fn list_drafts_r(&self, limit: usize) -> R<Vec<DraftInfo>> {
        let find = Find { max: limit.max(1), sort: "item:LastModifiedTime", restriction: Some(rq::mail_class_only()), ..Find::new("drafts") };
        let items: Vec<Item> = find_items(&self.call(&find.xml())?)?.items.into_iter().filter(|i| is_mail_class(&i.item_class)).collect();
        let details = self.details(&items.iter().map(|i| i.id.clone()).collect::<Vec<_>>(), &[])?;
        Ok(items.into_iter().zip(details).map(|(it, d)| DraftInfo {
            subject: it.subject_or_none(),
            to: it.display_to.clone(),
            modified: iso_opt(it.modified),
            preview: truncate_chars(&strip_quoted(&clean_text(&d.map(|d| d.plain_text()).unwrap_or_default())), PREVIEW_CHARS),
            entry_id: it.id,
        }).collect())
    }

    fn get_message_r(&self, entry_id: &str) -> R<Message> {
        let fields = ["item:Subject", "item:ItemClass", "item:DateTimeReceived", "item:Importance", "item:Attachments", "item:DisplayTo",
                      "item:DisplayCc", "item:Body", "message:From", "message:IsRead", "message:ConversationTopic"];
        let it = self.get_one(entry_id, &fields, &[], Some("Text"), false)?;
        let body = clean_text(&it.plain_text());
        let names: Vec<String> = it.visible_attachments().map(|a| a.name.clone()).collect();
        Ok(Message {
            kind: it.kind(),
            subject: it.subject_or_none(),
            from_name: it.from_name(),
            from: self.smtp(it.from.as_ref()),
            received: iso_opt(it.received),
            unread: !it.is_read,
            importance: it.importance_lower(),
            attachments: names.len() as i64,
            to: it.display_to.clone(),
            cc: it.display_cc.clone(),
            body: if char_len(&body) > BODY_CHARS { format!("{}\n[...truncated]", truncate_chars(&body, BODY_CHARS)) } else { body },
            attachment_names: names,
            conversation: if it.conversation_topic.is_empty() { topic_of(&it.subject) } else { it.conversation_topic.clone() },
            entry_id: it.id,
        })
    }

    fn read_full_r(&self, entry_id: &str) -> R<FullMessage> {
        let it = self.get_one(entry_id, FULL_FIELDS, &[rq::LAST_VERB, rq::LAST_VERB_TIME], Some("HTML"), false)?;
        let drafts = self.special_ids()?.get("drafts").cloned();
        let is_draft = !it.parent_folder_id.is_empty() && Some(&it.parent_folder_id) == drafts.as_ref();
        let raw = if it.body_type.eq_ignore_ascii_case("Text") {
            format!("<div style=\"white-space:pre-wrap\">{}</div>", escape_html(&it.body))
        } else {
            it.body.clone()
        };
        let lower = raw.to_lowercase();
        let referenced = |a: &Attachment| !a.content_id.is_empty() && lower.contains(&format!("cid:{}", a.content_id.to_lowercase()));
        let attachments = it.attachments.iter().enumerate()
            .filter(|(_, a)| !(a.is_inline && referenced(a)))
            .map(|(i, a)| AttachmentInfo { index: i as i64 + 1, name: a.name.clone(), size: a.size })
            .collect();
        let action = it.last_verb.and_then(verb_name).map(String::from);
        Ok(FullMessage {
            kind: it.kind(),
            subject: it.subject_or_none(),
            from_name: it.from_name(),
            from: self.smtp(it.from.as_ref()),
            to: it.display_to.clone(),
            cc: it.display_cc.clone(),
            received: iso_opt(if is_draft { it.modified.or(it.received) } else { it.received }),
            importance: it.importance_lower(),
            unread: !it.is_read,
            is_draft,
            text: if it.text_body.trim().is_empty() { html_to_text(&raw) } else { clean_text(&it.text_body) },
            html: self.inline_images(raw, &it.attachments)?,
            attachments,
            last_action_at: action.as_ref().and(iso_opt(it.last_verb_time)),
            last_action: action,
            entry_id: it.id,
        })
    }

    fn save_attachment_r(&self, entry_id: &str, index: i64, dir: &Path) -> R<PathBuf> {
        let it = self.get_one(entry_id, &["item:Attachments"], &[], None, false)?;
        let a = usize::try_from(index - 1).ok().and_then(|i| it.attachments.get(i))
            .ok_or_else(|| MailError::NotFound(format!("Attachment {index} not found.")))?;
        let got = attachments(&self.call(&rq::get_attachment(&[&a.id], a.is_item))?)?.into_iter().next().flatten()
            .ok_or_else(|| MailError::NotFound(format!("Attachment {index} not found.")))?;
        let (name, bytes) = if a.is_item {
            if got.mime.is_empty() {
                return Err(EwsErr::Server("The server did not return the attached email.".into()));
            }
            let base = if a.name.trim().is_empty() { "message" } else { a.name.trim() };
            (safe_file_name(&format!("{base}.eml")), b64(&got.mime)?)
        } else {
            (safe_file_name(&a.name), b64(&got.content)?)
        };
        std::fs::create_dir_all(dir).map_err(|e| MailError::Outlook(format!("Cannot create {}: {e}", dir.display())))?;
        let path = dir.join(name);
        std::fs::write(&path, bytes).map_err(|e| MailError::Outlook(format!("Cannot save {}: {e}", path.display())))?;
        Ok(path)
    }

    fn mark_read_r(&self, entry_id: &str) -> R<bool> {
        let it = self.get_one(entry_id, &["message:IsRead", "item:ItemClass"], &[], None, false)?;
        if it.is_read {
            return Ok(false);
        }
        check_ok(&self.write(&rq::mark_read(&it.id, &it.change_key, if it.element.is_empty() { "Message" } else { &it.element }))?)?;
        Ok(true)
    }

    fn display_r(&self, entry_id: &str) -> R<()> {
        let fields = ["item:WebClientReadFormQueryString", "item:WebClientEditFormQueryString", "item:ParentFolderId"];
        let it = self.get_one(entry_id, &fields, &[], None, false)?;
        let draft = self.special_ids()?.get("drafts").is_some_and(|d| *d == it.parent_folder_id);
        let link = if draft && !it.web_edit.is_empty() { &it.web_edit } else { &it.web_read };
        if link.is_empty() {
            return Err(EwsErr::Server("The server did not give a link to open this email on the web.".into()));
        }
        let lower = link.to_ascii_lowercase();
        let url = if lower.starts_with("https://") || lower.starts_with("http://") {
            link.clone()
        } else if self.owa.is_empty() {
            return Err(EwsErr::Server("Outlook on the web's address is not known.".into()));
        } else {
            format!("{}{}", self.owa, link.trim_start_matches('/'))
        };
        (self.open)(&url).map_err(EwsErr::Server)
    }

    fn get_thread_r(&self, entry_id: &str, max_messages: usize, chars: usize) -> R<Vec<ThreadMsg>> {
        const FIELDS: &[&str] = &["item:Subject", "item:ItemClass", "item:DateTimeReceived", "item:DisplayTo", "item:Body", "item:UniqueBody",
                                  "item:ConversationId", "message:From"];
        let base = self.get_one(entry_id, FIELDS, &[], Some("Text"), false)?;
        let mut items = vec![];
        if !base.conversation_id.is_empty() {
            // No conversation (or an older server): the email alone.
            items = self.conversation(&base.conversation_id, FIELDS).unwrap_or_default();
        }
        if items.is_empty() {
            items.push(base);
        }
        let mut seen = HashSet::new();
        let mut msgs: Vec<(Option<Time>, ThreadMsg)> = items.into_iter()
            .filter(|it| is_supported_class(&it.item_class) && seen.insert(it.id.clone()))
            .map(|it| (it.received, ThreadMsg {
                from_name: it.from_name(),
                from: self.smtp(it.from.as_ref()),
                to: it.display_to.clone(),
                received: iso_opt(it.received),
                subject: it.subject.clone(),
                body: truncate_chars(&Self::thread_text(&it), chars),
                entry_id: it.id,
            }))
            .collect();
        msgs.sort_by(|a, b| a.0.cmp(&b.0));
        let skip = msgs.len().saturating_sub(max_messages);
        Ok(msgs.into_iter().skip(skip).map(|m| m.1).collect())
    }

    fn later_r(&self, entry_id: &str) -> R<Vec<ThreadEvent>> {
        const FIELDS: &[&str] = &["item:ItemClass", "item:DateTimeReceived", "item:DateTimeSent", "item:ParentFolderId", "message:From"];
        let base = self.get_one(entry_id, &[FIELDS, &["item:ConversationId", "item:Subject"]].concat(), &[], None, false)?;
        let base_time = base.sent.or(base.received);
        let drafts = self.special_ids()?.get("drafts").cloned();
        let found = match (!base.conversation_id.is_empty()).then(|| self.conversation(&base.conversation_id, FIELDS)) {
            Some(Ok(items)) => items,
            // No conversation view: the same topic in the Inbox.
            _ => self.by_subject("inbox", &topic_of(&base.subject), FIELDS, "item:DateTimeReceived")?,
        };
        let mut seen = HashSet::new();
        let mut out: Vec<(Time, ThreadEvent)> = Vec::new();
        for it in found {
            if !is_mail_class(&it.item_class) || it.id == base.id || it.id == entry_id || Some(&it.parent_folder_id) == drafts.as_ref() {
                continue;
            }
            let Some(when) = it.received.or(it.sent) else { continue };
            if base_time.is_none_or(|b| when <= b) || !seen.insert(it.id.clone()) {
                continue;
            }
            out.push((when, ThreadEvent { from_name: it.from_name(), from: self.smtp(it.from.as_ref()), when: Some(iso_local(when)), entry_id: it.id }));
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out.into_iter().map(|e| e.1).collect())
    }

    fn related_r(&self, entry_id: &str) -> R<Related> {
        const FIELDS: &[&str] = &["item:Subject", "item:ItemClass", "item:DateTimeSent", "item:LastModifiedTime", "item:ParentFolderId",
                                  "item:DisplayTo", "item:DisplayCc", "item:Body"];
        let item = self.get_one(entry_id, &["item:ConversationId", "item:DateTimeReceived", "item:Subject"],
                                &[rq::LAST_VERB, rq::LAST_VERB_TIME], None, false)?;
        let action = item.last_verb.and_then(verb_name).map(String::from);
        let mut out = Related { last_action_at: action.as_ref().and(iso_opt(item.last_verb_time)), last_action: action, items: vec![] };
        let specials = self.special_ids()?;
        let since = item.received;
        let mut by_folder: HashMap<&str, Vec<(Option<Time>, RelatedItem)>> = HashMap::from([("sent", vec![]), ("drafts", vec![])]);
        let mut add = |it: &Item, folder: &'static str| {
            let when = if folder == "sent" { it.sent.or(it.modified) } else { it.modified.or(it.sent) };
            if matches!((since, when), (Some(s), Some(w)) if w < s) {
                return; // older than the email: not a response to it
            }
            let list = by_folder.get_mut(folder).unwrap();
            if !is_mail_class(&it.item_class) || it.id == item.id || list.len() >= 20 || list.iter().any(|e| e.1.entry_id == it.id) {
                return;
            }
            list.push((when, RelatedItem {
                entry_id: it.id.clone(),
                folder: folder.into(),
                kind: kind_from_subject(&it.subject).into(),
                subject: it.subject.clone(),
                to: it.display_to.clone(),
                cc: it.display_cc.clone(),
                when: iso_opt(when),
                preview: truncate_chars(&strip_quoted(&clean_text(&it.plain_text())), PREVIEW_CHARS),
            }));
        };
        let conv = (!item.conversation_id.is_empty()).then(|| self.conversation(&item.conversation_id, FIELDS));
        match conv {
            Some(Ok(items)) => {
                for it in &items {
                    if specials.get("sentitems") == Some(&it.parent_folder_id) {
                        add(it, "sent");
                    }
                    if specials.get("drafts") == Some(&it.parent_folder_id) {
                        add(it, "drafts");
                    }
                }
            }
            _ => {
                let topic = topic_of(&item.subject);
                for it in &self.by_subject("sentitems", &topic, FIELDS, "item:DateTimeSent")? {
                    add(it, "sent");
                }
                for it in &self.by_subject("drafts", &topic, FIELDS, "item:LastModifiedTime")? {
                    add(it, "drafts");
                }
            }
        }
        for folder in ["sent", "drafts"] {
            let mut list = by_folder.remove(folder).unwrap_or_default();
            list.sort_by(|a, b| b.0.cmp(&a.0));
            out.items.extend(list.into_iter().map(|e| e.1));
        }
        Ok(out)
    }

    fn sent_items_r(&self, offset: usize, limit: usize) -> R<(Vec<SentItem>, bool)> {
        let find = Find {
            fields: &["item:ItemClass", "item:DateTimeSent", "item:Subject", "item:DisplayTo"], offset, max: limit.max(1),
            sort: "item:DateTimeSent", restriction: Some(rq::mail_class_only()), ..Find::new("sentitems")
        };
        let page = find_items(&self.call(&find.xml())?)?;
        let items: Vec<Item> = page.items.into_iter().filter(|i| is_mail_class(&i.item_class)).collect();
        let details = self.details(&items.iter().map(|i| i.id.clone()).collect::<Vec<_>>(),
                                   &["message:ToRecipients", "message:CcRecipients", "message:BccRecipients"])?;
        let out = items.into_iter().zip(details).map(|(it, d)| SentItem {
            sent_at: iso_opt(it.sent),
            to: it.display_to.clone(),
            subject: it.subject.clone(),
            body: truncate_chars(&clean_text(&d.as_ref().map(|d| d.plain_text()).unwrap_or_default()), 8000),
            recipients: d.as_ref().map(|d| d.to.iter().chain(&d.cc).chain(&d.bcc).map(|m| (m.name.clone(), self.smtp(Some(m)))).collect())
                .unwrap_or_default(),
            entry_id: it.id,
        }).collect();
        Ok((out, !page.includes_last))
    }

    fn recent_senders_r(&self, offset: usize, limit: usize) -> R<(Vec<Sender>, bool)> {
        let find = Find {
            fields: &["item:ItemClass", "item:DateTimeReceived", "message:From"], offset, max: limit.max(1),
            restriction: Some(rq::mail_class_only()), ..Find::new("inbox")
        };
        let page = find_items(&self.call(&find.xml())?)?;
        let out = page.items.into_iter().filter(|i| is_mail_class(&i.item_class)).map(|it| Sender {
            name: it.from_name(), email: self.smtp(it.from.as_ref()), when: iso_opt(it.received), item_id: it.id,
        }).collect();
        Ok((out, !page.includes_last))
    }

    fn list_folders_r(&self, max_depth: usize) -> R<Vec<Folder>> {
        let idx = self.index(true)?;
        fn walk(idx: &FolderIndex, parent: &str, prefix: &str, depth: usize, max: usize, out: &mut Vec<Folder>) {
            for f in idx.kids(parent) {
                let path = if prefix.is_empty() { f.name.clone() } else { format!("{prefix}/{}", f.name) };
                out.push(Folder { path: path.clone(), unread: f.unread });
                if depth < max {
                    walk(idx, &f.id, &path, depth + 1, max, out);
                }
            }
        }
        let mut out = Vec::new();
        walk(&idx, "", "", 1, max_depth, &mut out);
        Ok(out)
    }
}

impl MailStore for EwsMail {
    fn list_folders(&self, max_depth: usize) -> MailResult<Vec<Folder>> {
        Ok(self.list_folders_r(max_depth)?)
    }
    fn list_messages(&self, folder: &str, days: Option<i64>, unread_only: bool, limit: usize) -> MailResult<Vec<Summary>> {
        Ok(self.list_messages_r(folder, days, unread_only, limit)?)
    }
    fn search(&self, q: &SearchQuery, folders: &[String], days: Option<i64>, limit: usize) -> MailResult<Vec<Summary>> {
        Ok(self.search_r(q, folders, days, limit)?)
    }
    fn related(&self, entry_id: &str) -> MailResult<Related> {
        Ok(self.related_r(entry_id)?)
    }
    fn later_in_conversation(&self, entry_id: &str) -> MailResult<Vec<ThreadEvent>> {
        Ok(self.later_r(entry_id)?)
    }
    fn get_message(&self, entry_id: &str) -> MailResult<Message> {
        Ok(self.get_message_r(entry_id)?)
    }
    fn get_thread(&self, entry_id: &str, max_messages: usize, chars: usize) -> MailResult<Vec<ThreadMsg>> {
        Ok(self.get_thread_r(entry_id, max_messages, chars)?)
    }
    fn list_drafts(&self, limit: usize) -> MailResult<Vec<DraftInfo>> {
        Ok(self.list_drafts_r(limit)?)
    }
    fn create_reply_draft(&self, entry_id: &str, text: &DraftText, reply_all: bool) -> MailResult<SavedDraft> {
        Ok(self.create_reply(entry_id, text, reply_all)?)
    }
    fn create_new_draft(&self, to: &str, subject: &str, text: &DraftText, cc: &str) -> MailResult<ForwardDraft> {
        Ok(self.create_new(to, subject, text, cc)?)
    }
    fn create_forward_draft(&self, entry_id: &str, to: &str, text: &DraftText, cc: &str) -> MailResult<ForwardDraft> {
        Ok(self.create_forward(entry_id, to, text, cc)?)
    }
    fn whoami(&self) -> MailResult<(String, String)> {
        Ok(self.me()?)
    }
    fn sent_items(&self, offset: usize, limit: usize) -> MailResult<(Vec<SentItem>, bool)> {
        Ok(self.sent_items_r(offset, limit)?)
    }
    fn recent_senders(&self, offset: usize, limit: usize) -> MailResult<(Vec<Sender>, bool)> {
        Ok(self.recent_senders_r(offset, limit)?)
    }
    fn folder_tree(&self, max_depth: usize) -> MailResult<Vec<FolderNode>> {
        Ok(self.folder_tree_r(max_depth)?)
    }
    fn page(&self, folder: &str, offset: usize, limit: usize) -> MailResult<(Vec<Summary>, bool)> {
        Ok(self.page_r(folder, offset, limit)?)
    }
    fn read_full(&self, entry_id: &str) -> MailResult<FullMessage> {
        Ok(self.read_full_r(entry_id)?)
    }
    fn save_attachment(&self, entry_id: &str, index: i64, dir: &Path) -> MailResult<PathBuf> {
        Ok(self.save_attachment_r(entry_id, index, dir)?)
    }
    fn display(&self, entry_id: &str) -> MailResult<()> {
        Ok(self.display_r(entry_id)?)
    }
    fn mark_read(&self, entry_id: &str) -> MailResult<bool> {
        Ok(self.mark_read_r(entry_id)?)
    }
    fn resolve_name(&self, name: &str) -> MailResult<Option<(String, String)>> {
        let n = name.trim();
        if n.is_empty() {
            return Ok(None);
        }
        Ok(self.resolve(n)?.unique()) // unknown or ambiguous: never guessed
    }
}
