//! SOAP for Exchange Web Services: the request envelope, XML helpers, EWS response codes, and **the never-send
//! guard** (hard rule 1). Ported from the mobile edition (`lib/core/mail/ews/soap.dart`) without its outbox:
//! this app never sends, so nothing can pass the guard with `SendItem` or `DeleteItem`.
//!
//! The guard parses every request (in `EwsClient::call` and again in the transport, right before the bytes are
//! written) and allows only:
//! * the read operations in `READ_OPERATIONS`;
//! * `CreateItem` / `UpdateItem` with `MessageDisposition="SaveOnly"`: `CreateItem` only into Drafts and only
//!   for a message, reply, reply-all or forward; `UpdateItem` only on a draft's body, subject and recipients,
//!   or `IsRead=true` with `SuppressReadReceipts="true"` (a read receipt is an email).
//!
//! Anything else is refused anywhere in the request: `SendItem`, `DeleteItem`, `MoveItem`, meeting responses,
//! folder writes, any `SendAndSaveCopy` / `SendOnly` value, any disposition other than `SaveOnly`.

use super::EwsErr;
use roxmltree::{Document, Node};

pub const NS_SOAP: &str = "http://schemas.xmlsoap.org/soap/envelope/";
pub const NS_TYPES: &str = "http://schemas.microsoft.com/exchange/services/2006/types";
pub const NS_MESSAGES: &str = "http://schemas.microsoft.com/exchange/services/2006/messages";

/// Exchange 2016, 2019 and Subscription Edition accept it; `SuppressReadReceipts` needs 2013 or later.
pub const SERVER_VERSION: &str = "Exchange2013_SP1";

/// Escape text or an attribute value for XML, dropping characters XML 1.0 can't carry.
pub fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\u{0}'..='\u{8}' | '\u{B}' | '\u{C}' | '\u{E}'..='\u{1F}' | '\u{FFFE}' | '\u{FFFF}' => {}
            c => out.push(c),
        }
    }
    out
}

/// A whole request: `body` is the operation element, with the `m:` (messages) and `t:` (types) prefixes.
pub fn envelope(body: &str) -> String {
    format!("<?xml version=\"1.0\" encoding=\"utf-8\"?><soap:Envelope xmlns:soap=\"{NS_SOAP}\" xmlns:t=\"{NS_TYPES}\" \
             xmlns:m=\"{NS_MESSAGES}\"><soap:Header><t:RequestServerVersion Version=\"{SERVER_VERSION}\"/></soap:Header>\
             <soap:Body>{body}</soap:Body></soap:Envelope>")
}

/// Element lookups by local name: EWS answers use varying namespace prefixes.
pub trait X<'a, 'i: 'a>: Sized {
    fn kid(self, local: &str) -> Option<Node<'a, 'i>>;
    fn kids(self, local: &str) -> Vec<Node<'a, 'i>>;
    fn elems(self) -> Vec<Node<'a, 'i>>;
    fn deep(self, local: &str) -> Option<Node<'a, 'i>>;
    fn deep_all(self, local: &str) -> Vec<Node<'a, 'i>>;
    /// All the text inside (entities decoded).
    fn text_all(self) -> String;
    fn kid_text(self, local: &str) -> String;
    fn attr(self, name: &str) -> String;
    fn local(self) -> &'a str;
}

