//! The HTTP(S) transport for EWS over **WinHTTP**, Windows' own HTTP stack: the system proxy settings (PAC
//! included), the Windows certificate store, and Negotiate (Kerberos) / NTLM with either the user's Windows
//! sign-in or the user name and password they typed.
//!
//! * **Security:** `Tls` = HTTPS with Windows' certificate checks. `Pinned` = HTTPS that accepts exactly one
//!   certificate, the one the user trusted (its SHA-256): the check runs at `SENDING_REQUEST`, after the TLS
//!   handshake and before the request goes out (a mismatch closes the request, as .NET's WinHttpHandler does),
//!   and again before the body is written. `Plain` = HTTP.
//! * **No credentials before the certificate is accepted:** a refused certificate stops the request before
//!   any header with credentials is sent; Basic (the password itself) is never used over plain HTTP.
//! * **Sign-in:** Windows mode sends the default credentials (autologon policy LOW); password mode never does
//!   (HIGH) and answers a 401 with the best scheme offered: Negotiate > NTLM > Basic (HTTPS only). The scheme is
//!   remembered for later requests. **A refused sign-in is never retried:** after it every request fails at
//!   once, without touching the network, until the user signs in again (a new transport). Retrying a wrong
//!   password can lock the account.
//! * Redirects are not followed (EWS doesn't redirect; a redirect means a wrong address or a login page).
//! * Every request passes the never-send guard again right before it is written.

use super::soap::{guard_request, Transport};
use super::{CertInfo, EwsErr};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;
use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::FILETIME;
use windows::Win32::Networking::WinHttp::*;
use windows::Win32::Security::Cryptography::{
    CertFreeCertificateContext, CertGetNameStringW, CryptHashCertificate2, CERT_CONTEXT, CERT_NAME_ISSUER_FLAG, CERT_NAME_SIMPLE_DISPLAY_TYPE,
};

#[derive(Debug, Clone, PartialEq)]
pub enum Security {
    Tls,
    /// HTTPS accepting only the certificate with this SHA-256 (lowercase hex).
    Pinned(String),
    Plain,
}

#[derive(Clone)]
pub enum Auth {
    Password { user: String, password: String },
    /// The user's Windows sign-in (Kerberos / NTLM single sign-on).
    Windows,
}

impl std::fmt::Debug for Auth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Auth::Password { user, .. } => write!(f, "Password({user}, ***)"),
            Auth::Windows => f.write_str("Windows"),
        }
    }
}

/// Where EWS is: host, port and path ("/EWS/Exchange.asmx").
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub host: String,
    pub port: u16,
    pub path: String,
}

/// "ab:CD …" → "abcd…".
pub fn normalize_pin(pin: &str) -> String {
    pin.chars().filter(|c| c.is_ascii_hexdigit()).map(|c| c.to_ascii_lowercase()).collect()
}

const REFUSED: &str = "Sign-in failed: check the user name (DOMAIN\\user or user@domain) and password, then sign in again in Mailbox. \
                       The app does not retry a refused password (that could lock the account).";
const WINDOWS_REFUSED: &str = "The server did not accept your Windows sign-in. Sign in with a user name and password in Mailbox instead.";
/// The request to the server's own `SENDING_REQUEST` notification.
const STATUS_SENDING_REQUEST: u32 = 0x10;
const MAX_ANSWER: usize = 128 * 1024 * 1024;
/// ERROR_WINHTTP_RESEND_REQUEST.
const RESEND_REQUEST: u32 = 12032;

struct Handle(*mut c_void);
// WinHTTP session and connection handles may be used from any thread.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

/// What the status callback watches for one request; its address is the request's context value.
struct Watch {
    host: String,
    /// Accept only this certificate (pinned mode).
    pin: Option<String>,
    /// Capture the certificate and stop: nothing is sent (to show an untrusted certificate's details).
    probe: bool,
    /// The certificate that was refused (or captured by a probe).
    cert: Mutex<Option<CertInfo>>,
    /// WINHTTP_CALLBACK_STATUS_FLAG_* of a failed certificate check.
    failure: AtomicU32,
    /// The callback closed the request handle.
    closed: AtomicBool,
}

impl Watch {
    fn new(host: &str, pin: Option<String>, probe: bool) -> Self {
        Watch { host: host.into(), pin, probe, cert: Mutex::new(None), failure: AtomicU32::new(0), closed: AtomicBool::new(false) }
    }

