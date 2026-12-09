//! A fake Exchange server for the tests: an in-memory `Transport` that answers SOAP like Exchange 2019, over a
//! small stateful sample mailbox (fictional people, example.com). Ported from the mobile edition's
//! `test/core/ews/fake_ews.dart`. Like the real transport, it runs the never-send guard before "sending".

use super::soap::{guard_request, Transport, X};
use super::EwsErr;
use base64::Engine;
use chrono::{DateTime, TimeZone, Utc};
use roxmltree::{Document, Node};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

pub const TYPES: &str = "http://schemas.microsoft.com/exchange/services/2006/types";
pub const MESSAGES: &str = "http://schemas.microsoft.com/exchange/services/2006/messages";

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn envelope(inner: &str) -> String {
    format!("<?xml version=\"1.0\" encoding=\"utf-8\"?><s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\"><s:Header>\
             <h:ServerVersionInfo MajorVersion=\"15\" MinorVersion=\"2\" xmlns:h=\"{TYPES}\"/></s:Header><s:Body>{inner}</s:Body></s:Envelope>")
}

fn response_of(op: &str, messages: &[String]) -> String {
    format!("<m:{op}Response xmlns:m=\"{MESSAGES}\" xmlns:t=\"{TYPES}\"><m:ResponseMessages>{}</m:ResponseMessages></m:{op}Response>",
            messages.concat())
}

fn ok_message(op: &str, inner: &str) -> String {
    format!("<m:{op}ResponseMessage ResponseClass=\"Success\"><m:ResponseCode>NoError</m:ResponseCode>{inner}</m:{op}ResponseMessage>")
}

fn warning_message(op: &str, code: &str, inner: &str) -> String {
    format!("<m:{op}ResponseMessage ResponseClass=\"Warning\"><m:MessageText>Multiple results were found.</m:MessageText>\
             <m:ResponseCode>{code}</m:ResponseCode>{inner}</m:{op}ResponseMessage>")
}

fn error_message(op: &str, code: &str, backoff_ms: Option<u64>) -> String {
    format!("<m:{op}ResponseMessage ResponseClass=\"Error\"><m:MessageText>The request failed.</m:MessageText>\
             <m:ResponseCode>{code}</m:ResponseCode>{}</m:{op}ResponseMessage>",
            backoff_ms.map(|ms| format!("<m:MessageXml><t:Value Name=\"BackOffMilliseconds\">{ms}</t:Value></m:MessageXml>")).unwrap_or_default())
}

fn fault(code: &str, text: &str) -> String {
    format!("<s:Fault><faultcode xmlns:a=\"{TYPES}\">a:{code}</faultcode><faultstring>{}</faultstring></s:Fault>", esc(text))
}

pub type Person = (&'static str, &'static str);
pub const ME: Person = ("Jane Doe", "jdoe@example.com");
pub const MONA: Person = ("Mona Ali", "mona@example.com");
pub const MONA_H: Person = ("Mona Hassan", "mona.hassan@example.com");
pub const SAM: Person = ("Sam Lee", "sam@example.com");
pub const OMAR: Person = ("Omar Khalid", "omar@example.com");
/// Omar's X.500 address (how Exchange can name an internal sender).
pub const OMAR_X500: &str = "/o=Example/ou=Exchange Administrative Group/cn=Recipients/cn=omar";

/// A 1×1 PNG.
pub const PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
pub const INLINE_CID: &str = "image001.png@01DB0000.00000000";

pub fn b64(s: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(s)
}

#[derive(Clone)]
pub struct FakeFolder {
    pub id: &'static str,
    pub parent: &'static str,
    pub name: &'static str,
    pub cls: &'static str,
    pub element: &'static str,
    pub hidden: bool,
}

const fn folder(id: &'static str, parent: &'static str, name: &'static str) -> FakeFolder {
    FakeFolder { id, parent, name, cls: "IPF.Note", element: "Folder", hidden: false }
}

#[derive(Clone, Default)]
pub struct FakeAttachment {
    pub id: String,
    pub name: String,
    pub content_type: String,
    pub content_id: String,
    pub is_inline: bool,
    /// File content, base64.
    pub content: String,
    /// For an attached item: its MIME, base64.
    pub mime: String,
}

impl FakeAttachment {
    fn is_item(&self) -> bool {
        !self.mime.is_empty()
    }
    fn size(&self) -> usize {
        let b = if self.is_item() { &self.mime } else { &self.content };
        base64::engine::general_purpose::STANDARD.decode(b).map(|v| v.len()).unwrap_or(0)
    }
}

#[derive(Clone)]
pub struct FakeItem {
    pub id: String,
    pub folder: String,
    pub element: String,
    pub item_class: String,
    pub subject: String,
    /// (name, address, routing type)
    pub from: Option<(String, String, String)>,
    pub to: Vec<(String, String)>,
    pub cc: Vec<(String, String)>,
    pub html: String,
    pub text: String,
    pub received: Option<DateTime<Utc>>,
    pub sent: Option<DateTime<Utc>>,
    pub modified: Option<DateTime<Utc>>,
    pub is_read: bool,
    pub conversation_id: String,
    pub attachments: Vec<FakeAttachment>,
    pub last_verb: Option<i64>,
    pub last_verb_time: Option<DateTime<Utc>>,
    pub start: Option<DateTime<Utc>>,
    pub end: Option<DateTime<Utc>>,
    pub location: String,
    pub mime: String,
    pub ck: u32,
}