impl<'a, 'i: 'a> X<'a, 'i> for Node<'a, 'i> {
    fn kid(self, local: &str) -> Option<Node<'a, 'i>> {
        self.children().find(|c| c.is_element() && c.tag_name().name() == local)
    }
    fn kids(self, local: &str) -> Vec<Node<'a, 'i>> {
        self.children().filter(|c| c.is_element() && c.tag_name().name() == local).collect()
    }
    fn elems(self) -> Vec<Node<'a, 'i>> {
        self.children().filter(|c| c.is_element()).collect()
    }
    fn deep(self, local: &str) -> Option<Node<'a, 'i>> {
        self.descendants().skip(1).find(|d| d.is_element() && d.tag_name().name() == local)
    }
    fn deep_all(self, local: &str) -> Vec<Node<'a, 'i>> {
        self.descendants().skip(1).filter(|d| d.is_element() && d.tag_name().name() == local).collect()
    }
    fn text_all(self) -> String {
        self.descendants().filter(|d| d.is_text()).filter_map(|d| d.text()).collect()
    }
    fn kid_text(self, local: &str) -> String {
        self.kid(local).map(|k| k.text_all()).unwrap_or_default()
    }
    fn attr(self, name: &str) -> String {
        self.attribute(name).unwrap_or("").to_string()
    }
    fn local(self) -> &'a str {
        self.tag_name().name()
    }
}

// ================================================================================================ answers

fn not_ews(why: &str) -> EwsErr {
    EwsErr::Server(format!("The server sent an answer that is not EWS ({why})."))
}

fn backoff_of(n: Node) -> Option<u64> {
    n.deep_all("Value").into_iter().find(|v| v.attribute("Name") == Some("BackOffMilliseconds"))
        .and_then(|v| v.text_all().trim().parse().ok())
}

fn fault_error(fault: Node) -> EwsErr {
    let detail = fault.kid("detail");
    let mut code = detail.and_then(|d| d.deep("ResponseCode")).map(|c| c.text_all().trim().to_string()).unwrap_or_default();
    if code.is_empty() {
        code = fault.kid_text("faultcode").rsplit(':').next().unwrap_or("").trim().to_string();
    }
    let text = detail.and_then(|d| d.deep("Message")).map(|m| m.text_all()).unwrap_or_else(|| fault.kid_text("faultstring"));
    EwsErr::Ews { code: if code.is_empty() { "SoapFault".into() } else { code }, detail: text, backoff_ms: backoff_of(fault) }
}

/// Parse an answer and give `f` the operation's response element (e.g. `m:GetItemResponse`). A SOAP fault is
/// an error.
pub fn with_response<T>(text: &str, f: impl FnOnce(Node) -> Result<T, EwsErr>) -> Result<T, EwsErr> {
    let doc = Document::parse(text).map_err(|_| not_ews("not valid XML"))?;
    let root = doc.root_element();
    let body = root.kid("Body").filter(|_| root.local() == "Envelope").ok_or_else(|| not_ews("no SOAP body"))?;
    if let Some(fault) = body.kid("Fault") {
        return Err(fault_error(fault));
    }
    let resp = body.elems().into_iter().next().ok_or_else(|| EwsErr::Server("The server sent an empty EWS answer.".into()))?;
    f(resp)
}

/// The response messages of an operation response, in request order.
pub fn response_messages<'a, 'i>(resp: Node<'a, 'i>) -> Vec<Node<'a, 'i>> {
    resp.kid("ResponseMessages").map(|m| m.elems()).unwrap_or_default()
}

/// The `ResponseCode` of a response message ("NoError" when absent).
pub fn response_code(msg: Node) -> String {
    let c = msg.kid_text("ResponseCode").trim().to_string();
    if c.is_empty() { "NoError".into() } else { c }
}

pub fn is_error(msg: Node) -> bool {
    msg.attribute("ResponseClass") == Some("Error")
}

pub fn error_of(msg: Node) -> EwsErr {
    EwsErr::Ews { code: response_code(msg), detail: msg.kid_text("MessageText"), backoff_ms: backoff_of(msg) }
}

/// The first response message, checked.
pub fn first_message<'a, 'i>(resp: Node<'a, 'i>) -> Result<Node<'a, 'i>, EwsErr> {
    let msg = response_messages(resp).into_iter().next()
        .ok_or_else(|| EwsErr::Server("The server sent an EWS answer without a response message.".into()))?;
    if is_error(msg) { Err(error_of(msg)) } else { Ok(msg) }
}