    fn take_cert(&self) -> Option<CertInfo> {
        self.cert.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    /// Why a pinned connection refused the server's certificate.
    fn mismatch(&self) -> String {
        if self.pin.as_deref().is_some_and(|p| !p.is_empty()) {
            "it is not the certificate you trusted: it has changed".into()
        } else {
            "you have not trusted a certificate for this server yet".into()
        }
    }
}

unsafe extern "system" fn on_status(h: *mut c_void, ctx: usize, status: u32, info: *mut c_void, len: u32) {
    if ctx == 0 {
        return;
    }
    let w = unsafe { &*(ctx as *const Watch) };
    if status == WINHTTP_CALLBACK_STATUS_SECURE_FAILURE && !info.is_null() && len >= 4 {
        w.failure.store(unsafe { *(info as *const u32) }, Ordering::SeqCst);
    }
    if status != STATUS_SENDING_REQUEST || (w.pin.is_none() && !w.probe) {
        return;
    }
    let cert = unsafe { server_cert(h, &w.host) };
    let accepted = !w.probe && matches!((&w.pin, &cert), (Some(p), Some(c)) if *p == c.sha256);
    if !accepted {
        *w.cert.lock().unwrap_or_else(|e| e.into_inner()) = Some(cert.unwrap_or_else(|| CertInfo { host: w.host.clone(), ..Default::default() }));
        w.closed.store(true, Ordering::SeqCst);
        unsafe {
            let _ = WinHttpCloseHandle(h); // cancels the request before anything is sent
        }
    }
}

/// A request handle, closed on drop unless the status callback already closed it.
struct Request<'a> {
    h: *mut c_void,
    watch: &'a Watch,
}

impl Drop for Request<'_> {
    fn drop(&mut self) {
        if !self.h.is_null() && !self.watch.closed.load(Ordering::SeqCst) {
            unsafe {
                let _ = WinHttpCloseHandle(self.h);
            }
        }
    }
}

fn wide(s: &str) -> HSTRING {
    HSTRING::from(s)
}

fn set_u32(h: *mut c_void, option: u32, value: u32) -> windows::core::Result<()> {
    unsafe { WinHttpSetOption(Some(h as *const c_void), option, Some(&value.to_le_bytes())) }
}

fn win32_code(e: &windows::core::Error) -> u32 {
    (e.code().0 as u32) & 0xFFFF
}

fn filetime_date(ft: FILETIME) -> String {
    let ticks = ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64;
    let secs = (ticks / 10_000_000) as i64 - 11_644_473_600;
    chrono::DateTime::from_timestamp(secs, 0).map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string()).unwrap_or_default()
}

unsafe fn cert_name(ctx: *const CERT_CONTEXT, flags: u32) -> String {
    unsafe {
        let n = CertGetNameStringW(ctx, CERT_NAME_SIMPLE_DISPLAY_TYPE, flags, None, None);
        if n <= 1 {
            return String::new();
        }
        let mut buf = vec![0u16; n as usize];
        let got = CertGetNameStringW(ctx, CERT_NAME_SIMPLE_DISPLAY_TYPE, flags, None, Some(&mut buf));
        String::from_utf16_lossy(&buf[..(got as usize).saturating_sub(1)])
    }
}

/// Lowercase hex SHA-256 of a certificate's DER bytes.
pub fn cert_sha256(der: &[u8]) -> String {
    let mut hash = [0u8; 32];
    let mut len = hash.len() as u32;
    match unsafe { CryptHashCertificate2(w!("SHA256"), 0, None, Some(der), Some(hash.as_mut_ptr()), &mut len) } {
        Ok(()) => hash[..len as usize].iter().map(|b| format!("{b:02x}")).collect(),
        Err(_) => String::new(),
    }
}

/// The certificate of the connection a request handle is on.
unsafe fn server_cert(h: *mut c_void, host: &str) -> Option<CertInfo> {
    unsafe {
        let mut ctx: *const CERT_CONTEXT = std::ptr::null();
        let mut len = std::mem::size_of::<*const CERT_CONTEXT>() as u32;
        WinHttpQueryOption(h, WINHTTP_OPTION_SERVER_CERT_CONTEXT, Some(&mut ctx as *mut _ as *mut c_void), &mut len).ok()?;
        if ctx.is_null() {
            return None;
        }
        let c = &*ctx;
        let der = std::slice::from_raw_parts(c.pbCertEncoded, c.cbCertEncoded as usize);
        let (not_before, not_after) =
            if c.pCertInfo.is_null() { Default::default() } else { (filetime_date((*c.pCertInfo).NotBefore), filetime_date((*c.pCertInfo).NotAfter)) };
        let info = CertInfo {
            host: host.into(),
            subject: cert_name(ctx, 0),
            issuer: cert_name(ctx, CERT_NAME_ISSUER_FLAG),
            not_before,
            not_after,
            sha256: cert_sha256(der),
            problem: String::new(),
        };
        let _ = CertFreeCertificateContext(Some(ctx));
        Some(info)
    }
}

