use std::sync::{Arc, Mutex};

use crate::api::{ApiMessage, ApiToolCall};
use crate::book;
use crate::popup::Popup;
use crate::reservoir::Reservoir;
use crate::shop::Shop;
use crate::station::Station;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Streaming,
    Thinking,
    Tinkering,
    Communing,
    Writing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewMode {
    Page,
    Scroll,
}

#[derive(Debug, Clone)]
pub struct ToolEvent {
    pub call_id: String,
    pub name: String,
    pub arguments: String,
    pub result: String,
}

#[derive(Debug)]
pub struct Message {
    pub role: Role,
    pub content: String,
    pub images: Vec<String>,
    pub guest: Option<String>,
    pub brain: String,
    pub heart: String,
    pub streaming: bool,
    pub waiting: bool,
    pub timestamp: String,
    pub phase: Phase,
    pub current_tool: Option<String>,
    pub turn_id: u64,
    pub tool_events: Vec<ToolEvent>,
}

fn now_hhmm() -> String {
    chrono::Local::now().format("%H:%M").to_string()
}

pub struct App {
    pub messages: Vec<Message>,
    pub system: Option<String>,
    pub window_id: String,
    pub guest_queue: Vec<crate::windows::Note>,
    pub in_flight: bool,
    pub status: String,
    pub awaiting: String,
    pub should_quit: bool,
    pub current_page: usize,
    pub scroll_row: usize,
    pub page_base: usize,
    pub wheel_accum: i32,
    pub view_mode: ViewMode,
    pub last_viewport_h: usize,
    pub last_response_id: Option<String>,
    pub wire: Option<Vec<serde_json::Value>>,
    wire_upto: usize,
    wire_pending: Option<Vec<serde_json::Value>>,
    pub usage_ctx: u64,
    pub usage_cached: u64,
    pub usage_out: u64,
    pub voice_on: bool,
    pub voice_muted: bool,
    pub voice_speaker: Option<crate::voice::Speaker>,
    pub voice_buffer: String,
    pub accent: ratatui::style::Color,
    pub nametags: crate::config::NametagMode,
    pub shops: Vec<Shop>,
    pub stations: Vec<Station>,
    pub active_station: Station,
    pub active_shop: Shop,
    pub active_origin: Option<String>,
    pub memory: crate::shop_memory::Memory,
    pub shop_check: Option<(Station, Option<String>)>,
    pub shop_check_task: Option<crate::platform::Task>,
    pub popup: Popup,
    pub engine: Arc<Mutex<book::Engine>>,
    pub reservoir: Arc<Mutex<Reservoir>>,
    pub selection: Option<crate::select::Selection>,
    pub screen: crate::select::Screen,
    pub asks: Vec<crate::ask::Ask>,
    pub focus: Option<u64>,
    pub serving: Vec<String>,
    turn_counter: u64,
    last_stream_was_brain: bool,
    last_stream_was_heart: bool,
}

impl Message {
    pub fn plain(role: Role, content: String) -> Self {
        Self {
            role,
            content,
            images: Vec::new(),
            guest: None,
            brain: String::new(),
            heart: String::new(),
            streaming: false,
            waiting: false,
            timestamp: String::new(),
            phase: Phase::Streaming,
            current_tool: None,
            turn_id: 0,
            tool_events: Vec::new(),
        }
    }
}

fn api_tool_call(ev: &ToolEvent) -> ApiToolCall {
    ApiToolCall {
        id: ev.call_id.clone(),
        name: ev.name.clone(),
        arguments: ev.arguments.clone(),
    }
}

fn api_tool_result(ev: &ToolEvent) -> ApiMessage {
    ApiMessage {
        role: "tool".into(),
        content: ev.result.clone(),
        images: Vec::new(),
        tool_calls: Vec::new(),
        tool_call_id: ev.call_id.clone(),
        tool_result: ev.result.clone(),
    }
}

