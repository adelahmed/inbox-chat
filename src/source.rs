//! The mail source in use: classic Outlook or an Exchange server (EWS), switchable while the app runs. The
//! tools, the learner and the window all hold the one `MailSwitch`; signing in to Exchange (or going back to
//! Outlook) swaps what is inside it.

use crate::account::Account;
use crate::mail::*;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

pub struct MailSwitch {
    inner: RwLock<(Arc<dyn MailStore>, String)>,
}

impl MailSwitch {
    pub fn new(store: Arc<dyn MailStore>, label: &str) -> Self {
        MailSwitch { inner: RwLock::new((store, label.into())) }
    }

    pub fn set(&self, store: Arc<dyn MailStore>, label: &str) {
        *self.inner.write().unwrap_or_else(|e| e.into_inner()) = (store, label.into());
    }

    pub fn current(&self) -> Arc<dyn MailStore> {
        self.inner.read().unwrap_or_else(|e| e.into_inner()).0.clone()
    }

    /// "Outlook", "Exchange" or "Sample mailbox": shown in the window.
    pub fn label(&self) -> String {
        self.inner.read().unwrap_or_else(|e| e.into_inner()).1.clone()
    }
}

/// Exchange is chosen but can't be used yet (no password saved, a bad address): every call says why.
pub struct Offline(pub String);

impl Offline {
    fn err<T>(&self) -> MailResult<T> {
        Err(MailError::Outlook(self.0.clone()))
    }
}

impl MailStore for Offline {
    fn list_folders(&self, _: usize) -> MailResult<Vec<Folder>> { self.err() }
    fn list_messages(&self, _: &str, _: Option<i64>, _: bool, _: usize) -> MailResult<Vec<Summary>> { self.err() }
    fn search(&self, _: &SearchQuery, _: &[String], _: Option<i64>, _: usize) -> MailResult<Vec<Summary>> { self.err() }
    fn related(&self, _: &str) -> MailResult<Related> { self.err() }
    fn later_in_conversation(&self, _: &str) -> MailResult<Vec<ThreadEvent>> { self.err() }
    fn get_message(&self, _: &str) -> MailResult<Message> { self.err() }
    fn get_thread(&self, _: &str, _: usize, _: usize) -> MailResult<Vec<ThreadMsg>> { self.err() }
    fn list_drafts(&self, _: usize) -> MailResult<Vec<DraftInfo>> { self.err() }
    fn create_reply_draft(&self, _: &str, _: &DraftText, _: bool) -> MailResult<SavedDraft> { self.err() }
    fn create_new_draft(&self, _: &str, _: &str, _: &DraftText, _: &str) -> MailResult<ForwardDraft> { self.err() }
    fn create_forward_draft(&self, _: &str, _: &str, _: &DraftText, _: &str) -> MailResult<ForwardDraft> { self.err() }
    fn whoami(&self) -> MailResult<(String, String)> { self.err() }
    fn sent_items(&self, _: usize, _: usize) -> MailResult<(Vec<SentItem>, bool)> { self.err() }
    fn recent_senders(&self, _: usize, _: usize) -> MailResult<(Vec<Sender>, bool)> { self.err() }
    fn folder_tree(&self, _: usize) -> MailResult<Vec<FolderNode>> { self.err() }
    fn page(&self, _: &str, _: usize, _: usize) -> MailResult<(Vec<Summary>, bool)> { self.err() }
    fn read_full(&self, _: &str) -> MailResult<FullMessage> { self.err() }
    fn save_attachment(&self, _: &str, _: i64, _: &Path) -> MailResult<PathBuf> { self.err() }
    fn display(&self, _: &str) -> MailResult<()> { self.err() }
    fn mark_read(&self, _: &str) -> MailResult<bool> { self.err() }
    fn resolve_name(&self, _: &str) -> MailResult<Option<(String, String)>> { self.err() }
}