/// Checks an answer: a fault is an error; a busy server gives the wait it asks for (milliseconds).
pub fn check_answer(text: &str) -> Result<Option<u64>, EwsErr> {
    with_response(text, |resp| {
        Ok(response_messages(resp).into_iter()
            .find(|m| is_error(*m) && response_code(*m) == "ErrorServerBusy")
            .map(|m| backoff_of(m).unwrap_or(2000)))
    })
}

// ================================================================================================ the guard

/// Operations that only read.
pub const READ_OPERATIONS: &[&str] =
    &["GetFolder", "FindFolder", "FindItem", "GetItem", "GetAttachment", "ResolveNames", "GetConversationItems"];

/// Elements refused anywhere in a request.
pub const FORBIDDEN: &[&str] = &[
    "SendItem", "DeleteItem", "MoveItem", "CopyItem", "ArchiveItem", "MarkAsJunk", "MarkAllItemsAsRead",
    "AcceptItem", "DeclineItem", "TentativelyAcceptItem", "RemoveItem", "CancelCalendarItem", "SuppressReadReceipt",
    "ProposeNewTime", "AcceptSharingInvitation", "PostReplyItem", "PostItem", "SendNotification",
    "CreateFolder", "CreateFolderPath", "DeleteFolder", "EmptyFolder", "MoveFolder", "CopyFolder", "UpdateFolder",
    "CreateAttachment", "DeleteAttachment", "CreateManagedFolder", "UpdateInboxRules", "SetUserOofSettings",
];

const SENDING_VALUES: &[&str] = &["SendAndSaveCopy", "SendOnly"];
const MEETING_SEND_ATTRIBUTES: &[&str] =
    &["SendMeetingInvitations", "SendMeetingCancellations", "SendMeetingInvitationsOrCancellations"];
const CREATABLE: &[&str] = &["Message", "ReplyToItem", "ReplyAllToItem", "ForwardItem"];
const UPDATABLE: &[&str] =
    &["item:Body", "item:Subject", "message:ToRecipients", "message:CcRecipients", "message:BccRecipients", "message:IsRead"];

fn refused(reason: impl Into<String>) -> EwsErr {
    EwsErr::Refused(reason.into())
}

/// Check a whole SOAP request (the envelope). Pure: no I/O.
pub fn guard_request(soap: &str) -> Result<(), EwsErr> {
    let doc = Document::parse(soap).map_err(|_| refused("the request is not well-formed XML"))?;
    let env = doc.root_element();
    if env.local() != "Envelope" {
        return Err(refused("not a SOAP envelope"));
    }
    let bodies = env.kids("Body");
    if bodies.len() != 1 {
        return Err(refused("a request needs exactly one SOAP body"));
    }
    let ops = bodies[0].elems();
    if ops.len() != 1 {
        return Err(refused("a request carries exactly one operation"));
    }
    let op = ops[0];
    for e in env.descendants().filter(|d| d.is_element()) {
        let local = e.local();
        if FORBIDDEN.contains(&local) {
            return Err(refused(format!("{local} is not allowed")));
        }
        for a in e.attributes() {
            let (an, v) = (a.name(), a.value());
            if SENDING_VALUES.contains(&v.trim()) {
                return Err(refused(format!("{an}=\"{v}\" would send email")));
            }
            if an == "MessageDisposition" && v != "SaveOnly" {
                return Err(refused("MessageDisposition must be SaveOnly"));
            }
            if MEETING_SEND_ATTRIBUTES.contains(&an) && v != "SendToNone" {
                return Err(refused(format!("{an} would send email")));
            }
            if an == "DeleteType" {
                return Err(refused("deleting is not allowed"));
            }
        }
    }
    let name = op.local();
    if READ_OPERATIONS.contains(&name) {
        return Ok(());
    }
    match name {
        "CreateItem" => guard_create(op),
        "UpdateItem" => guard_update(op),
        _ => Err(refused(format!("{name} is not allowed"))),
    }
}