fn system_message(content: String) -> ApiMessage {
    ApiMessage {
        role: "system".into(),
        content,
        images: Vec::new(),
        tool_calls: Vec::new(),
        tool_call_id: String::new(),
        tool_result: String::new(),
    }
}

fn book_dir() -> std::path::PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
    std::path::PathBuf::from(home)
        .join(".config")
        .join("wryme")
        .join("book")
}

impl App {
    pub fn new(
        system: Option<String>,
        shops: Vec<Shop>,
        stations: Vec<Station>,
        active_station: Station,
        active_shop: Shop,
        active_origin: Option<String>,
    ) -> Self {
        Self {
            messages: Vec::new(),
            system,
            window_id: crate::windows::mint(),
            guest_queue: Vec::new(),
            in_flight: false,
            status: String::new(),
            awaiting: String::new(),
            should_quit: false,
            current_page: 0,
            scroll_row: 0,
            page_base: 0,
            wheel_accum: 0,
            view_mode: ViewMode::Page,
            last_viewport_h: 0,
            last_response_id: None,
            wire: Some(Vec::new()),
            wire_upto: 0,
            wire_pending: None,
            usage_ctx: 0,
            usage_cached: 0,
            usage_out: 0,
            voice_on: false,
            voice_muted: false,
            voice_speaker: None,
            voice_buffer: String::new(),
            accent: crate::config::accent_pref(),
            nametags: crate::config::nametags_pref(),
            shops,
            stations,
            active_station,
            active_shop,
            active_origin,
            memory: crate::shop_memory::load(),
            shop_check: None,
            shop_check_task: None,
            popup: Popup::default(),
            engine: Arc::new(Mutex::new(
                book::open_engine(&book_dir()).expect("open book"),
            )),
            reservoir: Arc::new(Mutex::new(Reservoir::load())),
            selection: None,
            screen: Vec::new(),
            asks: Vec::new(),
            focus: None,
            serving: Vec::new(),
            turn_counter: 0,
            last_stream_was_brain: false,
            last_stream_was_heart: false,
        }
    }

    pub fn is_dirty(&self) -> bool {
        let Some(origin) = &self.active_origin else {
            return false;
        };
        let Some(saved) = self.stations.iter().find(|s| s.name == *origin) else {
            return true;
        };
        saved.model != self.active_station.model
            || saved.dials != self.active_station.dials
            || saved.voice != self.active_station.voice
    }

    #[allow(clippy::too_many_arguments)]
    pub fn reconfigure(
        &mut self,
        shops: Vec<Shop>,
        stations: Vec<Station>,
        active_station: Station,
        active_shop: Shop,
        active_origin: Option<String>,
    ) {
        self.shops = shops;
        self.stations = stations;
        self.active_station = active_station;
        self.active_shop = active_shop;
        self.active_origin = active_origin;
        self.accent = crate::config::accent_pref();
        self.nametags = crate::config::nametags_pref();
        self.last_response_id = None;
        self.forget_wire();
    }

    pub fn note(&mut self, msg: impl Into<String>) {
        self.status = msg.into();
    }

    pub fn turn_shops(&self) -> Vec<Shop> {
        crate::shop::turn_shops(&self.shops, &self.active_shop, &self.active_station.model)
    }

    pub fn active_known(&self) -> bool {
        let model = &self.active_station.model;
        self.active_shop.protocol == crate::shop::Protocol::Demo
            || self.active_shop.lists(model)
            || self.memory.get(model) == Some(&self.active_shop.name)
    }

    pub fn note_undiscovered(&mut self) {
        let model = self.active_station.model.clone();
        self.note(format!(
            "{model} couldn't be discovered on any shop, you may get an error"
        ));
    }

    pub fn shop_worked(&mut self, model: &str, shop: &str) {
        if self.active_station.model == model
            && self.active_shop.name != shop
            && let Some(s) = self.shops.iter().find(|s| s.name == shop)
        {
            self.active_shop = s.clone();
            self.last_response_id = None;
            self.forget_wire();
        }
        if self.active_shop.lists(model) {
            return;
        }
        if self.memory.get(model).map(String::as_str) != Some(shop) {
            self.memory.insert(model.to_string(), shop.to_string());
            crate::shop_memory::remember(model, shop);
        }
    }

