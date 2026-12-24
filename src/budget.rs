//! Prompt limits. Some servers accept only so many tokens in one prompt (an organisation's AI gateway may
//! allow 8,000), so when the limit is known every request is fitted to it before it is sent: `fit_history`
//! shortens the messages, and the callers size the system prompt (`ChatAgent`: less of the profile and the
//! open email). There is no tokenizer here: `tokens` estimates from the characters, on the high side for
//! common tokenizers, and `llm::Backend` corrects the estimate with the server's own count when the server
//! refuses a prompt as too long (`limit_refusal`).

use regex::Regex;
use serde_json::{json, Value};
use std::sync::LazyLock;

/// The end of a text cut to fit.
const CUT: &str = "[…shortened to fit the model's prompt limit]";

/// Estimated tokens of one character: about 4 Latin letters to a token, 2 Arabic letters, and a token for
/// most punctuation (JSON is full of it). Digits count more: some tokenizers split numbers digit by digit.
fn weight(c: char) -> f64 {
    match c {
        'a'..='z' | 'A'..='Z' => 0.25,
        '0'..='9' => 0.4,
        ' ' => 0.1,
        c if c.is_ascii() => 0.5,
        '\u{0600}'..='\u{06FF}' | '\u{0750}'..='\u{077F}' | '\u{08A0}'..='\u{08FF}' | '\u{FB50}'..='\u{FDFF}'
        | '\u{FE70}'..='\u{FEFF}' => 0.5,
        _ => 1.0,
    }
}

/// Estimated tokens in `s`.
pub fn tokens(s: &str) -> usize {
    s.chars().map(weight).sum::<f64>().ceil() as usize
}

/// Estimated tokens a message adds to a request (the neutral history format of `llm.rs`).
pub fn message_tokens(m: &Value) -> usize {
    let mut n = 4 + tokens(m["content"].as_str().unwrap_or(""));
    if let Some(subject) = m["viewing_subject"].as_str() {
        n += 12 + tokens(subject); // "[About open email [mN] «subject»]"
    }
    for c in m["tool_calls"].as_array().into_iter().flatten() {
        n += 8 + tokens(c["name"].as_str().unwrap_or("")) + tokens(&c["arguments"].to_string());
    }
    n
}

/// Estimated tokens of a request: the system prompt, the messages and the tool definitions (which servers
/// put into the prompt too, with some instructions of their own).
pub fn request_tokens(system: &str, history: &[Value], tools: &[Value]) -> usize {
    let tools = if tools.is_empty() { 0 } else { 100 + tools.iter().map(|t| tokens(&t.to_string())).sum::<usize>() };
    8 + tokens(system) + tools + history.iter().map(message_tokens).sum::<usize>()
}

/// The part of a server's limit a prompt may fill: the estimate is approximate, and a limit on the whole
/// context (prompt and answer, as vLLM's) has to leave room for the answer.
pub fn usable(limit: usize) -> usize {
    limit * 85 / 100
}

/// `s` cut to about `max` estimated tokens (at a space near the cut, if there is one), ending with a note.
pub fn truncate_tokens(s: &str, max: usize) -> String {
    if tokens(s) <= max {
        return s.to_string();
    }
    let room = max.saturating_sub(tokens(CUT) + 1) as f64;
    let (mut used, mut end) = (0.0, 0);
    for (i, c) in s.char_indices() {
        used += weight(c);
        if used > room {
            break;
        }
        end = i + c.len_utf8();
    }
    let head = &s[..end];
    let head = head.char_indices().rev().take(40).find(|(_, c)| c.is_whitespace()).map_or(head, |(i, _)| &head[..i]);
    format!("{} {CUT}", head.trim_end())
}

fn longest_string(v: &Value) -> usize {
    match v {
        Value::String(s) => s.chars().count(),
        Value::Array(a) => a.iter().map(longest_string).max().unwrap_or(0),
        Value::Object(o) => o.values().map(longest_string).max().unwrap_or(0),
        _ => 0,
    }
}

/// Every string longer than `cap` characters cut to `cap`, ending with "…".
fn cap_strings(v: &mut Value, cap: usize) {
    match v {
        Value::String(s) if s.chars().count() > cap => {
            let head: String = s.chars().take(cap).collect();
            *s = format!("{}…", head.trim_end());
        }
        Value::Array(a) => a.iter_mut().for_each(|x| cap_strings(x, cap)),
        Value::Object(o) => o.values_mut().for_each(|x| cap_strings(x, cap)),
        _ => {}
    }
}

