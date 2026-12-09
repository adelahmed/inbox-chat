//! Where the mail comes from: classic Outlook (COM, the default) or an on-premises Exchange server over EWS.
//!
//! Saved in the `kv` table as `account` (JSON); the Exchange password is DPAPI-encrypted in `secrets` as
//! `exchange_password`. The password never goes to the window or into a settings file, and neither do the
//! certificate pin or the display name. The fields and security names match the mobile edition's, so a
//! settings file's `account` section works in both (`auth` is this edition's own).

use crate::settings::dpapi;
use crate::store::Store;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const KV_KEY: &str = "account";
pub const PASSWORD_SECRET: &str = "exchange_password";
pub const DEFAULT_PATH: &str = "/EWS/Exchange.asmx";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Account {
    /// "outlook" or "exchange".
    pub source: String,
    pub email: String,
    /// DOMAIN\user or user@domain; empty = the email address.
    pub username: String,
    /// A host name ("mail.example.com"), "host:port", or the full EWS address.
    pub server: String,
    pub port: u16,
    /// "tls" (Windows checks the certificate), "tls_trusted" (only the pinned certificate) or "none" (HTTP).
    pub security: String,
    /// "password" or "windows" (the user's Windows sign-in).
    pub auth: String,
    /// SHA-256 of the certificate the user trusted (tls_trusted).
    pub pinned_sha256: String,
    /// The mailbox owner's name, as the server gave it at sign-in.
    pub display_name: String,
}

impl Default for Account {
    fn default() -> Self {
        Account {
            source: "outlook".into(), email: String::new(), username: String::new(), server: String::new(), port: 443,
            security: "tls".into(), auth: "password".into(), pinned_sha256: String::new(), display_name: String::new(),
        }
    }
}

/// A security type from a settings file or the window, by its wire name (the mobile edition's aliases too).
pub fn security_wire(s: &str) -> Option<&'static str> {
    match s.trim().to_ascii_lowercase().as_str() {
        "tls" | "ssl" | "https" => Some("tls"),
        "tls_trusted" | "tls_accept_all" => Some("tls_trusted"),
        "none" | "http" => Some("none"),
        _ => None,
    }
}

/// The EWS address, in parts.
#[derive(Debug, Clone, PartialEq)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    pub path: String,
    pub secure: bool,
}

impl Endpoint {
    fn base(&self) -> String {
        let (scheme, default) = if self.secure { ("https", 443) } else { ("http", 80) };
        if self.port == default { format!("{scheme}://{}", self.host) } else { format!("{scheme}://{}:{}", self.host, self.port) }
    }

    pub fn url(&self) -> String {
        format!("{}{}", self.base(), self.path)
    }

    /// Outlook on the web, for "Open in Outlook" on an Exchange mailbox.
    pub fn owa(&self) -> String {
        format!("{}/owa/", self.base())
    }
}

fn strip_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    (s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix)).then(|| &s[prefix.len()..])
}

impl Account {
    pub fn load(store: &Store) -> Account {
        store.kv_get(KV_KEY).ok().flatten().and_then(|j| serde_json::from_str::<Account>(&j).ok()).map(Account::cleaned).unwrap_or_default()
    }

    pub fn save(&self, store: &Store) -> Result<(), String> {
        let j = serde_json::to_string(self).map_err(|e| e.to_string())?;
        store.kv_set(KV_KEY, &j).map_err(|e| format!("Could not save the mailbox settings: {e}"))
    }

    fn cleaned(mut self) -> Account {
        self.source = if self.source == "exchange" { "exchange".into() } else { "outlook".into() };
        self.security = security_wire(&self.security).unwrap_or("tls").into();
        self.auth = if self.auth == "windows" { "windows".into() } else { "password".into() };
        if self.port == 0 {
            self.port = 443;
        }
        self.pinned_sha256 = crate::text::truncate_chars(&self.pinned_sha256.to_ascii_lowercase(), 64);
        self
    }

    pub fn is_exchange(&self) -> bool {
        self.source == "exchange"
    }

    /// The user name to sign in with.
    pub fn login(&self) -> String {
        if self.username.trim().is_empty() { self.email.trim().to_string() } else { self.username.trim().to_string() }
    }

