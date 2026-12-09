//! EWS request bodies (the operation element inside the SOAP body). Pure string building, no I/O, so the tests
//! can check them. Element order follows the EWS schema, which the server validates. There is no builder for
//! `SendItem` or `DeleteItem`: this app never sends or deletes (and the guard refuses both).

use super::soap::xml_escape;

/// Default folders by distinguished id (folder names are localized).
pub const DISTINGUISHED: &[&str] = &["msgfolderroot", "inbox", "drafts", "sentitems", "deleteditems", "junkemail", "outbox"];

/// A folder reference: a distinguished id ("inbox") or a server folder id.
pub fn folder_id_xml(id: &str) -> String {
    if DISTINGUISHED.contains(&id) {
        format!("<t:DistinguishedFolderId Id=\"{id}\"/>")
    } else {
        format!("<t:FolderId Id=\"{}\"/>", xml_escape(id))
    }
}

pub fn item_id_xml(id: &str, change_key: &str) -> String {
    if change_key.is_empty() {
        format!("<t:ItemId Id=\"{}\"/>", xml_escape(id))
    } else {
        format!("<t:ItemId Id=\"{}\" ChangeKey=\"{}\"/>", xml_escape(id), xml_escape(change_key))
    }
}

/// A MAPI property by tag.
#[derive(Clone, Copy)]
pub struct ExtProp(pub &'static str, pub &'static str);

impl ExtProp {
    fn xml(&self) -> String {
        format!("<t:ExtendedFieldURI PropertyTag=\"{}\" PropertyType=\"{}\"/>", self.0, self.1)
    }
}

/// PR_LAST_VERB_EXECUTED and its time: Outlook's "You replied/forwarded on …".
pub const LAST_VERB: ExtProp = ExtProp("0x1081", "Integer");
pub const LAST_VERB_TIME: ExtProp = ExtProp("0x1082", "SystemTime");
/// PR_ATTR_HIDDEN on folders.
pub const HIDDEN: ExtProp = ExtProp("0x10F4", "Boolean");

fn props(fields: &[&str], ext: &[ExtProp]) -> String {
    if fields.is_empty() && ext.is_empty() {
        return String::new();
    }
    let f: String = fields.iter().map(|f| format!("<t:FieldURI FieldURI=\"{f}\"/>")).collect();
    let e: String = ext.iter().map(ExtProp::xml).collect();
    format!("<t:AdditionalProperties>{f}{e}</t:AdditionalProperties>")
}

// ------------------------------------------------------------------------------------------------ folders
const FOLDER_FIELDS: &[&str] =
    &["folder:DisplayName", "folder:ParentFolderId", "folder:FolderClass", "folder:UnreadCount", "folder:TotalCount"];

pub fn get_folder(ids: &[&str]) -> String {
    format!("<m:GetFolder><m:FolderShape><t:BaseShape>IdOnly</t:BaseShape>{}</m:FolderShape><m:FolderIds>{}</m:FolderIds></m:GetFolder>",
            props(FOLDER_FIELDS, &[]), ids.iter().map(|i| folder_id_xml(i)).collect::<String>())
}

/// Every folder under the root of the mailbox ("Top of Information Store"), one page.
pub fn find_folder(offset: usize, max: usize) -> String {
    format!("<m:FindFolder Traversal=\"Deep\"><m:FolderShape><t:BaseShape>IdOnly</t:BaseShape>{}</m:FolderShape>\
             <m:IndexedPageFolderView MaxEntriesReturned=\"{max}\" Offset=\"{offset}\" BasePoint=\"Beginning\"/>\
             <m:ParentFolderIds>{}</m:ParentFolderIds></m:FindFolder>",
            props(FOLDER_FIELDS, &[HIDDEN]), folder_id_xml("msgfolderroot"))
}

// ------------------------------------------------------------------------------------------------ restrictions
fn constant(v: &str) -> String {
    format!("<t:Constant Value=\"{}\"/>", xml_escape(v))
}

/// Field starts with `value` (case-insensitive).
pub fn prefix(field: &str, value: &str) -> String {
    format!("<t:Contains ContainmentMode=\"Prefixed\" ContainmentComparison=\"IgnoreCase\"><t:FieldURI FieldURI=\"{field}\"/>{}</t:Contains>",
            constant(value))
}

/// Field contains `value` (case-insensitive).
pub fn contains(field: &str, value: &str) -> String {
    format!("<t:Contains ContainmentMode=\"Substring\" ContainmentComparison=\"IgnoreCase\"><t:FieldURI FieldURI=\"{field}\"/>{}</t:Contains>",
            constant(value))
}