fn longest_list(v: &Value) -> usize {
    match v {
        Value::Array(a) => a.iter().map(longest_list).max().unwrap_or(0).max(a.len()),
        Value::Object(o) => o.values().map(longest_list).max().unwrap_or(0),
        _ => 0,
    }
}

/// Remove the last item of the first list that has `len` items.
fn pop_list(v: &mut Value, len: usize) -> bool {
    match v {
        Value::Array(a) if a.len() == len => a.pop().is_some(),
        Value::Array(a) => a.iter_mut().any(|x| pop_list(x, len)),
        Value::Object(o) => o.values_mut().any(|x| pop_list(x, len)),
        _ => false,
    }
}

/// A tool result cut to about `max` estimated tokens. JSON stays JSON: its long strings (email bodies,
/// previews) are shortened first, all to the same length, so every email is still listed; if that isn't
/// enough, items at the end of its longest list go. A `shortened` note tells the model. Other text is cut
/// at the end.
pub fn shrink_result(content: &str, max: usize) -> String {
    if tokens(content) <= max {
        return content.to_string();
    }
    let Some(v) = serde_json::from_str::<Value>(content).ok().filter(Value::is_object) else {
        return truncate_tokens(content, max);
    };
    let fits = |w: &Value| tokens(&w.to_string()) <= max;
    let noted = |mut w: Value, dropped: usize| {
        w["shortened"] = json!(if dropped == 0 {
            "Long texts are cut (they end with …) to fit the model's prompt limit.".to_string()
        } else {
            format!("Long texts are cut (they end with …) and the last {dropped} items of the list left out, to fit the model's prompt limit.")
        });
        w
    };
    let mut cap = longest_string(&v);
    while cap > 40 {
        cap = (cap * 2 / 3).max(40);
        let mut w = v.clone();
        cap_strings(&mut w, cap);
        let w = noted(w, 0);
        if fits(&w) {
            return w.to_string();
        }
    }
    let mut w = v;
    cap_strings(&mut w, 40);
    let mut dropped = 0;
    loop {
        let candidate = noted(w.clone(), dropped);
        if fits(&candidate) {
            return candidate.to_string();
        }
        let n = longest_list(&w);
        if n <= 1 || !pop_list(&mut w, n) {
            return truncate_tokens(&candidate.to_string(), max);
        }
        dropped += 1;
    }
}

fn last_user(h: &[Value]) -> usize {
    h.iter().rposition(|m| m["role"] == "user").unwrap_or(0)
}

/// Turns before the current one.
fn earlier_turns(h: &[Value]) -> usize {
    h.iter().filter(|m| m["role"] == "user").count().saturating_sub(1)
}

/// Drop the oldest turn: everything before the second user message.
fn drop_oldest_turn(h: &mut Vec<Value>) {
    if let Some(i) = h.iter().skip(1).position(|m| m["role"] == "user") {
        h.drain(..=i);
    }
}

fn shrink_message(m: &mut Value, max: usize) {
    let Some(content) = m["content"].as_str() else { return };
    if tokens(content) <= max {
        return;
    }
    let short = shrink_result(content, max);
    m["content"] = json!(short);
}

/// This turn's tool results cut so the request fits: each one over a common cap is cut to it, the cap being
/// the largest that saves enough (never below `floor`), so the largest results lose the most.
fn shrink_results(h: &mut [Value], budget: usize, floor: usize, size: &dyn Fn(&[Value]) -> usize) {
    let n = size(&h[..]);
    if n <= budget {
        return;
    }
    let cur = last_user(h);
    let idx: Vec<usize> = (cur..h.len()).filter(|&i| h[i]["role"] == "tool").collect();
    let sizes: Vec<usize> = idx.iter().map(|&i| tokens(h[i]["content"].as_str().unwrap_or(""))).collect();
    let need = n - budget + 30 * idx.len(); // each cut result gains a note
    let saved = |cap: usize| sizes.iter().map(|&s| s.saturating_sub(cap)).sum::<usize>();
    let (mut lo, mut hi) = (floor, sizes.iter().copied().max().unwrap_or(0));
    if hi <= lo {
        return;
    }
    if saved(lo) >= need {
        while lo < hi {
            let mid = (lo + hi + 1) / 2;
            if saved(mid) >= need { lo = mid } else { hi = mid - 1 }
        }
    }
    for (&i, &s) in idx.iter().zip(&sizes) {
        if s > lo {
            shrink_message(&mut h[i], lo);
        }
    }
}