    /// The EWS address from the server, port and security type (as the mobile edition builds it).
    pub fn endpoint(&self) -> Result<Endpoint, String> {
        let secure = self.security != "none";
        let s = self.server.trim();
        if s.is_empty() {
            return Err("Enter the Exchange server's name.".into());
        }
        let rest = strip_ci(s, "https://").or_else(|| strip_ci(s, "http://")).unwrap_or(s);
        let (hostport, path) = match rest.find(['/', '?', '#']) {
            Some(i) => (&rest[..i], rest[i..].split(['?', '#']).next().unwrap_or("")),
            None => (rest, ""),
        };
        let path = if path.is_empty() || path == "/" { DEFAULT_PATH.to_string() } else { path.to_string() };
        let (host, port) = match hostport.rsplit_once(':') {
            Some((h, p)) if !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) => {
                (h, p.parse::<u16>().ok().filter(|p| *p > 0).ok_or_else(|| format!("The port in '{s}' is not valid."))?)
            }
            _ => (hostport, self.port),
        };
        let valid = !host.is_empty() && host.len() <= 253 && !host.starts_with(['.', '-'])
            && host.chars().all(|c| c.is_ascii_alphanumeric() || ".-_".contains(c));
        if !valid {
            return Err(format!("'{s}' is not a server name. Enter a name like mail.example.com."));
        }
        if port == 0 {
            return Err("The port must be a number from 1 to 65535.".into());
        }
        Ok(Endpoint { host: host.to_ascii_lowercase(), port, path, secure })
    }

    /// Check what the user typed for an Exchange sign-in. (No pin yet with tls_trusted is fine: the sign-in
    /// then stops at the certificate and shows it.)
    pub fn validate_exchange(&self) -> Result<(), String> {
        let email = self.email.trim();
        if email.is_empty() || !email.contains('@') || email.contains(char::is_whitespace) {
            return Err("Enter your email address (name@example.com).".into());
        }
        self.endpoint()?;
        if self.auth == "password" && self.login().is_empty() {
            return Err("Enter your user name.".into());
        }
        Ok(())
    }

    /// What the window sees: never the password, only whether one is saved.
    pub fn public(&self, has_password: bool) -> Value {
        let url = self.endpoint().map(|e| e.url()).unwrap_or_default();
        json!({
            "source": self.source, "email": self.email, "username": self.username, "server": self.server, "port": self.port,
            "security": self.security, "auth": self.auth, "pinned_sha256": self.pinned_sha256, "display_name": self.display_name,
            "has_password": has_password, "ews_url": url,
        })
    }

    /// The `account` section of a settings file (never the password, the pin or the display name).
    pub fn file_section(&self) -> Value {
        json!({ "email": self.email, "username": self.username, "server": self.server, "port": self.port,
                "security": self.security, "auth": self.auth })
    }

    /// Apply a settings file's `account` section (validated; nothing changes on an error). The source does not
    /// change: a successful sign-in switches to Exchange. A changed server or port forgets the trusted
    /// certificate. A password or pin in the file is ignored.
    pub fn with_file_section(&self, v: &Value) -> Result<Account, String> {
        let Some(o) = v.as_object() else { return Err("'account' must be an object".into()) };
        let mut a = self.clone();
        let text = |k: &str| -> Result<Option<String>, String> {
            match o.get(k) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(s)) => Ok(Some(s.trim().to_string())),
                Some(_) => Err(format!("account.{k} must be text")),
            }
        };
        if let Some(e) = text("email")? {
            if !e.is_empty() && !e.contains('@') {
                return Err("account.email must be an email address".into());
            }
            a.email = e;
        }
        if let Some(u) = text("username")? {
            a.username = u;
        }
        if let Some(s) = text("server")? {
            a.server = s;
        }
        if let Some(p) = o.get("port") {
            a.port = p.as_u64().filter(|p| (1..=65535).contains(p)).ok_or("account.port must be a number from 1 to 65535")? as u16;
        }
        if let Some(s) = text("security")? {
            a.security = security_wire(&s).ok_or("account.security must be 'tls', 'tls_trusted' or 'none'")?.into();
        }
        if let Some(s) = text("auth")? {
            a.auth = match s.as_str() {
                "password" | "windows" => s,
                _ => return Err("account.auth must be 'password' or 'windows'".into()),
            };
        }
        if a.server.trim() != self.server.trim() || a.port != self.port {
            a.pinned_sha256.clear();
        }
        if !a.server.trim().is_empty() {
            a.endpoint().map_err(|e| format!("account.server: {e}"))?;
        }
        Ok(a)
    }
}

pub fn load_password(store: &Store) -> Option<String> {
    store.secret_get(PASSWORD_SECRET).ok().flatten().and_then(|b| dpapi::unprotect(&b).ok()).filter(|p| !p.is_empty())
}

pub fn save_password(store: &Store, password: &str) -> Result<(), String> {
    let blob = dpapi::protect(password).map_err(|e| format!("Could not encrypt the password: {e}"))?;
    store.secret_set(PASSWORD_SECRET, &blob).map_err(|e| format!("Could not save the password: {e}"))
}

pub fn forget_password(store: &Store) {
    let _ = store.secret_delete(PASSWORD_SECRET);
}