pub fn equals(field: &str, value: &str) -> String {
    format!("<t:IsEqualTo><t:FieldURI FieldURI=\"{field}\"/><t:FieldURIOrConstant>{}</t:FieldURIOrConstant></t:IsEqualTo>", constant(value))
}

pub fn at_least(field: &str, value: &str) -> String {
    format!("<t:IsGreaterThanOrEqualTo><t:FieldURI FieldURI=\"{field}\"/><t:FieldURIOrConstant>{}</t:FieldURIOrConstant></t:IsGreaterThanOrEqualTo>",
            constant(value))
}

pub fn or(parts: &[String]) -> String {
    if parts.len() == 1 { parts[0].clone() } else { format!("<t:Or>{}</t:Or>", parts.concat()) }
}

pub fn and(parts: &[String]) -> String {
    if parts.len() == 1 { parts[0].clone() } else { format!("<t:And>{}</t:And>", parts.concat()) }
}

/// Email and meeting items only (the classes the app shows): no reports, posts, tasks, ….
pub fn supported_classes() -> String {
    or(&[prefix("item:ItemClass", "IPM.Note"), prefix("item:ItemClass", "IPM.Schedule.Meeting")])
}

/// Email only (learning reads plain mail, like Outlook's olMail class).
pub fn mail_class_only() -> String {
    prefix("item:ItemClass", "IPM.Note")
}

/// An instant as EWS wants it in restrictions (UTC).
pub fn ews_time(t: chrono::DateTime<chrono::Utc>) -> String {
    t.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

// ------------------------------------------------------------------------------------------------ items
/// The fields a message list needs (FindItem can't return bodies).
pub const SUMMARY_FIELDS: &[&str] = &[
    "item:Subject", "item:ItemClass", "item:DateTimeReceived", "item:DateTimeSent", "item:LastModifiedTime", "item:Importance",
    "item:HasAttachments", "item:DisplayTo", "item:DisplayCc", "item:ConversationId", "message:From", "message:IsRead",
];

pub struct Find<'a> {
    pub folder: &'a str,
    pub fields: &'a [&'a str],
    pub offset: usize,
    pub max: usize,
    pub sort: &'a str,
    pub restriction: Option<String>,
    pub query: Option<String>,
}

impl<'a> Find<'a> {
    pub fn new(folder: &'a str) -> Self {
        Find { folder, fields: SUMMARY_FIELDS, offset: 0, max: 50, sort: "item:DateTimeReceived", restriction: None, query: None }
    }

    /// One page of a folder, newest first.
    pub fn xml(&self) -> String {
        format!("<m:FindItem Traversal=\"Shallow\"><m:ItemShape><t:BaseShape>IdOnly</t:BaseShape>{}</m:ItemShape>\
                 <m:IndexedPageItemView MaxEntriesReturned=\"{}\" Offset=\"{}\" BasePoint=\"Beginning\"/>{}\
                 <m:SortOrder><t:FieldOrder Order=\"Descending\"><t:FieldURI FieldURI=\"{}\"/></t:FieldOrder></m:SortOrder>\
                 <m:ParentFolderIds>{}</m:ParentFolderIds>{}</m:FindItem>",
                props(self.fields, &[]), self.max.max(1), self.offset,
                self.restriction.as_ref().map(|r| format!("<m:Restriction>{r}</m:Restriction>")).unwrap_or_default(),
                self.sort, folder_id_xml(self.folder),
                self.query.as_ref().map(|q| format!("<m:QueryString>{}</m:QueryString>", xml_escape(q))).unwrap_or_default())
    }
}

/// Items by id. `body_type` "HTML", "Text" or None; `mime` adds MimeContent.
pub fn get_item(ids: &[&str], fields: &[&str], ext: &[ExtProp], body_type: Option<&str>, mime: bool) -> String {
    format!("<m:GetItem><m:ItemShape><t:BaseShape>IdOnly</t:BaseShape>{}{}{}</m:ItemShape><m:ItemIds>{}</m:ItemIds></m:GetItem>",
            if mime { "<t:IncludeMimeContent>true</t:IncludeMimeContent>" } else { "" },
            body_type.map(|b| format!("<t:BodyType>{b}</t:BodyType>")).unwrap_or_default(),
            props(fields, ext), ids.iter().map(|i| item_id_xml(i, "")).collect::<String>())
}

/// Attachments by id; `mime` returns an attached item as MIME (to save it as .eml).
pub fn get_attachment(ids: &[&str], mime: bool) -> String {
    format!("<m:GetAttachment>{}<m:AttachmentIds>{}</m:AttachmentIds></m:GetAttachment>",
            if mime { "<m:AttachmentShape><t:IncludeMimeContent>true</t:IncludeMimeContent></m:AttachmentShape>" } else { "" },
            ids.iter().map(|i| format!("<t:AttachmentId Id=\"{}\"/>", xml_escape(i))).collect::<String>())
}