/// The messages to send so that the request fits `budget` estimated tokens. Shortened in this order: the
/// tool results of earlier turns; earlier turns, oldest first and whole (no tool call loses its result),
/// keeping the last one (what "the second one" refers to); this turn's tool results, the largest first;
/// that last earlier turn; this turn's tool results again, further; and the user's own message (a long
/// pasted text, or the one-message prompts of the ✨ panel and "Fill in from my emails"). The system prompt
/// and the tools are the caller's to size. Err(the estimate of the shortest version) when even that is too
/// long.
pub fn fit_history(system: &str, history: &[Value], tools: &[Value], budget: usize) -> Result<Vec<Value>, usize> {
    let size = |h: &[Value]| request_tokens(system, h, tools);
    let mut h = history.to_vec();
    if size(&h) <= budget {
        return Ok(h);
    }
    let cur = last_user(&h);
    for m in h[..cur].iter_mut().filter(|m| m["role"] == "tool") {
        shrink_message(m, 120);
    }
    while size(&h) > budget && earlier_turns(&h) > 1 {
        drop_oldest_turn(&mut h);
    }
    shrink_results(&mut h, budget, 400, &size);
    while size(&h) > budget && earlier_turns(&h) > 0 {
        drop_oldest_turn(&mut h);
    }
    shrink_results(&mut h, budget, 100, &size);
    let n = size(&h);
    if n > budget {
        let cur = last_user(&h);
        if let Some(text) = h.get(cur).and_then(|m| m["content"].as_str()).map(str::to_string) {
            let own = tokens(&text);
            let keep = own.saturating_sub(n - budget).max(150);
            if keep < own {
                h[cur]["content"] = json!(truncate_tokens(&text, keep));
            }
        }
    }
    let n = size(&h);
    if n <= budget { Ok(h) } else { Err(n) }
}

/// A server's refusal of a prompt as too long: its limit and the prompt's size, as far as its message says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refusal {
    pub limit: Option<usize>,
    pub used: Option<usize>,
}

fn regexes(patterns: &[&str]) -> Vec<Regex> {
    patterns.iter().map(|p| Regex::new(&format!("(?i){p}")).expect("valid pattern")).collect()
}

static LIMIT: LazyLock<Vec<Regex>> = LazyLock::new(|| regexes(&[
    r"maximum tokens\W{0,4}(\d+)",              // an AI gateway: "Maximum tokens: [8000]"
    r"maximum context length is (\d+)",         // vLLM, OpenAI
    r"maximum model length (?:is |of )?(\d+)",  // vLLM: "… longer than the maximum model length of 8192"
    r"must have less than (\d+) tokens",        // Hugging Face TGI
    r"must be <= (\d+)",                        // TGI: "`inputs` tokens + `max_new_tokens` must be <= 8192"
    r"> (\d+) maximum",                         // "prompt is too long: 210000 tokens > 200000 maximum"
    r"context (?:length|window|size) (?:limit )?(?:is |of )?(\d+)",
    r"limit (?:is |of )?(\d+) tokens",
]));

static USED: LazyLock<Vec<Regex>> = LazyLock::new(|| regexes(&[
    r"tokens in (?:the )?prompt\W{0,4}(\d+)",   // the gateway: "Tokens in prompt: [9345]"
    r"(\d+) in the messages",                   // vLLM: "you requested 9345 tokens (8345 in the messages, …)"
    r"messages resulted in (\d+) tokens",       // OpenAI
    r"has (\d+) input tokens",                  // vLLM: "your request has 9345 input tokens"
    r"prompt \(length (\d+)\)",                 // vLLM: "The decoder prompt (length 9345) is longer than …"
    r"given: (\d+)",                            // TGI
    r"(\d+) tokens >",                          // "210000 tokens > 200000 maximum"
    r"requested (\d+) tokens",                  // vLLM's total, when it doesn't split it
]));

