//! EWS answers as plain Rust data. Elements are matched by local name, so any namespace prefix works. Times
//! come from the server in UTC and are shown in local time as "YYYY-MM-DDTHH:MM", like the Outlook store.

use super::soap::{error_of, first_message, is_error, response_code, response_messages, with_response, X};
use super::EwsErr;
use chrono::{DateTime, Local, NaiveDateTime, Utc};
use roxmltree::Node;

pub type Time = DateTime<Utc>;

/// An EWS time ("2026-11-18T09:00:00Z") or None.
pub fn parse_time(s: &str) -> Option<Time> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(s).map(|t| t.with_timezone(&Utc)).ok()
        .or_else(|| NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S").ok().map(|n| n.and_utc()))
}

/// Local time as the rest of the app writes it.
pub fn iso_local(t: Time) -> String {
    t.with_timezone(&Local).format("%Y-%m-%dT%H:%M").to_string()
}

pub fn iso_opt(t: Option<Time>) -> Option<String> {
    t.map(iso_local)
}

fn bool_of(s: &str) -> bool {
    s.trim().eq_ignore_ascii_case("true")
}

fn id_attr(n: Node, kid: &str) -> String {
    n.kid(kid).map(|k| k.attr("Id")).unwrap_or_default()
}

fn prop_tag(s: &str) -> Option<u32> {
    let t = s.trim().to_ascii_lowercase();
    match t.strip_prefix("0x") {
        Some(hex) => u32::from_str_radix(hex, 16).ok(),
        None => t.parse().ok(),
    }
}

#[derive(Debug, Clone, Default)]
pub struct Mailbox {
    pub name: String,
    pub address: String,
    /// "SMTP", or "EX" for an Exchange (X.500) address.
    pub routing_type: String,
}

impl Mailbox {
    pub fn parse(mb: Node) -> Self {
        Mailbox { name: mb.kid_text("Name").trim().into(), address: mb.kid_text("EmailAddress").trim().into(),
                  routing_type: mb.kid_text("RoutingType").trim().into() }
    }

    pub fn is_ex(&self) -> bool {
        self.routing_type.eq_ignore_ascii_case("EX")
    }

    /// The SMTP address, or "" (an X.500 address or none).
    pub fn smtp(&self) -> String {
        if !self.is_ex() && self.address.contains('@') { self.address.clone() } else { String::new() }
    }

    /// The name to greet or show: the display name, else the address.
    pub fn label(&self) -> String {
        if self.name.is_empty() { self.address.clone() } else { self.name.clone() }
    }
}

fn mailboxes(list: Option<Node>) -> Vec<Mailbox> {
    list.map(|l| l.kids("Mailbox").into_iter().map(Mailbox::parse).collect()).unwrap_or_default()
}

#[derive(Debug, Clone, Default)]
pub struct Attachment {
    pub id: String,
    pub name: String,
    pub content_type: String,
    /// Without angle brackets.
    pub content_id: String,
    pub size: i64,
    pub is_inline: bool,
    /// An attached email or invitation rather than a file.
    pub is_item: bool,
    /// File content (base64), from GetAttachment.
    pub content: String,
    /// MIME content of an attached item (base64), from GetAttachment with IncludeMimeContent.
    pub mime: String,
}

impl Attachment {
    pub fn parse(a: Node) -> Self {
        let cid = a.kid_text("ContentId");
        Attachment {
            id: id_attr(a, "AttachmentId"),
            name: a.kid_text("Name"),
            content_type: a.kid_text("ContentType").trim().into(),
            content_id: cid.trim().trim_start_matches('<').trim_end_matches('>').into(),
            size: a.kid_text("Size").trim().parse().unwrap_or(0),
            is_inline: bool_of(&a.kid_text("IsInline")),
            is_item: a.local() == "ItemAttachment",
            content: a.kid_text("Content").trim().into(),
            mime: a.deep("MimeContent").map(|m| m.text_all().trim().to_string()).unwrap_or_default(),
        }
    }
}

/// An item from GetItem / FindItem / GetConversationItems / CreateItem.
#[derive(Debug, Clone, Default)]
pub struct Item {
    pub id: String,
    pub change_key: String,
    /// The item's element: Message, MeetingRequest, MeetingCancellation, ….
    pub element: String,
    pub item_class: String,
    pub subject: String,
    pub parent_folder_id: String,
    pub conversation_id: String,
    pub conversation_topic: String,
    pub received: Option<Time>,
    pub sent: Option<Time>,
    pub modified: Option<Time>,
    pub importance: String,
    pub is_read: bool,
    pub has_attachments: bool,
    pub display_to: String,
    pub display_cc: String,
    pub from: Option<Mailbox>,
    pub to: Vec<Mailbox>,
    pub cc: Vec<Mailbox>,
    pub bcc: Vec<Mailbox>,
    /// `item:Body` in the BodyType asked for (`body_type` says which).
    pub body: String,
    pub body_type: String,
    pub text_body: String,
    pub unique_body: String,
    pub unique_body_type: String,
    pub attachments: Vec<Attachment>,
    pub last_verb: Option<i64>,
    pub last_verb_time: Option<Time>,
    pub start: Option<Time>,
    pub end: Option<Time>,
    pub location: String,
    /// MIME content (base64), when asked for.
    pub mime: String,
    /// OWA links (`item:WebClientReadFormQueryString` / `…EditForm…`): absolute, or relative to OWA.
    pub web_read: String,
    pub web_edit: String,
}