impl MailStore for MailSwitch {
    fn list_folders(&self, max_depth: usize) -> MailResult<Vec<Folder>> {
        self.current().list_folders(max_depth)
    }
    fn list_messages(&self, folder: &str, days: Option<i64>, unread_only: bool, limit: usize) -> MailResult<Vec<Summary>> {
        self.current().list_messages(folder, days, unread_only, limit)
    }
    fn search(&self, q: &SearchQuery, folders: &[String], days: Option<i64>, limit: usize) -> MailResult<Vec<Summary>> {
        self.current().search(q, folders, days, limit)
    }
    fn related(&self, entry_id: &str) -> MailResult<Related> {
        self.current().related(entry_id)
    }
    fn later_in_conversation(&self, entry_id: &str) -> MailResult<Vec<ThreadEvent>> {
        self.current().later_in_conversation(entry_id)
    }
    fn get_message(&self, entry_id: &str) -> MailResult<Message> {
        self.current().get_message(entry_id)
    }
    fn get_thread(&self, entry_id: &str, max_messages: usize, chars: usize) -> MailResult<Vec<ThreadMsg>> {
        self.current().get_thread(entry_id, max_messages, chars)
    }
    fn list_drafts(&self, limit: usize) -> MailResult<Vec<DraftInfo>> {
        self.current().list_drafts(limit)
    }
    fn create_reply_draft(&self, entry_id: &str, text: &DraftText, reply_all: bool) -> MailResult<SavedDraft> {
        self.current().create_reply_draft(entry_id, text, reply_all)
    }
    fn create_new_draft(&self, to: &str, subject: &str, text: &DraftText, cc: &str) -> MailResult<ForwardDraft> {
        self.current().create_new_draft(to, subject, text, cc)
    }
    fn create_forward_draft(&self, entry_id: &str, to: &str, text: &DraftText, cc: &str) -> MailResult<ForwardDraft> {
        self.current().create_forward_draft(entry_id, to, text, cc)
    }
    fn whoami(&self) -> MailResult<(String, String)> {
        self.current().whoami()
    }
    fn sent_items(&self, offset: usize, limit: usize) -> MailResult<(Vec<SentItem>, bool)> {
        self.current().sent_items(offset, limit)
    }
    fn recent_senders(&self, offset: usize, limit: usize) -> MailResult<(Vec<Sender>, bool)> {
        self.current().recent_senders(offset, limit)
    }
    fn folder_tree(&self, max_depth: usize) -> MailResult<Vec<FolderNode>> {
        self.current().folder_tree(max_depth)
    }
    fn page(&self, folder: &str, offset: usize, limit: usize) -> MailResult<(Vec<Summary>, bool)> {
        self.current().page(folder, offset, limit)
    }
    fn read_full(&self, entry_id: &str) -> MailResult<FullMessage> {
        self.current().read_full(entry_id)
    }
    fn save_attachment(&self, entry_id: &str, index: i64, dir: &Path) -> MailResult<PathBuf> {
        self.current().save_attachment(entry_id, index, dir)
    }
    fn display(&self, entry_id: &str) -> MailResult<()> {
        self.current().display(entry_id)
    }
    fn mark_read(&self, entry_id: &str) -> MailResult<bool> {
        self.current().mark_read(entry_id)
    }
    fn resolve_name(&self, name: &str) -> MailResult<Option<(String, String)>> {
        self.current().resolve_name(name)
    }
}

/// The Exchange mailbox for an account (no network until it is used). `password` is needed for password sign-in;
/// `on_refused` runs once if the server refuses it.
#[cfg(windows)]
pub fn exchange(account: &Account, password: Option<&str>, on_refused: impl FnOnce() + Send + 'static)
                -> Result<crate::ews::EwsMail, String> {
    use crate::ews::http::{Auth, Security, Target, WinHttp};
    let ep = account.endpoint()?;
    let security = match account.security.as_str() {
        "none" => Security::Plain,
        "tls_trusted" => Security::Pinned(account.pinned_sha256.clone()),
        _ => Security::Tls,
    };
    let auth = if account.auth == "windows" {
        Auth::Windows
    } else {
        let password = password.filter(|p| !p.is_empty()).ok_or("Sign in to Exchange in Mailbox: no password is saved.")?;
        Auth::Password { user: account.login(), password: password.to_string() }
    };
    let transport = WinHttp::new(Target { host: ep.host.clone(), port: ep.port, path: ep.path.clone() }, security, auth)
        .map_err(|e| e.to_string())?
        .on_refused(on_refused);
    Ok(crate::ews::EwsMail::new(Box::new(transport), &account.email, &account.display_name, &ep.owa(),
                                Box::new(|url: &str| crate::winsys::shell_open(url))))
}

#[cfg(not(windows))]
pub fn exchange(_: &Account, _: Option<&str>, _: impl FnOnce() + Send + 'static) -> Result<crate::ews::EwsMail, String> {
    Err("Exchange connections are only supported on Windows.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_delegates_to_whatever_is_inside() {
        let sw = MailSwitch::new(Arc::new(crate::fake_mail::FakeMail::demo()), "Sample mailbox");
        assert!(sw.list_folders(1).unwrap().len() > 1);
        assert_eq!(sw.label(), "Sample mailbox");
        sw.set(Arc::new(Offline("Sign in to Exchange in Mailbox.".into())), "Exchange");
        assert_eq!(sw.list_folders(1).unwrap_err().to_string(), "Sign in to Exchange in Mailbox.");
        assert_eq!(sw.label(), "Exchange");
        assert!(sw.whoami().is_err() && sw.page("inbox", 0, 5).is_err());
    }
}
