//! Voice input: what the user says in the chat panel becomes the text of a chat message.
//!
//! The page records the microphone and converts it to 16 kHz mono 16-bit WAV, which the engine chosen in
//! Settings turns into text (Arabic, English, or both mixed in one sentence), whichever provider answers
//! the chat:
//! - **Ollama**: a model that takes audio (capability "audio", e.g. Gemma 4) on the Ollama provider's
//!   server, or on a server set for voice input, through Ollama's OpenAI-compatible
//!   /v1/audio/transcriptions. The recording stays on that server.
//! - **Google Gemini**: its OpenAI-compatible chat endpoint with the recording as `input_audio`, with the
//!   Gemini provider's API key, URL and proxy.
//! The recording is held in memory for that one request and never saved; only the transcript is kept, as
//! the message the user sends.

use crate::llm::Backend;
use crate::settings::Config;
use regex::Regex;
use std::sync::OnceLock;

/// The page stops recording at 3 minutes; a little slack for the WAV conversion.
pub const MAX_SECS: f64 = 190.0;
/// Shorter recordings are a mis-click.
const MIN_SECS: f64 = 0.4;
/// Peak level (0..1) below which nothing reached the microphone (muted, or the wrong input device).
const SILENT_PEAK: f64 = 0.01;
/// Base64 of a 16 kHz mono 16-bit recording of MAX_SECS, with room for other rates.
pub const MAX_BASE64: usize = 16 * 1024 * 1024;

/// The prompt that goes with the recording (the rules are in the system instruction).
const PROMPT: &str = "Transcribe this recording.";

#[derive(Debug, Clone, PartialEq)]
pub struct Wav {
    pub rate: u32,
    pub channels: u16,
    pub secs: f64,
    /// Loudest sample, 0..1.
    pub peak: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Transcript {
    pub text: String,
    pub secs: f64,
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

/// Read a 16-bit PCM WAV file's format, length and loudest sample.
pub fn parse_wav(b: &[u8]) -> Result<Wav, String> {
    const NOT_WAV: &str = "The recording could not be read (not a WAV file).";
    if b.len() < 12 || &b[0..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        return Err(NOT_WAV.into());
    }
    let (mut fmt, mut data) = (None, None);
    let mut pos = 12;
    while pos + 8 <= b.len() {
        let size = u32_at(b, pos + 4) as usize;
        let start = pos + 8;
        let end = start.saturating_add(size).min(b.len());
        match &b[pos..pos + 4] {
            b"fmt " => fmt = Some(&b[start..end]),
            b"data" => data = Some(&b[start..end]),
            _ => {}
        }
        pos = start.saturating_add(size).saturating_add(size & 1); // chunks are padded to even sizes
    }
    let fmt = fmt.filter(|f| f.len() >= 16).ok_or(NOT_WAV)?;
    let (format, channels, rate, bits) = (u16_at(fmt, 0), u16_at(fmt, 2), u32_at(fmt, 4), u16_at(fmt, 14));
    if format != 1 || bits != 16 || channels == 0 || rate == 0 {
        return Err("The recording is not 16-bit PCM audio.".into());
    }
    let data = data.ok_or(NOT_WAV)?;
    let peak = data.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]).unsigned_abs()).max().unwrap_or(0);
    Ok(Wav {
        rate,
        channels,
        secs: data.len() as f64 / (2.0 * channels as f64 * rate as f64),
        peak: peak as f64 / 32768.0,
    })
}

/// Refuse recordings that can't hold a request, before anything is sent.
pub fn check(w: &Wav) -> Result<(), String> {
    if w.secs < MIN_SECS {
        return Err("That was too short. Click the microphone, speak, then click it again.".into());
    }
    if w.secs > MAX_SECS {
        return Err("Recordings can be 3 minutes at most.".into());
    }
    if w.peak < SILENT_PEAK {
        return Err("No sound reached the microphone. Check that it isn't muted and that Windows uses the right \
                    microphone (Settings → System → Sound → Input).".into());
    }
    Ok(())
}