fn require_save_only(op: Node) -> Result<(), EwsErr> {
    if op.attribute("MessageDisposition") != Some("SaveOnly") {
        return Err(refused(format!("{} needs MessageDisposition=\"SaveOnly\"", op.local())));
    }
    Ok(())
}

fn guard_create(op: Node) -> Result<(), EwsErr> {
    require_save_only(op)?;
    if let Some(saved) = op.kid("SavedItemFolderId") {
        let ids = saved.elems();
        if ids.len() != 1 || ids[0].local() != "DistinguishedFolderId" || ids[0].attribute("Id") != Some("drafts") {
            return Err(refused("drafts are saved only in the Drafts folder"));
        }
    }
    let items = op.kid("Items").map(|i| i.elems()).unwrap_or_default();
    if items.is_empty() {
        return Err(refused("CreateItem without items"));
    }
    for it in items {
        if !CREATABLE.contains(&it.local()) {
            return Err(refused(format!("creating {} is not allowed", it.local())));
        }
    }
    Ok(())
}

fn guard_update(op: Node) -> Result<(), EwsErr> {
    require_save_only(op)?;
    let changes = op.kid("ItemChanges").map(|c| c.elems()).unwrap_or_default();
    if changes.is_empty() {
        return Err(refused("UpdateItem without changes"));
    }
    let mut sets_read = false;
    for change in changes {
        if change.local() != "ItemChange" {
            return Err(refused(format!("{} is not allowed", change.local())));
        }
        let updates = change.kid("Updates").ok_or_else(|| refused("ItemChange without updates"))?;
        for u in updates.elems() {
            let kind = u.local();
            if kind != "SetItemField" && kind != "DeleteItemField" {
                return Err(refused(format!("{kind} is not allowed")));
            }
            let uris = u.kids("FieldURI");
            if uris.len() != 1 || u.kid("ExtendedFieldURI").is_some() || u.kid("IndexedFieldURI").is_some() {
                return Err(refused("only the body, subject, recipients and read state of an item can be changed"));
            }
            let field = uris[0].attr("FieldURI");
            if !UPDATABLE.contains(&field.as_str()) {
                return Err(refused(format!("changing {field} is not allowed")));
            }
            if field == "message:IsRead" {
                if kind != "SetItemField" || u.deep("IsRead").map(|n| n.text_all()).as_deref().map(str::trim) != Some("true") {
                    return Err(refused("an email can only be marked as read"));
                }
                sets_read = true;
            }
        }
    }
    if sets_read && op.attribute("SuppressReadReceipts") != Some("true") {
        return Err(refused("marking as read needs SuppressReadReceipts=\"true\" (a read receipt is an email)"));
    }
    Ok(())
}

// ================================================================================================ the client

/// Posts SOAP envelopes to the server: WinHTTP in the app (`http.rs`), an in-memory fake in the tests.
pub trait Transport: Send + Sync {
    /// POST one envelope and return the answer (an EWS answer or a SOAP fault). Implementations must call
    /// `guard_request` before writing anything.
    fn post(&self, envelope: &str) -> Result<String, EwsErr>;
}

/// The one way to post SOAP: runs the guard, retries reads (never writes) when the server is busy, and checks
/// the answer for faults.
pub struct EwsClient {
    transport: Box<dyn Transport>,
    /// Reads wait at most this long for a busy server (per try, 3 tries); longer back-offs fail at once.
    pub max_busy_wait_ms: u64,
}

impl EwsClient {
    pub fn new(transport: Box<dyn Transport>) -> Self {
        EwsClient { transport, max_busy_wait_ms: 30_000 }
    }