/// Every item of a conversation across folders (Exchange 2013+), oldest first, without Deleted Items and Junk
/// Email. Bodies as text.
pub fn get_conversation_items(conversation_id: &str, fields: &[&str], max: usize) -> String {
    format!("<m:GetConversationItems><m:ItemShape><t:BaseShape>IdOnly</t:BaseShape><t:BodyType>Text</t:BodyType>{}</m:ItemShape>\
             <m:FoldersToIgnore><t:DistinguishedFolderId Id=\"deleteditems\"/><t:DistinguishedFolderId Id=\"junkemail\"/></m:FoldersToIgnore>\
             <m:MaxItemsToReturn>{max}</m:MaxItemsToReturn><m:SortOrder>DateOrderAscending</m:SortOrder>\
             <m:Conversations><t:Conversation><t:ConversationId Id=\"{}\"/></t:Conversation></m:Conversations></m:GetConversationItems>",
            props(fields, &[]), xml_escape(conversation_id))
}

/// Address book lookup: Active Directory first, then the user's contacts.
pub fn resolve_names(name: &str) -> String {
    format!("<m:ResolveNames ReturnFullContactData=\"false\" SearchScope=\"ActiveDirectoryContacts\">\
             <m:UnresolvedEntry>{}</m:UnresolvedEntry></m:ResolveNames>", xml_escape(name))
}

// ------------------------------------------------------------------------------------------------ drafts
/// (display name, SMTP address).
pub type Recipient = (String, String);

pub fn mailbox_xml(r: &Recipient) -> String {
    format!("<t:Mailbox>{}<t:EmailAddress>{}</t:EmailAddress><t:RoutingType>SMTP</t:RoutingType></t:Mailbox>",
            if r.0.is_empty() { String::new() } else { format!("<t:Name>{}</t:Name>", xml_escape(&r.0)) }, xml_escape(&r.1))
}

fn recipients(tag: &str, list: &[Recipient]) -> String {
    if list.is_empty() { String::new() } else { format!("<t:{tag}>{}</t:{tag}>", list.iter().map(mailbox_xml).collect::<String>()) }
}

const INTO_DRAFTS: &str = "<m:SavedItemFolderId><t:DistinguishedFolderId Id=\"drafts\"/></m:SavedItemFolderId>";

/// A reply / reply-all draft built by the server (quoted original, recipients), saved in Drafts.
pub fn create_reply(item_id: &str, change_key: &str, reply_all: bool) -> String {
    let tag = if reply_all { "ReplyAllToItem" } else { "ReplyToItem" };
    format!("<m:CreateItem MessageDisposition=\"SaveOnly\">{INTO_DRAFTS}<m:Items><t:{tag}><t:ReferenceItemId Id=\"{}\" ChangeKey=\"{}\"/>\
             </t:{tag}></m:Items></m:CreateItem>", xml_escape(item_id), xml_escape(change_key))
}

/// A forward draft built by the server (original body and attachments), saved in Drafts.
pub fn create_forward(item_id: &str, change_key: &str, to: &[Recipient], cc: &[Recipient]) -> String {
    format!("<m:CreateItem MessageDisposition=\"SaveOnly\">{INTO_DRAFTS}<m:Items><t:ForwardItem>{}{}\
             <t:ReferenceItemId Id=\"{}\" ChangeKey=\"{}\"/></t:ForwardItem></m:Items></m:CreateItem>",
            recipients("ToRecipients", to), recipients("CcRecipients", cc), xml_escape(item_id), xml_escape(change_key))
}

/// An attachment for a new message: an email/invitation as an item (from its MIME content, base64) or as an
/// `.eml` file.
pub enum NewAttachment {
    ItemFromMime { name: String, mime_base64: String },
    EmlFile { name: String, mime_base64: String },
}

impl NewAttachment {
    fn xml(&self) -> String {
        match self {
            NewAttachment::ItemFromMime { name, mime_base64 } => format!(
                "<t:ItemAttachment><t:Name>{}</t:Name><t:Message><t:MimeContent CharacterSet=\"UTF-8\">{mime_base64}</t:MimeContent>\
                 </t:Message></t:ItemAttachment>", xml_escape(name)),
            NewAttachment::EmlFile { name, mime_base64 } => format!(
                "<t:FileAttachment><t:Name>{}.eml</t:Name><t:ContentType>message/rfc822</t:ContentType><t:Content>{mime_base64}</t:Content>\
                 </t:FileAttachment>", xml_escape(name)),
        }
    }
}