    pub fn stop_voice(&mut self) {
        if let Some(speaker) = self.voice_speaker.as_mut() {
            speaker.stop();
        }
        self.voice_buffer.clear();
    }

    pub fn mute_voice(&mut self) {
        self.stop_voice();
        self.voice_muted = true;
    }

    pub fn unmute_voice(&mut self) {
        self.voice_muted = false;
    }

    pub fn voice_is_active(&self) -> bool {
        self.voice_speaker
            .as_ref()
            .map(|s| s.is_active())
            .unwrap_or(false)
    }

    pub fn shutdown_voice(&mut self) {
        if let Some(mut speaker) = self.voice_speaker.take() {
            speaker.shutdown();
        }
        self.voice_buffer.clear();
    }

    pub fn ensure_speaker(&mut self, voice: Option<String>) {
        let same = self
            .voice_speaker
            .as_ref()
            .map(|s| s.name == voice)
            .unwrap_or(false);
        if !same {
            self.shutdown_voice();
            self.voice_speaker = Some(crate::voice::Speaker::new(voice));
        }
    }

    pub fn push_user(&mut self, content: String, images: Vec<String>) {
        self.messages.push(Message {
            role: Role::User,
            content,
            images,
            guest: None,
            brain: String::new(),
            heart: String::new(),
            streaming: false,
            waiting: false,
            timestamp: now_hhmm(),
            phase: Phase::Streaming,
            current_tool: None,
            turn_id: 0,
            tool_events: Vec::new(),
        });
        if let Some(last) = self.messages.last()
            && last.role == Role::User
            && let Ok(mut e) = self.engine.lock()
        {
            e.record_turn("user", &last.content);
        }
    }

    pub fn being(&self) -> Option<&str> {
        (self.active_shop.protocol == crate::shop::Protocol::Served).then_some(self.active_station.model.as_str())
    }

    pub fn hear(&mut self, heard: crate::ask::Inbound, reply: &crate::ask::Reply, head_empty: bool) {
        use crate::ask::{Inbound, State};
        match heard {
            Inbound::Ask(question) => {
                let head_empty = head_empty || self.being().is_some();
                self.take_ask(question, reply.clone(), head_empty);
            }
            Inbound::Taken(key) => self.asks.retain(|a| a.question.key != key),
            Inbound::Gone(key) => {
                for a in self.asks.iter_mut().filter(|a| a.question.key == key && a.is_open()) {
                    a.state = State::Gone;
                }
            }
        }
        self.settle_focus();
    }

    pub fn take_ask(&mut self, question: crate::ask::Question, reply: crate::ask::Reply, head_empty: bool) {
        let id = self.asks.last().map_or(1, |a| a.id + 1);
        let at = self.messages.len();
        self.asks.push(crate::ask::Ask::new(id, at, now_hhmm(), question, reply));
        if self.focus.is_none() && head_empty {
            self.focus = Some(id);
        }
    }

    pub fn focused_ask(&mut self) -> Option<&mut crate::ask::Ask> {
        let id = self.focus?;
        self.asks.iter_mut().find(|a| a.id == id && a.is_open())
    }

    pub fn open_asks(&self) -> usize {
        self.asks.iter().filter(|a| a.is_open()).count()
    }

    pub fn settle_focus(&mut self) {
        let open = |id: u64| self.asks.iter().any(|a| a.id == id && a.is_open());
        if self.focus.is_some_and(|id| !open(id)) {
            self.focus = self.asks.iter().find(|a| a.is_open()).map(|a| a.id);
        }
    }

    pub fn cycle_focus(&mut self) {
        let mut turns: Vec<Option<u64>> = Vec::new();
        if self.being().is_none() || self.open_asks() == 0 {
            turns.push(None);
        }
        turns.extend(self.asks.iter().filter(|a| a.is_open()).map(|a| Some(a.id)));
        let at = turns.iter().position(|t| *t == self.focus).unwrap_or(0);
        self.focus = turns[(at + 1) % turns.len()];
    }

