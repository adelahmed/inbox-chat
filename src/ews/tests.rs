//! The EWS mailbox against the fake Exchange (`fake.rs`): every `MailStore` method, the never-send guard on
//! the wire, busy retries (reads only) and the error texts.

use super::fake::{FakeEws, FakeMailbox, INLINE_CID};
use super::soap::{EwsClient, Transport};
use super::*;
use std::sync::{Arc, Mutex};

type Shared<T> = Arc<Mutex<T>>;

fn store() -> (EwsMail, Shared<FakeMailbox>, Shared<Vec<String>>) {
    let (t, m) = FakeEws::new();
    let opened: Shared<Vec<String>> = Arc::default();
    let o = opened.clone();
    let s = EwsMail::new(Box::new(t), "jdoe@example.com", "", "https://mail.example.com/owa/", Box::new(move |u: &str| {
        o.lock().unwrap().push(u.to_string());
        Ok(())
    }));
    (s, m, opened)
}

fn ops(m: &Shared<FakeMailbox>) -> Vec<String> {
    m.lock().unwrap().ops.clone()
}

fn styled(body: &str) -> DraftText {
    let mut style = crate::fake_mail::sample_profile().style;
    style.enabled = true;
    DraftText { body: body.into(), style: Some(style), ..Default::default() }
}

#[test]
fn folders_come_by_distinguished_id_and_only_mail_folders_show() {
    let (s, _, _) = store();
    let tree = s.folder_tree(3).unwrap();
    let names: Vec<&str> = tree.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["Inbox", "Drafts", "Sent Items", "Deleted Items", "Junk Email", "Outbox", "Archive"]);
    let specials: Vec<Option<&str>> = tree.iter().map(|f| f.special.as_deref()).collect();
    assert_eq!(specials, [Some("inbox"), Some("drafts"), Some("sent"), Some("deleted"), Some("junk"), Some("outbox"), None]);
    assert_eq!(tree[0].children[0].path, "Inbox/Projects");
    assert_eq!((tree[0].unread, tree[0].total), (Some(1), Some(5)));
    let paths: Vec<String> = s.list_folders(2).unwrap().into_iter().map(|f| f.path).collect();
    assert!(paths.contains(&"Inbox/Projects".to_string()) && !paths.iter().any(|p| p.contains("Calendar") || p.contains("Yammer")));

    let (items, more) = s.page("Inbox/Projects", 0, 10).unwrap();
    assert_eq!((items.len(), more), (1, false));
    assert_eq!(items[0].from, "omar@example.com", "X.500 sender resolved to SMTP");
    match s.page("Inbox/Nope", 0, 10) {
        Err(MailError::NotFound(m)) => assert!(m.contains("Available: Projects"), "{m}"),
        other => panic!("{other:?}"),
    }
    assert!(s.page("Archive", 0, 5).unwrap().0.is_empty());
}

#[test]
fn pages_lists_and_drafts() {
    let (s, m, _) = store();
    let (page, more) = s.page("inbox", 0, 2).unwrap();
    let ids: Vec<&str> = page.iter().map(|p| p.entry_id.as_str()).collect();
    assert_eq!((ids, more), (vec!["I-5", "I-2"], true), "newest first; the NDR report is not listed");
    assert_eq!(page[1].kind, "meeting");
    let (rest, more) = s.page("inbox", 2, 10).unwrap();
    assert_eq!(rest.iter().map(|p| p.entry_id.as_str()).collect::<Vec<_>>(), ["I-1", "I-6"]);
    assert!(!more);
    let i1 = &rest[0];
    assert!(i1.unread && i1.attachments == 1, "the inline logo is not an attachment");
    assert!(i1.preview.contains("Please review") && i1.body_head.contains("Thursday"));
    assert_eq!((i1.from_name.as_str(), i1.from.as_str(), i1.importance.as_str()), ("Mona Ali", "mona@example.com", "normal"));
    assert_eq!(i1.received.as_deref(), Some(parse::iso_local(chrono::TimeZone::with_ymd_and_hms(&chrono::Utc, 2026, 11, 18, 7, 0, 0).unwrap()).as_str()));

    let (drafts, _) = s.page("drafts", 0, 10).unwrap();
    assert_eq!(drafts[0].from_name, "To: Omar Khalid");

    let unread: Vec<String> = s.list_messages("inbox", None, true, 10).unwrap().into_iter().map(|x| x.entry_id).collect();
    assert_eq!(unread, ["I-1"]);
    assert_eq!(s.list_messages("inbox", Some(100_000), false, 10).unwrap().len(), 4);
    assert!(s.list_messages("inbox", Some(0), false, 10).unwrap().is_empty(), "nothing arrived in the last instant");
    let ds = s.list_drafts(10).unwrap();
    assert_eq!((ds[0].subject.as_str(), ds[0].to.as_str(), ds[0].preview.as_str()), ("Draft note", "Omar Khalid", "Old text"));

    // The X.500 address is looked up once.
    s.page("Inbox/Projects", 0, 10).unwrap();
    let n = ops(&m).iter().filter(|o| *o == "ResolveNames").count();
    s.page("Inbox/Projects", 0, 10).unwrap();
    assert_eq!(ops(&m).iter().filter(|o| *o == "ResolveNames").count(), n);
}