/// Why Windows refused a certificate, in words; None when it can't be fixed by trusting it (revoked, broken).
fn problem_of(flags: u32) -> Option<String> {
    if flags & (WINHTTP_CALLBACK_STATUS_FLAG_CERT_REVOKED | WINHTTP_CALLBACK_STATUS_FLAG_INVALID_CERT | WINHTTP_CALLBACK_STATUS_FLAG_SECURITY_CHANNEL_ERROR) != 0 {
        return None;
    }
    let mut out = Vec::new();
    if flags & WINHTTP_CALLBACK_STATUS_FLAG_INVALID_CA != 0 || flags & WINHTTP_CALLBACK_STATUS_FLAG_CERT_REV_FAILED != 0 {
        out.push("it is issued by an authority Windows doesn't trust");
    }
    if flags & WINHTTP_CALLBACK_STATUS_FLAG_CERT_CN_INVALID != 0 {
        out.push("it is for another server name");
    }
    if flags & WINHTTP_CALLBACK_STATUS_FLAG_CERT_DATE_INVALID != 0 {
        out.push("it has expired or is not valid yet");
    }
    if flags & WINHTTP_CALLBACK_STATUS_FLAG_CERT_WRONG_USAGE != 0 {
        out.push("it is not meant for a web server");
    }
    Some(if out.is_empty() { "Windows doesn't trust it".to_string() } else { out.join("; ") })
}

/// The sign-in scheme to answer a 401 with, from the server's offer. Basic only over HTTPS.
fn pick_scheme(supported: u32, secure: bool, windows: bool) -> Option<u32> {
    let (neg, ntlm, basic) = (WINHTTP_AUTH_SCHEME_NEGOTIATE.0, WINHTTP_AUTH_SCHEME_NTLM.0, WINHTTP_AUTH_SCHEME_BASIC.0);
    [neg, ntlm].into_iter().find(|s| supported & s != 0)
        .or_else(|| (!windows && secure && supported & basic != 0).then_some(basic))
}

pub struct WinHttp {
    // Fields drop in order: the connection before the session.
    connect: Handle,
    _session: Handle,
    target: Target,
    security: Security,
    auth: Auth,
    /// The scheme that worked (0 = not known yet).
    scheme: AtomicU32,
    /// The server refused the sign-in: no further request is made.
    refused: AtomicBool,
    /// Called once when the server refuses the password (the app forgets a saved one, so no later start tries it).
    on_refused: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl WinHttp {
    pub fn new(target: Target, security: Security, auth: Auth) -> Result<Self, EwsErr> {
        Self::with_proxy(target, security, auth, true)
    }

    /// `system_proxy` false: no proxy at all (the tests' local servers).
    pub fn with_proxy(target: Target, security: Security, auth: Auth, system_proxy: bool) -> Result<Self, EwsErr> {
        let access = if system_proxy { WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY } else { WINHTTP_ACCESS_TYPE_NO_PROXY };
        let session = Handle(unsafe { WinHttpOpen(w!("InboxChat"), access, PCWSTR::null(), PCWSTR::null(), 0) });
        if session.0.is_null() {
            return Err(EwsErr::Server(format!("Windows could not start an HTTP session ({}).", windows::core::Error::from_thread())));
        }
        unsafe {
            let _ = WinHttpSetTimeouts(session.0, 15_000, 15_000, 60_000, 120_000);
        }
        let connect = Handle(unsafe { WinHttpConnect(session.0, &wide(&target.host), target.port, 0) });
        if connect.0.is_null() {
            return Err(EwsErr::Server(format!("Invalid server name '{}'.", target.host)));
        }
        let security = match security {
            Security::Pinned(p) => Security::Pinned(normalize_pin(&p)),
            s => s,
        };
        Ok(WinHttp { connect, _session: session, target, security, auth, scheme: AtomicU32::new(0), refused: AtomicBool::new(false),
                     on_refused: Mutex::new(None) })
    }

    /// What to do once if the server refuses the password.
    pub fn on_refused(self, f: impl FnOnce() + Send + 'static) -> Self {
        *self.on_refused.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(f));
        self
    }