impl Default for FakeItem {
    fn default() -> Self {
        FakeItem {
            id: String::new(), folder: "F-inbox".into(), element: "Message".into(), item_class: "IPM.Note".into(), subject: String::new(),
            from: None, to: vec![], cc: vec![], html: String::new(), text: String::new(), received: None, sent: None, modified: None,
            is_read: true, conversation_id: String::new(), attachments: vec![], last_verb: None, last_verb_time: None, start: None,
            end: None, location: String::new(), mime: String::new(), ck: 1,
        }
    }
}

impl FakeItem {
    fn change_key(&self) -> String {
        format!("CK{}", self.ck)
    }
}

fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> Option<DateTime<Utc>> {
    Utc.with_ymd_and_hms(y, mo, d, h, mi, 0).single()
}

fn t(d: Option<DateTime<Utc>>) -> String {
    d.map(|d| d.format("%Y-%m-%dT%H:%M:%SZ").to_string()).unwrap_or_default()
}

fn person(p: Person) -> (String, String) {
    (p.0.into(), p.1.into())
}

fn from(p: Person) -> Option<(String, String, String)> {
    Some((p.0.into(), p.1.into(), "SMTP".into()))
}

fn mailbox(name: &str, address: &str, routing: &str) -> String {
    if address.is_empty() {
        format!("<t:Mailbox><t:Name>{}</t:Name></t:Mailbox>", esc(name))
    } else {
        format!("<t:Mailbox><t:Name>{}</t:Name><t:EmailAddress>{}</t:EmailAddress><t:RoutingType>{routing}</t:RoutingType>\
                 <t:MailboxType>Mailbox</t:MailboxType></t:Mailbox>", esc(name), esc(address))
    }
}

/// The sample mailbox and what happened to it.
pub struct FakeMailbox {
    pub distinguished: BTreeMap<&'static str, &'static str>,
    pub folders: Vec<FakeFolder>,
    pub items: BTreeMap<String, FakeItem>,
    pub directory: Vec<Person>,
    /// Refuse a new message with an item attachment (to test the .eml fallback).
    pub reject_item_attachments: bool,
    /// Answer GetConversationItems with an error (an older server).
    pub no_conversations: bool,
    /// Answer the next N requests with ErrorServerBusy (back-off 1 ms).
    pub busy: u32,
    /// Every envelope that reached the "server" (after the guard), and its operation.
    pub envelopes: Vec<String>,
    pub ops: Vec<String>,
    next: u32,
}

impl FakeMailbox {
    pub fn new() -> Self {
        let mut m = FakeMailbox {
            distinguished: BTreeMap::from([("msgfolderroot", "F-root"), ("inbox", "F-inbox"), ("drafts", "F-drafts"), ("sentitems", "F-sent"),
                                           ("deleteditems", "F-deleted"), ("junkemail", "F-junk"), ("outbox", "F-outbox")]),
            folders: vec![
                folder("F-root", "F-top", "Top of Information Store"),
                FakeFolder { cls: "IPF.Appointment", element: "CalendarFolder", ..folder("F-cal", "F-root", "Calendar") },
                folder("F-junk", "F-root", "Junk Email"),
                folder("F-sent", "F-root", "Sent Items"),
                folder("F-inbox", "F-root", "Inbox"),
                folder("F-projects", "F-inbox", "Projects"),
                folder("F-drafts", "F-root", "Drafts"),
                folder("F-deleted", "F-root", "Deleted Items"),
                folder("F-outbox", "F-root", "Outbox"),
                folder("F-archive", "F-root", "Archive"),
                FakeFolder { hidden: true, ..folder("F-hidden", "F-root", "Yammer Root") },
                FakeFolder { cls: "IPF.Configuration", ..folder("F-conf", "F-root", "Conversation Action Settings") },
            ],
            items: BTreeMap::new(),
            directory: vec![ME, MONA, MONA_H, SAM, OMAR],
            reject_item_attachments: false,
            no_conversations: false,
            busy: 0,
            envelopes: vec![],
            ops: vec![],
            next: 1,
        };
        m.seed();
        m
    }

    fn add(&mut self, it: FakeItem) {
        let mut it = it;
        if it.modified.is_none() {
            it.modified = it.received.or(it.sent);
        }
        self.items.insert(it.id.clone(), it);
    }