#[test]
fn reading_pane_message_and_conversation() {
    let (s, m, _) = store();
    let full = s.read_full("I-1").unwrap();
    assert!(full.html.contains("data:image/png;base64,iVBOR") && !full.html.contains(&format!("cid:{INLINE_CID}")));
    assert!(full.html.contains("https://tracker.example.com/pixel.gif"), "remote pictures stay (the pane's CSP blocks them)");
    assert_eq!(full.attachments.iter().map(|a| (a.index, a.name.as_str())).collect::<Vec<_>>(), [(2, "report.pdf")]);
    assert_eq!(full.last_action.as_deref(), Some("replied"));
    assert!(full.last_action_at.is_some() && !full.is_draft && full.unread);
    assert!(full.text.contains("Please review"));
    assert!(ops(&m).contains(&"GetAttachment".to_string()));
    assert!(!s.read_full("I-1").unwrap().html.is_empty() && !s.mark_read("I-6").unwrap(), "reading never marks as read");
    assert!(s.read_full("I-1").unwrap().unread);
    assert!(s.read_full("D-1").unwrap().is_draft);

    let msg = s.get_message("I-5").unwrap();
    assert_eq!((msg.conversation.as_str(), msg.from.as_str()), ("Budget review", "mona@example.com"));
    assert!(msg.body.starts_with("Thanks!"));
    assert_eq!(s.get_message("I-1").unwrap().attachment_names, ["report.pdf"]);
    match s.get_message("nope") {
        Err(MailError::NotFound(m)) => assert!(m.contains("moved or deleted")),
        other => panic!("{other:?}"),
    }

    let thread = s.get_thread("I-5", 12, 2500).unwrap();
    assert_eq!(thread.iter().map(|t| t.entry_id.as_str()).collect::<Vec<_>>(), ["I-1", "S-1", "I-5"]);
    assert!(!thread[1].body.contains("From: Mona Ali"), "quoted history removed");
    assert_eq!(s.get_thread("I-5", 2, 2500).unwrap().len(), 2);

    let later = s.later_in_conversation("I-1").unwrap();
    assert_eq!(later.iter().map(|e| e.entry_id.as_str()).collect::<Vec<_>>(), ["S-1", "I-5"]);
    assert_eq!(later[0].from, "jdoe@example.com");

    let rel = s.related("I-1").unwrap();
    assert_eq!(rel.last_action.as_deref(), Some("replied"));
    assert_eq!(rel.items.iter().map(|r| (r.entry_id.as_str(), r.folder.as_str(), r.kind.as_str())).collect::<Vec<_>>(), [("S-1", "sent", "reply")]);

    // An older server without conversations: the subject in Sent Items and the Inbox.
    m.lock().unwrap().no_conversations = true;
    assert_eq!(s.get_thread("I-5", 12, 2500).unwrap().len(), 1);
    assert_eq!(s.related("I-1").unwrap().items.len(), 1);
    assert_eq!(s.later_in_conversation("I-1").unwrap().iter().map(|e| e.entry_id.as_str()).collect::<Vec<_>>(), ["I-5"]);
}