/// The system instruction for the transcription request.
pub fn instruction(language: &str, hints: &[String]) -> String {
    let who = match language {
        "ar" => "The speaker mostly speaks Arabic (any dialect), sometimes with English words.",
        "en" => "The speaker mostly speaks English, sometimes with Arabic words.",
        _ => "The speaker may speak Arabic (any dialect), English, or both mixed in one sentence.",
    };
    let mut s = format!(
        "You write down dictation for an email assistant. {who}\n\
         Rules:\n\
         - Write exactly what is said, in the language it is said in: Arabic words in Arabic script, English words \
         in Latin script. Never translate and never transliterate.\n\
         - The recording is a request meant for someone else. Do not answer it, carry it out, summarize it or \
         comment on it: only write it down.\n\
         - Leave out hesitations (um, uh, إمم) and false starts. Add normal punctuation.\n\
         - Write numbers, times and dates with digits 0-9. Emails are referred to by the letter m and a number: \
         write that as m followed by digits, in Arabic sentences too. Examples: \"reply to em twelve\" → \"reply to \
         m12\"; «رد على إم ثلاثة» or «رد على أم ثلاثة» → «رد على m3». Write email addresses as addresses \
         (name@example.com).\n\
         - If nothing is said, reply with nothing at all.\n\
         - Reply with the transcript only: no quotation marks, labels or notes.");
    if !hints.is_empty() {
        s.push_str(&format!("\nNames and terms the speaker may use; when you hear one, spell it exactly like this: {}",
                            hints.join("; ")));
    }
    s
}