    /// Post `body` (one operation element) and return the answer text. `write`: the request changes
    /// something, so it is never retried.
    pub fn call(&self, body: &str, write: bool) -> Result<String, EwsErr> {
        let env = envelope(body);
        guard_request(&env)?;
        let mut attempt = 1;
        loop {
            let wait = match self.transport.post(&env).and_then(|text| check_answer(&text).map(|busy| (text, busy))) {
                Ok((text, None)) => return Ok(text),
                Ok((text, Some(ms))) => {
                    if write || attempt >= 3 || ms > self.max_busy_wait_ms {
                        return Ok(text); // the caller reports the busy response message
                    }
                    ms
                }
                Err(EwsErr::Ews { code, detail, backoff_ms }) if code == "ErrorServerBusy" && !write && attempt < 3 => {
                    let ms = backoff_ms.unwrap_or(2000);
                    if ms > self.max_busy_wait_ms {
                        return Err(EwsErr::Ews { code, detail, backoff_ms });
                    }
                    ms
                }
                Err(e) => return Err(e),
            };
            std::thread::sleep(std::time::Duration::from_millis(wait));
            attempt += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guard(body: &str) -> Result<(), EwsErr> {
        guard_request(&envelope(body))
    }

    #[test]
    fn escape_and_envelope() {
        assert_eq!(xml_escape("a<b>&\"'\u{1}c"), "a&lt;b&gt;&amp;&quot;&apos;c");
        let env = envelope("<m:GetFolder/>");
        assert!(env.contains("Exchange2013_SP1") && env.contains("<soap:Body><m:GetFolder/></soap:Body>"));
        guard_request(&env).unwrap();
    }

    #[test]
    fn the_guard_never_lets_anything_send_move_or_delete() {
        // Allowed: reads, drafts saved in Drafts, draft edits, mark as read without a receipt.
        guard("<m:FindItem Traversal=\"Shallow\"><m:ItemShape><t:BaseShape>IdOnly</t:BaseShape></m:ItemShape></m:FindItem>").unwrap();
        guard("<m:CreateItem MessageDisposition=\"SaveOnly\"><m:SavedItemFolderId><t:DistinguishedFolderId Id=\"drafts\"/>\
               </m:SavedItemFolderId><m:Items><t:ReplyToItem><t:ReferenceItemId Id=\"x\"/></t:ReplyToItem></m:Items></m:CreateItem>").unwrap();
        guard("<m:UpdateItem MessageDisposition=\"SaveOnly\" SuppressReadReceipts=\"true\"><m:ItemChanges><t:ItemChange>\
               <t:ItemId Id=\"x\"/><t:Updates><t:SetItemField><t:FieldURI FieldURI=\"message:IsRead\"/><t:Message>\
               <t:IsRead>true</t:IsRead></t:Message></t:SetItemField></t:Updates></t:ItemChange></m:ItemChanges></m:UpdateItem>").unwrap();

        let refused = |body: &str| match guard(body) {
            Err(EwsErr::Refused(r)) => r,
            other => panic!("not refused: {body} → {other:?}"),
        };
        assert!(refused("<m:SendItem SaveItemToFolder=\"true\"><m:ItemIds><t:ItemId Id=\"x\"/></m:ItemIds></m:SendItem>").contains("SendItem"));
        refused("<m:DeleteItem DeleteType=\"HardDelete\"><m:ItemIds><t:ItemId Id=\"x\"/></m:ItemIds></m:DeleteItem>");
        refused("<m:MoveItem><m:ToFolderId><t:DistinguishedFolderId Id=\"inbox\"/></m:ToFolderId></m:MoveItem>");
        assert!(refused("<m:CreateItem MessageDisposition=\"SendAndSaveCopy\"><m:Items><t:Message/></m:Items></m:CreateItem>").contains("send"));
        refused("<m:CreateItem MessageDisposition=\"SendOnly\"><m:Items><t:Message/></m:Items></m:CreateItem>");
        refused("<m:CreateItem><m:Items><t:Message/></m:Items></m:CreateItem>");
        assert!(refused("<m:CreateItem MessageDisposition=\"SaveOnly\"><m:SavedItemFolderId><t:DistinguishedFolderId Id=\"outbox\"/>\
                         </m:SavedItemFolderId><m:Items><t:Message/></m:Items></m:CreateItem>").contains("Drafts"));
        refused("<m:CreateItem MessageDisposition=\"SaveOnly\"><m:Items><t:AcceptItem/></m:Items></m:CreateItem>");
        refused("<m:CreateItem MessageDisposition=\"SaveOnly\" SendMeetingInvitations=\"SendToAllAndSaveCopy\"><m:Items><t:Message/></m:Items></m:CreateItem>");
        refused("<m:UpdateItem MessageDisposition=\"SaveOnly\"><m:ItemChanges><t:ItemChange><t:ItemId Id=\"x\"/><t:Updates>\
                 <t:SetItemField><t:FieldURI FieldURI=\"message:IsRead\"/><t:Message><t:IsRead>true</t:IsRead></t:Message>\
                 </t:SetItemField></t:Updates></t:ItemChange></m:ItemChanges></m:UpdateItem>"); // a read receipt would go out
        refused("<m:UpdateItem MessageDisposition=\"SaveOnly\" SuppressReadReceipts=\"true\"><m:ItemChanges><t:ItemChange>\
                 <t:ItemId Id=\"x\"/><t:Updates><t:SetItemField><t:FieldURI FieldURI=\"message:IsRead\"/><t:Message>\
                 <t:IsRead>false</t:IsRead></t:Message></t:SetItemField></t:Updates></t:ItemChange></m:ItemChanges></m:UpdateItem>");
        refused("<m:UpdateItem MessageDisposition=\"SaveOnly\"><m:ItemChanges><t:ItemChange><t:ItemId Id=\"x\"/><t:Updates>\
                 <t:SetItemField><t:FieldURI FieldURI=\"item:Categories\"/><t:Message/></t:SetItemField></t:Updates>\
                 </t:ItemChange></m:ItemChanges></m:UpdateItem>");
        refused("<m:CreateFolder/>");
        refused("<m:GetItem/><m:GetItem/>");
        assert!(guard_request("<not xml").is_err());
        // A forbidden element hidden inside an allowed operation is still refused.
        refused("<m:GetItem><m:ItemShape><t:SendItem/></m:ItemShape></m:GetItem>");
    }

    #[test]
    fn answers_faults_and_busy_servers() {
        let ok = format!("<s:Envelope xmlns:s=\"{NS_SOAP}\"><s:Body><m:GetFolderResponse xmlns:m=\"{NS_MESSAGES}\">\
            <m:ResponseMessages><m:GetFolderResponseMessage ResponseClass=\"Success\"><m:ResponseCode>NoError</m:ResponseCode>\
            </m:GetFolderResponseMessage></m:ResponseMessages></m:GetFolderResponse></s:Body></s:Envelope>");
        assert_eq!(check_answer(&ok).unwrap(), None);
        let busy = ok.replace("ResponseClass=\"Success\"", "ResponseClass=\"Error\"").replace(">NoError<", ">ErrorServerBusy<")
            .replace("</m:GetFolderResponseMessage>", "<m:MessageXml><t:Value xmlns:t=\"x\" Name=\"BackOffMilliseconds\">500</t:Value></m:MessageXml></m:GetFolderResponseMessage>");
        assert_eq!(check_answer(&busy).unwrap(), Some(500));
        let fault = format!("<s:Envelope xmlns:s=\"{NS_SOAP}\"><s:Body><s:Fault><faultcode>a:ErrorSchemaValidation</faultcode>\
            <faultstring>bad request</faultstring></s:Fault></s:Body></s:Envelope>");
        match check_answer(&fault) {
            Err(EwsErr::Ews { code, detail, .. }) => assert_eq!((code.as_str(), detail.as_str()), ("ErrorSchemaValidation", "bad request")),
            other => panic!("{other:?}"),
        }
        assert!(matches!(check_answer("<html>login</html>"), Err(EwsErr::Server(_))));
    }
}