/// Whether a refused request's error message says the prompt was too long, and what numbers it gives.
pub fn limit_refusal(message: &str) -> Option<Refusal> {
    let m = message.to_lowercase();
    let about_length = m.contains("context_length_exceeded")
        || (m.contains("token") && ["maximum", "limit", "too long", "too many", "exceed", "higher than", "longer than",
                                     "less than", "<="].iter().any(|w| m.contains(w)));
    if !about_length {
        return None;
    }
    let first = |res: &[Regex]| res.iter().find_map(|re| re.captures(message)?.get(1)?.as_str().parse::<usize>().ok());
    Some(Refusal { limit: first(LIMIT.as_slice()).filter(|&l| l >= 256), used: first(USED.as_slice()) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_err_on_the_high_side() {
        assert_eq!(tokens(""), 0);
        let en = "Please review the attached budget and send me your comments by Thursday.";
        assert!((15..=25).contains(&tokens(en)), "{}", tokens(en)); // ~16 tokens in common tokenizers
        let ar = "يرجى مراجعة الميزانية المرفقة وإرسال ملاحظاتكم قبل يوم الخميس";
        assert!(tokens(ar) >= 25, "Arabic counts double: {}", tokens(ar));
        assert!(tokens(r#"{"id":"m3","unread":true}"#) >= 10, "JSON punctuation counts");
        let m = json!({"role": "user", "content": "hi", "viewing": "m3", "viewing_subject": "Budget"});
        assert!(message_tokens(&m) > tokens("hi") + 12);
        let call = json!({"role": "assistant", "content": "", "tool_calls": [{"id": "c1", "name": "read_email", "arguments": {"id": "m3"}}]});
        assert!(message_tokens(&call) > 8);
        let tool = json!({"type": "function", "function": {"name": "x", "description": "y"}});
        assert!(request_tokens("sys", &[], &[tool]) > request_tokens("sys", &[], &[]) + 100);
        assert_eq!(usable(8000), 6800);
    }

    #[test]
    fn truncation_by_tokens() {
        let s = "word ".repeat(400);
        let t = truncate_tokens(&s, 50);
        assert!(tokens(&t) <= 50 && t.ends_with(CUT) && t.starts_with("word word"), "{t}");
        assert!(!t.contains("wor ["), "cut at a space");
        assert_eq!(truncate_tokens("short", 50), "short");
        let ar = "السلام عليكم ".repeat(100);
        assert!(tokens(&truncate_tokens(&ar, 60)) <= 60, "Arabic too");
    }

    #[test]
    fn json_results_stay_json() {
        let emails: Vec<Value> = (0..20).map(|i| json!({"id": format!("m{i}"), "subject": format!("Subject {i}"),
            "preview": "نص الرسالة ".repeat(40)})).collect();
        let r = json!({"count": 20, "emails": emails}).to_string();
        let s = shrink_result(&r, 900);
        assert!(tokens(&s) <= 900, "{}", tokens(&s));
        let v: Value = serde_json::from_str(&s).expect("still JSON");
        assert_eq!(v["emails"].as_array().unwrap().len(), 20, "every email still listed");
        assert_eq!(v["emails"][19]["id"], "m19");
        assert!(v["emails"][0]["preview"].as_str().unwrap().ends_with('…') && v["shortened"].is_string());
        // So small that items have to go.
        let tiny = shrink_result(&r, 250);
        let v: Value = serde_json::from_str(&tiny).expect("still JSON");
        assert!(tokens(&tiny) <= 250 && v["emails"].as_array().unwrap().len() < 20, "{tiny}");
        assert!(v["shortened"].as_str().unwrap().contains("items of the list left out"));
        assert_eq!(v["emails"][0]["id"], "m0", "the first (newest) emails stay");
        // Not JSON: cut at the end.
        let plain = shrink_result(&"text ".repeat(500), 100);
        assert!(tokens(&plain) <= 100 && plain.ends_with(CUT));
        assert_eq!(shrink_result("{\"ok\": true}", 100), "{\"ok\": true}");
    }

    fn turn(user: &str, result: &str, answer: &str, id: &str) -> Vec<Value> {
        vec![
            json!({"role": "user", "content": user}),
            json!({"role": "assistant", "content": "", "tool_calls": [{"id": id, "name": "read_thread", "arguments": {"id": "m1"}}]}),
            json!({"role": "tool", "content": result, "tool_call_id": id, "tool_name": "read_thread"}),
            json!({"role": "assistant", "content": answer}),
        ]
    }

    #[test]
    fn fitting_keeps_the_current_turn_and_tool_pairs() {
        let big = json!({"messages": [{"id": "m1", "body": "نص طويل جداً ".repeat(400)}, {"id": "m2", "body": "x ".repeat(2000)}]}).to_string();
        let mut h = Vec::new();
        for i in 0..4 {
            h.extend(turn(&format!("question {i}"), &big, &format!("answer {i} [m1]"), &format!("c{i}")));
        }
        h.extend(turn("question 4", &big, "", "c4")[..3].to_vec()); // this turn: a tool call and its result so far
        let sys = "system prompt ".repeat(100);
        assert!(fit_history(&sys, &h, &[], 1_000_000).unwrap() == h, "nothing changes when it fits");

        let fitted = fit_history(&sys, &h, &[], 3000).unwrap();
        assert!(request_tokens(&sys, &fitted, &[]) <= 3000);
        assert_eq!(fitted[0]["role"], "user", "starts with a whole turn");
        let users: Vec<&str> = fitted.iter().filter(|m| m["role"] == "user").filter_map(|m| m["content"].as_str()).collect();
        assert_eq!(users.last(), Some(&"question 4"), "the current question stays");
        assert!(users.contains(&"question 3"), "the last earlier turn stays while there is room: {users:?}");
        let calls: Vec<&Value> = fitted.iter().filter_map(|m| m["tool_calls"].as_array()).flatten().map(|c| &c["id"]).collect();
        let results: Vec<&Value> = fitted.iter().filter(|m| m["role"] == "tool").map(|m| &m["tool_call_id"]).collect();
        assert_eq!(calls, results, "every tool call keeps its result");
        let current: Value = serde_json::from_str(fitted.last().unwrap()["content"].as_str().unwrap()).expect("still JSON");
        assert_eq!(current["messages"].as_array().unwrap().len(), 2, "the current result is shortened, not dropped");

        // Tighter: earlier turns all go, the current result shrinks further.
        let tight = fit_history(&sys, &h, &[], 800).unwrap();
        assert!(request_tokens(&sys, &tight, &[]) <= 800);
        assert_eq!(tight.iter().filter(|m| m["role"] == "user").count(), 1);
        // Too small for even the system prompt: the shortest version's size.
        let need = fit_history(&sys, &h, &[], 300).unwrap_err();
        assert!(need > 300);
    }

    #[test]
    fn one_long_message_is_cut() {
        let h = vec![json!({"role": "user", "content": format!("Email to analyse:\n{}", "مرحبا بكم ".repeat(2000))})];
        let fitted = fit_history("Return JSON.", &h, &[], 1500).unwrap();
        let text = fitted[0]["content"].as_str().unwrap();
        assert!(text.starts_with("Email to analyse:") && text.ends_with(CUT));
        assert!(request_tokens("Return JSON.", &fitted, &[]) <= 1500);
    }

    #[test]
    fn refusals_that_give_a_limit() {
        // An AI gateway that counts the prompt before passing it on.
        let gateway = "Custom LLM returned HTTP 400: {\"error\":\"Tokens used in the prompt is higher than what configured. \
            Tokens in prompt: [9345]. Maximum tokens: [8000]. To increase the limit, please create ticket through https://support.example.com\"}";
        assert_eq!(limit_refusal(gateway), Some(Refusal { limit: Some(8000), used: Some(9345) }));
        let vllm = "This model's maximum context length is 8192 tokens. However, you requested 9345 tokens (8345 in the messages, 1000 in the completion).";
        assert_eq!(limit_refusal(vllm), Some(Refusal { limit: Some(8192), used: Some(8345) }));
        let vllm2 = "This model's maximum context length is 4096 tokens. However, your request has 5000 input tokens. Please reduce the length of the input messages.";
        assert_eq!(limit_refusal(vllm2), Some(Refusal { limit: Some(4096), used: Some(5000) }));
        let vllm3 = "The decoder prompt (length 9345) is longer than the maximum model length of 8192. Make sure that `max_model_len` is no smaller than the number of text tokens.";
        assert_eq!(limit_refusal(vllm3), Some(Refusal { limit: Some(8192), used: Some(9345) }));
        let openai = "This model's maximum context length is 128000 tokens. However, your messages resulted in 130512 tokens.";
        assert_eq!(limit_refusal(openai), Some(Refusal { limit: Some(128000), used: Some(130512) }));
        let tgi = "Input validation error: `inputs` must have less than 4096 tokens. Given: 5012";
        assert_eq!(limit_refusal(tgi), Some(Refusal { limit: Some(4096), used: Some(5012) }));
        assert_eq!(limit_refusal("prompt is too long: 210000 tokens > 200000 maximum"),
                   Some(Refusal { limit: Some(200000), used: Some(210000) }));
        assert_eq!(limit_refusal("{\"error\": {\"code\": \"context_length_exceeded\"}}"), Some(Refusal { limit: None, used: None }));
    }

    #[test]
    fn other_refusals_are_not_about_length() {
        for m in ["\"auto\" tool choice requires --enable-auto-tool-choice and --tool-call-parser to be set",
                  "The model `llama-4-70b` does not exist.", "max_tokens must be at least 1, got 0", "Invalid API key",
                  "messages is required"] {
            assert_eq!(limit_refusal(m), None, "{m}");
        }
    }
}