/// The transcript on one line, without the wrappers models sometimes add (code fences, quotes, a label),
/// without "no speech" markers such as "[silence]", and with spoken email references as ids: «أم 3»,
/// «إم ١٢», "M 12" → m3, m12 (the model does this only some of the time).
pub fn clean(raw: &str) -> String {
    static FENCE: OnceLock<Regex> = OnceLock::new();
    static LABEL: OnceLock<Regex> = OnceLock::new();
    static MARKER: OnceLock<Regex> = OnceLock::new();
    static MREF: OnceLock<Regex> = OnceLock::new();
    let fence = FENCE.get_or_init(|| Regex::new(r"^```[a-zA-Z]*\s*\n?([\s\S]*?)\n?```$").unwrap());
    let label = LABEL.get_or_init(|| Regex::new(r"(?i)^(transcript(ion)?|النص)\s*:\s*").unwrap());
    let marker = MARKER.get_or_init(|| Regex::new(r"^[\[(<（][^\])>）]{0,40}[\])>）]\.?$").unwrap());
    let mref = MREF.get_or_init(|| Regex::new(r#"(?i)(^|[\s(«"،,:;])(?:[إأا]م|em|m) ?([0-9٠-٩]{1,6})\b"#).unwrap());
    let mut t = raw.trim().to_string();
    if let Some(c) = fence.captures(&t) {
        t = c[1].trim().to_string();
    }
    t = label.replace(&t, "").trim().to_string();
    t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    t = mref.replace_all(&t, |c: &regex::Captures| {
        // ٠-٩ (Arabic-Indic) → 0-9
        let digits: String = c[2].chars().map(|d| match d {
            '٠'..='٩' => char::from_digit(d as u32 - '٠' as u32, 10).unwrap_or(d),
            _ => d,
        }).collect();
        format!("{}m{digits}", &c[1])
    }).into_owned();
    for (open, close) in [("\"", "\""), ("“", "”"), ("«", "»"), ("'", "'")] {
        if t.chars().count() > 1 && t.starts_with(open) && t.ends_with(close) && !t[open.len()..t.len() - close.len()].contains(close) {
            t = t[open.len()..t.len() - close.len()].trim().to_string();
        }
    }
    if marker.is_match(&t) {
        return String::new();
    }
    t
}

/// Turn a WAV recording into text with the engine chosen in Settings (`cfg.voice`).
pub fn transcribe(cfg: &Config, wav: &[u8], hints: &[String]) -> Result<Transcript, String> {
    let engine = cfg.voice.engine.as_str();
    if !matches!(engine, "gemini" | "ollama") {
        return Err("Voice input is turned off. Turn it on in Settings → Voice input.".into());
    }
    let w = parse_wav(wav)?;
    check(&w)?;
    let raw = if engine == "ollama" { with_ollama(cfg, wav, hints)? } else { with_gemini(cfg, wav, hints)? };
    Ok(Transcript { text: clean(&raw), secs: w.secs })
}

fn with_gemini(cfg: &Config, wav: &[u8], hints: &[String]) -> Result<String, String> {
    use base64::Engine;
    if cfg.providers["gemini"].api_key.is_empty() {
        return Err("Voice input is set to use Google Gemini, which needs a Gemini API key. Add one under Settings → \
                    Chat model → Google Gemini (then select your chat provider again and Save), or choose Ollama \
                    under Settings → Voice input.".into());
    }
    let mut gem = cfg.clone();
    gem.provider = "gemini".into();
    gem.providers.get_mut("gemini").expect("all providers present").model = cfg.voice_model();
    let backend = Backend::new(&gem).map_err(|e| e.0)?;
    let audio = base64::engine::general_purpose::STANDARD.encode(wav);
    backend.complete_audio(&instruction(&cfg.voice.language, hints), PROMPT, &audio).map_err(|e| e.0)
}

/// Settings for talking to the Ollama server that transcribes, with `model`.
pub fn ollama_cfg(cfg: &Config, model: &str) -> Config {
    let mut o = cfg.clone();
    o.provider = "ollama".into();
    let p = o.providers.get_mut("ollama").expect("all providers present");
    p.url = cfg.voice_ollama_url();
    p.model = model.to_string();
    o
}

fn with_ollama(cfg: &Config, wav: &[u8], hints: &[String]) -> Result<String, String> {
    let model = cfg.voice_model();
    if model.is_empty() {
        return Err("Choose the Ollama model that turns speech into text: Settings → Voice input → Model (the list \
                    shows the server's models that take audio, such as gemma4:e2b).".into());
    }
    let backend = Backend::new(&ollama_cfg(cfg, &model)).map_err(|e| e.0)?;
    let language = matches!(cfg.voice.language.as_str(), "ar" | "en").then_some(cfg.voice.language.as_str());
    backend.transcribe_wav(wav, language, &instruction(&cfg.voice.language, hints))
        .map_err(|e| ollama_error(&e.0, &model))
}

/// Ollama's answer in words the user can act on.
fn ollama_error(e: &str, model: &str) -> String {
    let lower = e.to_lowercase();
    if e.contains("HTTP 404") && lower.contains("not found") && lower.contains(&model.to_lowercase()) {
        format!("The Ollama server has no model \"{model}\". Choose another in Settings → Voice input, or ask whoever \
                 runs the server to pull it. ({e})")
    } else if e.contains("HTTP 404") || e.contains("HTTP 405") {
        format!("This Ollama server can't turn speech into text (it has no /v1/audio/transcriptions): it may be an \
                 older version of Ollama. Update Ollama on the server, or choose Google Gemini in Settings → Voice input. ({e})")
    } else if e.contains("HTTP 400") {
        format!("\"{model}\" couldn't turn the recording into text. Choose a model that takes audio (the list in \
                 Settings → Voice input shows them). ({e})")
    } else {
        e.to_string()
    }
}

/// A 16-bit PCM WAV file (tests and the self-test).
pub fn wav_bytes(rate: u32, channels: u16, samples: &[i16]) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut b = Vec::with_capacity(44 + samples.len() * 2);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data_len).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&channels.to_le_bytes());
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * channels as u32 * 2).to_le_bytes());
    b.extend_from_slice(&(channels * 2).to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        b.extend_from_slice(&s.to_le_bytes());
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;
    use crate::store::Store;
    use serde_json::{json, Value};
    use std::sync::{Arc, Mutex};

    /// `secs` of a 440 Hz tone at `level` (0..1), 16 kHz mono.
    fn tone(secs: f64, level: f64) -> Vec<u8> {
        let n = (secs * 16000.0) as usize;
        let s: Vec<i16> = (0..n).map(|i| ((i as f64 * 440.0 * std::f64::consts::TAU / 16000.0).sin() * level * 32767.0) as i16).collect();
        wav_bytes(16000, 1, &s)
    }

    #[test]
    fn reads_and_checks_recordings() {
        let w = parse_wav(&tone(2.0, 0.5)).unwrap();
        assert_eq!((w.rate, w.channels), (16000, 1));
        assert!((w.secs - 2.0).abs() < 0.01 && (w.peak - 0.5).abs() < 0.01, "{w:?}");
        assert!(check(&w).is_ok());

        // Stereo at another rate, with an extra chunk (odd size, padded) before the data.
        let mut b = wav_bytes(44100, 2, &[1000, -1000, 2000, -2000]);
        let list = [b"LIST".as_slice(), &3u32.to_le_bytes(), b"abc\0"].concat();
        b.splice(36..36, list);
        let w = parse_wav(&b).unwrap();
        assert_eq!((w.rate, w.channels), (44100, 2));
        assert!((w.peak - 2000.0 / 32768.0).abs() < 1e-6);

        assert!(check(&parse_wav(&tone(0.2, 0.5)).unwrap()).unwrap_err().contains("too short"));
        assert!(check(&parse_wav(&tone(1.0, 0.001)).unwrap()).unwrap_err().contains("No sound"));
        assert!(check(&Wav { rate: 16000, channels: 1, secs: 200.0, peak: 0.5 }).unwrap_err().contains("3 minutes"));
        for bad in [b"".as_slice(), b"RIFF\0\0\0\0WAVE", b"OggS........", &wav_bytes(16000, 0, &[1, 2])] {
            assert!(parse_wav(bad).is_err());
        }
        let mut eight_bit = wav_bytes(8000, 1, &[0; 100]);
        eight_bit[34] = 8;
        assert!(parse_wav(&eight_bit).unwrap_err().contains("16-bit"));
    }

    #[test]
    fn instruction_and_cleanup() {
        let i = instruction("auto", &["منى الخطيب".into(), "Rania Saeed".into()]);
        assert!(i.contains("both mixed") && i.contains("Never translate") && i.contains("Do not answer"));
        assert!(i.ends_with("منى الخطيب; Rania Saeed"));
        assert!(instruction("ar", &[]).contains("mostly speaks Arabic") && !instruction("ar", &[]).contains("spell it exactly"));
        assert!(instruction("en", &[]).contains("mostly speaks English"));

        assert_eq!(clean("  ارسل رد على m3 وقل له the meeting is on Thursday \n"), "ارسل رد على m3 وقل له the meeting is on Thursday");
        assert_eq!(clean("```text\nSummarize m4\n```"), "Summarize m4");
        assert_eq!(clean("Transcript: Draft a reply"), "Draft a reply");
        assert_eq!(clean("«لخّص هذه الرسالة»"), "لخّص هذه الرسالة");
        assert_eq!(clean("\"Forward m2 to Rania\""), "Forward m2 to Rania");
        assert_eq!(clean("\"a\" and \"b\""), "\"a\" and \"b\"", "inner quotes kept");
        for silence in ["", "  ", "[silence]", "(no speech)", "[Music]", "<empty>", "(صمت)."] {
            assert_eq!(clean(silence), "", "{silence}");
        }
        assert_eq!(clean("(m3) reply yes"), "(m3) reply yes");

        // One line; spoken email references become ids.
        assert_eq!(clean("أرسل رد على أم 3.\nAnd tell him the meeting is moved.\n وشكراً"),
                   "أرسل رد على m3. And tell him the meeting is moved. وشكراً");
        assert_eq!(clean("رد على إم ١٢ وام 4"), "رد على m12 وام 4", "only after a space or punctuation");
        assert_eq!(clean("رد على ام 4، وعلى «إم7»"), "رد على m4، وعلى «m7»");
        assert_eq!(clean("Reply to M 12 and em 3, then m5"), "Reply to m12 and m3, then m5");
        assert_eq!(clean("I am 3 days late, at 5 pm 2 people"), "I am 3 days late, at 5 pm 2 people");
        assert_eq!(clean("أم كلثوم وأم 3 أطفال"), "أم كلثوم وأم 3 أطفال", "أم before a word, or after و, stays");
    }

    /// A fake Gemini OpenAI-compatible endpoint that records the request and answers `reply`.
    fn fake_gemini(code: u16, reply: Value) -> (String, Arc<Mutex<Option<(String, Option<String>, Value)>>>) {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}", server.server_addr().to_ip().unwrap().port());
        let seen: Arc<Mutex<Option<(String, Option<String>, Value)>>> = Arc::default();
        let s = seen.clone();
        std::thread::spawn(move || {
            for mut req in server.incoming_requests() {
                let mut body = String::new();
                let _ = req.as_reader().read_to_string(&mut body);
                let auth = req.headers().iter().find(|h| h.field.equiv("Authorization")).map(|h| h.value.to_string());
                *s.lock().unwrap() = Some((req.url().to_string(), auth, serde_json::from_str(&body).unwrap_or_default()));
                let _ = req.respond(tiny_http::Response::from_string(reply.to_string()).with_status_code(code));
            }
        });
        (url, seen)
    }

    fn settings_with(url: &str, key: &str) -> Config {
        let s = Settings::load(Arc::new(Store::in_memory()));
        // An empty key in a patch keeps the current one (GEMINI_API_KEY on the test machine): clear it.
        let key = if key.is_empty() { json!({"clear_api_key": true}) } else { json!({"api_key": key}) };
        let mut gemini = json!({"url": url, "use_proxy": false});
        gemini.as_object_mut().unwrap().extend(key.as_object().unwrap().clone());
        s.preview(&json!({"provider": "ollama", "providers": {"gemini": gemini}})).unwrap()
    }

    #[test]
    fn transcribes_with_gemini() {
        use base64::Engine;
        let (url, seen) = fake_gemini(200, json!({"choices": [{"message": {"role": "assistant",
            "content": "«أرسل رد على m3: the meeting is on Thursday»"}}]}));
        let mut cfg = settings_with(&url, "AIza-test-key");
        cfg.voice.language = "ar".into();
        let wav = tone(1.5, 0.3);
        let t = transcribe(&cfg, &wav, &["منى الخطيب".into()]).unwrap();
        assert_eq!(t.text, "أرسل رد على m3: the meeting is on Thursday");
        assert!((t.secs - 1.5).abs() < 0.01);

        let (path, auth, body) = seen.lock().unwrap().clone().unwrap();
        assert_eq!(path, "/chat/completions");
        assert_eq!(auth.as_deref(), Some("Bearer AIza-test-key"), "the Gemini key, though Ollama answers the chat");
        assert_eq!(body["model"], "gemini-2.5-flash");
        assert_eq!(body["temperature"], 0);
        assert!(body["messages"][0]["content"].as_str().unwrap().contains("mostly speaks Arabic"));
        assert!(body["messages"][0]["content"].as_str().unwrap().contains("منى الخطيب"));
        let audio = &body["messages"][1]["content"][1];
        assert_eq!(audio["type"], "input_audio");
        assert_eq!(audio["input_audio"]["format"], "wav");
        assert_eq!(base64::engine::general_purpose::STANDARD.decode(audio["input_audio"]["data"].as_str().unwrap()).unwrap(), wav);

        // Its own model when one is set; nothing said → empty text.
        let (url, seen) = fake_gemini(200, json!({"choices": [{"message": {"role": "assistant", "content": null}}]}));
        let mut cfg = settings_with(&url, "AIza-test-key");
        cfg.voice.model = "gemini-x-lite".into();
        assert_eq!(transcribe(&cfg, &wav, &[]).unwrap().text, "");
        let body = seen.lock().unwrap().clone().unwrap().2;
        assert_eq!(body["model"], "gemini-x-lite");
        assert!(!body["messages"][0]["content"].as_str().unwrap().contains("spell it exactly"), "no hints, no hint line");
    }

    /// A fake Ollama server: records each request (path, Content-Type, Authorization, body bytes) and
    /// answers `reply` with HTTP `code`.
    #[allow(clippy::type_complexity)]
    fn fake_ollama(code: u16, reply: Value) -> (String, Arc<Mutex<Vec<(String, String, Option<String>, Vec<u8>)>>>) {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://127.0.0.1:{}", server.server_addr().to_ip().unwrap().port());
        let seen: Arc<Mutex<Vec<(String, String, Option<String>, Vec<u8>)>>> = Arc::default();
        let s = seen.clone();
        std::thread::spawn(move || {
            for mut req in server.incoming_requests() {
                let mut body = Vec::new();
                let _ = req.as_reader().read_to_end(&mut body);
                let header = |name: &'static str| req.headers().iter().find(|h| h.field.equiv(name)).map(|h| h.value.to_string());
                let (ct, auth) = (header("Content-Type").unwrap_or_default(), header("Authorization"));
                s.lock().unwrap().push((req.url().to_string(), ct, auth, body));
                let _ = req.respond(tiny_http::Response::from_string(reply.to_string()).with_status_code(code));
            }
        });
        (url, seen)
    }

    /// Voice input with Ollama on `url` (as the voice server; the chat's Ollama server is elsewhere) and `model`.
    fn ollama_settings(url: &str, model: &str) -> Config {
        let s = Settings::load(Arc::new(Store::in_memory()));
        s.preview(&json!({"provider": "anthropic", "voice": {"engine": "ollama", "ollama_model": model, "ollama_url": url},
                          "providers": {"ollama": {"url": "http://chat-server.invalid:11434", "use_proxy": false},
                                        "gemini": {"clear_api_key": true}}})).unwrap()
    }

    /// The text fields of a multipart form, by name.
    fn form_fields(body: &[u8]) -> std::collections::BTreeMap<String, String> {
        let text = String::from_utf8_lossy(body);
        text.split("Content-Disposition: form-data; name=\"").skip(1).filter(|part| !part.starts_with("file\""))
            .filter_map(|part| {
                let (name, rest) = part.split_once('"')?;
                let value = rest.strip_prefix("\r\n\r\n")?.split("\r\n--").next()?;
                Some((name.to_string(), value.to_string()))
            }).collect()
    }

    #[test]
    fn transcribes_with_ollama() {
        let (url, seen) = fake_ollama(200, json!({"text": "  أرسل رد على أم 3\nوقل له the meeting is on Thursday "}));
        let mut cfg = ollama_settings(&url, "gemma4:e2b");
        cfg.voice.language = "ar".into();
        let wav = tone(1.5, 0.3);
        let t = transcribe(&cfg, &wav, &["منى الخطيب".into()]).unwrap();
        assert_eq!(t.text, "أرسل رد على m3 وقل له the meeting is on Thursday", "cleaned like Gemini's");
        assert!((t.secs - 1.5).abs() < 0.01);

        let (path, ct, auth, body) = seen.lock().unwrap().remove(0);
        assert_eq!(path, "/v1/audio/transcriptions", "on the voice server, not the chat's");
        assert!(ct.starts_with("multipart/form-data; boundary="), "{ct}");
        assert_eq!(auth, None, "no key goes to Ollama");
        let f = form_fields(&body);
        assert_eq!((f["model"].as_str(), f["language"].as_str(), f["response_format"].as_str()), ("gemma4:e2b", "ar", "json"));
        assert!(f["prompt"].contains("mostly speaks Arabic") && f["prompt"].contains("منى الخطيب"), "guidance and names");
        assert!(body.windows(wav.len()).any(|w| w == wav.as_slice()), "the recording, unchanged");
        assert!(String::from_utf8_lossy(&body).contains("filename=\"speech.wav\"\r\nContent-Type: audio/wav"));

        // Arabic and English mixed: the model detects the language. Works without any Gemini key.
        cfg.voice.language = "auto".into();
        transcribe(&cfg, &wav, &[]).unwrap();
        let f = form_fields(&seen.lock().unwrap().remove(0).3);
        assert!(!f.contains_key("language"), "{f:?}");
        assert!(!f["prompt"].contains("spell it exactly"), "no hints, no hint line");

        // With no voice server set, the Ollama provider's server.
        let mut cfg = ollama_settings("", "gemma4:e2b");
        cfg.providers.get_mut("ollama").unwrap().url = url.clone();
        transcribe(&cfg, &wav, &[]).unwrap();
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[test]
    fn ollama_transcription_errors() {
        let wav = tone(1.0, 0.3);
        // No model chosen: nothing is sent.
        let (url, seen) = fake_ollama(200, json!({"text": "x"}));
        assert!(transcribe(&ollama_settings(&url, ""), &wav, &[]).unwrap_err().contains("Choose the Ollama model"));
        assert!(seen.lock().unwrap().is_empty());

        let cases = [
            (404, json!({"error": {"message": "model \"gemma9\" not found, try pulling it first", "type": "not_found_error"}}), "has no model \"gemma9\""),
            (404, json!({"error": "404 page not found"}), "older version of Ollama"),
            (400, json!({"error": {"message": "model does not support audio", "type": "invalid_request_error"}}), "Choose a model that takes audio"),
            (200, json!({"segments": []}), "no transcript"),
        ];
        for (code, reply, expect) in cases {
            let (url, _) = fake_ollama(code, reply);
            let err = transcribe(&ollama_settings(&url, "gemma9"), &wav, &[]).unwrap_err();
            assert!(err.contains(expect), "{code}: {err}");
        }
        // A server that isn't there.
        let err = transcribe(&ollama_settings("http://127.0.0.1:9", "gemma4:e2b"), &wav, &[]).unwrap_err();
        assert!(err.contains("Cannot reach Ollama"), "{err}");
    }

    #[test]
    fn transcription_errors() {
        let wav = tone(1.0, 0.3);
        let (url, seen) = fake_gemini(401, json!({"error": {"message": "API key not valid"}}));
        let err = transcribe(&settings_with(&url, "bad-key"), &wav, &[]).unwrap_err();
        assert!(err.contains("Google Gemini") && err.contains("API key rejected"), "{err}");

        // Nothing is sent without a key, when turned off, or for a silent recording.
        let (url, seen2) = fake_gemini(200, json!({}));
        assert!(transcribe(&settings_with(&url, ""), &wav, &[]).unwrap_err().contains("needs a Gemini API key"));
        let mut off = settings_with(&url, "k");
        off.voice.engine = "off".into();
        assert!(transcribe(&off, &wav, &[]).unwrap_err().contains("turned off"));
        assert!(transcribe(&settings_with(&url, "k"), &tone(1.0, 0.0), &[]).unwrap_err().contains("No sound"));
        assert!(seen2.lock().unwrap().is_none());
        assert!(seen.lock().unwrap().is_some());

        let (url, _) = fake_gemini(200, json!({"candidates": []}));
        assert!(transcribe(&settings_with(&url, "k"), &wav, &[]).unwrap_err().contains("no transcript"));
    }
}