    fn seed(&mut self) {
        let invite = b64("From: Sam Lee <sam@example.com>\r\nSubject: Planning meeting\r\nContent-Type: text/calendar; method=REQUEST\r\n\r\n\
                          BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n");
        self.add(FakeItem {
            id: "I-1".into(), subject: "Budget review".into(), from: from(MONA), to: vec![person(ME)], cc: vec![person(SAM)],
            received: utc(2026, 11, 18, 7, 0), is_read: false, conversation_id: "C-1".into(),
            html: format!("<html><head><style>p{{margin:0}}</style></head><body><p>Hi Jane,</p><p>Please review the budget by Thursday.</p>\
                           <img src=\"cid:{INLINE_CID}\" alt=\"logo\"><img src=\"https://tracker.example.com/pixel.gif\"></body></html>"),
            text: "Hi Jane,\r\n\r\nPlease review the budget by Thursday.\r\n".into(),
            attachments: vec![
                FakeAttachment { id: "A-1".into(), name: "image001.png".into(), content_type: "image/png".into(),
                                 content_id: format!("<{INLINE_CID}>"), is_inline: true, content: PNG_B64.into(), ..Default::default() },
                FakeAttachment { id: "A-2".into(), name: "report.pdf".into(), content_type: "application/pdf".into(),
                                 content: b64("%PDF-1.4 sample report"), ..Default::default() },
            ],
            last_verb: Some(102), last_verb_time: utc(2026, 11, 18, 9, 30),
            ..Default::default()
        });
        self.add(FakeItem {
            id: "I-2".into(), element: "MeetingRequest".into(), item_class: "IPM.Schedule.Meeting.Request".into(),
            subject: "Planning meeting".into(), from: from(SAM), to: vec![person(ME)], received: utc(2026, 11, 19, 8, 0),
            conversation_id: "C-2".into(), html: "<html><body><p>Let us plan the next quarter.</p></body></html>".into(),
            text: "Let us plan the next quarter.".into(), start: utc(2026, 11, 25, 9, 0), end: utc(2026, 11, 25, 10, 0),
            location: "Room 4".into(), mime: invite, ..Default::default()
        });
        self.add(FakeItem {
            id: "I-3".into(), folder: "F-projects".into(), subject: "Project kickoff".into(),
            from: Some(("Omar Khalid".into(), OMAR_X500.into(), "EX".into())), to: vec![person(ME)],
            received: utc(2026, 11, 17, 10, 0), is_read: false, conversation_id: "C-3".into(),
            html: "<html><body><p>Kickoff is on Monday.</p></body></html>".into(), text: "Kickoff is on Monday.".into(),
            ..Default::default()
        });
        self.add(FakeItem {
            id: "I-4".into(), item_class: "REPORT.IPM.Note.NDR".into(), subject: "Undeliverable: Hello".into(),
            from: Some(("Mail Delivery System".into(), "postmaster@example.com".into(), "SMTP".into())),
            received: utc(2026, 11, 20, 6, 0), conversation_id: "C-9".into(), ..Default::default()
        });
        self.add(FakeItem {
            id: "I-5".into(), subject: "RE: Budget review".into(), from: from(MONA), to: vec![person(ME)],
            received: utc(2026, 11, 19, 12, 0), conversation_id: "C-1".into(), html: "<html><body><p>Thanks!</p></body></html>".into(),
            text: "Thanks!\r\n\r\nFrom: Jane Doe\r\nSent: Wednesday\r\nSubject: RE: Budget review\r\n\r\nThanks Mona".into(),
            ..Default::default()
        });
        self.add(FakeItem {
            id: "I-6".into(), subject: "محتوى ساعة المعرفة".into(), from: from(OMAR), to: vec![person(ME)],
            received: utc(2026, 11, 16, 9, 0), conversation_id: "C-6".into(),
            html: "<html><body><p dir=\"rtl\">مرفق المحتوى.</p></body></html>".into(), text: "مرفق المحتوى.".into(),
            ..Default::default()
        });
        self.add(FakeItem {
            id: "S-1".into(), folder: "F-sent".into(), subject: "RE: Budget review".into(), from: from(ME), to: vec![person(MONA)],
            sent: utc(2026, 11, 18, 9, 30), received: utc(2026, 11, 18, 9, 30), conversation_id: "C-1".into(),
            html: "<html><body><p>Thanks Mona, I will review it.</p></body></html>".into(),
            text: "Thanks Mona, I will review it.\r\n\r\nFrom: Mona Ali\r\nSent: Wednesday\r\nSubject: Budget review\r\n\r\nHi Jane".into(),
            ..Default::default()
        });
        self.add(FakeItem {
            id: "D-1".into(), folder: "F-drafts".into(), subject: "Draft note".into(), from: from(ME), to: vec![person(OMAR)],
            modified: utc(2026, 11, 20, 10, 0), conversation_id: "C-3".into(),
            html: "<html><body><p>Old text</p></body></html>".into(), text: "Old text".into(), ..Default::default()
        });
    }

    // ------------------------------------------------------------------------------------------ helpers
    fn folder_of(&self, holder: Node) -> String {
        if let Some(d) = holder.kid("DistinguishedFolderId") {
            return self.distinguished.get(d.attr("Id").as_str()).map(|s| s.to_string()).unwrap_or_else(|| "F-missing".into());
        }
        holder.kid("FolderId").map(|f| f.attr("Id")).unwrap_or_else(|| "F-missing".into())
    }