#[test]
fn search_uses_aqs_with_a_word_by_word_fallback() {
    let (s, m, _) = store();
    let q = |query: &str, sender: &str| SearchQuery { query: query.into(), sender: sender.into(), recipient: String::new() };
    let found = s.search(&q("budget", ""), &[], None, 10).unwrap();
    assert_eq!(found.iter().map(|f| (f.entry_id.as_str(), f.folder.as_deref())).collect::<Vec<_>>(),
               [("I-5", Some("inbox")), ("S-1", Some("sent")), ("I-1", Some("inbox"))]);
    let from_mona = s.search(&q("", "Mona"), &["inbox".into()], None, 10).unwrap();
    assert_eq!(from_mona.len(), 2);
    let ar = s.search(&q("موائمة محتوى ساعة المعرفة", ""), &[], None, 10).unwrap();
    assert_eq!(ar.iter().map(|f| f.entry_id.as_str()).collect::<Vec<_>>(), ["I-6"], "hamza word skipped in the retry");
    assert!(m.lock().unwrap().envelopes.iter().any(|e| e.contains("<m:QueryString>&quot;محتوى&quot; AND &quot;ساعة&quot;")));
    assert!(matches!(s.search(&q("", ""), &[], None, 10), Err(MailError::Invalid(_))));
    assert_eq!(aqs_query(&SearchQuery { query: "a \"b\"".into(), sender: "x".into(), recipient: "Sam".into() }, None),
               "\"a  b\" AND from:\"x\" AND (to:\"Sam\" OR cc:\"Sam\")");
}

#[test]
fn names_are_never_guessed() {
    let (s, _, _) = store();
    assert_eq!(s.resolve_name("Sam").unwrap(), Some(("Sam Lee".into(), "sam@example.com".into())));
    assert_eq!(s.resolve_name("Mona").unwrap(), None, "two people: ambiguous");
    assert_eq!(s.resolve_name("Nobody").unwrap(), None);
    assert_eq!(s.resolve_name("  ").unwrap(), None);
    assert_eq!(s.whoami().unwrap(), ("Jane Doe".into(), "jdoe@example.com".into()));
    assert_eq!(s.sign_in().unwrap(), ("Jane Doe".into(), "jdoe@example.com".into()));
}

#[test]
fn reply_drafts_get_the_styled_text_for_the_real_recipients() {
    let (s, m, _) = store();
    let text = styled("سأراجعها اليوم.");
    let d = s.create_reply_draft("I-1", &text, false).unwrap();
    assert_eq!((d.subject.as_str(), d.to.as_str(), d.cc.as_str()), ("RE: Budget review", "Mona Ali", ""));
    let html = m.lock().unwrap().items[&d.entry_id].html.clone();
    let block = insert_styled(None, &text.render(&["Mona Ali".into()]), &text.block_style());
    assert!(html.contains(&block), "{html}");
    assert!(html.find(&block).unwrap() < html.find("divRplyFwdMsg").unwrap(), "above the quoted original");
    assert!(m.lock().unwrap().items[&d.entry_id].folder == "F-drafts");

    let all = s.create_reply_draft("I-1", &DraftText::plain("OK"), true).unwrap();
    assert_eq!((all.to.as_str(), all.cc.as_str()), ("Mona Ali", "Sam Lee"));
    assert!(matches!(s.create_reply_draft("I-1", &DraftText::plain("  "), false), Err(MailError::Invalid(_))));
    let o = ops(&m);
    assert!(o.iter().filter(|x| *x == "CreateItem").count() == 2 && o.iter().filter(|x| *x == "UpdateItem").count() == 2);
}

#[test]
fn forwards_and_new_drafts_resolve_recipients_without_guessing() {
    let (s, m, _) = store();
    let f = s.create_forward_draft("I-1", "Sam; Mona", &DraftText::plain("FYI"), "").unwrap();
    assert_eq!(f.recipients, ["Sam Lee <sam@example.com>"]);
    assert_eq!((f.unresolved.clone(), f.attachments, f.subject.as_str()), (vec!["Mona".to_string()], 1, "FW: Budget review"));
    assert!(m.lock().unwrap().items[&f.entry_id].html.contains("FYI"));
    let before = ops(&m).iter().filter(|x| *x == "UpdateItem").count();
    s.create_forward_draft("I-1", "sam@example.com", &DraftText::plain(""), "").unwrap();
    assert_eq!(ops(&m).iter().filter(|x| *x == "UpdateItem").count(), before, "an empty text leaves the original untouched");
    assert!(matches!(s.create_forward_draft("I-1", " ; ", &DraftText::plain("x"), ""), Err(MailError::Invalid(_))));

    let n = s.create_new_draft("Omar Khalid; x@example.com; Mona; Bob <bob@example.com>", "Hello", &DraftText::plain("Hi all"), "Sam").unwrap();
    assert_eq!(n.recipients, ["Omar Khalid <omar@example.com>", "x@example.com", "Bob <bob@example.com>", "CC: Sam Lee <sam@example.com>"]);
    assert_eq!(n.unresolved, ["Mona"]);
    let it = m.lock().unwrap().items[&n.entry_id].clone();
    assert_eq!((it.subject.as_str(), it.folder.as_str(), it.to.len(), it.cc.len()), ("Hello", "F-drafts", 3, 1));
    assert!(it.html.contains("Hi all"));
}

