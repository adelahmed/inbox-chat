//! Small Windows helpers for the UI: the installed fonts (Profile → Writing style), the privacy switches
//! that decide whether the app may use the microphone (Microphone check), and the Settings pages to fix them.

use serde::Serialize;

/// Font families installed on this PC, as Word and Outlook name them ("Arial Black", "Sakkal Majalla"),
/// sorted A→Z without regard to case. Vertical (`@…`) variants are left out.
pub fn system_fonts() -> Vec<String> {
    let mut names = font_names();
    names.retain(|n| !n.is_empty() && !n.starts_with('@'));
    sort_fonts(&mut names);
    names
}

fn sort_fonts(names: &mut Vec<String>) {
    names.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()).then(a.cmp(b)));
    names.dedup();
}

#[cfg(windows)]
fn font_names() -> Vec<String> {
    use windows::Win32::Foundation::LPARAM;
    use windows::Win32::Graphics::Gdi::{EnumFontFamiliesExW, GetDC, ReleaseDC, DEFAULT_CHARSET, LOGFONTW, TEXTMETRICW};

    unsafe extern "system" fn each(lf: *const LOGFONTW, _: *const TEXTMETRICW, _: u32, out: LPARAM) -> i32 {
        let names = unsafe { &mut *(out.0 as *mut Vec<String>) };
        let face = unsafe { &(*lf).lfFaceName };
        let len = face.iter().position(|&c| c == 0).unwrap_or(face.len());
        let name = String::from_utf16_lossy(&face[..len]);
        if !names.contains(&name) {
            names.push(name);
        }
        1 // continue
    }

    let mut names: Vec<String> = Vec::new();
    unsafe {
        let dc = GetDC(None);
        // One entry per family and character set: an empty face name with DEFAULT_CHARSET lists every family.
        let lf = LOGFONTW { lfCharSet: DEFAULT_CHARSET, ..Default::default() };
        EnumFontFamiliesExW(dc, &lf, Some(each), LPARAM(&mut names as *mut Vec<String> as isize), 0);
        ReleaseDC(None, dc);
    }
    names
}

#[cfg(not(windows))]
fn font_names() -> Vec<String> {
    ["Arial", "Calibri", "Times New Roman"].map(String::from).to_vec()
}

/// One privacy switch: on, off, or not set (Windows then uses its default, which is on).
#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Switch {
    On,
    Off,
    Unset,
}

/// The Windows settings that let a desktop app such as this one use the microphone. Teams and other apps from
/// the Microsoft Store are not "desktop apps" here, which is why they can still work when this app can't.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct MicPrivacy {
    /// Settings → Privacy & security → Microphone → "Microphone access" (for everyone on this PC; admins only).
    pub device: Switch,
    /// The same page's switch for this Windows user.
    pub user: Switch,
    /// "Let desktop apps access your microphone" (this app is a desktop app).
    pub desktop_apps: Switch,
    /// Group Policy "Let Windows apps access the microphone": "allow", "deny" or "" (not set; the user decides).
    pub policy: String,
    /// What blocks the microphone, in the order to fix it: "policy", "device", "user", "desktop_apps".
    pub blocked_by: Vec<&'static str>,
}

impl MicPrivacy {
    fn from_values(device: Option<String>, user: Option<String>, desktop_apps: Option<String>, policy: Option<u32>) -> Self {
        let switch = |v: Option<String>| match v.as_deref().map(str::trim) {
            Some(s) if s.eq_ignore_ascii_case("deny") => Switch::Off,
            Some(s) if s.eq_ignore_ascii_case("allow") => Switch::On,
            _ => Switch::Unset,
        };
        let (device, user, desktop_apps) = (switch(device), switch(user), switch(desktop_apps));
        let policy = match policy { Some(1) => "allow", Some(2) => "deny", _ => "" }.to_string();
        let mut blocked_by = Vec::new();
        if policy == "deny" { blocked_by.push("policy"); }
        if device == Switch::Off { blocked_by.push("device"); }
        if user == Switch::Off { blocked_by.push("user"); }
        if desktop_apps == Switch::Off { blocked_by.push("desktop_apps"); }
        MicPrivacy { device, user, desktop_apps, policy, blocked_by }
    }
}

const CONSENT: &str = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone";

/// Read the microphone privacy switches (registry, read-only).
pub fn mic_privacy() -> MicPrivacy {
    MicPrivacy::from_values(
        reg_string(Hive::Machine, CONSENT, "Value"),
        reg_string(Hive::User, CONSENT, "Value"),
        reg_string(Hive::User, &format!(r"{CONSENT}\NonPackaged"), "Value"),
        reg_dword(Hive::Machine, r"SOFTWARE\Policies\Microsoft\Windows\AppPrivacy", "LetAppsAccessMicrophone"),
    )
}