impl Item {
    pub fn parse(e: Node) -> Self {
        let (mut last_verb, mut last_verb_time) = (None, None);
        for p in e.kids("ExtendedProperty") {
            let tag = p.kid("ExtendedFieldURI").and_then(|u| prop_tag(&u.attr("PropertyTag")));
            let value = p.kid_text("Value");
            match tag {
                Some(0x1081) => last_verb = value.trim().parse().ok(),
                Some(0x1082) => last_verb_time = parse_time(&value),
                _ => {}
            }
        }
        let id = e.kid("ItemId");
        let body = e.kid("Body");
        let unique = e.kid("UniqueBody");
        let importance = e.kid_text("Importance").trim().to_string();
        Item {
            id: id.map(|i| i.attr("Id")).unwrap_or_default(),
            change_key: id.map(|i| i.attr("ChangeKey")).unwrap_or_default(),
            element: e.local().to_string(),
            item_class: e.kid_text("ItemClass").trim().into(),
            subject: e.kid_text("Subject"),
            parent_folder_id: id_attr(e, "ParentFolderId"),
            conversation_id: id_attr(e, "ConversationId"),
            conversation_topic: e.kid_text("ConversationTopic"),
            received: parse_time(&e.kid_text("DateTimeReceived")),
            sent: parse_time(&e.kid_text("DateTimeSent")),
            modified: parse_time(&e.kid_text("LastModifiedTime")),
            importance: if importance.is_empty() { "Normal".into() } else { importance },
            is_read: e.kid("IsRead").is_none() || bool_of(&e.kid_text("IsRead")),
            has_attachments: bool_of(&e.kid_text("HasAttachments")),
            display_to: e.kid_text("DisplayTo"),
            display_cc: e.kid_text("DisplayCc"),
            from: e.kid("From").and_then(|f| f.kid("Mailbox")).map(Mailbox::parse),
            to: mailboxes(e.kid("ToRecipients")),
            cc: mailboxes(e.kid("CcRecipients")),
            bcc: mailboxes(e.kid("BccRecipients")),
            body: body.map(|b| b.text_all()).unwrap_or_default(),
            body_type: body.map(|b| b.attr("BodyType")).unwrap_or_default(),
            text_body: e.kid_text("TextBody"),
            unique_body: unique.map(|b| b.text_all()).unwrap_or_default(),
            unique_body_type: unique.map(|b| b.attr("BodyType")).unwrap_or_default(),
            attachments: e.kid("Attachments").map(|a| a.elems().into_iter().map(Attachment::parse).collect()).unwrap_or_default(),
            last_verb,
            last_verb_time,
            start: parse_time(&e.kid_text("Start")),
            end: parse_time(&e.kid_text("End")),
            location: e.kid_text("Location").trim().into(),
            mime: e.kid_text("MimeContent").trim().into(),
            web_read: e.kid_text("WebClientReadFormQueryString").trim().into(),
            web_edit: e.kid_text("WebClientEditFormQueryString").trim().into(),
        }
    }

    pub fn is_meeting(&self) -> bool {
        is_meeting_class(&self.item_class)
    }

    /// "email" or "meeting", as the Outlook store says.
    pub fn kind(&self) -> String {
        if self.is_meeting() { "meeting" } else { "email" }.into()
    }

    /// The body as plain text: the text body, or text from the HTML body.
    pub fn plain_text(&self) -> String {
        if !self.text_body.trim().is_empty() {
            self.text_body.clone()
        } else if self.body_type.eq_ignore_ascii_case("HTML") {
            crate::text::html_to_text(&self.body)
        } else {
            self.body.clone()
        }
    }

    /// "low", "normal" or "high".
    pub fn importance_lower(&self) -> String {
        self.importance.to_lowercase()
    }

    pub fn subject_or_none(&self) -> String {
        if self.subject.is_empty() { "(no subject)".into() } else { self.subject.clone() }
    }

    pub fn from_name(&self) -> String {
        self.from.as_ref().map(|f| f.name.clone()).unwrap_or_default()
    }

    /// Attachments the user sees (not pictures inside the body).
    pub fn visible_attachments(&self) -> impl Iterator<Item = &Attachment> {
        self.attachments.iter().filter(|a| !a.is_inline)
    }
}