    fn in_folder(&self, id: &str) -> Vec<&FakeItem> {
        self.items.values().filter(|i| i.folder == id).collect()
    }

    fn folder_xml(&self, f: &FakeFolder) -> String {
        let its = self.in_folder(f.id);
        format!("<t:{el}><t:FolderId Id=\"{}\" ChangeKey=\"AQAAAA==\"/><t:ParentFolderId Id=\"{}\" ChangeKey=\"AQAAAA==\"/>\
                 <t:FolderClass>{}</t:FolderClass><t:DisplayName>{}</t:DisplayName><t:TotalCount>{}</t:TotalCount>{}\
                 <t:UnreadCount>{}</t:UnreadCount></t:{el}>",
                f.id, f.parent, f.cls, esc(f.name), its.len(),
                if f.hidden { "<t:ExtendedProperty><t:ExtendedFieldURI PropertyTag=\"0x10f4\" PropertyType=\"Boolean\"/><t:Value>true</t:Value></t:ExtendedProperty>" } else { "" },
                its.iter().filter(|i| !i.is_read).count(), el = f.element)
    }

    fn attachment_xml(a: &FakeAttachment, content: bool, mime: bool) -> String {
        let head = format!("<t:AttachmentId Id=\"{}\"/><t:Name>{}</t:Name>", a.id, esc(&a.name));
        if a.is_item() {
            return format!("<t:ItemAttachment>{head}<t:Size>{}</t:Size><t:IsInline>false</t:IsInline>{}</t:ItemAttachment>", a.size(),
                           if mime { format!("<t:Message><t:MimeContent CharacterSet=\"UTF-8\">{}</t:MimeContent><t:ItemId Id=\"X-{}\"/></t:Message>", a.mime, a.id) } else { String::new() });
        }
        format!("<t:FileAttachment>{head}<t:ContentType>{}</t:ContentType>{}<t:Size>{}</t:Size><t:IsInline>{}</t:IsInline>{}</t:FileAttachment>",
                a.content_type, if a.content_id.is_empty() { String::new() } else { format!("<t:ContentId>{}</t:ContentId>", esc(&a.content_id)) },
                a.size(), a.is_inline, if content { format!("<t:Content>{}</t:Content>", a.content) } else { String::new() })
    }

    pub fn item_xml(&self, it: &FakeItem, body_type: &str, mime: bool, body: bool) -> String {
        let b = if body_type == "Text" { &it.text } else { &it.html };
        let ext = it.last_verb.map(|v| format!(
            "<t:ExtendedProperty><t:ExtendedFieldURI PropertyTag=\"0x1081\" PropertyType=\"Integer\"/><t:Value>{v}</t:Value></t:ExtendedProperty>\
             <t:ExtendedProperty><t:ExtendedFieldURI PropertyTag=\"0x1082\" PropertyType=\"SystemTime\"/><t:Value>{}</t:Value></t:ExtendedProperty>",
            t(it.last_verb_time))).unwrap_or_default();
        let meeting = if it.start.is_some() {
            format!("<t:Start>{}</t:Start><t:End>{}</t:End><t:Location>{}</t:Location>", t(it.start), t(it.end), esc(&it.location))
        } else { String::new() };
        let people = |l: &[(String, String)]| l.iter().map(|p| mailbox(&p.0, &p.1, "SMTP")).collect::<String>();
        format!("<t:{el}>{mime}<t:ItemId Id=\"{id}\" ChangeKey=\"{ck}\"/><t:ParentFolderId Id=\"{folder}\" ChangeKey=\"AQAAAA==\"/>\
                 <t:ItemClass>{cls}</t:ItemClass><t:Subject>{subject}</t:Subject>{body}{atts}<t:DateTimeReceived>{recv}</t:DateTimeReceived>\
                 <t:Importance>Normal</t:Importance><t:IsDraft>{draft}</t:IsDraft>{sent}<t:DisplayCc>{dcc}</t:DisplayCc><t:DisplayTo>{dto}</t:DisplayTo>\
                 <t:HasAttachments>{has}</t:HasAttachments>{ext}<t:LastModifiedTime>{modified}</t:LastModifiedTime>{text}{conv}\
                 <t:WebClientReadFormQueryString>https://mail.example.com/owa/?ItemID={id}&amp;viewmodel=ReadMessageItem</t:WebClientReadFormQueryString>\
                 <t:WebClientEditFormQueryString>?ItemID={id}&amp;viewmodel=EditMessageItem</t:WebClientEditFormQueryString>\
                 {meeting}{to}{cc}<t:IsRead>{read}</t:IsRead>{from}</t:{el}>",
                el = it.element, id = it.id, ck = it.change_key(), folder = it.folder, cls = it.item_class, subject = esc(&it.subject),
                mime = if mime && !it.mime.is_empty() { format!("<t:MimeContent CharacterSet=\"UTF-8\">{}</t:MimeContent>", it.mime) } else { String::new() },
                body = if body { format!("<t:Body BodyType=\"{body_type}\" IsTruncated=\"false\">{}</t:Body>", esc(b)) } else { String::new() },
                atts = if it.attachments.is_empty() { String::new() } else {
                    format!("<t:Attachments>{}</t:Attachments>", it.attachments.iter().map(|a| Self::attachment_xml(a, false, false)).collect::<String>())
                },
                recv = t(it.received.or(it.modified)), draft = it.folder == "F-drafts",
                sent = it.sent.map(|s| format!("<t:DateTimeSent>{}</t:DateTimeSent>", t(Some(s)))).unwrap_or_default(),
                dcc = esc(&it.cc.iter().map(|p| p.0.clone()).collect::<Vec<_>>().join("; ")),
                dto = esc(&it.to.iter().map(|p| p.0.clone()).collect::<Vec<_>>().join("; ")),
                has = it.attachments.iter().any(|a| !a.is_inline), modified = t(it.modified),
                text = if body { format!("<t:TextBody BodyType=\"Text\">{}</t:TextBody>", esc(&it.text)) } else { String::new() },
                conv = if it.conversation_id.is_empty() { String::new() } else { format!("<t:ConversationId Id=\"{}\"/>", it.conversation_id) },
                to = if it.to.is_empty() { String::new() } else { format!("<t:ToRecipients>{}</t:ToRecipients>", people(&it.to)) },
                cc = if it.cc.is_empty() { String::new() } else { format!("<t:CcRecipients>{}</t:CcRecipients>", people(&it.cc)) },
                read = it.is_read,
                from = it.from.as_ref().map(|f| format!("<t:From>{}</t:From>", mailbox(&f.0, &f.1, &f.2))).unwrap_or_default())
    }