#[derive(Clone, Copy)]
enum Hive {
    User,
    Machine,
}

#[cfg(windows)]
fn reg_raw(hive: Hive, key: &str, value: &str, flags: windows::Win32::System::Registry::REG_ROUTINE_FLAGS) -> Option<Vec<u8>> {
    use windows::core::HSTRING;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    let root = match hive { Hive::User => HKEY_CURRENT_USER, Hive::Machine => HKEY_LOCAL_MACHINE };
    let (k, v) = (HSTRING::from(key), HSTRING::from(value));
    let mut buf = vec![0u8; 512];
    let mut size = buf.len() as u32;
    let r = unsafe { RegGetValueW(root, &k, &v, flags, None, Some(buf.as_mut_ptr().cast()), Some(&mut size)) };
    if r.is_err() {
        return None;
    }
    buf.truncate(size as usize);
    Some(buf)
}

#[cfg(windows)]
fn reg_string(hive: Hive, key: &str, value: &str) -> Option<String> {
    let b = reg_raw(hive, key, value, windows::Win32::System::Registry::RRF_RT_REG_SZ)?;
    let w: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
    Some(String::from_utf16_lossy(&w))
}

#[cfg(windows)]
fn reg_dword(hive: Hive, key: &str, value: &str) -> Option<u32> {
    let b = reg_raw(hive, key, value, windows::Win32::System::Registry::RRF_RT_REG_DWORD)?;
    (b.len() >= 4).then(|| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

#[cfg(not(windows))]
fn reg_string(_: Hive, _: &str, _: &str) -> Option<String> {
    None
}

#[cfg(not(windows))]
fn reg_dword(_: Hive, _: &str, _: &str) -> Option<u32> {
    None
}

/// The Windows Settings pages the app may open (nothing else can be passed to the shell this way).
pub fn settings_page(name: &str) -> Option<&'static str> {
    match name {
        "microphone" => Some("ms-settings:privacy-microphone"),
        "sound" => Some("ms-settings:sound"),
        "sound-devices" => Some("ms-settings:sound-devices"),
        _ => None,
    }
}

/// Open a file, a web address or an `ms-settings:` page with its Windows app (ShellExecute "open").
#[cfg(windows)]
pub fn shell_open(target: &str) -> Result<(), String> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let r = ShellExecuteW(None, &HSTRING::from("open"), &HSTRING::from(target), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
        if r.0 as isize <= 32 {
            return Err(format!("Windows could not open it (no app is registered for this file type?) [code {}]", r.0 as isize));
        }
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn shell_open(_target: &str) -> Result<(), String> {
    Err("Opening files is only supported on Windows.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fonts_are_sorted_without_vertical_variants() {
        let mut v = ["calibri", "Arial", "Sakkal Majalla", "arial black", "Arial"].map(String::from).to_vec();
        sort_fonts(&mut v);
        assert_eq!(v, ["Arial", "arial black", "calibri", "Sakkal Majalla"]);
        let real = system_fonts();
        assert!(!real.is_empty() && real.iter().all(|f| !f.starts_with('@')), "this PC's fonts");
        assert!(real.windows(2).all(|w| w[0].to_lowercase() <= w[1].to_lowercase()), "A→Z");
    }

    #[test]
    fn microphone_privacy_switches() {
        let s = |v: &str| Some(v.to_string());
        let ok = MicPrivacy::from_values(s("Allow"), s("Allow"), s("Allow"), None);
        assert!(ok.blocked_by.is_empty() && ok.policy.is_empty());
        let desk = MicPrivacy::from_values(s("Allow"), s("Allow"), s("Deny"), None);
        assert_eq!(desk.blocked_by, ["desktop_apps"], "the usual corporate case: Store apps (Teams) work, desktop apps don't");
        assert_eq!(desk.desktop_apps, Switch::Off);
        let all = MicPrivacy::from_values(s("Deny"), None, s("Deny"), Some(2));
        assert_eq!(all.blocked_by, ["policy", "device", "desktop_apps"]);
        assert_eq!(all.user, Switch::Unset, "missing value = Windows default");
        assert_eq!(MicPrivacy::from_values(None, None, None, Some(1)).policy, "allow");
        let _ = mic_privacy(); // reads this PC's registry without failing
        assert_eq!(settings_page("microphone"), Some("ms-settings:privacy-microphone"));
        assert_eq!(settings_page("ms-settings:anything"), None, "only known pages");
    }
}