    pub fn push_guest(&mut self, note: crate::windows::Note) {
        let crate::windows::Note { from, id, text, reply_to } = note;
        let stamp = if reply_to.trim().is_empty() {
            let id = crate::windows::receive(&from, &id);
            crate::windows::post(&from, &id, &text);
            format!("[from wryme#{from} #{id}]")
        } else {
            crate::windows::answer(&from, &reply_to, &text);
            format!("[from wryme#{from} re #{reply_to}]")
        };
        if let Ok(mut e) = self.engine.lock() {
            e.record_turn("user", &format!("{stamp} {text}"));
        }
        self.messages.push(Message {
            role: Role::User,
            content: text,
            images: Vec::new(),
            guest: Some(from),
            brain: String::new(),
            heart: String::new(),
            streaming: false,
            waiting: false,
            timestamp: now_hhmm(),
            phase: Phase::Streaming,
            current_tool: None,
            turn_id: 0,
            tool_events: Vec::new(),
        });
    }

    fn streaming_assistant(&mut self) -> Option<&mut Message> {
        self.messages
            .iter_mut()
            .rev()
            .find(|m| m.role == Role::Assistant && m.streaming)
    }

    fn open_assistant_cluster(turn_id: u64) -> Message {
        Message {
            role: Role::Assistant,
            content: String::new(),
            images: Vec::new(),
            guest: None,
            brain: String::new(),
            heart: String::new(),
            streaming: true,
            waiting: false,
            timestamp: now_hhmm(),
            phase: Phase::Streaming,
            current_tool: None,
            turn_id,
            tool_events: Vec::new(),
        }
    }

    pub fn begin_assistant(&mut self) {
        self.turn_counter += 1;
        let tid = self.turn_counter;
        self.messages.push(Self::open_assistant_cluster(tid));
    }

    pub fn append_to_last_assistant(&mut self, delta: &str) {
        if delta.is_empty() {
            return;
        }
        let idx = self
            .messages
            .iter()
            .rposition(|m| m.role == Role::Assistant && m.streaming);
        let Some(idx) = idx else { return };

        if self.last_stream_was_thinking() && !self.messages[idx].content.is_empty() {
            let tid = self.messages[idx].turn_id;
            self.messages[idx].streaming = false;
            self.messages.push(Self::open_assistant_cluster(tid));
        }
        self.last_stream_was_brain = false;
        self.last_stream_was_heart = false;

        let m = match self.messages.last_mut() {
            Some(m) => m,
            None => return,
        };
        m.content.push_str(delta);
        m.phase = Phase::Writing;
        m.current_tool = None;
    }

    fn last_stream_was_thinking(&self) -> bool {
        self.last_stream_was_brain || self.last_stream_was_heart
    }

    pub fn append_to_last_brain(&mut self, delta: &str) {
        if self.active_station.dials.thinking_hidden() {
            return;
        }
        let tid = self.turn_counter;
        if let Some(m) = self
            .messages
            .iter_mut()
            .find(|m| m.role == Role::Assistant && m.turn_id == tid)
        {
            m.brain.push_str(delta);
        }
        if let Some(m) = self.streaming_assistant() {
            m.phase = Phase::Thinking;
        }
        self.last_stream_was_brain = true;
    }

    pub fn append_to_last_heart(&mut self, delta: &str) {
        if self.active_station.dials.thinking_hidden() {
            return;
        }
        let tid = self.turn_counter;
        if let Some(m) = self
            .messages
            .iter_mut()
            .find(|m| m.role == Role::Assistant && m.turn_id == tid)
        {
            m.heart.push_str(delta);
        }
        if let Some(m) = self.streaming_assistant() {
            m.phase = Phase::Thinking;
        }
        self.last_stream_was_heart = true;
    }