    fn people(list: Option<Node>) -> Vec<(String, String)> {
        list.map(|l| l.kids("Mailbox").into_iter().map(|m| (m.kid_text("Name"), m.kid_text("EmailAddress"))).collect()).unwrap_or_default()
    }

    fn new_item(&mut self, folder: String, subject: String, to: Vec<(String, String)>, cc: Vec<(String, String)>, html: String) -> String {
        let id = format!("N-{}", self.next);
        self.next += 1;
        let text = regex::Regex::new("<[^>]*>").unwrap().replace_all(&html, "").into_owned();
        self.add(FakeItem { id: id.clone(), folder, subject, from: from(ME), to, cc, html, text, modified: utc(2026, 11, 21, 8, self.next), ..Default::default() });
        id
    }

    fn quoted(orig: &FakeItem) -> String {
        let inner = regex::Regex::new(r"</?(html|body)[^>]*>").unwrap().replace_all(&orig.html, "").into_owned();
        format!("<html>\r\n<head>\r\n<meta http-equiv=\"Content-Type\" content=\"text/html; charset=utf-8\">\r\n</head>\r\n<body>\r\n<div>\r\n\
                 <hr style=\"display:inline-block;width:98%\">\r\n<div id=\"divRplyFwdMsg\" dir=\"ltr\"><b>From:</b> {}<br>\r\n<b>Subject:</b> {}</div>\r\n\
                 </div>\r\n<div>{inner}</div>\r\n</body>\r\n</html>\r\n",
                esc(&orig.from.as_ref().map(|f| f.0.clone()).unwrap_or_default()), esc(&orig.subject))
    }

    // ------------------------------------------------------------------------------------------ operations
    pub fn handle(&mut self, op: Node) -> String {
        match op.local() {
            "GetFolder" => self.get_folder(op),
            "FindFolder" => self.find_folder(op),
            "FindItem" => self.find_item(op),
            "GetItem" => self.get_item(op),
            "GetAttachment" => self.get_attachment(op),
            "ResolveNames" => self.resolve_names(op),
            "GetConversationItems" => self.conversation(op),
            "CreateItem" => self.create_item(op),
            "UpdateItem" => self.update_item(op),
            _ => fault("ErrorInvalidRequest", "The request is invalid."),
        }
    }

    fn get_folder(&self, req: Node) -> String {
        let msgs: Vec<String> = req.kid("FolderIds").map(|f| f.elems()).unwrap_or_default().into_iter().map(|id| {
            let fid = if id.local() == "DistinguishedFolderId" {
                self.distinguished.get(id.attr("Id").as_str()).map(|s| s.to_string()).unwrap_or_default()
            } else { id.attr("Id") };
            match self.folders.iter().find(|f| f.id == fid) {
                Some(f) => ok_message("GetFolder", &format!("<m:Folders>{}</m:Folders>", self.folder_xml(f))),
                None => error_message("GetFolder", "ErrorFolderNotFound", None),
            }
        }).collect();
        response_of("GetFolder", &msgs)
    }

    fn view(req: Node, tag: &str) -> (usize, usize) {
        let v = req.kid(tag);
        (v.and_then(|v| v.attr("Offset").parse().ok()).unwrap_or(0), v.and_then(|v| v.attr("MaxEntriesReturned").parse().ok()).unwrap_or(1000))
    }