/// Mail and meeting item classes (the Outlook store's supported classes).
pub fn is_supported_class(c: &str) -> bool {
    let c = c.to_ascii_lowercase();
    c.is_empty() || c == "ipm.note" || c.starts_with("ipm.note.") || c.starts_with("ipm.schedule.meeting.")
}

pub fn is_mail_class(c: &str) -> bool {
    let c = c.to_ascii_lowercase();
    c.is_empty() || c == "ipm.note" || c.starts_with("ipm.note.")
}

pub fn is_meeting_class(c: &str) -> bool {
    c.to_ascii_lowercase().starts_with("ipm.schedule.meeting.")
}

/// A meeting invitation or calendar item: forwarded as a new email with the item attached.
pub fn is_meeting_like(c: &str) -> bool {
    let c = c.to_ascii_lowercase();
    c.starts_with("ipm.schedule.meeting.") || c.starts_with("ipm.appointment")
}

/// Items of a GetItem / CreateItem response message.
pub fn items_of(msg: Node) -> Vec<Item> {
    msg.kid("Items").map(|i| i.elems().into_iter().map(Item::parse).collect()).unwrap_or_default()
}

/// One result per response message, in request order (GetItem / GetFolder / GetAttachment batches).
pub fn per_message<T>(text: &str, f: impl Fn(Node) -> T) -> Result<Vec<Result<T, EwsErr>>, EwsErr> {
    with_response(text, |resp| {
        Ok(response_messages(resp).into_iter().map(|m| if is_error(m) { Err(error_of(m)) } else { Ok(f(m)) }).collect())
    })
}

/// The first item of a single-item answer (GetItem of one id, CreateItem).
pub fn single_item(text: &str) -> Result<Option<Item>, EwsErr> {
    with_response(text, |resp| Ok(items_of(first_message(resp)?).into_iter().next()))
}

/// Checks that a write succeeded (UpdateItem).
pub fn check_ok(text: &str) -> Result<(), EwsErr> {
    with_response(text, |resp| first_message(resp).map(|_| ()))
}

// ------------------------------------------------------------------------------------------------ folders
#[derive(Debug, Clone, Default)]
pub struct EwsFolder {
    pub id: String,
    pub parent_id: String,
    pub name: String,
    pub folder_class: String,
    pub unread: Option<i64>,
    pub total: Option<i64>,
    pub hidden: bool,
    /// Folder, CalendarFolder, ContactsFolder, TasksFolder or SearchFolder.
    pub element: String,
}

impl EwsFolder {
    pub fn parse(f: Node) -> Self {
        let hidden = f.kids("ExtendedProperty").into_iter()
            .any(|p| p.kid("ExtendedFieldURI").and_then(|u| prop_tag(&u.attr("PropertyTag"))) == Some(0x10F4) && bool_of(&p.kid_text("Value")));
        EwsFolder {
            id: id_attr(f, "FolderId"),
            parent_id: id_attr(f, "ParentFolderId"),
            name: f.kid_text("DisplayName"),
            folder_class: f.kid_text("FolderClass").trim().into(),
            unread: f.kid_text("UnreadCount").trim().parse().ok(),
            total: f.kid_text("TotalCount").trim().parse().ok(),
            hidden,
            element: f.local().to_string(),
        }
    }

    /// A visible mail folder (IPF.Note and its subclasses, or no class).
    pub fn is_mail(&self) -> bool {
        self.element == "Folder" && !self.hidden
            && (self.folder_class.is_empty() || self.folder_class == "IPF.Note" || self.folder_class.starts_with("IPF.Note."))
    }
}

/// Folders of a GetFolder response message.
pub fn folders_of(msg: Node) -> Vec<EwsFolder> {
    msg.kid("Folders").or_else(|| msg.kid("RootFolder").and_then(|r| r.kid("Folders")))
        .map(|h| h.elems().into_iter().map(EwsFolder::parse).collect()).unwrap_or_default()
}

/// A FindItem / FindFolder page.
#[derive(Debug, Clone)]
pub struct FindPage<T> {
    pub items: Vec<T>,
    /// The last item of the view is in this page (no more pages).
    pub includes_last: bool,
}

fn find_page<T>(text: &str, holder: &str, parse: fn(Node) -> T) -> Result<FindPage<T>, EwsErr> {
    with_response(text, |resp| {
        let root = first_message(resp)?.kid("RootFolder");
        Ok(FindPage {
            items: root.and_then(|r| r.kid(holder)).map(|h| h.elems().into_iter().map(parse).collect()).unwrap_or_default(),
            includes_last: root.map(|r| r.attribute("IncludesLastItemInRange") != Some("false")).unwrap_or(true),
        })
    })
}