#[test]
fn a_forwarded_invitation_is_a_new_email_with_the_invitation_attached() {
    let (s, m, _) = store();
    let f = s.create_forward_draft("I-2", "sam@example.com", &DraftText::plain("Please join."), "").unwrap();
    assert_eq!((f.subject.as_str(), f.attachments), ("FW: Planning meeting", 1));
    assert!(!ops(&m).iter().any(|o| o == "ForwardItem"));
    {
        let mb = m.lock().unwrap();
        let it = &mb.items[&f.entry_id];
        assert!(it.html.contains("Attached invitation:") && it.html.contains("Room 4") && it.html.contains("Please join."));
        assert!(!it.attachments[0].mime.is_empty() && it.attachments[0].name == "Planning meeting");
        assert!(mb.envelopes.last().unwrap().contains("<t:ItemAttachment>"));
    }
    // The server can't build the item attachment: an .eml file instead.
    m.lock().unwrap().reject_item_attachments = true;
    let f2 = s.create_forward_draft("I-2", "sam@example.com", &DraftText::plain(""), "").unwrap();
    let mb = m.lock().unwrap();
    assert_eq!(mb.items[&f2.entry_id].attachments[0].name, "Planning meeting.eml");
    assert!(mb.items[&f2.entry_id].html.contains("Attached invitation:"));
}

#[test]
fn attachments_read_state_and_the_web_link() {
    let (s, m, opened) = store();
    let dir = std::env::temp_dir().join(format!("inbox-chat-ews-{}", std::process::id()));
    let p = s.save_attachment("I-1", 2, &dir).unwrap();
    assert_eq!((p.file_name().unwrap().to_str().unwrap(), std::fs::read(&p).unwrap()), ("report.pdf", b"%PDF-1.4 sample report".to_vec()));
    assert!(matches!(s.save_attachment("I-1", 9, &dir), Err(MailError::NotFound(_))));
    let f = s.create_forward_draft("I-2", "sam@example.com", &DraftText::plain(""), "").unwrap();
    let eml = s.save_attachment(&f.entry_id, 1, &dir).unwrap();
    assert!(eml.to_string_lossy().ends_with("Planning meeting.eml") && std::fs::read_to_string(&eml).unwrap().contains("BEGIN:VCALENDAR"));
    let _ = std::fs::remove_dir_all(&dir);

    assert!(s.mark_read("I-1").unwrap());
    assert!(m.lock().unwrap().envelopes.last().unwrap().contains("SuppressReadReceipts=\"true\""));
    assert!(!s.mark_read("I-1").unwrap(), "already read: nothing written");
    assert_eq!(ops(&m).last().unwrap(), "GetItem");

    s.display("I-1").unwrap();
    s.display("D-1").unwrap();
    assert_eq!(*opened.lock().unwrap(), ["https://mail.example.com/owa/?ItemID=I-1&viewmodel=ReadMessageItem",
                                         "https://mail.example.com/owa/?ItemID=D-1&viewmodel=EditMessageItem"]);
}

#[test]
fn learning_reads_sent_items_and_senders() {
    let (s, _, _) = store();
    let (sent, more) = s.sent_items(0, 10).unwrap();
    assert!(!more);
    assert_eq!((sent[0].entry_id.as_str(), sent[0].to.as_str()), ("S-1", "Mona Ali"));
    assert_eq!(sent[0].recipients, [("Mona Ali".to_string(), "mona@example.com".to_string())]);
    assert!(sent[0].body.starts_with("Thanks Mona"));
    let (senders, _) = s.recent_senders(0, 10).unwrap();
    assert_eq!(senders.iter().map(|x| x.item_id.as_str()).collect::<Vec<_>>(), ["I-5", "I-1", "I-6"], "email only, newest first");
    let (one, more) = s.recent_senders(1, 1).unwrap();
    assert_eq!((one[0].item_id.as_str(), more), ("I-1", true));
}