    fn find_folder(&self, req: Node) -> String {
        let (offset, max) = Self::view(req, "IndexedPageFolderView");
        let all: Vec<&FakeFolder> = self.folders.iter().filter(|f| f.id != "F-root").collect();
        let page: Vec<&FakeFolder> = all.iter().skip(offset).take(max).copied().collect();
        let last = offset + page.len() >= all.len();
        response_of("FindFolder", &[ok_message("FindFolder", &format!(
            "<m:RootFolder TotalItemsInView=\"{}\" IncludesLastItemInRange=\"{last}\"><t:Folders>{}</t:Folders></m:RootFolder>",
            all.len(), page.iter().map(|f| self.folder_xml(f)).collect::<String>()))])
    }

    fn matches(it: &FakeItem, term: &str) -> bool {
        let f = it.from.clone().unwrap_or_default();
        format!("{}\n{}\n{}\n{}", it.subject, it.text, f.0, f.1).to_lowercase().contains(&term.to_lowercase())
    }

    fn query(it: &FakeItem, aqs: &str) -> bool {
        let from_re = regex::Regex::new(r#"^from:"(.*)"$"#).unwrap();
        let to_re = regex::Regex::new(r#"^\(to:"(.*)" OR cc:"(.*)"\)$"#).unwrap();
        aqs.split(" AND ").map(str::trim).all(|c| {
            if let Some(m) = from_re.captures(c) {
                let f = it.from.clone().unwrap_or_default();
                return format!("{} {}", f.0, f.1).to_lowercase().contains(&m[1].to_lowercase());
            }
            if let Some(m) = to_re.captures(c) {
                return it.to.iter().chain(&it.cc).any(|p| p.0.to_lowercase().contains(&m[1].to_lowercase()));
            }
            Self::matches(it, &c.replace('"', ""))
        })
    }

    fn find_item(&self, req: Node) -> String {
        let folder = req.kid("ParentFolderIds").map(|p| self.folder_of(p)).unwrap_or_default();
        let (offset, max) = Self::view(req, "IndexedPageItemView");
        let sort = req.kid("SortOrder").and_then(|s| s.deep("FieldURI")).map(|f| f.attr("FieldURI")).unwrap_or_else(|| "item:DateTimeReceived".into());
        let mut list: Vec<&FakeItem> = self.in_folder(&folder);
        if let Some(r) = req.kid("Restriction") {
            let field_of = |n: Node| n.kid("FieldURI").map(|f| f.attr("FieldURI")).unwrap_or_default();
            let value_of = |n: Node| n.deep("Constant").map(|c| c.attr("Value")).unwrap_or_default();
            let prefixes: Vec<String> = r.deep_all("Contains").into_iter()
                .filter(|c| c.attr("ContainmentMode") == "Prefixed" && field_of(*c) == "item:ItemClass")
                .map(|c| value_of(c).to_lowercase()).collect();
            if !prefixes.is_empty() {
                list.retain(|i| prefixes.iter().any(|p| i.item_class.to_lowercase().starts_with(p)));
            }
            for c in r.deep_all("Contains").into_iter().filter(|c| field_of(*c) == "item:Subject") {
                let v = value_of(c).to_lowercase();
                list.retain(|i| i.subject.to_lowercase().contains(&v));
            }
            for e in r.deep_all("IsEqualTo").into_iter().filter(|e| field_of(*e) == "message:IsRead") {
                let v = value_of(e) == "true";
                list.retain(|i| i.is_read == v);
            }
            for e in r.deep_all("IsGreaterThanOrEqualTo").into_iter().filter(|e| field_of(*e) == "item:DateTimeReceived") {
                let cut = super::parse::parse_time(&value_of(e));
                list.retain(|i| match (cut, i.received) { (Some(c), Some(r)) => r >= c, _ => true });
            }
        }
        let q = req.kid_text("QueryString");
        if !q.is_empty() {
            list.retain(|i| Self::query(i, &q));
        }
        let key = |i: &FakeItem| match sort.as_str() {
            "item:LastModifiedTime" => i.modified,
            "item:DateTimeSent" => i.sent.or(i.received),
            _ => i.received.or(i.modified),
        };
        list.sort_by_key(|i| std::cmp::Reverse(key(i)));
        let page: Vec<&FakeItem> = list.iter().skip(offset).take(max).copied().collect();
        let last = offset + page.len() >= list.len();
        response_of("FindItem", &[ok_message("FindItem", &format!(
            "<m:RootFolder TotalItemsInView=\"{}\" IncludesLastItemInRange=\"{last}\"><t:Items>{}</t:Items></m:RootFolder>",
            list.len(), page.iter().map(|i| self.item_xml(i, "HTML", false, false)).collect::<String>()))])
    }

    fn get_item(&self, req: Node) -> String {
        let shape = req.kid("ItemShape");
        let body_type = shape.map(|s| s.kid_text("BodyType")).filter(|b| !b.is_empty()).unwrap_or_else(|| "HTML".into());
        let mime = shape.map(|s| s.kid_text("IncludeMimeContent")).as_deref() == Some("true");
        let msgs: Vec<String> = req.kid("ItemIds").map(|i| i.kids("ItemId")).unwrap_or_default().into_iter().map(|id| {
            match self.items.get(&id.attr("Id")) {
                Some(it) => ok_message("GetItem", &format!("<m:Items>{}</m:Items>", self.item_xml(it, &body_type, mime, true))),
                None => error_message("GetItem", "ErrorItemNotFound", None),
            }
        }).collect();
        response_of("GetItem", &msgs)
    }

    fn get_attachment(&self, req: Node) -> String {
        let mime = req.kid("AttachmentShape").map(|s| s.kid_text("IncludeMimeContent")).as_deref() == Some("true");
        let all: Vec<&FakeAttachment> = self.items.values().flat_map(|i| &i.attachments).collect();
        let msgs: Vec<String> = req.kid("AttachmentIds").map(|i| i.kids("AttachmentId")).unwrap_or_default().into_iter().map(|id| {
            match all.iter().find(|a| a.id == id.attr("Id")) {
                Some(a) => ok_message("GetAttachment", &format!("<m:Attachments>{}</m:Attachments>", Self::attachment_xml(a, true, mime))),
                None => error_message("GetAttachment", "ErrorInvalidAttachmentId", None),
            }
        }).collect();
        response_of("GetAttachment", &msgs)
    }

    fn resolve_names(&self, req: Node) -> String {
        let q = req.kid_text("UnresolvedEntry").trim().to_lowercase();
        let hits: Vec<&Person> = self.directory.iter()
            .filter(|p| p.0.to_lowercase().contains(&q) || p.1.to_lowercase() == q || (q == OMAR_X500.to_lowercase() && p.1 == OMAR.1))
            .collect();
        if hits.is_empty() {
            return response_of("ResolveNames", &[error_message("ResolveNames", "ErrorNameResolutionNoResults", None)]);
        }
        let set = format!("<m:ResolutionSet TotalItemsInView=\"{}\" IncludesLastItemInRange=\"true\">{}</m:ResolutionSet>", hits.len(),
                          hits.iter().map(|p| format!("<t:Resolution>{}</t:Resolution>", mailbox(p.0, p.1, "SMTP"))).collect::<String>());
        response_of("ResolveNames", &[if hits.len() == 1 { ok_message("ResolveNames", &set) } else {
            warning_message("ResolveNames", "ErrorNameResolutionMultipleResults", &set)
        }])
    }

    fn conversation(&self, req: Node) -> String {
        if self.no_conversations {
            return response_of("GetConversationItems", &[error_message("GetConversationItems", "ErrorInvalidRequest", None)]);
        }
        let id = req.deep("ConversationId").map(|c| c.attr("Id")).unwrap_or_default();
        let mut list: Vec<&FakeItem> = self.items.values()
            .filter(|i| i.conversation_id == id && i.folder != "F-deleted" && i.folder != "F-junk").collect();
        list.sort_by_key(|i| i.received.or(i.modified));
        let nodes: String = list.iter().map(|i| format!("<t:ConversationNode><t:Items>{}</t:Items></t:ConversationNode>",
                                                        self.item_xml(i, "Text", false, true))).collect();
        response_of("GetConversationItems", &[ok_message("GetConversationItems", &format!(
            "<m:Conversation><t:ConversationId Id=\"{id}\"/><t:ConversationNodes>{nodes}</t:ConversationNodes></m:Conversation>"))])
    }

    fn created(&self, id: &str) -> String {
        let it = &self.items[id];
        ok_message("CreateItem", &format!("<m:Items><t:Message><t:ItemId Id=\"{}\" ChangeKey=\"{}\"/></t:Message></m:Items>", it.id, it.change_key()))
    }

    fn create_item(&mut self, req: Node) -> String {
        let folder = req.kid("SavedItemFolderId").map(|f| self.folder_of(f)).unwrap_or_else(|| "F-drafts".into());
        let mut msgs = Vec::new();
        for el in req.kid("Items").map(|i| i.elems()).unwrap_or_default() {
            match el.local() {
                "ReplyToItem" | "ReplyAllToItem" => {
                    let rf = el.kid("ReferenceItemId").unwrap();
                    let Some(orig) = self.items.get(&rf.attr("Id")).cloned() else {
                        msgs.push(error_message("CreateItem", "ErrorItemNotFound", None));
                        continue;
                    };
                    if rf.attr("ChangeKey") != orig.change_key() {
                        msgs.push(error_message("CreateItem", "ErrorStaleObject", None));
                        continue;
                    }
                    let all = el.local() == "ReplyAllToItem";
                    let me = person(ME);
                    let f = orig.from.clone().unwrap_or_default();
                    let mut to = vec![(f.0, f.1)];
                    if all {
                        to.extend(orig.to.iter().filter(|p| **p != me).cloned());
                    }
                    let cc = if all { orig.cc.iter().filter(|p| **p != me).cloned().collect() } else { vec![] };
                    let id = self.new_item(folder.clone(), format!("RE: {}", orig.subject), to, cc, Self::quoted(&orig));
                    msgs.push(self.created(&id));
                }
                "ForwardItem" => {
                    let orig = self.items[&el.kid("ReferenceItemId").unwrap().attr("Id")].clone();
                    let id = self.new_item(folder.clone(), format!("FW: {}", orig.subject), Self::people(el.kid("ToRecipients")),
                                           Self::people(el.kid("CcRecipients")), Self::quoted(&orig));
                    self.items.get_mut(&id).unwrap().attachments = orig.attachments.clone();
                    msgs.push(self.created(&id));
                }
                "Message" => {
                    let atts = el.kid("Attachments");
                    if self.reject_item_attachments && atts.and_then(|a| a.kid("ItemAttachment")).is_some() {
                        msgs.push(error_message("CreateItem", "ErrorInvalidPropertySet", None));
                        continue;
                    }
                    let id = self.new_item(folder.clone(), el.kid_text("Subject"), Self::people(el.kid("ToRecipients")),
                                           Self::people(el.kid("CcRecipients")), el.kid_text("Body"));
                    let list: Vec<FakeAttachment> = atts.map(|a| a.elems()).unwrap_or_default().into_iter().enumerate().map(|(n, a)| {
                        let aid = format!("AT-{id}-{n}");
                        if a.local() == "ItemAttachment" {
                            FakeAttachment { id: aid, name: a.kid_text("Name"), mime: a.deep("MimeContent").map(|m| m.text_all()).unwrap_or_default(), ..Default::default() }
                        } else {
                            FakeAttachment { id: aid, name: a.kid_text("Name"), content_type: a.kid_text("ContentType"), content: a.kid_text("Content"), ..Default::default() }
                        }
                    }).collect();
                    self.items.get_mut(&id).unwrap().attachments = list;
                    msgs.push(self.created(&id));
                }
                _ => msgs.push(error_message("CreateItem", "ErrorInvalidRequest", None)),
            }
        }
        response_of("CreateItem", &msgs)
    }

    fn update_item(&mut self, req: Node) -> String {
        let mut msgs = Vec::new();
        for change in req.kid("ItemChanges").map(|c| c.kids("ItemChange")).unwrap_or_default() {
            let id_el = change.kid("ItemId").unwrap();
            let Some(it) = self.items.get_mut(&id_el.attr("Id")) else {
                msgs.push(error_message("UpdateItem", "ErrorItemNotFound", None));
                continue;
            };
            if id_el.attr("ChangeKey") != it.change_key() {
                msgs.push(error_message("UpdateItem", "ErrorIrresolvableConflict", None));
                continue;
            }
            for u in change.kid("Updates").map(|u| u.elems()).unwrap_or_default() {
                let field = u.kid("FieldURI").map(|f| f.attr("FieldURI")).unwrap_or_default();
                let value = u.elems().into_iter().find(|e| e.local() != "FieldURI");
                match (u.local(), field.as_str(), value) {
                    ("SetItemField", "item:Body", Some(v)) => it.html = v.kid_text("Body"),
                    ("SetItemField", "item:Subject", Some(v)) => it.subject = v.kid_text("Subject"),
                    ("SetItemField", "message:IsRead", Some(v)) => it.is_read = v.kid_text("IsRead") == "true",
                    _ => {}
                }
            }
            it.ck += 1;
            msgs.push(ok_message("UpdateItem", &format!("<m:Items><t:{el}><t:ItemId Id=\"{}\" ChangeKey=\"{}\"/></t:{el}></m:Items>",
                                                         it.id, it.change_key(), el = it.element)));
        }
        response_of("UpdateItem", &msgs)
    }
}

/// The transport: answers from a shared `FakeMailbox` (the test keeps a handle to inspect it).
pub struct FakeEws(pub Arc<Mutex<FakeMailbox>>);

impl FakeEws {
    pub fn new() -> (Self, Arc<Mutex<FakeMailbox>>) {
        let m = Arc::new(Mutex::new(FakeMailbox::new()));
        (FakeEws(m.clone()), m)
    }
}

impl Transport for FakeEws {
    fn post(&self, soap: &str) -> Result<String, EwsErr> {
        guard_request(soap)?;
        let mut m = self.0.lock().unwrap();
        let doc = Document::parse(soap).map_err(|e| EwsErr::Server(e.to_string()))?;
        let op = doc.root_element().kid("Body").and_then(|b| b.elems().into_iter().next()).unwrap();
        m.envelopes.push(soap.to_string());
        m.ops.push(op.local().to_string());
        if m.busy > 0 {
            m.busy -= 1;
            return Ok(envelope(&response_of(op.local(), &[error_message(op.local(), "ErrorServerBusy", Some(1))])));
        }
        Ok(envelope(&m.handle(op)))
    }
}