pub fn find_items(text: &str) -> Result<FindPage<Item>, EwsErr> {
    find_page(text, "Items", Item::parse)
}

pub fn find_folders(text: &str) -> Result<FindPage<EwsFolder>, EwsErr> {
    find_page(text, "Folders", EwsFolder::parse)
}

// ------------------------------------------------------------------------------------------------ names
/// The outcome of ResolveNames.
#[derive(Debug, Clone, Default)]
pub struct Resolved {
    /// Matches that have an SMTP address, one per address: (display name, SMTP).
    pub matches: Vec<(String, String)>,
    /// "NoError", "ErrorNameResolutionMultipleResults", "ErrorNameResolutionNoResults", ….
    pub code: String,
    /// Other candidates without an SMTP address (they still make the name ambiguous).
    pub without_address: usize,
}

impl Resolved {
    /// Exactly one person: never a guess between several. The same address found twice (the directory entry
    /// and the user's own contact for the same colleague) is one person.
    pub fn unique(&self) -> Option<(String, String)> {
        let ok_code = self.code == "NoError" || self.code == "ErrorNameResolutionMultipleResults";
        (ok_code && self.matches.len() == 1 && self.without_address == 0).then(|| self.matches[0].clone())
    }
}

pub fn resolve_names(text: &str) -> Result<Resolved, EwsErr> {
    with_response(text, |resp| {
        let Some(msg) = response_messages(resp).into_iter().next() else {
            return Ok(Resolved { code: "ErrorNameResolutionNoResults".into(), ..Default::default() });
        };
        let code = response_code(msg);
        if is_error(msg) && code != "ErrorNameResolutionNoResults" && code != "ErrorNameResolutionMultipleResults" {
            return Err(error_of(msg));
        }
        let mut out = Resolved { code, ..Default::default() };
        let mut seen = std::collections::HashSet::new();
        for r in msg.kid("ResolutionSet").map(|s| s.kids("Resolution")).unwrap_or_default() {
            let Some(mb) = r.kid("Mailbox") else {
                out.without_address += 1;
                continue;
            };
            let m = Mailbox::parse(mb);
            let contact = r.kid("Contact");
            let mut smtp = m.smtp();
            if smtp.is_empty() {
                // A contact's address can be in its EmailAddresses list.
                smtp = contact.and_then(|c| c.kid("EmailAddresses")).map(|l| l.kids("Entry")).unwrap_or_default().into_iter()
                    .map(|e| e.text_all().trim().to_string())
                    .map(|a| if a.to_ascii_lowercase().starts_with("smtp:") { a[5..].to_string() } else { a })
                    .find(|a| a.contains('@')).unwrap_or_default();
            }
            if smtp.is_empty() {
                out.without_address += 1;
                continue;
            }
            if !seen.insert(smtp.to_lowercase()) {
                continue;
            }
            let mut name = m.name.clone();
            if name.is_empty() {
                name = contact.map(|c| c.kid_text("DisplayName").trim().to_string()).unwrap_or_default();
            }
            out.matches.push((if name.is_empty() { smtp.clone() } else { name }, smtp));
        }
        Ok(out)
    })
}

// ------------------------------------------------------------------------------------------------ conversations
/// Every item of every node of a GetConversationItems answer.
pub fn conversation_items(text: &str) -> Result<Vec<Item>, EwsErr> {
    with_response(text, |resp| {
        let msg = first_message(resp)?;
        Ok(msg.deep_all("ConversationNode").into_iter()
            .flat_map(|n| n.kid("Items").map(|i| i.elems()).unwrap_or_default())
            .map(Item::parse).collect())
    })
}

/// The attachments of a GetAttachment answer, one per requested id (None where the server refused one).
pub fn attachments(text: &str) -> Result<Vec<Option<Attachment>>, EwsErr> {
    Ok(per_message(text, |m| m.kid("Attachments").and_then(|a| a.elems().into_iter().next()).map(Attachment::parse))?
        .into_iter().map(|r| r.ok().flatten()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_utc_shown_local() {
        let t = parse_time("2026-11-18T09:05:00Z").unwrap();
        assert_eq!(t.format("%H:%M").to_string(), "09:05");
        assert_eq!(iso_local(t), t.with_timezone(&Local).format("%Y-%m-%dT%H:%M").to_string());
        assert!(parse_time("").is_none() && parse_time("garbage").is_none());
        assert!(parse_time("2026-11-18T09:05:00").is_some());
        assert!(is_supported_class("IPM.Note.SMIME") && is_supported_class("IPM.Schedule.Meeting.Request"));
        assert!(!is_supported_class("REPORT.IPM.Note.NDR") && !is_mail_class("IPM.Schedule.Meeting.Request"));
        assert!(is_meeting_like("IPM.Appointment") && !is_meeting_like("IPM.Note"));
    }
}