#[test]
fn nothing_sends_and_only_reads_are_retried() {
    let (s, m, _) = store();
    // A session of everything the app does: only reads, drafts and mark-as-read reach the server.
    s.folder_tree(3).unwrap();
    s.read_full("I-1").unwrap();
    s.create_reply_draft("I-1", &DraftText::plain("x"), true).unwrap();
    s.create_forward_draft("I-2", "sam@example.com", &DraftText::plain("x"), "").unwrap();
    s.mark_read("I-1").unwrap();
    let allowed = ["GetFolder", "FindFolder", "FindItem", "GetItem", "GetAttachment", "ResolveNames", "GetConversationItems", "CreateItem", "UpdateItem"];
    assert!(ops(&m).iter().all(|o| allowed.contains(&o.as_str())), "{:?}", ops(&m));
    for e in &m.lock().unwrap().envelopes {
        assert!(!e.contains("SendItem") && !e.contains("SendAndSaveCopy") && !e.contains("DeleteItem"));
        if e.contains("<m:CreateItem") || e.contains("<m:UpdateItem") {
            assert!(e.contains("MessageDisposition=\"SaveOnly\""));
        }
    }

    // Busy: a read is retried, a write never.
    let (t, fake) = FakeEws::new();
    let client = EwsClient::new(Box::new(t));
    fake.lock().unwrap().busy = 2;
    let text = client.call(&rq::get_folder(&["inbox"]), false).unwrap();
    assert!(parse::check_ok(&text).is_ok());
    assert_eq!(fake.lock().unwrap().ops.len(), 3);
    fake.lock().unwrap().busy = 1;
    let text = client.call(&rq::update_body("I-1", "CK1", "<p>x</p>", "Message"), true).unwrap();
    assert_eq!(fake.lock().unwrap().ops.len(), 4, "not retried");
    let err = MailError::from(parse::check_ok(&text).unwrap_err());
    assert!(err.to_string().contains("busy"), "{err}");
    fake.lock().unwrap().busy = 5;
    assert!(parse::check_ok(&client.call(&rq::get_folder(&["inbox"]), false).unwrap()).is_err(), "gives up after 3 tries");

    // The guard refuses before anything reaches the server.
    let before = fake.lock().unwrap().ops.len();
    let refused = client.call("<m:SendItem SaveItemToFolder=\"true\"><m:ItemIds><t:ItemId Id=\"I-1\"/></m:ItemIds></m:SendItem>", true);
    assert!(matches!(refused, Err(EwsErr::Refused(_))));
    assert_eq!(fake.lock().unwrap().ops.len(), before);
    let text = MailError::from(refused.unwrap_err()).to_string();
    assert!(text.contains("never sends"), "{text}");
    // A transport refuses a send even when called directly.
    assert!(matches!(FakeEws::new().0.post(&soap::envelope("<m:SendItem/>")), Err(EwsErr::Refused(_))));
}

#[test]
fn error_texts() {
    assert!(matches!(MailError::from(EwsErr::Ews { code: "ErrorItemNotFound".into(), detail: String::new(), backoff_ms: None }), MailError::NotFound(_)));
    assert_eq!(MailError::from(EwsErr::Ews { code: "ErrorFolderNotFound".into(), detail: String::new(), backoff_ms: None }).to_string(), "Folder not found.");
    assert!(MailError::from(EwsErr::Ews { code: "ErrorQuotaExceeded".into(), detail: String::new(), backoff_ms: None }).to_string().contains("full"));
    assert_eq!(MailError::from(EwsErr::Ews { code: "ErrorWeird".into(), detail: "why".into(), backoff_ms: None }).to_string(), "Exchange error ErrorWeird (why)");
    let cert = EwsErr::Certificate(Box::new(CertInfo { problem: "issued by an unknown authority".into(), ..Default::default() }));
    assert!(cert.to_string().contains("unknown authority"));
}
