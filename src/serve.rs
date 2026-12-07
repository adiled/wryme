use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

use crate::ask::Said;
use crate::shop::Served;

const KEEPALIVE: Duration = Duration::from_secs(15);
const MAX_HEAD: usize = 64 * 1024;
const MAX_BODY: usize = 16 * 1024 * 1024;

pub const HUB_BASE: &str = "/v1";

#[derive(Debug)]
pub struct Prompt {
    pub model: String,
    pub from: String,
    pub prompt: String,
    pub reply: UnboundedSender<Said>,
}

pub type Live = std::sync::Arc<dyn Fn() -> Vec<String> + Send + Sync>;

#[derive(Clone)]
pub struct Serving {
    pub shops: Vec<Served>,
    pub prompts: UnboundedSender<Prompt>,
    pub live: Live,
}

pub async fn conn(stream: TcpStream, serving: &Serving, base: &str) {
    let (rd, wr) = stream.into_split();
    if let Err(e) = answer(BufReader::new(rd), wr, serving, base).await {
        tracing::debug!("serve: {e:#}");
    }
}

pub async fn is_api(stream: &TcpStream, base: &str) -> bool {
    let mut buf = [0u8; 96];
    for _ in 0..50 {
        let n = match stream.peek(&mut buf).await {
            Ok(0) | Err(_) => return false,
            Ok(n) => n,
        };
        let head = String::from_utf8_lossy(&buf[..n]);
        let mut words = head.split(' ');
        if let (Some(method), Some(path)) = (words.next(), words.next())
            && (words.next().is_some() || n == buf.len())
        {
            return matches!(method, "GET" | "POST") && path.starts_with(&format!("{base}/"));
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

struct Request {
    method: String,
    path: String,
    auth: Option<String>,
    origin: Option<String>,
    body: Vec<u8>,
}

async fn read_request(rd: &mut BufReader<OwnedReadHalf>) -> anyhow::Result<Request> {
    let mut head = String::new();
    loop {
        let before = head.len();
        if rd.read_line(&mut head).await? == 0 {
            anyhow::bail!("closed before the head ended");
        }
        if head.len() > MAX_HEAD {
            anyhow::bail!("head too large");
        }
        if head[before..].trim().is_empty() {
            break;
        }
    }
    let mut lines = head.lines();
    let mut first = lines.next().unwrap_or("").split_whitespace();
    let method = first.next().unwrap_or("").to_string();
    let path = first.next().unwrap_or("").split('?').next().unwrap_or("").to_string();
    let mut len = 0usize;
    let mut auth = None;
    let mut origin = None;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else { continue };
        let value = value.trim();
        match name.trim().to_ascii_lowercase().as_str() {
            "content-length" => len = value.parse().unwrap_or(0),
            "authorization" => auth = Some(value.to_string()),
            "origin" => origin = Some(value.to_string()),
            _ => {}
        }
    }
    if len > MAX_BODY {
        anyhow::bail!("body too large");
    }
    let mut body = vec![0u8; len];
    rd.read_exact(&mut body).await?;
    Ok(Request { method, path, auth, origin, body })
}

async fn answer(
    mut rd: BufReader<OwnedReadHalf>,
    mut wr: OwnedWriteHalf,
    serving: &Serving,
    base: &str,
) -> anyhow::Result<()> {
    let req = read_request(&mut rd).await?;
    if req.origin.as_deref().is_some_and(|o| !crate::windows::allowed_origin(o)) {
        return send_json(&mut wr, 403, &error("forbidden_origin", "web pages may not prompt you")).await;
    }
    let route = req.path.strip_prefix(base).unwrap_or(&req.path).to_string();
    let bearer = req.auth.as_deref().and_then(|a| a.strip_prefix("Bearer "));
    let keyed: Vec<&Served> = serving
        .shops
        .iter()
        .filter(|s| s.key.is_empty() || bearer == Some(s.key.as_str()))
        .collect();
    if keyed.is_empty() {
        return send_json(&mut wr, 401, &error("invalid_api_key", "wrong or missing key")).await;
    }
    let live = (serving.live)();
    let open: Vec<String> = keyed
        .iter()
        .flat_map(|s| s.models.iter().cloned())
        .filter(|m| live.contains(m))
        .collect();
    let proto = match (req.method.as_str(), route.as_str()) {
        ("GET", "/models") => return send_json(&mut wr, 200, &models(&open)).await,
        ("GET", r) if r.starts_with("/models/") => {
            let id = &r["/models/".len()..];
            return match open.iter().find(|m| m.as_str() == id) {
                Some(m) => send_json(&mut wr, 200, &model(m)).await,
                None => send_json(&mut wr, 404, &unknown_model(id)).await,
            };
        }
        ("POST", "/chat/completions") => Proto::Chat,
        ("POST", "/responses") => Proto::Responses,
        _ => return send_json(&mut wr, 404, &error("not_found", "no such route")).await,
    };
    let Ok(body) = serde_json::from_slice::<Value>(&req.body) else {
        return send_json(&mut wr, 400, &error("invalid_json", "the body is not JSON")).await;
    };
    let wanted = body["model"].as_str().unwrap_or("").to_string();
    if !open.contains(&wanted) {
        return send_json(&mut wr, 404, &unknown_model(&wanted)).await;
    }
    let (prompt, from) = match proto {
        Proto::Chat => chat_prompt(&body),
        Proto::Responses => responses_prompt(&body),
    };
    let (reply, said) = mpsc::unbounded_channel();
    let asked = Prompt {
        model: wanted.clone(),
        from: from.unwrap_or_else(|| "prompter".into()),
        prompt,
        reply,
    };
    if serving.prompts.send(asked).is_err() {
        return send_json(&mut wr, 503, &error("unavailable", "wryme is closing")).await;
    }
    let stream = body["stream"].as_bool().unwrap_or(false);
    let mut out = Out::new(proto, wanted, now());
    if stream {
        relay(&mut rd, &mut wr, said, &mut out).await
    } else {
        let text = gather(&mut rd, said).await?;
        let body = out.whole(&text, now());
        send_json(&mut wr, 200, &body).await
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Proto {
    Chat,
    Responses,
}

async fn gone(rd: &mut BufReader<OwnedReadHalf>) {
    let mut buf = [0u8; 256];
    loop {
        match rd.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
    }
}

async fn gather(rd: &mut BufReader<OwnedReadHalf>, mut said: UnboundedReceiver<Said>) -> anyhow::Result<String> {
    let mut text = String::new();
    loop {
        tokio::select! {
            s = said.recv() => match s {
                Some(Said::Words(w)) => text.push_str(&w),
                Some(Said::Done) => return Ok(text),
                None => anyhow::bail!("the ask closed unanswered"),
            },
            _ = gone(rd) => anyhow::bail!("the prompter left"),
        }
    }
}

async fn relay(
    rd: &mut BufReader<OwnedReadHalf>,
    wr: &mut OwnedWriteHalf,
    mut said: UnboundedReceiver<Said>,
    out: &mut Out,
) -> anyhow::Result<()> {
    wr.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n")
        .await?;
    for frame in out.opening() {
        wr.write_all(frame.as_bytes()).await?;
    }
    wr.flush().await?;
    let mut beat = tokio::time::interval(KEEPALIVE);
    beat.tick().await;
    loop {
        let frames = tokio::select! {
            s = said.recv() => match s {
                Some(Said::Words(w)) => out.words(&w),
                Some(Said::Done) => {
                    for frame in out.closing(now()) {
                        wr.write_all(frame.as_bytes()).await?;
                    }
                    return Ok(wr.flush().await?);
                }
                None => anyhow::bail!("the ask closed unanswered"),
            },
            _ = beat.tick() => vec![": keepalive\n\n".to_string()],
            _ = gone(rd) => anyhow::bail!("the prompter left"),
        };
        for frame in frames {
            wr.write_all(frame.as_bytes()).await?;
        }
        wr.flush().await?;
    }
}

async fn send_json(wr: &mut OwnedWriteHalf, status: u16, body: &Value) -> anyhow::Result<()> {
    let text = body.to_string();
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Service Unavailable",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        text.len()
    );
    wr.write_all(head.as_bytes()).await?;
    wr.write_all(text.as_bytes()).await?;
    Ok(wr.flush().await?)
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn token() -> String {
    format!("{:x}{:x}", now(), std::process::id())
        + &format!("{:06x}", rand_bits() & 0xff_ffff)
}

fn rand_bits() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(chrono::Utc::now().timestamp_subsec_nanos() as u64);
    h.finish()
}

fn error(code: &str, message: &str) -> Value {
    json!({ "error": { "message": message, "type": "invalid_request_error", "param": null, "code": code } })
}

fn unknown_model(id: &str) -> Value {
    error("model_not_found", &format!("model '{id}' is not served here"))
}

fn model(id: &str) -> Value {
    json!({ "id": id, "object": "model", "created": 0, "owned_by": "wryme" })
}

fn models(ids: &[String]) -> Value {
    json!({ "object": "list", "data": ids.iter().map(|m| model(m)).collect::<Vec<_>>() })
}

fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| match p["type"].as_str() {
                Some("text" | "input_text" | "output_text") => p["text"].as_str().map(str::to_string),
                Some("image_url" | "input_image") => Some("[image]".into()),
                Some("file" | "input_file") => Some("[file]".into()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn last_user(items: &[Value]) -> String {
    items
        .iter()
        .rev()
        .find(|m| m["role"] == "user")
        .map(|m| text_of(&m["content"]))
        .unwrap_or_default()
}

fn from_of(body: &Value) -> Option<String> {
    ["user", "safety_identifier"]
        .iter()
        .find_map(|k| body[*k].as_str().filter(|s| !s.is_empty()).map(str::to_string))
}

fn chat_prompt(body: &Value) -> (String, Option<String>) {
    let messages = body["messages"].as_array().map(Vec::as_slice).unwrap_or_default();
    (last_user(messages), from_of(body))
}

fn responses_prompt(body: &Value) -> (String, Option<String>) {
    let prompt = match &body["input"] {
        Value::String(s) => s.clone(),
        Value::Array(items) => last_user(items),
        _ => String::new(),
    };
    (prompt, from_of(body))
}

struct Out {
    proto: Proto,
    model: String,
    id: String,
    item: String,
    created: i64,
    seq: u64,
    text: String,
}

impl Out {
    fn new(proto: Proto, model: String, created: i64) -> Self {
        let t = token();
        let id = match proto {
            Proto::Chat => format!("chatcmpl-{t}"),
            Proto::Responses => format!("resp_{t}"),
        };
        Self { proto, model, id, item: format!("msg_{t}"), created, seq: 0, text: String::new() }
    }

    fn chunk(&self, delta: Value, finish: Option<&str>) -> Value {
        json!({
            "id": self.id,
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": self.model,
            "choices": [{ "index": 0, "delta": delta, "finish_reason": finish, "logprobs": null }],
        })
    }

    fn event(&mut self, ty: &str, mut fields: Value) -> Value {
        fields["type"] = json!(ty);
        fields["sequence_number"] = json!(self.seq);
        self.seq += 1;
        fields
    }

    fn part(&self) -> Value {
        json!({ "type": "output_text", "text": self.text, "annotations": [], "logprobs": [] })
    }

    fn message(&self, status: &str) -> Value {
        let content = if status == "completed" { vec![self.part()] } else { Vec::new() };
        json!({ "type": "message", "id": self.item, "status": status, "role": "assistant", "content": content })
    }

    fn response(&self, done_at: Option<i64>) -> Value {
        let (status, output) = match done_at {
            Some(_) => ("completed", vec![self.message("completed")]),
            None => ("in_progress", Vec::new()),
        };
        json!({
            "id": self.id,
            "object": "response",
            "created_at": self.created,
            "completed_at": done_at,
            "status": status,
            "incomplete_details": null,
            "model": self.model,
            "previous_response_id": null,
            "instructions": null,
            "output": output,
            "error": null,
            "tools": [],
            "tool_choice": "auto",
            "truncation": "disabled",
            "parallel_tool_calls": false,
            "text": { "format": { "type": "text" } },
            "top_p": 1.0,
            "presence_penalty": 0.0,
            "frequency_penalty": 0.0,
            "top_logprobs": 0,
            "temperature": 1.0,
            "reasoning": null,
            "usage": null,
            "max_output_tokens": null,
            "max_tool_calls": null,
            "store": false,
            "background": false,
            "service_tier": "default",
            "metadata": {},
            "safety_identifier": null,
            "prompt_cache_key": null,
            "access_programs": null,
        })
    }

    fn opening_events(&mut self) -> Vec<Value> {
        match self.proto {
            Proto::Chat => vec![self.chunk(json!({ "role": "assistant", "content": "" }), None)],
            Proto::Responses => {
                let (resp, item, part) = (self.response(None), self.message("in_progress"), self.part());
                vec![
                    self.event("response.created", json!({ "response": resp })),
                    self.event("response.in_progress", json!({ "response": resp })),
                    self.event("response.output_item.added", json!({ "output_index": 0, "item": item })),
                    self.event(
                        "response.content_part.added",
                        json!({ "item_id": self.item, "output_index": 0, "content_index": 0, "part": part }),
                    ),
                ]
            }
        }
    }

    fn words_events(&mut self, words: &str) -> Vec<Value> {
        self.text.push_str(words);
        match self.proto {
            Proto::Chat => vec![self.chunk(json!({ "content": words }), None)],
            Proto::Responses => vec![self.event(
                "response.output_text.delta",
                json!({ "item_id": self.item, "output_index": 0, "content_index": 0, "delta": words, "logprobs": [] }),
            )],
        }
    }

    fn closing_events(&mut self, done_at: i64) -> Vec<Value> {
        match self.proto {
            Proto::Chat => vec![self.chunk(json!({}), Some("stop"))],
            Proto::Responses => {
                let (part, item, resp) = (self.part(), self.message("completed"), self.response(Some(done_at)));
                vec![
                    self.event(
                        "response.output_text.done",
                        json!({ "item_id": self.item, "output_index": 0, "content_index": 0, "text": self.text, "logprobs": [] }),
                    ),
                    self.event(
                        "response.content_part.done",
                        json!({ "item_id": self.item, "output_index": 0, "content_index": 0, "part": part }),
                    ),
                    self.event("response.output_item.done", json!({ "output_index": 0, "item": item })),
                    self.event("response.completed", json!({ "response": resp })),
                ]
            }
        }
    }

    fn frame(&self, event: &Value) -> String {
        match self.proto {
            Proto::Chat => format!("data: {event}\n\n"),
            Proto::Responses => format!("event: {}\ndata: {event}\n\n", event["type"].as_str().unwrap_or("")),
        }
    }

    fn opening(&mut self) -> Vec<String> {
        let events = self.opening_events();
        events.iter().map(|e| self.frame(e)).collect()
    }

    fn words(&mut self, words: &str) -> Vec<String> {
        let events = self.words_events(words);
        events.iter().map(|e| self.frame(e)).collect()
    }

    fn closing(&mut self, done_at: i64) -> Vec<String> {
        let events = self.closing_events(done_at);
        let mut frames: Vec<String> = events.iter().map(|e| self.frame(e)).collect();
        if self.proto == Proto::Chat {
            frames.push("data: [DONE]\n\n".into());
        }
        frames
    }

    fn whole(&mut self, text: &str, done_at: i64) -> Value {
        self.text = text.to_string();
        match self.proto {
            Proto::Chat => json!({
                "id": self.id,
                "object": "chat.completion",
                "created": self.created,
                "model": self.model,
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": text, "refusal": null },
                    "finish_reason": "stop",
                    "logprobs": null,
                }],
            }),
            Proto::Responses => self.response(Some(done_at)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::{self, BOTH, OPENAI};

    #[test]
    fn the_prompt_is_the_last_user_turn() {
        let chat = json!({ "model": "human", "user": "planner", "messages": [
            { "role": "system", "content": "be brief" },
            { "role": "user", "content": "first" },
            { "role": "assistant", "content": "ok" },
            { "role": "user", "content": [{ "type": "text", "text": "second?" }] },
        ]});
        assert_eq!(chat_prompt(&chat), ("second?".into(), Some("planner".into())));
        let responses = json!({ "model": "human", "input": [
            { "role": "user", "content": [{ "type": "input_text", "text": "ship it?" }] },
        ]});
        assert_eq!(responses_prompt(&responses), ("ship it?".into(), None));
        assert_eq!(responses_prompt(&json!({ "input": "plain" })).0, "plain");
    }

    #[test]
    fn a_streamed_responses_answer_holds_to_both_specs() {
        let mut out = Out::new(Proto::Responses, "human".into(), 1);
        let mut events = out.opening_events();
        events.extend(out.words_events("hello "));
        events.extend(out.words_events("there"));
        events.extend(out.closing_events(2));
        for (n, e) in events.iter().enumerate() {
            assert_eq!(e["sequence_number"], n as u64);
            spec::streamed(BOTH, e);
        }
        let done = events.last().unwrap();
        assert_eq!(done["type"], "response.completed");
        assert_eq!(done["response"]["output"][0]["content"][0]["text"], "hello there");
    }

    #[test]
    fn a_whole_responses_answer_holds_to_open_responses() {
        let mut out = Out::new(Proto::Responses, "human".into(), 1);
        spec::conforms(&[spec::Spec::OpenResponses], "ResponseResource", &out.whole("yes", 2));
    }

    #[test]
    fn a_streamed_chat_answer_holds_to_the_spec() {
        let mut out = Out::new(Proto::Chat, "human".into(), 1);
        let mut events = out.opening_events();
        events.extend(out.words_events("hi "));
        events.extend(out.closing_events(2));
        for e in &events {
            spec::conforms(OPENAI, "CreateChatCompletionStreamResponse", e);
        }
        assert_eq!(events.last().unwrap()["choices"][0]["finish_reason"], "stop");
        let frames = out.closing(3);
        assert_eq!(frames.last().unwrap(), "data: [DONE]\n\n");
    }

    #[test]
    fn a_whole_chat_answer_holds_to_the_spec() {
        let mut out = Out::new(Proto::Chat, "human".into(), 1);
        spec::conforms(OPENAI, "CreateChatCompletionResponse", &out.whole("sure", 2));
    }
}