    pub fn record_tool_call(&mut self, name: Option<String>) {
        if let Some(m) = self.streaming_assistant() {
            let communing = name
                .as_deref()
                .is_some_and(|n| crate::tools::is_communing_tool(n) || crate::tools::is_window_tool(n));
            m.phase = if communing {
                Phase::Communing
            } else {
                Phase::Tinkering
            };
            if let Some(n) = name {
                m.current_tool = Some(n);
            }
        }
    }

    pub fn record_tool_result(
        &mut self,
        call_id: String,
        name: String,
        arguments: String,
        result: String,
    ) {
        if let Some(m) = self.streaming_assistant() {
            m.tool_events.push(ToolEvent {
                call_id,
                name,
                arguments,
                result,
            });
            m.current_tool = None;
        }
    }

    pub fn finish_streaming(&mut self) {
        self.in_flight = false;

        let just_finished = self.messages.iter().rposition(|m| m.streaming);

        if let Some(i) = just_finished {
            let tid = self.messages[i].turn_id;

            for m in self.messages.iter_mut() {
                if m.streaming && m.turn_id == tid {
                    m.streaming = false;
                }
            }

            let joined: String = self
                .messages
                .iter()
                .filter(|m| m.role == Role::Assistant && m.turn_id == tid && !m.content.is_empty())
                .map(|m| m.content.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            if !joined.is_empty()
                && let Ok(mut e) = self.engine.lock()
            {
                e.record_turn("assistant", &joined);
            }

            let user_text = self
                .messages
                .iter()
                .rev()
                .find(|m| m.role == Role::User)
                .map(|m| m.content.as_str())
                .unwrap_or("");
            let brain_text: String = self
                .messages
                .iter()
                .filter(|m| m.role == Role::Assistant && m.turn_id == tid)
                .flat_map(|m| [m.brain.as_str(), m.heart.as_str()])
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            let tool_chars: u64 = self
                .messages
                .iter()
                .filter(|m| m.role == Role::Assistant && m.turn_id == tid)
                .map(|m| {
                    m.tool_events
                        .iter()
                        .map(|t| t.arguments.len() + t.result.len())
                        .sum::<usize>() as u64
                })
                .sum();
            if let Ok(mut res) = self.reservoir.lock() {
                res.end_turn(user_text, &brain_text, tool_chars);
            }

            let any_nonempty = self.messages.iter().any(|m| {
                m.role == Role::Assistant
                    && m.turn_id == tid
                    && (!m.content.is_empty()
                        || !m.brain.is_empty()
                        || !m.heart.is_empty()
                        || m.current_tool.is_some()
                        || !m.tool_events.is_empty())
            });
            if !any_nonempty {
                self.messages
                    .retain(|m| !(m.role == Role::Assistant && m.turn_id == tid));
                if self.status.is_empty() {
                    self.note("empty reply");
                }
            }
        }
    }

    pub fn forget_wire(&mut self) {
        self.wire = None;
        self.wire_pending = None;
    }

    pub fn hold_wire(&mut self, items: Vec<serde_json::Value>) {
        self.wire_pending = Some(items);
    }

    pub fn settle_wire(&mut self) {
        match self.wire_pending.take() {
            Some(items) => {
                self.wire = Some(items);
                self.wire_upto = self.messages.len();
            }
            None => self.wire = None,
        }
    }

    pub fn wire_for_turn(&self) -> crate::api::Wire {
        let fresh = |m: &&Message| m.role == Role::User && m.guest.is_none() && !m.streaming;
        let tail_n = match &self.wire {
            Some(_) => self
                .messages
                .iter()
                .skip(self.wire_upto)
                .filter(fresh)
                .count(),
            None => self
                .messages
                .iter()
                .rev()
                .filter(|m| !m.streaming && m.guest.is_none())
                .take_while(|m| m.role == Role::User)
                .count(),
        };
        crate::api::Wire {
            prior: self.wire.clone(),
            tail_n,
        }
    }

    pub fn api_messages(&self) -> Vec<ApiMessage> {
        let mut out = Vec::with_capacity(self.messages.len() + 1);
        if let Some(sys) = &self.system {
            out.push(system_message(sys.clone()));
        }
        if let Ok(engine) = self.engine.lock() {
            for preamble in engine.preamble() {
                out.push(system_message(preamble));
            }
        }
        let mut last_asst_turn: Option<u64> = None;
        for m in &self.messages {
            if m.streaming || m.guest.is_some() {
                continue;
            }
            if m.role == Role::Assistant
                && last_asst_turn == Some(m.turn_id)
                && out.last().map(|a| a.role.as_str()) == Some("assistant")
                && let Some(last) = out.last_mut()
            {
                if !last.content.is_empty() && !m.content.is_empty() {
                    last.content.push('\n');
                }
                last.content.push_str(&m.content);
                for ev in &m.tool_events {
                    last.tool_calls.push(api_tool_call(ev));
                }
                out.extend(m.tool_events.iter().map(api_tool_result));
                last_asst_turn = Some(m.turn_id);
                continue;
            }
            if m.role == Role::Assistant {
                last_asst_turn = Some(m.turn_id);
            }
            let (tool_calls, mut results) = if m.role == Role::Assistant {
                (
                    m.tool_events.iter().map(api_tool_call).collect(),
                    m.tool_events.iter().map(api_tool_result).collect(),
                )
            } else {
                (Vec::new(), Vec::new())
            };
            out.push(ApiMessage {
                role: match m.role {
                    Role::User => "user",
                    Role::Assistant => "assistant",
                }
                .into(),
                content: m.content.clone(),
                images: if m.role == Role::User {
                    m.images.clone()
                } else {
                    Vec::new()
                },
                tool_calls,
                tool_call_id: String::new(),
                tool_result: String::new(),
            });
            out.append(&mut results);
        }
        let clip = self.active_station.dials.tinker_clip;
        if clip != crate::station::TinkerVal::All {
            for m in &mut out {
                if m.role == "tool" {
                    let clipped = clip.clip(&m.content);
                    m.content = clipped.clone();
                    m.tool_result = clipped;
                }
            }
        }
        if let Ok(mut engine) = self.engine.lock()
            && let Some(prod) = engine.take_prod()
        {
            out.push(system_message(prod));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_app() -> App {
        let mut app = App::new(
            None,
            vec![Shop::demo()],
            vec![Station::demo()],
            Station::demo(),
            Shop::demo(),
            None,
        );
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("wryme_app_{}_{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        app.engine = Arc::new(Mutex::new(book::open_engine(&dir).unwrap()));
        app
    }

    fn ask_in(app: &mut App, prompt: &str, head_empty: bool) -> tokio::sync::mpsc::UnboundedReceiver<(String, crate::ask::Said)> {
        let (reply, rx) = tokio::sync::mpsc::unbounded_channel();
        let question = crate::ask::Question {
            key: format!("k-{prompt}"),
            model: "human".into(),
            from: "planner".into(),
            prompt: prompt.into(),
        };
        app.take_ask(question, reply, head_empty);
        rx
    }

    #[test]
    fn an_ask_takes_the_cursor_only_from_an_empty_head() {
        let mut app = test_app();
        let _ra = ask_in(&mut app, "one?", false);
        assert_eq!(app.focus, None);
        let _rb = ask_in(&mut app, "two?", true);
        assert_eq!(app.focus, Some(2));
        assert_eq!(app.open_asks(), 2);
    }

    #[test]
    fn tab_walks_the_open_turns_and_an_answer_moves_on() {
        let mut app = test_app();
        let _ra = ask_in(&mut app, "one?", true);
        let _rb = ask_in(&mut app, "two?", true);
        assert_eq!(app.focus, Some(1));
        app.cycle_focus();
        assert_eq!(app.focus, Some(2));
        app.cycle_focus();
        assert_eq!(app.focus, None);
        app.cycle_focus();
        assert_eq!(app.focus, Some(1));
        let ask = app.focused_ask().unwrap();
        ask.draft.insert_str("yes");
        assert!(ask.finish());
        app.settle_focus();
        assert_eq!(app.focus, Some(2));
    }

    fn being_human(app: &mut App) {
        app.active_shop = Shop {
            protocol: crate::shop::Protocol::Served,
            models: vec!["human".into()],
            ..Shop::demo()
        };
        app.active_station.model = "human".into();
    }

    #[test]
    fn a_window_on_a_served_model_is_being_it() {
        let mut app = test_app();
        assert_eq!(app.being(), None);
        being_human(&mut app);
        assert_eq!(app.being(), Some("human"));
    }

    #[test]
    fn a_taken_ask_disappears_and_a_gone_one_stays_marked() {
        let mut app = test_app();
        being_human(&mut app);
        let (reply, _rx) = tokio::sync::mpsc::unbounded_channel();
        let heard = |key: &str| {
            crate::ask::Inbound::Ask(crate::ask::Question {
                key: key.into(),
                model: "human".into(),
                from: "planner".into(),
                prompt: "hi?".into(),
            })
        };
        app.hear(heard("a1"), &reply, false);
        app.hear(heard("a2"), &reply, false);
        assert_eq!(app.focus, Some(1));
        app.hear(crate::ask::Inbound::Taken("a1".into()), &reply, false);
        assert_eq!(app.asks.len(), 1);
        assert_eq!(app.focus, Some(2));
        app.hear(crate::ask::Inbound::Gone("a2".into()), &reply, false);
        assert_eq!(app.asks[0].state, crate::ask::State::Gone);
        assert_eq!(app.focus, None);
    }

    #[test]
    fn tab_skips_the_head_while_being_a_model_with_asks_open() {
        let mut app = test_app();
        being_human(&mut app);
        let _ra = ask_in(&mut app, "one?", true);
        let _rb = ask_in(&mut app, "two?", true);
        app.cycle_focus();
        assert_eq!(app.focus, Some(2));
        app.cycle_focus();
        assert_eq!(app.focus, Some(1));
    }

    #[test]
    fn asks_stay_off_the_station_wire() {
        let mut app = test_app();
        app.push_user("hi".into(), vec![]);
        let _ra = ask_in(&mut app, "one?", true);
        assert_eq!(app.asks[0].at, 1);
        assert_eq!(app.api_messages().iter().filter(|m| m.role == "user").count(), 1);
        assert_eq!(app.wire_for_turn().tail_n, 1);
    }

    #[test]
    fn a_turns_wire_log_is_kept_and_only_new_user_turns_are_tail() {
        let mut app = test_app();
        app.push_user("hi".into(), vec![]);
        assert_eq!(app.wire_for_turn().tail_n, 1);
        app.begin_assistant();
        app.hold_wire(vec![
            serde_json::json!({ "type": "reasoning", "encrypted_content": "gAAAA" }),
        ]);
        app.settle_wire();
        assert_eq!(app.wire.as_ref().map(Vec::len), Some(1));
        assert_eq!(app.wire_for_turn().tail_n, 0);
        app.push_user("again".into(), vec![]);
        let wire = app.wire_for_turn();
        assert_eq!(wire.tail_n, 1);
        assert_eq!(wire.prior.unwrap()[0]["encrypted_content"], "gAAAA");
    }

    #[test]
    fn a_turn_without_a_wire_log_or_a_switch_falls_back_to_messages() {
        let mut app = test_app();
        app.push_user("hi".into(), vec![]);
        app.begin_assistant();
        app.settle_wire();
        assert!(
            app.wire.is_none(),
            "chat/demo/error turns leave no trustworthy log"
        );
        app.push_user("again".into(), vec![]);
        assert!(app.wire_for_turn().prior.is_none());
        app.hold_wire(vec![]);
        app.settle_wire();
        assert!(app.wire.is_some(), "a rebuilt turn re-seeds the log");
        app.hold_wire(vec![serde_json::json!({})]);
        app.forget_wire();
        app.settle_wire();
        assert!(app.wire.is_none(), "a switch drops even a pending log");
    }

    #[test]
    fn window_tools_show_communing() {
        let mut app = test_app();
        app.begin_assistant();
        app.record_tool_call(Some(crate::tools::WRYME_MSG_RPLY.into()));
        assert_eq!(app.messages.last().unwrap().phase, Phase::Communing);
        app.record_tool_call(Some("zsh".into()));
        assert_eq!(app.messages.last().unwrap().phase, Phase::Tinkering);
    }

    #[test]
    fn guest_note_rides_as_paired_resv_not_user_turn() {
        let mut app = test_app();
        app.push_guest(crate::windows::Note {
            from: "a0cd".into(),
            id: "m3".into(),
            text: "radius of the sun?".into(),
            reply_to: String::new(),
        });
        app.push_guest(crate::windows::Note {
            from: "03a0".into(),
            id: "m8".into(),
            text: "about 696,000 km".into(),
            reply_to: "m2".into(),
        });
        let bubbles: Vec<&str> = app
            .messages
            .iter()
            .filter(|m| m.guest.is_some())
            .map(|m| m.content.as_str())
            .collect();
        assert_eq!(bubbles, ["radius of the sun?", "about 696,000 km"]);
        app.begin_assistant();
        app.record_tool_result(
            "resv_m9".into(),
            crate::tools::WRYME_MSG_RESV.into(),
            "{}".into(),
            "wryme#a0cd sent #m5: radius of the sun?".into(),
        );
        app.append_to_last_assistant("answered wryme#a0cd");
        app.finish_streaming();
        let msgs = app.api_messages();
        assert!(!msgs.iter().any(|m| m.role == "user"));
        let call = msgs
            .iter()
            .position(|m| m.tool_calls.iter().any(|c| c.id == "resv_m9"))
            .unwrap();
        assert_eq!(msgs[call].role, "assistant");
        let result = msgs
            .iter()
            .position(|m| m.role == "tool" && m.tool_call_id == "resv_m9")
            .unwrap();
        assert!(result > call);
        assert!(msgs[result].tool_result.contains("radius"));
        let _ = std::fs::remove_dir_all(
            std::env::temp_dir().join(format!("wryme_app_{}", std::process::id())),
        );
    }

    #[test]
    fn a_failed_turn_keeps_what_it_delivered() {
        let mut app = test_app();
        app.begin_assistant();
        app.record_tool_result(
            "check_17".into(),
            crate::tools::check_name(),
            "{\"id\":17}".into(),
            "job 17 finished (exit 0)".into(),
        );
        app.finish_streaming();
        let msgs = app.api_messages();
        let call = msgs
            .iter()
            .position(|m| m.tool_calls.iter().any(|c| c.id == "check_17"))
            .expect("the delivered call survives a turn with no reply");
        assert!(
            msgs[call + 1..]
                .iter()
                .any(|m| m.role == "tool" && m.tool_result.contains("job 17 finished"))
        );
        app.begin_assistant();
        app.finish_streaming();
        assert!(
            !app.api_messages()
                .iter()
                .any(|m| m.role == "assistant" && m.tool_calls.is_empty() && m.content.is_empty()),
            "a turn with nothing in it is still dropped"
        );
        let _ = std::fs::remove_dir_all(
            std::env::temp_dir().join(format!("wryme_app_{}", std::process::id())),
        );
    }

    #[test]
    fn stream_deltas_concatenate_verbatim() {
        let mut app = test_app();
        app.begin_assistant();
        for d in ["Hello", ",", " world", "!", " un", "der"] {
            app.append_to_last_assistant(d);
        }
        let joined: String = app
            .messages
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("");
        assert_eq!(joined, "Hello, world! under");
        let _ = std::fs::remove_dir_all(
            std::env::temp_dir().join(format!("wryme_app_{}", std::process::id())),
        );
    }
}