    fn secure(&self) -> bool {
        !matches!(self.security, Security::Plain)
    }

    fn windows_auth(&self) -> bool {
        matches!(self.auth, Auth::Windows)
    }

    fn open<'a>(&self, verb: PCWSTR, watch: &'a Watch, ignore_cert_errors: bool) -> Result<Request<'a>, EwsErr> {
        let flags = if self.secure() { WINHTTP_FLAG_SECURE } else { WINHTTP_OPEN_REQUEST_FLAGS(0) };
        let h = unsafe { WinHttpOpenRequest(self.connect.0, verb, &wide(&self.target.path), PCWSTR::null(), PCWSTR::null(), std::ptr::null(), flags) };
        if h.is_null() {
            return Err(EwsErr::Server(format!("Windows could not create the request ({}).", windows::core::Error::from_thread())));
        }
        let req = Request { h, watch };
        let setup = || -> windows::core::Result<()> {
            set_u32(h, WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_DISABLE_REDIRECTS)?;
            let policy = if self.windows_auth() && !watch.probe { WINHTTP_AUTOLOGON_SECURITY_LEVEL_LOW } else { WINHTTP_AUTOLOGON_SECURITY_LEVEL_HIGH };
            set_u32(h, WINHTTP_OPTION_AUTOLOGON_POLICY, policy)?;
            if ignore_cert_errors {
                set_u32(h, WINHTTP_OPTION_SECURITY_FLAGS, SECURITY_FLAG_IGNORE_UNKNOWN_CA | SECURITY_FLAG_IGNORE_CERT_DATE_INVALID
                    | SECURITY_FLAG_IGNORE_CERT_CN_INVALID | SECURITY_FLAG_IGNORE_CERT_WRONG_USAGE)?;
            }
            Ok(())
        };
        setup().map_err(|e| EwsErr::Server(format!("Windows could not set up the request ({e}).")))?;
        if self.secure() {
            let prev = unsafe { WinHttpSetStatusCallback(h, Some(on_status), STATUS_SENDING_REQUEST | WINHTTP_CALLBACK_FLAG_SECURE_FAILURE, 0) };
            // WINHTTP_INVALID_STATUS_CALLBACK = -1: without the callback a pinned certificate can't be checked.
            if prev.map(|f| f as usize) == Some(usize::MAX) && (watch.pin.is_some() || watch.probe) {
                return Err(EwsErr::Server("Windows could not watch the connection's certificate.".into()));
            }
        }
        Ok(req)
    }

    /// The details of the server's certificate without sending anything: the request is closed as soon as the
    /// TLS handshake is done.
    fn probe(&self) -> Option<CertInfo> {
        let watch = Watch::new(&self.target.host, None, true);
        let req = self.open(w!("GET"), &watch, true).ok()?;
        let _ = unsafe { WinHttpSendRequest(req.h, None, None, 0, 0, &watch as *const Watch as usize) };
        drop(req);
        watch.take_cert()
    }

    fn connection_error(&self, e: &windows::core::Error, watch: &Watch) -> EwsErr {
        if let Some(mut cert) = watch.take_cert() {
            cert.problem = watch.mismatch();
            return EwsErr::Certificate(Box::new(cert));
        }
        let (host, port) = (&self.target.host, self.target.port);
        let net = "and that this PC is on the work network (or VPN)";
        match win32_code(e) {
            ERROR_WINHTTP_SECURE_FAILURE => {
                let problem = problem_of(watch.failure.load(Ordering::SeqCst));
                match (problem, self.probe()) {
                    (Some(p), Some(mut cert)) => {
                        cert.problem = p;
                        EwsErr::Certificate(Box::new(cert))
                    }
                    _ => EwsErr::Server(format!("The secure connection to {host} failed: its certificate was refused (revoked or invalid).")),
                }
            }
            ERROR_WINHTTP_NAME_NOT_RESOLVED => EwsErr::Server(format!("The server name '{host}' was not found. Check it, {net}.")),
            ERROR_WINHTTP_CANNOT_CONNECT => EwsErr::Server(format!("Could not connect to {host}:{port}. Check the server name and port, {net}.")),
            ERROR_WINHTTP_TIMEOUT => EwsErr::Server(format!("{host} did not answer in time. Check {net}.")),
            12030 => EwsErr::Server(format!("The connection to {host} was closed by the server.")),
            12152 => EwsErr::Server(format!("{host} sent an answer that is not HTTP. Check the port and the security type.")),
            code => EwsErr::Server(format!("The connection to {host} failed (WinHTTP error {code}: {}).", e.message())),
        }
    }

    /// Send the request (headers, then the body once the certificate is accepted) and wait for the answer.
    /// WinHTTP asks for a resend (ERROR_WINHTTP_RESEND_REQUEST) between the steps of an NTLM / Negotiate
    /// sign-in, before the server has processed the request: that is part of the handshake, not a retry.
    fn send(&self, req: &Request, body: &[u8], watch: &Watch) -> Result<(), EwsErr> {
        let mut resends = 0;
        loop {
            match self.send_once(req, body, watch)? {
                None => return Ok(()),
                Some(e) if win32_code(&e) == RESEND_REQUEST && resends < 3 && !watch.closed.load(Ordering::SeqCst) => resends += 1,
                Some(e) => return Err(self.connection_error(&e, watch)),
            }
        }
    }

    /// One send: `Err` for a refused certificate, `Ok(Some(error))` for a WinHTTP failure.
    fn send_once(&self, req: &Request, body: &[u8], watch: &Watch) -> Result<Option<windows::core::Error>, EwsErr> {
        let headers: Vec<u16> = "Content-Type: text/xml; charset=utf-8
".encode_utf16().collect();
        let ctx = watch as *const Watch as usize;
        if let Err(e) = unsafe { WinHttpSendRequest(req.h, Some(&headers), None, 0, body.len() as u32, ctx) } {
            return Ok(Some(e));
        }
        if let Some(pin) = &watch.pin {
            // Again, before any byte of the body: the certificate of the connection this request is on.
            let cert = unsafe { server_cert(req.h, &self.target.host) };
            if cert.as_ref().map(|c| &c.sha256) != Some(pin) {
                let mut c = cert.unwrap_or_else(|| CertInfo { host: self.target.host.clone(), ..Default::default() });
                c.problem = watch.mismatch();
                return Err(EwsErr::Certificate(Box::new(c)));
            }
        }
        let mut done = 0usize;
        while done < body.len() {
            let mut written = 0u32;
            let rest = &body[done..];
            if let Err(e) = unsafe { WinHttpWriteData(req.h, Some(rest.as_ptr() as *const c_void), rest.len() as u32, &mut written) } {
                return Ok(Some(e));
            }
            if written == 0 {
                return Err(EwsErr::Server("The connection stopped while sending the request.".into()));
            }
            done += written as usize;
        }
        Ok(unsafe { WinHttpReceiveResponse(req.h, std::ptr::null_mut()) }.err())
    }

    fn status(req: &Request) -> u32 {
        let (mut status, mut len) = (0u32, 4u32);
        let _ = unsafe {
            WinHttpQueryHeaders(req.h, WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER, PCWSTR::null(),
                                Some(&mut status as *mut u32 as *mut c_void), &mut len, std::ptr::null_mut())
        };
        status
    }

    fn read_all(&self, req: &Request, watch: &Watch) -> Result<String, EwsErr> {
        let mut out = Vec::new();
        loop {
            let mut avail = 0u32;
            unsafe { WinHttpQueryDataAvailable(req.h, &mut avail) }.map_err(|e| self.connection_error(&e, watch))?;
            if avail == 0 {
                break;
            }
            let mut buf = vec![0u8; avail as usize];
            let mut read = 0u32;
            unsafe { WinHttpReadData(req.h, buf.as_mut_ptr() as *mut c_void, avail, &mut read) }.map_err(|e| self.connection_error(&e, watch))?;
            if read == 0 {
                break;
            }
            out.extend_from_slice(&buf[..read as usize]);
            if out.len() > MAX_ANSWER {
                return Err(EwsErr::Server("The server's answer is too large.".into()));
            }
        }
        Ok(String::from_utf8_lossy(&out).into_owned())
    }

    fn set_credentials(&self, req: &Request, scheme: u32) -> Result<(), EwsErr> {
        let Auth::Password { user, password } = &self.auth else { return Ok(()) };
        unsafe {
            WinHttpSetCredentials(req.h, WINHTTP_AUTH_TARGET_SERVER, scheme, &wide(user), &wide(password), std::ptr::null_mut())
        }.map_err(|e| EwsErr::Server(format!("Windows could not use the sign-in details ({e}).")))
    }

    fn refuse(&self, message: &str) -> EwsErr {
        self.refused.store(true, Ordering::SeqCst);
        self.scheme.store(0, Ordering::SeqCst);
        if !self.windows_auth() {
            if let Some(f) = self.on_refused.lock().unwrap_or_else(|e| e.into_inner()).take() {
                f();
            }
        }
        EwsErr::Auth(message.into())
    }

    fn exchange(&self, envelope: &str) -> Result<String, EwsErr> {
        if self.refused.load(Ordering::SeqCst) {
            return Err(EwsErr::Auth(if self.windows_auth() { WINDOWS_REFUSED } else { REFUSED }.into()));
        }
        let pin = match &self.security {
            Security::Pinned(p) => Some(p.clone()),
            _ => None,
        };
        let watch = Watch::new(&self.target.host, pin, false);
        let req = self.open(w!("POST"), &watch, matches!(self.security, Security::Pinned(_)))?;
        let mut credentials_sent = false;
        let known = self.scheme.load(Ordering::SeqCst);
        if known != 0 {
            self.set_credentials(&req, known)?;
            credentials_sent = !self.windows_auth();
        }
        let status = loop {
            self.send(&req, envelope.as_bytes(), &watch)?;
            let status = Self::status(&req);
            if status != 401 {
                break status;
            }
            if self.windows_auth() {
                return Err(self.refuse(WINDOWS_REFUSED));
            }
            if credentials_sent {
                return Err(self.refuse(REFUSED));
            }
            let (mut supported, mut first, mut target) = (0u32, 0u32, 0u32);
            let _ = unsafe { WinHttpQueryAuthSchemes(req.h, &mut supported, &mut first, &mut target) };
            let Some(scheme) = pick_scheme(supported, self.secure(), false) else {
                return Err(EwsErr::Auth(if supported & WINHTTP_AUTH_SCHEME_BASIC.0 != 0 && !self.secure() {
                    "The server asks for the password in plain text (Basic) over an unencrypted connection. Use HTTPS.".into()
                } else {
                    "The server asks for a sign-in method this app does not support.".into()
                }));
            };
            // Drain the 401's body so the connection can be reused for the sign-in.
            let _ = self.read_all(&req, &watch);
            self.set_credentials(&req, scheme)?;
            self.scheme.store(scheme, Ordering::SeqCst);
            credentials_sent = true;
        };
        let text = self.read_all(&req, &watch)?;
        match status {
            200 => Ok(text),
            500 if text.contains("Envelope") => Ok(text), // a SOAP fault
            403 => Err(EwsErr::Server("The server refused access (HTTP 403). EWS may be turned off for this account.".into())),
            404 => Err(EwsErr::Server("Exchange Web Services were not found at this address (HTTP 404). Check the server name.".into())),
            407 => Err(EwsErr::Server("The proxy server asks for a sign-in (HTTP 407).".into())),
            300..=399 => Err(EwsErr::Server(format!(
                "The server redirected the request (HTTP {status}). Check the server name: the app needs the Exchange server itself."))),
            503 => Err(EwsErr::Server("The server is unavailable (HTTP 503). Try again later.".into())),
            0 => Err(EwsErr::Server("The server sent no answer.".into())),
            s => Err(EwsErr::Server(format!("The server answered HTTP {s}."))),
        }
    }
}