/// For the Exchange connection, run once when the server refuses a password: if it is the saved one, forget it,
/// so that no later start of the app tries it again (repeated attempts can lock the account).
pub fn forget_if_saved(store: std::sync::Arc<Store>, used: Option<String>) -> impl FnOnce() + Send + 'static {
    move || {
        if used.is_some() && load_password(&store) == used {
            forget_password(&store);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn acc(server: &str, port: u16, security: &str) -> Account {
        Account { server: server.into(), port, security: security.into(), email: "jdoe@example.com".into(), ..Default::default() }
    }

    #[test]
    fn ews_addresses_like_the_mobile_edition() {
        assert_eq!(acc("mail.example.com", 443, "tls").endpoint().unwrap().url(), "https://mail.example.com/EWS/Exchange.asmx");
        assert_eq!(acc("Mail.Example.com:8443", 443, "tls").endpoint().unwrap().url(), "https://mail.example.com:8443/EWS/Exchange.asmx");
        assert_eq!(acc("mail.example.com", 444, "tls_trusted").endpoint().unwrap().url(), "https://mail.example.com:444/EWS/Exchange.asmx");
        assert_eq!(acc("https://mail.example.com/", 443, "tls").endpoint().unwrap().url(), "https://mail.example.com/EWS/Exchange.asmx");
        assert_eq!(acc("https://mail.example.com/ews/exchange.asmx?x=1", 443, "tls").endpoint().unwrap().path, "/ews/exchange.asmx");
        assert_eq!(acc("mail.example.com", 80, "none").endpoint().unwrap().url(), "http://mail.example.com/EWS/Exchange.asmx");
        assert_eq!(acc("mail.example.com", 443, "tls").endpoint().unwrap().owa(), "https://mail.example.com/owa/");
        for bad in ["", "mail example.com", "https://", "-x", "mail.example.com:0", "a@b"] {
            assert!(acc(bad, 443, "tls").endpoint().is_err(), "{bad}");
        }
    }

    #[test]
    fn a_refused_password_is_forgotten_only_if_it_is_the_saved_one() {
        let store = std::sync::Arc::new(Store::memory().unwrap());
        save_password(&store, "saved one").unwrap();
        forget_if_saved(store.clone(), Some("mistyped".into()))();
        assert_eq!(load_password(&store).as_deref(), Some("saved one"), "a mistyped password leaves the saved one");
        forget_if_saved(store.clone(), None)();
        assert!(load_password(&store).is_some());
        forget_if_saved(store.clone(), Some("saved one".into()))();
        assert!(load_password(&store).is_none(), "the refused saved password is gone");
    }

    #[test]
    fn saved_settings_and_settings_files() {
        let store = Store::in_memory();
        assert_eq!(Account::load(&store), Account::default());
        let mut a = acc("mail.example.com", 443, "tls_trusted");
        a.source = "exchange".into();
        a.pinned_sha256 = "ab".repeat(32);
        a.save(&store).unwrap();
        assert_eq!(Account::load(&store), a);
        assert!(a.validate_exchange().is_ok());
        assert!(Account { email: "x".into(), ..a.clone() }.validate_exchange().is_err());
        assert!(Account { pinned_sha256: String::new(), ..a.clone() }.validate_exchange().is_ok(), "the first sign-in shows the certificate");

        save_password(&store, "correct horse").unwrap();
        assert_eq!(load_password(&store).as_deref(), Some("correct horse"));
        let public = a.public(true).to_string();
        assert!(!public.contains("correct horse") && public.contains("\"has_password\":true"));
        forget_password(&store);
        assert_eq!(load_password(&store), None);

        let file = a.file_section();
        assert!(file.get("pinned_sha256").is_none() && file.get("display_name").is_none() && file.get("password").is_none());
        // Importing: same server keeps the pin; another server forgets it; the source never changes.
        let same = Account::default().with_file_section(&file).unwrap();
        assert_eq!((same.server.as_str(), same.security.as_str(), same.source.as_str()), ("mail.example.com", "tls_trusted", "outlook"));
        let moved = a.with_file_section(&json!({"server": "mail2.example.com", "password": "x", "pinned_sha256": "cd"})).unwrap();
        assert!(moved.pinned_sha256.is_empty() && moved.source == "exchange");
        assert_eq!(a.with_file_section(&json!({"security": "tls_accept_all"})).unwrap().security, "tls_trusted", "mobile alias");
        for bad in [json!({"port": 70000}), json!({"security": "ftp"}), json!({"email": "nope"}), json!({"auth": "magic"}),
                    json!({"server": "bad name"}), json!("x")] {
            assert!(a.with_file_section(&bad).is_err(), "{bad}");
        }
        assert_eq!(Account { username: " ".into(), ..a.clone() }.login(), "jdoe@example.com");
    }
}