/// A new message saved in Drafts.
pub fn create_message(subject: &str, html: &str, to: &[Recipient], cc: &[Recipient], attachments: &[NewAttachment]) -> String {
    format!("<m:CreateItem MessageDisposition=\"SaveOnly\">{INTO_DRAFTS}<m:Items><t:Message><t:Subject>{}</t:Subject>\
             <t:Body BodyType=\"HTML\">{}</t:Body>{}{}{}</t:Message></m:Items></m:CreateItem>",
            xml_escape(subject), xml_escape(html),
            if attachments.is_empty() { String::new() } else {
                format!("<t:Attachments>{}</t:Attachments>", attachments.iter().map(NewAttachment::xml).collect::<String>())
            },
            recipients("ToRecipients", to), recipients("CcRecipients", cc))
}

/// Replace a draft's body (HTML). SaveOnly: never sends. `item_tag` is the item's element (Message, …).
pub fn update_body(item_id: &str, change_key: &str, html: &str, item_tag: &str) -> String {
    format!("<m:UpdateItem MessageDisposition=\"SaveOnly\" ConflictResolution=\"AutoResolve\"><m:ItemChanges><t:ItemChange>{}\
             <t:Updates><t:SetItemField><t:FieldURI FieldURI=\"item:Body\"/><t:{item_tag}><t:Body BodyType=\"HTML\">{}</t:Body>\
             </t:{item_tag}></t:SetItemField></t:Updates></t:ItemChange></m:ItemChanges></m:UpdateItem>",
            item_id_xml(item_id, change_key), xml_escape(html))
}

/// Mark as read without sending a read receipt.
pub fn mark_read(item_id: &str, change_key: &str, item_tag: &str) -> String {
    format!("<m:UpdateItem MessageDisposition=\"SaveOnly\" ConflictResolution=\"AutoResolve\" SuppressReadReceipts=\"true\">\
             <m:ItemChanges><t:ItemChange>{}<t:Updates><t:SetItemField><t:FieldURI FieldURI=\"message:IsRead\"/><t:{item_tag}>\
             <t:IsRead>true</t:IsRead></t:{item_tag}></t:SetItemField></t:Updates></t:ItemChange></m:ItemChanges></m:UpdateItem>",
            item_id_xml(item_id, change_key))
}

#[cfg(test)]
mod tests {
    use super::super::soap::{envelope, guard_request};
    use super::*;

    #[test]
    fn every_write_passes_the_guard_and_says_save_only() {
        let r: Recipient = ("Sara <x>".into(), "sara@example.com".into());
        let writes = [
            create_reply("id&1", "ck", false),
            create_reply("id", "ck", true),
            create_forward("id", "ck", std::slice::from_ref(&r), &[]),
            create_message("Hi & bye", "<p>x</p>", std::slice::from_ref(&r), &[],
                           &[NewAttachment::ItemFromMime { name: "Invite".into(), mime_base64: "TUlNRQ==".into() }]),
            create_message("s", "", &[], &[], &[NewAttachment::EmlFile { name: "Invite".into(), mime_base64: "TUlNRQ==".into() }]),
            update_body("id", "ck", "<p>x</p>", "Message"),
            mark_read("id", "ck", "MeetingRequest"),
        ];
        for w in &writes {
            guard_request(&envelope(w)).unwrap_or_else(|e| panic!("{w}: {e:?}"));
            assert!(w.contains("MessageDisposition=\"SaveOnly\""));
        }
        assert!(writes[0].contains("Id=\"id&amp;1\""), "ids escaped");
        assert!(writes[3].contains("<t:Name>Sara &lt;x&gt;</t:Name>") && writes[3].contains("Hi &amp; bye"));
        let reads = [get_folder(&["inbox", "AAMk=="]), find_folder(0, 500), get_item(&["a"], SUMMARY_FIELDS, &[LAST_VERB], Some("HTML"), true),
                     get_attachment(&["a"], true), get_conversation_items("c", &["item:Subject"], 100), resolve_names("Sara"),
                     Find { restriction: Some(and(&[supported_classes(), equals("message:IsRead", "false")])), query: Some("\"budget\"".into()),
                            ..Find::new("inbox") }.xml()];
        for r in &reads {
            guard_request(&envelope(r)).unwrap_or_else(|e| panic!("{r}: {e:?}"));
        }
        assert!(reads[0].contains("<t:DistinguishedFolderId Id=\"inbox\"/><t:FolderId Id=\"AAMk==\"/>"));
        let find = &reads[6];
        let order = ["ItemShape", "IndexedPageItemView", "Restriction", "SortOrder", "ParentFolderIds", "QueryString"]
            .map(|t| find.find(&format!("<m:{t}")).unwrap());
        assert!(order.windows(2).all(|w| w[0] < w[1]), "schema order: {find}");
    }
}