impl Transport for WinHttp {
    fn post(&self, envelope: &str) -> Result<String, EwsErr> {
        guard_request(envelope)?; // right before the bytes are written
        self.exchange(envelope)
    }
}

#[cfg(test)]
mod tests {
    use super::super::soap::envelope;
    use super::*;
    use std::sync::Arc;

    const OK: &str = "<s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\"><s:Body><m:GetFolderResponse \
        xmlns:m=\"http://schemas.microsoft.com/exchange/services/2006/messages\"><m:ResponseMessages><m:GetFolderResponseMessage \
        ResponseClass=\"Success\"><m:ResponseCode>NoError</m:ResponseCode></m:GetFolderResponseMessage></m:ResponseMessages>\
        </m:GetFolderResponse></s:Body></s:Envelope>";

    /// A local HTTP server answering every request with `answer(n, authorization)`; returns the request log.
    fn server(answer: impl Fn(usize, Option<String>) -> (u16, Vec<(&'static str, &'static str)>, String) + Send + 'static)
              -> (u16, Arc<Mutex<Vec<(String, Option<String>, String)>>>) {
        let srv = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let port = srv.server_addr().to_ip().unwrap().port();
        let log: Arc<Mutex<Vec<(String, Option<String>, String)>>> = Arc::default();
        let l = log.clone();
        std::thread::spawn(move || {
            for mut rq in srv.incoming_requests() {
                let auth = rq.headers().iter().find(|h| h.field.equiv("Authorization")).map(|h| h.value.to_string());
                let mut body = String::new();
                let _ = rq.as_reader().read_to_string(&mut body);
                let n = {
                    let mut g = l.lock().unwrap();
                    g.push((rq.url().to_string(), auth.clone(), body));
                    g.len()
                };
                let (status, headers, text) = answer(n, auth);
                let mut resp = tiny_http::Response::from_string(text).with_status_code(status);
                for (k, v) in headers {
                    resp.add_header(tiny_http::Header::from_bytes(k.as_bytes(), v.as_bytes()).unwrap());
                }
                let _ = rq.respond(resp);
            }
        });
        (port, log)
    }

    fn client(port: u16, auth: Auth) -> WinHttp {
        WinHttp::with_proxy(Target { host: "127.0.0.1".into(), port, path: "/EWS/Exchange.asmx".into() }, Security::Plain, auth, false).unwrap()
    }

    fn get_folder() -> String {
        envelope("<m:GetFolder><m:FolderShape><t:BaseShape>IdOnly</t:BaseShape></m:FolderShape><m:FolderIds>\
                  <t:DistinguishedFolderId Id=\"inbox\"/></m:FolderIds></m:GetFolder>")
    }

    #[test]
    fn posts_soap_and_maps_http_errors() {
        let (port, log) = server(|n, _| match n {
            1 => (200, vec![("Content-Type", "text/xml")], OK.into()),
            2 => (500, vec![], OK.replace("GetFolderResponse ", "Fault ")),
            3 => (403, vec![], String::new()),
            4 => (302, vec![("Location", "https://login.example.com/")], String::new()),
            _ => (503, vec![], String::new()),
        });
        let c = client(port, Auth::Password { user: "EXAMPLE\\jdoe".into(), password: "pw".into() });
        assert_eq!(c.post(&get_folder()).unwrap(), OK);
        assert!(c.post(&get_folder()).unwrap().contains("Envelope"), "a SOAP fault is an answer");
        assert!(c.post(&get_folder()).unwrap_err().to_string().contains("HTTP 403"));
        let redirect = c.post(&get_folder()).unwrap_err().to_string();
        assert!(redirect.contains("redirected"), "{redirect}");
        assert!(c.post(&get_folder()).unwrap_err().to_string().contains("503"));
        let log = log.lock().unwrap();
        assert_eq!(log.len(), 5, "the redirect was not followed");
        assert_eq!(log[0].0, "/EWS/Exchange.asmx");
        assert!(log[0].2.contains("<m:GetFolder>") && log[0].1.is_none(), "no credentials until the server asks");
    }

    #[test]
    fn the_guard_runs_before_anything_is_written() {
        let (port, log) = server(|_, _| (200, vec![], OK.into()));
        let c = client(port, Auth::Windows);
        assert!(matches!(c.post(&envelope("<m:SendItem SaveItemToFolder=\"true\"><m:ItemIds/></m:SendItem>")), Err(EwsErr::Refused(_))));
        assert!(log.lock().unwrap().is_empty());
    }

    #[test]
    fn basic_is_never_sent_over_plain_http_and_a_refused_sign_in_is_not_retried() {
        use std::sync::atomic::AtomicUsize;
        let refusals = Arc::new(AtomicUsize::new(0));
        let count = || {
            let r = refusals.clone();
            move || {
                r.fetch_add(1, Ordering::SeqCst);
            }
        };
        let (port, log) = server(|_, _| (401, vec![("WWW-Authenticate", "Basic realm=\"mail.example.com\"")], String::new()));
        let c = client(port, Auth::Password { user: "jdoe".into(), password: "secret".into() }).on_refused(count());
        let e = c.post(&get_folder()).unwrap_err().to_string();
        assert!(e.contains("Basic") && e.contains("HTTPS"), "{e}");
        assert!(log.lock().unwrap().iter().all(|r| r.1.is_none()), "the password never went out");
        assert_eq!(refusals.load(Ordering::SeqCst), 0, "an unusable sign-in method is not a refused password");

        // A server that refuses every sign-in: at most one try with the password, then nothing more.
        let (port, log) = server(|_, _| (401, vec![("WWW-Authenticate", "NTLM")], String::new()));
        let c = client(port, Auth::Password { user: "EXAMPLE\\jdoe".into(), password: "wrong".into() }).on_refused(count());
        let first = c.post(&get_folder());
        assert!(matches!(first, Err(EwsErr::Auth(_))), "{first:?} {:?}", log.lock().unwrap());
        let n = log.lock().unwrap().len();
        assert!(log.lock().unwrap().iter().any(|r| r.1.as_deref().is_some_and(|a| a.starts_with("NTLM "))), "NTLM was tried");
        let again = c.post(&get_folder()).unwrap_err().to_string();
        assert!(again.contains("does not retry"), "{again}");
        assert_eq!(log.lock().unwrap().len(), n, "no new request after a refused sign-in");
        assert_eq!(refusals.load(Ordering::SeqCst), 1, "told once that the password was refused (the app forgets a saved one)");
    }

    #[test]
    fn schemes_and_pins() {
        let (neg, ntlm, basic) = (WINHTTP_AUTH_SCHEME_NEGOTIATE.0, WINHTTP_AUTH_SCHEME_NTLM.0, WINHTTP_AUTH_SCHEME_BASIC.0);
        assert_eq!(pick_scheme(neg | ntlm | basic, true, false), Some(neg));
        assert_eq!(pick_scheme(ntlm | basic, true, false), Some(ntlm));
        assert_eq!(pick_scheme(basic, true, false), Some(basic));
        assert_eq!(pick_scheme(basic, false, false), None, "no Basic over HTTP");
        assert_eq!(pick_scheme(basic, true, true), None, "Windows sign-in never uses Basic");
        assert_eq!(normalize_pin("AB:cd 01"), "abcd01");
        assert_eq!(cert_sha256(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(problem_of(WINHTTP_CALLBACK_STATUS_FLAG_INVALID_CA).unwrap(), "it is issued by an authority Windows doesn't trust");
        assert!(problem_of(WINHTTP_CALLBACK_STATUS_FLAG_CERT_REVOKED).is_none(), "a revoked certificate can't be trusted");
        assert!(format!("{:?}", Auth::Password { user: "u".into(), password: "secret".into() }).contains("***"));
    }

    /// Certificate handling against public test servers: `cargo test --lib ews::http -- --ignored` (network).
    /// Sends only an empty GetFolder envelope.
    #[test]
    #[ignore]
    fn untrusted_and_pinned_certificates_on_the_network() {
        let target = || Target { host: "self-signed.badssl.com".into(), port: 443, path: "/".into() };
        let tls = WinHttp::new(target(), Security::Tls, Auth::Windows).unwrap();
        let cert = match tls.post(&get_folder()) {
            Err(EwsErr::Certificate(c)) => *c,
            other => panic!("{other:?}"),
        };
        assert_eq!(cert.sha256.len(), 64);
        assert!(cert.problem.contains("authority"), "{}", cert.problem);
        assert!(cert.subject.contains("badssl"), "{}", cert.subject);
        println!("{cert:?}");

        let wrong = WinHttp::new(target(), Security::Pinned("00".repeat(32)), Auth::Windows).unwrap();
        match wrong.post(&get_folder()) {
            Err(EwsErr::Certificate(c)) => assert!(c.problem.contains("changed") && c.sha256 == cert.sha256),
            other => panic!("{other:?}"),
        }
        let pinned = WinHttp::new(target(), Security::Pinned(cert.sha256.clone()), Auth::Windows).unwrap();
        match pinned.post(&get_folder()) {
            Err(EwsErr::Server(m)) => assert!(m.contains("HTTP"), "the request went through to the web server: {m}"),
            Ok(_) => {}
            other => panic!("{other:?}"),
        }
        let trusted = WinHttp::new(Target { host: "badssl.com".into(), port: 443, path: "/".into() }, Security::Tls, Auth::Windows).unwrap();
        assert!(!matches!(trusted.post(&get_folder()), Err(EwsErr::Certificate(_))));
    }
}
