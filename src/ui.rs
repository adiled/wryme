use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap},
};
use unicode_width::UnicodeWidthStr;

use crate::app::{App, Message, Phase, Role, ViewMode};
use crate::input::Input;
use crate::popup;
use crate::shop::Protocol;

const ERROR_BOX_MAX_ROWS: usize = 8;

pub fn draw(f: &mut Frame, app: &mut App, input: &Input) {
    let area = f.area();
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1)])
        .split(area);
    let (messages_chunk, status_chunk) = (chunks[0], chunks[1]);

    let msg_width = messages_chunk.width;
    let Book { lines, caret, reply_end } = book(app, input, msg_width);
    let caret = caret.map(|(line, col)| (wrapped_row_count(&lines[..line], msg_width), col));
    let messages_para = Paragraph::new(Text::from(lines.clone()))
        .wrap(Wrap { trim: false })
        .block(Block::default().borders(Borders::NONE));

    let viewport_h = messages_chunk.height as usize;
    app.last_viewport_h = viewport_h;
    let total_rows = wrapped_row_count(&lines, messages_chunk.width);
    let base = reply_end.filter(|&end| viewport_h > 0 && end > viewport_h).unwrap_or(0);
    app.page_base = base;
    let trigger = page_trigger(base, viewport_h);
    let n_pages = if total_rows == 0 || viewport_h == 0 {
        1
    } else {
        total_rows.div_ceil(viewport_h)
    };
    let mut page = app.current_page.min(n_pages.saturating_sub(1));
    if base > 0 && page >= 1 && viewport_h > 0 {
        let max_page = if base >= total_rows {
            1
        } else {
            (total_rows - base).div_ceil(viewport_h).max(1)
        };
        page = page.min(max_page).min(n_pages.saturating_sub(1).max(1));
    }
    app.current_page = page;

    let max_scroll = total_rows.saturating_sub(1);
    let scroll_offset = match app.view_mode {
        ViewMode::Page => {
            if base == 0 || page >= 1 {
                page_offset(base, page, 0, viewport_h)
            } else {
                app.scroll_row = app.scroll_row.min(trigger).min(max_scroll);
                app.scroll_row
            }
        }
        ViewMode::Scroll => {
            app.scroll_row = app.scroll_row.min(max_scroll);
            app.scroll_row
        }
    };
    let scroll_y = scroll_offset.min(u16::MAX as usize) as u16;

    f.render_widget(messages_para.scroll((scroll_y, 0)), messages_chunk);
    if let Some((row, col)) = caret
        && row >= scroll_offset
        && row - scroll_offset < viewport_h
        && col < messages_chunk.width
    {
        f.set_cursor_position(Position {
            x: messages_chunk.x + col,
            y: messages_chunk.y + (row - scroll_offset) as u16,
        });
    }

    let dot = " • ";
    let is_demo = app.active_shop.protocol == Protocol::Demo;
    let dirty = app.is_dirty();
    let station_label = match (&app.active_origin, dirty) {
        (Some(origin), true) => format!("tuned from {}", origin),
        (Some(origin), false) => origin.clone(),
        (None, _) => app.active_station.name.clone(),
    };
    let station_color = if is_demo {
        Color::Yellow
    } else if dirty {
        Color::Magenta
    } else {
        app.accent
    };
    let mut pieces = vec![
        Span::styled(
            crate::windows::tag(&app.window_id),
            Style::default().fg(app.accent),
        ),
        Span::raw(dot),
        Span::styled(
            format!("station: {}", station_label),
            Style::default().fg(station_color),
        ),
        Span::styled(
            format!(" via {}", app.active_shop.name),
            Style::default().fg(Color::DarkGray),
        ),
    ];
    #[cfg(feature = "reservoir")]
    {
        let heart_score = app
            .reservoir
            .lock()
            .ok()
            .map(|r| r.static_figure())
            .unwrap_or(0);
        let ht = heart_tilt(heart_score);
        let heart_color = hue_lit(120.0 * (1.0 - ht));
        pieces.push(Span::styled(format!(" {HEART_MARK} "), heart_color));
    }
    #[cfg(not(feature = "reservoir"))]
    {
        pieces.push(Span::raw(dot));
    }
    if !app.serving.is_empty() {
        let who = app.serving.join(", ");
        let label = match app.open_asks() {
            0 => format!("serving {who}"),
            n => format!("serving {who} ({n})"),
        };
        pieces.push(Span::styled(label, Style::default().fg(app.accent)));
        pieces.push(Span::raw(dot));
    }
    pieces.push(Span::raw(format!("{} msg", app.messages.len())));
    if app.voice_on {
        pieces.push(Span::raw(dot));
        pieces.push(Span::styled("voice", Style::default().fg(app.accent)));
    }
    if !app.messages.is_empty() {
        pieces.push(Span::raw(dot));
        match app.view_mode {
            ViewMode::Page => {
                pieces.push(Span::styled(
                    format!("page {}/{}", page + 1, n_pages),
                    Style::default().fg(if n_pages > 1 {
                        app.accent
                    } else {
                        Color::DarkGray
                    }),
                ));
            }
            ViewMode::Scroll => {
                pieces.push(Span::styled(
                    if scroll_offset == 0 {
                        "scroll (top)".to_string()
                    } else {
                        format!("scroll +{}", scroll_offset)
                    },
                    Style::default().fg(app.accent),
                ));
            }
        }
    }
    let esc = if app.voice_is_active() {
        "esc quiet"
    } else if app.in_flight {
        "esc interrupt"
    } else {
        ""
    };
    if !esc.is_empty() {
        pieces.push(Span::raw(dot));
        pieces.push(Span::styled(esc, Style::default().fg(Color::DarkGray)));
    }
    pieces.push(Span::raw(dot));
    pieces.push(Span::styled(
        app.status.clone(),
        Style::default().fg(if is_error_status(&app.status) {
            Color::Red
        } else {
            Color::Gray
        }),
    ));
    let used = app.usage_ctx + app.usage_out;
    let mut trailer: Vec<Span<'static>> = Vec::new();
    if used > 0 {
        let fill = app
            .reservoir
            .lock()
            .ok()
            .and_then(|r| r.dip(&app.active_station.name))
            .unwrap_or(0.0);
        let color = if fill >= 0.5 {
            let t = ((fill - 0.5) / 0.5).clamp(0.0, 1.0);
            Color::Rgb(255, (255.0 * (1.0 - t)) as u8, 0)
        } else {
            Color::DarkGray
        };
        trailer.push(Span::styled(format_k(used), Style::default().fg(color)));
        if let Some(pct) = cache_pct(app.usage_cached, app.usage_ctx) {
            let cache_color = if pct >= 50 {
                Color::DarkGray
            } else if pct > 0 {
                Color::Yellow
            } else {
                Color::Red
            };
            trailer.push(Span::styled(
                format!(" cache {pct}%"),
                Style::default().fg(cache_color),
            ));
        }
    }
    if !trailer.is_empty() {
        let left_w: usize = pieces
            .iter()
            .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
            .sum();
        let tr_w: usize = trailer
            .iter()
            .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
            .sum();
        let bar_w = status_chunk.width as usize;
        if bar_w > left_w + tr_w + 2 {
            pieces.push(Span::raw(" ".repeat(bar_w - left_w - tr_w)));
        } else {
            pieces.push(Span::raw("  "));
        }
        pieces.extend(trailer);
    }
    let status = Paragraph::new(Line::from(pieces)).style(Style::default().fg(Color::Gray));
    f.render_widget(status, status_chunk);

    if is_error_status(&app.status) {
        draw_error_overlay(f, area, status_chunk, &app.status);
    }

    if app.popup.mode != popup::Mode::Closed {
        crate::popup_ui::draw(f, app);
    }

    paint_selection(f, app);
}

fn paint_selection(f: &mut Frame, app: &mut App) {
    let Some(sel) = app.selection else {
        return;
    };
    if sel.is_empty() {
        return;
    }
    let buf = f.buffer_mut();
    let area = buf.area;
    if area.width == 0 || area.height == 0 {
        return;
    }
    app.screen = (0..area.height)
        .map(|y| {
            (0..area.width)
                .map(|x| buf[(x, y)].symbol().to_string())
                .collect()
        })
        .collect();
    let (s, e) = sel.bounds();
    let last_row = e.row.min(area.height - 1);
    for y in s.row..=last_row {
        let col_start = if y == s.row { s.col } else { 0 };
        let col_end = if y == e.row { e.col } else { area.width - 1 };
        for x in col_start..=col_end.min(area.width - 1) {
            buf[(x, y)].modifier |= Modifier::REVERSED;
        }
    }
}

fn cache_pct(cached: u64, input: u64) -> Option<u64> {
    (input > 0 && cached > 0).then(|| (cached * 100 / input).min(100))
}

fn format_k(n: u64) -> String {
    if n < 1000 {
        return n.to_string();
    }
    if n < 999_500 {
        return format!("{}K", (n + 500) / 1000);
    }
    format!("{}M", (n + 500_000) / 1_000_000)
}

fn is_error_status(s: &str) -> bool {
    s.starts_with("error")
        || s.starts_with("upstream")
        || s.starts_with("stopped:")
        || s.starts_with("save failed")
        || s.starts_with("update failed")
}

#[cfg(feature = "reservoir")]
fn heart_tilt(score: u32) -> f64 {
    const NEUTRAL: f64 = 50.0;
    let top = crate::reservoir::STATIC_BOT_SCORE as f64;
    ((score as f64 - NEUTRAL) / (top - NEUTRAL)).clamp(0.0, 1.0)
}

#[cfg(feature = "reservoir")]
fn hue_lit(hue: f64) -> Color {
    const LIGHTNESS: f64 = 0.45;
    const SATURATION: f64 = 0.85;
    const HUE_SECTOR_DEGREES: f64 = 60.0;

    let l = LIGHTNESS;
    let s = SATURATION;
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((hue / HUE_SECTOR_DEGREES) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match (hue.rem_euclid(360.0) / HUE_SECTOR_DEGREES).floor() as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    Color::Rgb(
        ((r + m) * 255.0) as u8,
        ((g + m) * 255.0) as u8,
        ((b + m) * 255.0) as u8,
    )
}

fn draw_error_overlay(f: &mut Frame, area: Rect, status_chunk: Rect, msg: &str) {
    let box_w = (area.width / 2).clamp(24, area.width.max(24)) as usize;
    let inner_w = box_w.saturating_sub(4).max(10);
    let mut rows = wrap_words(msg, inner_w);
    if rows.is_empty() {
        rows.push(String::new());
    }
    rows.truncate(ERROR_BOX_MAX_ROWS);
    let box_h = (rows.len() + 2) as u16;
    let x = area.width.saturating_sub(box_w as u16);
    let y = status_chunk.y.saturating_sub(box_h).max(area.y);
    let err_area = Rect {
        x,
        y,
        width: box_w as u16,
        height: box_h.min(status_chunk.y.saturating_sub(area.y).max(3)),
    };
    if err_area.width < 12 || err_area.height < 3 {
        return;
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(Color::Red))
        .title(Span::styled(" error ", Style::default().fg(Color::Red)));
    let text = Text::from(
        rows.into_iter()
            .map(|r| Line::from(Span::styled(r, Style::default().fg(Color::Red))))
            .collect::<Vec<_>>(),
    );
    f.render_widget(Clear, err_area);
    f.render_widget(Paragraph::new(text).block(block), err_area);
}

fn wrap_words(s: &str, width: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let push = |out: &mut Vec<String>, cur: &mut String| {
        if !cur.is_empty() {
            out.push(std::mem::take(cur));
        }
    };
    for word in s.split_whitespace() {
        let mut w = word;
        while unicode_width::UnicodeWidthStr::width(w) > width {
            let cut = cut_at_width(w, width.saturating_sub(1));
            if !cur.is_empty() {
                push(&mut out, &mut cur);
            }
            out.push(format!("{cut}-"));
            w = &w[cut.len()..];
        }
        let sep = if cur.is_empty() { 0 } else { 1 };
        if unicode_width::UnicodeWidthStr::width(cur.as_str())
            + sep
            + unicode_width::UnicodeWidthStr::width(w)
            > width
        {
            push(&mut out, &mut cur);
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(w);
    }
    push(&mut out, &mut cur);
    out
}

fn cut_at_width(s: &str, width: usize) -> &str {
    let mut w = 0usize;
    let mut end = 0usize;
    for (i, c) in s.char_indices() {
        let cw = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
        if w + cw > width {
            break;
        }
        w += cw;
        end = i + c.len_utf8();
    }
    &s[..end]
}

fn thinking_block(out: &mut Vec<Line<'static>>, label: &str, text: &str, cursor: bool, gap: bool) {
    if gap {
        out.push(Line::from(""));
    }
    let body = Style::default()
        .fg(Color::DarkGray)
        .add_modifier(Modifier::ITALIC);
    out.push(Line::from(Span::styled(
        label.to_string(),
        body.add_modifier(Modifier::BOLD),
    )));
    let last_idx = text.split('\n').count().saturating_sub(1);
    for (i, raw) in text.split('\n').enumerate() {
        if i == last_idx && cursor {
            out.push(Line::from(vec![
                Span::styled(raw.to_string(), body),
                Span::styled("▌", Style::default().fg(Color::DarkGray)),
            ]));
        } else {
            out.push(Line::from(Span::styled(raw.to_string(), body)));
        }
    }
}

fn push_message(
    out: &mut Vec<Line<'static>>,
    msg: &Message,
    area_width: u16,
    accent: Color,
    nametags: crate::config::NametagMode,
    thinking_live: bool,
) -> usize {
    let role_color = match msg.role {
        Role::User => Color::Green,
        Role::Assistant => Color::Magenta,
    };
    if nametags == crate::config::NametagMode::Inlined {
        return push_message_inlined(out, msg, area_width, role_color, accent, thinking_live);
    }

    let role_text = match (&msg.role, &msg.guest) {
        (Role::User, Some(from)) => format!("guest@{from}"),
        (Role::User, None) => "you".to_string(),
        (Role::Assistant, _) => "assistant".to_string(),
    };
    let start = out.len();

    let mut header: Vec<Span<'static>> = vec![Span::styled(
        role_text,
        Style::default().fg(role_color).add_modifier(Modifier::BOLD),
    )];
    if msg.streaming {
        let hidden = msg
            .current_tool
            .as_ref()
            .map(|n| crate::tools::is_hidden_tool(n))
            .unwrap_or(false);
        let bookish = msg
            .current_tool
            .as_ref()
            .map(|n| crate::tools::is_book_tool(n))
            .unwrap_or(false);
        let label = match (msg.phase, hidden, bookish) {
            (Phase::Writing, ..) => Some("  writing…"),
            (Phase::Thinking, ..) => Some("  thinking…"),
            (Phase::Communing, ..) => Some("  communing…"),
            (Phase::Tinkering, false, _) => Some("  tinkering…"),
            (Phase::Tinkering, true, true) => Some("  reminiscing…"),
            (Phase::Tinkering, true, false) => None,
            (Phase::Streaming, ..) => None,
        };
        if let Some(l) = label {
            header.push(Span::styled(
                l.to_string(),
                Style::default().fg(Color::DarkGray),
            ));
        }
    }

    if msg.waiting {
        header.push(Span::styled(
            "  waiting…".to_string(),
            Style::default().fg(Color::DarkGray),
        ));
    }

    let tool_span: Option<Span<'static>> = if msg.streaming {
        msg.current_tool
            .as_ref()
            .filter(|name| !crate::tools::is_hidden_tool(name))
            .map(|name| {
                Span::styled(
                    name.clone(),
                    Style::default()
                        .fg(accent)
                        .add_modifier(Modifier::BOLD),
                )
            })
    } else {
        None
    };
    let ts_span = Span::styled(msg.timestamp.clone(), Style::default().fg(Color::DarkGray));

    let left_width: usize = header
        .iter()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
        .sum();
    let tool_width = tool_span
        .as_ref()
        .map(|s| UnicodeWidthStr::width(s.content.as_ref()) + 2)
        .unwrap_or(0);
    let ts_width = UnicodeWidthStr::width(msg.timestamp.as_str());
    let pad = (area_width as usize)
        .saturating_sub(left_width + tool_width + ts_width)
        .max(1);
    header.push(Span::raw(" ".repeat(pad)));
    if let Some(t) = tool_span {
        header.push(t);
        header.push(Span::raw("  "));
    }
    header.push(ts_span);
    out.push(Line::from(header));

    let has_reply = !msg.content.is_empty();
    let has_brain = !msg.brain.is_empty();
    let has_heart = !msg.heart.is_empty();
    let cursor_in_reply = msg.streaming && has_reply;
    let cursor_in_brain = msg.streaming && !has_reply && has_brain;
    let cursor_in_heart = msg.streaming && !has_reply && !has_brain && has_heart;
    let cursor_orphan = msg.streaming && !has_reply && !has_brain && !has_heart;

    if cursor_orphan {
        out.push(Line::from(Span::styled(
            "▌",
            Style::default().fg(Color::DarkGray),
        )));
    }

    if has_reply {
        match msg.role {
            Role::Assistant => {
                out.extend(crate::md::render(&msg.content, cursor_in_reply));
            }
            Role::User => {
                for img in &msg.images {
                    out.push(Line::from(Span::styled(
                        format!("📷 attached: {img}"),
                        Style::default().fg(Color::DarkGray),
                    )));
                }
                let last_idx = msg.content.split('\n').count().saturating_sub(1);
                for (i, raw) in msg.content.split('\n').enumerate() {
                    if i == last_idx && cursor_in_reply {
                        out.push(Line::from(vec![
                            Span::raw(raw.to_string()),
                            Span::styled("▌", Style::default().fg(Color::DarkGray)),
                        ]));
                    } else {
                        out.push(Line::from(raw.to_string()));
                    }
                }
            }
        }
    }

    let reply_rows = out.len() - start;

    if has_brain {
        thinking_block(out, "brain", &msg.brain, cursor_in_brain, has_reply);
    }

    if has_heart {
        thinking_block(
            out,
            "heart",
            &msg.heart,
            cursor_in_heart,
            has_reply || has_brain,
        );
    }
    reply_rows
}

const INLINE_LEFT: usize = 2;
const INLINE_RIGHT: usize = 6;
const BRAIN_MARK: &str = "✶";
const HEART_MARK: &str = "\u{2764}\u{FE0E}";
const USER_MARK: &str = "\u{23F9}\u{FE0E}";

fn inline_icon(msg: &Message) -> (&'static str, bool) {
    if msg.role == Role::User {
        return (USER_MARK, false);
    }
    if !msg.streaming {
        return ("⌃", false);
    }
    let tool = msg.current_tool.as_deref();
    let hidden = tool.is_some_and(crate::tools::is_hidden_tool);
    let bookish = tool.is_some_and(crate::tools::is_book_tool);
    match msg.phase {
        Phase::Thinking => ("✦", true),
        Phase::Tinkering if hidden && bookish => ("಄", false),
        Phase::Tinkering | Phase::Communing => ("‣", true),
        Phase::Writing | Phase::Streaming => ("⬩", true),
    }
}

fn blink_on() -> bool {
    ((crate::platform::unix_secs() * 2.0) as u64).is_multiple_of(2)
}

fn thinking_turn(messages: &[Message]) -> Option<u64> {
    messages
        .iter()
        .rev()
        .find(|m| m.role == Role::Assistant && m.streaming && m.phase == Phase::Thinking)
        .map(|m| m.turn_id)
}

fn push_message_inlined(
    out: &mut Vec<Line<'static>>,
    msg: &Message,
    area_width: u16,
    role_color: Color,
    accent: Color,
    thinking_live: bool,
) -> usize {
    let width = area_width as usize;
    let dim = Style::default().fg(Color::DarkGray);
    let tool = msg
        .current_tool
        .as_deref()
        .filter(|n| msg.streaming && !crate::tools::is_hidden_tool(n));
    let (right, right_style) = match (msg.waiting, tool) {
        (true, _) => ("waiting…", dim),
        (false, Some(t)) => (t, Style::default().fg(accent).add_modifier(Modifier::BOLD)),
        _ => (msg.timestamp.as_str(), dim),
    };
    let right_w = INLINE_RIGHT.max(UnicodeWidthStr::width(right) + 1);
    let text_w = width.saturating_sub(INLINE_LEFT + right_w).max(1);
    let cursor = || Span::styled("▌", dim);

    let has_reply = !msg.content.is_empty();
    let has_brain = !msg.brain.is_empty();
    let has_heart = !msg.heart.is_empty();
    let cursor_in_reply = msg.streaming && has_reply;
    let cursor_in_brain = msg.streaming && !has_reply && has_brain;
    let cursor_in_heart = msg.streaming && !has_reply && !has_brain && has_heart;
    let cursor_orphan = msg.streaming && !has_reply && !has_brain && !has_heart;

    let mut rows: Vec<Line<'static>> = Vec::new();
    if cursor_orphan {
        rows.push(Line::from(cursor()));
    }
    if has_reply {
        match msg.role {
            Role::Assistant => {
                for line in crate::md::render(&msg.content, cursor_in_reply) {
                    rows.extend(wrap_line(line, text_w));
                }
            }
            Role::User => {
                for img in &msg.images {
                    let line = Line::from(Span::styled(format!("📷 attached: {img}"), dim));
                    rows.extend(wrap_line(line, text_w));
                }
                let last_idx = msg.content.split('\n').count().saturating_sub(1);
                for (i, raw) in msg.content.split('\n').enumerate() {
                    let mut spans = vec![Span::raw(raw.to_string())];
                    if let (0, Some(from)) = (i, &msg.guest) {
                        spans.insert(0, Span::styled(format!("@{from} "), Style::default().fg(role_color)));
                    }
                    if i == last_idx && cursor_in_reply {
                        spans.push(cursor());
                    }
                    rows.extend(wrap_line(Line::from(spans), text_w));
                }
            }
        }
    }
    let reply_rows = rows.len().max(1);

    let thinking = dim.add_modifier(Modifier::ITALIC);
    let mut labels: Vec<(usize, &str)> = Vec::new();
    for (text, cur, label) in [
        (&msg.brain, cursor_in_brain, BRAIN_MARK),
        (&msg.heart, cursor_in_heart, HEART_MARK),
    ] {
        if text.is_empty() {
            continue;
        }
        if !rows.is_empty() {
            rows.push(Line::from(""));
        }
        labels.push((rows.len(), label));
        let last_idx = text.split('\n').count().saturating_sub(1);
        for (i, raw) in text.split('\n').enumerate() {
            let mut spans = vec![Span::styled(raw.to_string(), thinking)];
            if i == last_idx && cur {
                spans.push(cursor());
            }
            rows.extend(wrap_line(Line::from(spans), text_w));
        }
    }
    if rows.is_empty() {
        rows.push(Line::from(""));
    }

    let lit = blink_on();
    let (icon, blinks) = inline_icon(msg);
    let icon_w = UnicodeWidthStr::width(icon);
    let icon = if blinks && !lit {
        " ".repeat(icon_w)
    } else {
        icon.to_string()
    };
    let marks_lit = lit || !thinking_live;
    for (i, row) in rows.into_iter().enumerate() {
        let row_w = row.width();
        let label = labels.iter().find(|(at, _)| *at == i).map(|(_, l)| *l);
        let (mark, mark_w, mark_style) = match label {
            Some(label) => {
                let label_w = UnicodeWidthStr::width(label);
                let label = if marks_lit { label.to_string() } else { " ".repeat(label_w) };
                (label, label_w, thinking.add_modifier(Modifier::BOLD))
            }
            None if i == 0 => (
                icon.clone(),
                icon_w,
                Style::default().fg(role_color).add_modifier(Modifier::BOLD),
            ),
            None => (String::new(), 0, Style::default()),
        };
        let mut spans: Vec<Span<'static>> = Vec::with_capacity(row.spans.len() + 4);
        spans.push(Span::styled(mark, mark_style));
        spans.push(Span::raw(" ".repeat(INLINE_LEFT.saturating_sub(mark_w).max(1))));
        spans.extend(row.spans);
        if i == 0 && !right.is_empty() {
            let used = INLINE_LEFT + row_w + UnicodeWidthStr::width(right);
            spans.push(Span::raw(" ".repeat(width.saturating_sub(used).max(1))));
            spans.push(Span::styled(right.to_string(), right_style));
        }
        if msg.waiting {
            for span in &mut spans {
                span.style = span.style.add_modifier(Modifier::DIM);
            }
        }
        out.push(Line::from(spans));
    }
    reply_rows
}

fn wrap_line(line: Line<'static>, width: usize) -> Vec<Line<'static>> {
    use unicode_width::UnicodeWidthChar;
    let cw = |c: char| c.width().unwrap_or(0);
    let width = width.max(1);
    let base = line.style;
    let cells = line.spans.iter().flat_map(|s| {
        let style = base.patch(s.style);
        s.content.chars().map(move |c| (c, style))
    });

    let mut rows: Vec<Vec<(char, Style)>> = Vec::new();
    let mut cur: Vec<(char, Style)> = Vec::new();
    let mut cur_w = 0usize;
    for (c, style) in cells {
        if cur_w + cw(c) > width && !cur.is_empty() {
            if c == ' ' {
                rows.push(std::mem::take(&mut cur));
                cur_w = 0;
                continue;
            }
            let brk = cur
                .iter()
                .rposition(|(ch, _)| *ch == ' ')
                .filter(|&i| cur[..i].iter().any(|(ch, _)| *ch != ' '));
            let rest = match brk {
                Some(i) => {
                    let rest = cur.split_off(i + 1);
                    cur.pop();
                    rest
                }
                None => Vec::new(),
            };
            rows.push(std::mem::replace(&mut cur, rest));
            cur_w = cur.iter().map(|(ch, _)| cw(*ch)).sum();
        }
        cur.push((c, style));
        cur_w += cw(c);
    }
    rows.push(cur);

    rows.into_iter()
        .map(|row| {
            let mut spans: Vec<Span<'static>> = Vec::new();
            for (c, style) in row {
                match spans.last_mut() {
                    Some(last) if last.style == style => last.content.to_mut().push(c),
                    _ => spans.push(Span::styled(c.to_string(), style)),
                }
            }
            Line::from(spans)
        })
        .collect()
}

fn wrapped_row_count(lines: &[Line<'_>], area_width: u16) -> usize {
    let aw = (area_width as usize).max(1);
    let mut total = 0usize;
    for line in lines {
        let w: usize = line
            .spans
            .iter()
            .map(|s| UnicodeWidthStr::width(s.content.as_ref()))
            .sum();
        total += if w == 0 { 1 } else { w.div_ceil(aw) };
    }
    total
}

struct Book {
    lines: Vec<Line<'static>>,
    caret: Option<(usize, u16)>,
    reply_end: Option<usize>,
}

fn book(app: &App, input: &Input, width: u16) -> Book {
    let (mut lines, mut caret) = head_lines(app, input, width);
    let live = thinking_turn(&app.messages);
    let newest = app.messages.len();
    let mut asks = app.asks.iter().rev().peekable();
    let mut reply_end = None;
    for (i, msg) in app.messages.iter().enumerate().rev() {
        while let Some(a) = asks.next_if(|a| a.at > i) {
            caret = push_ask(&mut lines, a, app, width).or(caret);
        }
        let start = lines.len();
        let thinking_live = live == Some(msg.turn_id);
        let reply_rows = push_message(&mut lines, msg, width, app.accent, app.nametags, thinking_live);
        if i + 1 == newest && msg.role == Role::Assistant && !msg.content.is_empty() {
            reply_end = Some(wrapped_row_count(&lines[..start + reply_rows], width));
        }
        lines.push(Line::from(""));
    }
    for a in asks {
        caret = push_ask(&mut lines, a, app, width).or(caret);
    }
    Book { lines, caret, reply_end }
}

fn head_focused(app: &App) -> bool {
    app.focus.is_none_or(|id| !app.asks.iter().any(|a| a.id == id && a.is_open()))
}

fn push_ask(
    out: &mut Vec<Line<'static>>,
    ask: &crate::ask::Ask,
    app: &App,
    width: u16,
) -> Option<(usize, u16)> {
    use crate::ask::State;
    let dim = Style::default().fg(Color::DarkGray);
    let focused = app.focus == Some(ask.id) && ask.is_open();
    let mut caret = None;
    let said = ask.draft.text.trim();
    match ask.state {
        State::Open => {
            let hint = (!focused && said.is_empty()).then_some("tab to answer");
            let at = push_draft(out, &ask.draft, width, app.nametags, hint, true);
            caret = focused.then_some(at);
        }
        State::Answered | State::Gone => {
            if !said.is_empty() {
                let answer = Message {
                    role: Role::User,
                    content: said.to_string(),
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
                };
                push_message(out, &answer, width, app.accent, app.nametags, false);
            }
            if ask.state == State::Gone {
                out.push(Line::from(Span::styled(format!("{} left before the answer", ask.from), dim)));
            }
        }
    }
    out.push(Line::from(""));
    push_prompt(out, ask, width, app.accent, app.nametags);
    out.push(Line::from(""));
    caret
}

const ASK_MARK: &str = "?";

fn push_prompt(
    out: &mut Vec<Line<'static>>,
    ask: &crate::ask::Ask,
    width: u16,
    accent: Color,
    nametags: crate::config::NametagMode,
) {
    let width = width as usize;
    let dim = Style::default().fg(Color::DarkGray);
    let asker = Style::default().fg(Color::Magenta).add_modifier(Modifier::BOLD);
    let body = if ask.prompt.trim().is_empty() {
        vec![Line::from(Span::styled("(no words)", dim))]
    } else {
        crate::md::render(&ask.prompt, false)
    };
    if nametags != crate::config::NametagMode::Inlined {
        let left = format!("{}  asks {}", ask.from, ask.model);
        let pad = width.saturating_sub(UnicodeWidthStr::width(left.as_str()) + UnicodeWidthStr::width(ask.timestamp.as_str())).max(1);
        out.push(Line::from(vec![
            Span::styled(ask.from.clone(), asker),
            Span::styled(format!("  asks {}", ask.model), dim),
            Span::raw(" ".repeat(pad)),
            Span::styled(ask.timestamp.clone(), dim),
        ]));
        out.extend(body);
        return;
    }
    let right = ask.timestamp.as_str();
    let right_w = INLINE_RIGHT.max(UnicodeWidthStr::width(right) + 1);
    let text_w = width.saturating_sub(INLINE_LEFT + right_w).max(1);
    let mut rows: Vec<Line<'static>> = Vec::new();
    for (i, line) in body.into_iter().enumerate() {
        let mut spans = line.spans;
        if i == 0 {
            spans.insert(0, Span::styled(format!("@{} ", ask.from), Style::default().fg(accent)));
        }
        rows.extend(wrap_line(Line::from(spans), text_w));
    }
    for (i, row) in rows.into_iter().enumerate() {
        let row_w = row.width();
        let mut spans = vec![
            Span::styled(if i == 0 { ASK_MARK } else { "" }, asker),
            Span::raw(" ".repeat(if i == 0 { INLINE_LEFT - 1 } else { INLINE_LEFT })),
        ];
        spans.extend(row.spans);
        if i == 0 {
            spans.push(Span::raw(" ".repeat(width.saturating_sub(INLINE_LEFT + row_w + UnicodeWidthStr::width(right)).max(1))));
            spans.push(Span::styled(right.to_string(), dim));
        }
        out.push(Line::from(spans));
    }
}

fn turn_open(app: &App, input: &Input) -> bool {
    !app.in_flight || !input.text.is_empty()
}

fn head_lines(app: &App, input: &Input, width: u16) -> (Vec<Line<'static>>, Option<(usize, u16)>) {
    let mut out: Vec<Line<'static>> = Vec::new();
    if let Some(model) = app.being() {
        if !app.asks.iter().any(|a| a.is_open()) {
            let dim = Style::default().fg(Color::DarkGray);
            out.push(Line::from(Span::styled(format!("asks for {model} land here"), dim)));
            out.push(Line::from(""));
        }
        return (out, None);
    }
    let focused = head_focused(app);
    let shown = if focused { turn_open(app, input) } else { !input.text.is_empty() };
    let caret = shown.then(|| {
        let fresh = app.messages.is_empty() && app.asks.is_empty() && input.text.is_empty();
        let caret = push_draft(&mut out, input, width, app.nametags, fresh.then_some(DRAFT_HINT), false);
        out.push(Line::from(""));
        caret
    });
    let caret = caret.filter(|_| focused);
    if !app.awaiting.is_empty() {
        let phantom = Message {
            role: Role::User,
            content: app.awaiting.clone(),
            images: Vec::new(),
            guest: None,
            brain: String::new(),
            heart: String::new(),
            streaming: false,
            waiting: true,
            timestamp: String::new(),
            phase: Phase::Streaming,
            current_tool: None,
            turn_id: 0,
            tool_events: Vec::new(),
        };
        push_message(&mut out, &phantom, width, app.accent, app.nametags, false);
        out.push(Line::from(""));
    }
    (out, caret)
}

const DRAFT_HINT: &str = "^s settings  ^c exit";

fn push_draft(
    out: &mut Vec<Line<'static>>,
    input: &Input,
    width: u16,
    nametags: crate::config::NametagMode,
    hint: Option<&str>,
    pending_dim: bool,
) -> (usize, u16) {
    use unicode_segmentation::UnicodeSegmentation;
    let width = width as usize;
    let you = Style::default().fg(Color::Green).add_modifier(Modifier::BOLD);
    let dim = Style::default().fg(Color::DarkGray);
    let inlined = nametags == crate::config::NametagMode::Inlined;
    let (left, text_w) = if inlined {
        (INLINE_LEFT, width.saturating_sub(INLINE_LEFT + INLINE_RIGHT))
    } else {
        (0, width)
    };
    let g: Vec<&str> = input.text.graphemes(true).collect();
    let rows = wrap_draft(&g, text_w.saturating_sub(1).max(1));
    let at = input.col.min(g.len());
    let row = rows.iter().rposition(|&(s, _)| s <= at).unwrap_or(0);
    let col = left + UnicodeWidthStr::width(g[rows[row].0..at].concat().as_str());
    let hint_pad = |used: usize, h: &str| " ".repeat(width.saturating_sub(used + UnicodeWidthStr::width(h)).max(1));

    let top = out.len();
    if !inlined {
        let mut spans = vec![Span::styled("you", you)];
        if let Some(h) = hint {
            spans.push(Span::raw(hint_pad(3, h)));
            spans.push(Span::styled(h.to_string(), dim));
        }
        out.push(Line::from(spans));
    }
    for (i, &(s, e)) in rows.iter().enumerate() {
        let mut spans: Vec<Span<'static>> = Vec::new();
        if inlined {
            let mark = if i == 0 { USER_MARK } else { "" };
            let mark_w = UnicodeWidthStr::width(mark);
            spans.push(Span::styled(mark, you));
            spans.push(Span::raw(" ".repeat(INLINE_LEFT.saturating_sub(mark_w).max(1))));
        }
        let lock = if pending_dim { input.lock.clamp(s, e) } else { e };
        spans.push(Span::raw(g[s..lock].concat()));
        if lock < e {
            spans.push(Span::styled(g[lock..e].concat(), dim));
        }
        if let (true, 0, Some(h)) = (inlined, i, hint) {
            spans.push(Span::raw(hint_pad(INLINE_LEFT, h)));
            spans.push(Span::styled(h.to_string(), dim));
        }
        out.push(Line::from(spans));
    }
    (top + usize::from(!inlined) + row, col as u16)
}

fn wrap_draft(g: &[&str], width: usize) -> Vec<(usize, usize)> {
    let gw = |s: &&str| UnicodeWidthStr::width(*s);
    let mut rows = Vec::new();
    let (mut start, mut w, mut space) = (0usize, 0usize, None::<usize>);
    for (i, s) in g.iter().enumerate() {
        if w + gw(s) > width && i > start {
            if *s == " " {
                rows.push((start, i + 1));
                (start, w, space) = (i + 1, 0, None);
                continue;
            }
            let cut = space.filter(|&sp| sp > start).map_or(i, |sp| sp + 1);
            rows.push((start, cut));
            start = cut;
            w = g[cut..i].iter().map(gw).sum();
            space = None;
        }
        if *s == " " {
            space = Some(i);
        }
        w += gw(s);
    }
    rows.push((start, g.len()));
    rows
}

fn page_trigger(base: usize, viewport_h: usize) -> usize {
    base.saturating_sub(viewport_h / 2)
}

fn page_offset(base: usize, page: usize, scroll_row: usize, viewport_h: usize) -> usize {
    if base == 0 || viewport_h == 0 {
        return page.saturating_mul(viewport_h);
    }
    if page == 0 {
        return scroll_row.min(page_trigger(base, viewport_h));
    }
    base.saturating_add(page.saturating_sub(1).saturating_mul(viewport_h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_box_wraps_inside_width() {
        let rows = wrap_words("upstream 400: this is a long error message", 12);
        assert!(rows.len() > 1);
        for r in &rows {
            assert!(UnicodeWidthStr::width(r.as_str()) <= 12, "overflow: {r}");
        }
        assert_eq!(rows.join(" "), "upstream 400: this is a long error message");
    }

    #[test]
    fn error_box_hard_breaks_long_words() {
        let rows = wrap_words("https://example.com/very/long/path", 10);
        assert!(rows.len() > 1);
        for r in &rows {
            assert!(UnicodeWidthStr::width(r.trim_end_matches('-').to_string().as_str()) <= 10);
        }
    }

    #[test]
    fn usage_formats_in_k_terms() {
        assert_eq!(format_k(0), "0");
        assert_eq!(format_k(950), "950");
        assert_eq!(format_k(1000), "1K");
        assert_eq!(format_k(12400), "12K");
        assert_eq!(format_k(12500), "13K");
        assert_eq!(format_k(999_600), "1M");
        assert_eq!(format_k(2_300_000), "2M");
        assert_eq!(format_k(2_600_000), "3M");
    }

    #[test]
    fn error_status_detection() {
        assert!(is_error_status("upstream 500: x"));
        assert!(is_error_status("stopped: length"));
        assert!(is_error_status("error: y"));
        assert!(!is_error_status("saved station 'a'"));
        assert!(!is_error_status(""));
    }

    fn thinking_message(brain: &str, heart: &str) -> Message {
        Message {
            role: Role::Assistant,
            content: "the answer".into(),
            images: Vec::new(),
            guest: None,
            brain: brain.into(),
            heart: heart.into(),
            streaming: false,
            waiting: false,
            timestamp: "00:00".into(),
            phase: Phase::Writing,
            current_tool: None,
            turn_id: 1,
            tool_events: Vec::new(),
        }
    }

    fn rendered(msg: &Message) -> Vec<String> {
        let mut out = Vec::new();
        push_message(&mut out, msg, 80, Color::Cyan, crate::config::NametagMode::Standout, false);
        out.iter().map(|l| l.to_string()).collect()
    }

    fn inlined(msg: &Message, width: u16) -> (usize, Vec<String>) {
        let mut out = Vec::new();
        let reply_rows =
            push_message(&mut out, msg, width, Color::Cyan, crate::config::NametagMode::Inlined, false);
        (reply_rows, out.iter().map(|l| l.to_string()).collect())
    }

    fn user_message(content: &str) -> Message {
        Message {
            role: Role::User,
            content: content.into(),
            ..thinking_message("", "")
        }
    }

    #[test]
    fn inlined_puts_icon_left_and_time_right_on_first_row() {
        let (_, rows) = inlined(&thinking_message("", ""), 40);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].starts_with("⌃ the answer"), "{:?}", rows[0]);
        assert!(rows[0].ends_with("00:00"), "{:?}", rows[0]);
        assert_eq!(UnicodeWidthStr::width(rows[0].as_str()), 40);
    }

    #[test]
    fn inlined_wraps_text_between_the_columns() {
        let text = "the quick brown fox jumps over the lazy dog and keeps on running far away";
        let (_, rows) = inlined(&user_message(text), 30);
        assert!(rows.len() > 2);
        assert!(rows[0].starts_with(&format!("{USER_MARK} ")), "{:?}", rows[0]);
        assert!(rows[0].ends_with("00:00"), "{:?}", rows[0]);
        for row in &rows[1..] {
            assert!(row.starts_with("  "), "{row:?}");
            assert!(UnicodeWidthStr::width(row.as_str()) <= 30 - INLINE_RIGHT, "{row:?}");
        }
        let body: Vec<String> = rows
            .iter()
            .map(|r| r.chars().skip(INLINE_LEFT).collect())
            .collect();
        let words: Vec<&str> = body
            .iter()
            .flat_map(|r| r.trim_end_matches("00:00").split_whitespace())
            .collect();
        assert_eq!(words.join(" "), text);
    }

    #[test]
    fn inlined_waiting_shows_on_the_right_and_keeps_rows_in_bounds() {
        let msg = Message {
            waiting: true,
            timestamp: String::new(),
            ..user_message("queued up while the reply was still streaming in")
        };
        let (_, rows) = inlined(&msg, 30);
        assert!(rows.len() > 1);
        assert!(rows[0].ends_with("waiting…"), "{:?}", rows[0]);
        for row in &rows {
            assert!(UnicodeWidthStr::width(row.as_str()) <= 30, "{row:?}");
        }
        let mut out = Vec::new();
        push_message(&mut out, &msg, 30, Color::Cyan, crate::config::NametagMode::Inlined, false);
        assert!(
            out.iter()
                .flat_map(|l| &l.spans)
                .all(|s| s.style.add_modifier.contains(Modifier::DIM))
        );
    }

    #[test]
    fn inlined_reply_rows_stop_before_thinking() {
        let (reply_rows, rows) = inlined(&thinking_message("pondering", ""), 40);
        assert_eq!(reply_rows, 1);
        assert_eq!(rows.len(), 3);
        assert!(rows[2].contains("pondering"));
    }

    #[test]
    fn inlined_marks_brain_and_heart_blocks() {
        let (_, rows) = inlined(&thinking_message("pondering", "feeling"), 40);
        assert_eq!(rows.len(), 5, "{rows:?}");
        assert_eq!(rows[2], format!("{BRAIN_MARK} pondering"));
        assert_eq!(rows[4], format!("{HEART_MARK} feeling"));
        assert_eq!(UnicodeWidthStr::width(HEART_MARK), 1);
    }

    #[test]
    fn inlined_thinking_on_the_first_row_shows_its_own_mark() {
        let msg = Message {
            content: String::new(),
            ..thinking_message("pondering", "")
        };
        let (_, rows) = inlined(&msg, 40);
        assert!(rows[0].starts_with(&format!("{BRAIN_MARK} pondering")), "{:?}", rows[0]);
        assert!(rows[0].ends_with("00:00"));
    }

    #[test]
    fn thinking_follows_the_turn_not_the_message() {
        let holder = || thinking_message("pondering", "feeling");
        let live = Message {
            streaming: true,
            phase: Phase::Thinking,
            ..thinking_message("", "")
        };
        assert_eq!(thinking_turn(&[holder(), live]), Some(holder().turn_id));
        assert_eq!(thinking_turn(&[holder()]), None);
    }

    #[test]
    fn standout_reply_rows_include_header() {
        let mut out = Vec::new();
        let reply_rows = push_message(
            &mut out,
            &thinking_message("pondering", ""),
            80,
            Color::Cyan,
            crate::config::NametagMode::Standout,
            false,
        );
        assert_eq!(reply_rows, 2);
    }

    #[test]
    fn inline_icon_follows_what_the_assistant_is_doing() {
        let at = |phase, tool: Option<&str>| {
            inline_icon(&Message {
                streaming: true,
                phase,
                current_tool: tool.map(String::from),
                ..thinking_message("", "")
            })
        };
        assert_eq!(inline_icon(&thinking_message("", "")), ("⌃", false));
        assert_eq!(inline_icon(&user_message("hi")), (USER_MARK, false));
        assert_eq!(UnicodeWidthStr::width(USER_MARK), 1);
        assert_eq!(at(Phase::Writing, None), ("⬩", true));
        assert_eq!(at(Phase::Thinking, None), ("✦", true));
        assert_eq!(at(Phase::Tinkering, Some("shell")), ("‣", true));
        assert_eq!(at(Phase::Tinkering, Some(crate::tools::BOOK_NAME)), ("಄", false));
    }

    #[test]
    fn wrap_line_keeps_styles_across_breaks() {
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let line = Line::from(vec![Span::raw("plain words "), Span::styled("bold words", bold)]);
        let rows = wrap_line(line, 11);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].to_string(), "plain words");
        assert_eq!(rows[1].to_string(), "bold words");
        assert!(rows[1].spans.iter().all(|s| s.style == bold));
    }

    #[test]
    fn heart_sits_below_brain() {
        let lines = rendered(&thinking_message("a retelling", "the raw trace"));
        let brain = lines.iter().position(|l| l.contains("brain"));
        let heart = lines.iter().position(|l| l.contains("heart"));
        assert!(brain.is_some(), "brain label missing: {lines:?}");
        assert!(heart.is_some(), "heart label missing: {lines:?}");
        assert!(brain < heart, "heart must follow brain: {lines:?}");
        assert!(lines.iter().any(|l| l.contains("a retelling")));
        assert!(lines.iter().any(|l| l.contains("the raw trace")));
    }

    #[test]
    fn heart_renders_without_a_brain() {
        let lines = rendered(&thinking_message("", "only the trace"));
        assert!(lines.iter().any(|l| l.contains("heart")));
        assert!(!lines.iter().any(|l| l.contains("brain")));
    }

    fn draft(text: &str, col: usize, width: u16, mode: crate::config::NametagMode) -> (Vec<String>, (usize, u16)) {
        let input = Input { text: text.to_string(), col, lock: 0 };
        let mut out = Vec::new();
        let caret = push_draft(&mut out, &input, width, mode, None, false);
        (out.iter().map(|l| l.to_string()).collect(), caret)
    }

    fn book_app() -> App {
        let mut app = App::new(
            None,
            vec![crate::shop::Shop::demo()],
            vec![crate::station::Station::demo()],
            crate::station::Station::demo(),
            crate::shop::Shop::demo(),
            None,
        );
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("wryme_ui_{}_{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        app.engine = std::sync::Arc::new(std::sync::Mutex::new(crate::book::open_engine(&dir).unwrap()));
        app
    }

    fn ask_in(app: &mut App, prompt: &str) -> tokio::sync::mpsc::UnboundedReceiver<(String, crate::ask::Said)> {
        let (reply, rx) = tokio::sync::mpsc::unbounded_channel();
        app.take_ask(
            crate::ask::Asked { key: "a1".into(), model: "human".into(), from: "planner".into(), prompt: prompt.into(), reply },
            true,
        );
        rx
    }

    #[test]
    fn a_focused_ask_holds_the_caret_and_the_head_lets_go() {
        let mut app = book_app();
        app.nametags = crate::config::NametagMode::Standout;
        let _rx = ask_in(&mut app, "ship it?");
        let b = book(&app, &Input::new(), 40);
        let text: Vec<String> = b.lines.iter().map(|l| l.to_string()).collect();
        assert_eq!(text[0], "you");
        assert!(text[3].starts_with("planner  asks human"), "{text:?}");
        assert_eq!(text[4], "ship it?");
        assert_eq!(b.caret, Some((1, 0)));
        app.focus = None;
        let b = book(&app, &Input::new(), 40);
        let text: Vec<String> = b.lines.iter().map(|l| l.to_string()).collect();
        assert_eq!(b.caret, Some((1, 0)));
        assert!(text.iter().any(|l| l.contains("tab to answer")), "{text:?}");
    }

    #[test]
    fn a_window_being_a_model_has_no_head_turn() {
        let mut app = book_app();
        app.active_shop.protocol = crate::shop::Protocol::Served;
        app.active_station.model = "human".into();
        let b = book(&app, &Input::new(), 40);
        assert_eq!(b.lines[0].to_string(), "asks for human land here");
        assert_eq!(b.caret, None);
        let _rx = ask_in(&mut app, "ship it?");
        let b = book(&app, &Input::new(), 40);
        assert!(!b.lines.iter().any(|l| l.to_string().contains("land here")));
        assert!(b.caret.is_some());
    }

    #[test]
    fn sent_words_are_solid_and_the_word_in_progress_is_dim() {
        let mut app = book_app();
        app.nametags = crate::config::NametagMode::Standout;
        let _rx = ask_in(&mut app, "ship it?");
        let ask = app.focused_ask().unwrap();
        ask.draft.insert_str("yes we");
        ask.flush();
        let b = book(&app, &Input::new(), 40);
        let row = &b.lines[1];
        assert_eq!(row.spans[0].content, "yes ");
        assert_eq!(row.spans[1].content, "we");
        assert_eq!(row.spans[1].style.fg, Some(Color::DarkGray));
        assert_eq!(b.caret, Some((1, 6)));
    }

    #[test]
    fn an_ask_sits_where_it_arrived_in_the_flow() {
        let mut app = book_app();
        app.nametags = crate::config::NametagMode::Standout;
        app.push_user("first".into(), vec![]);
        let _rx = ask_in(&mut app, "ship it?");
        app.push_user("second".into(), vec![]);
        app.focus = None;
        let text: Vec<String> = book(&app, &Input::new(), 40).lines.iter().map(|l| l.to_string()).collect();
        let at = |s: &str| text.iter().position(|l| l.starts_with(s)).unwrap();
        assert!(at("second") < at("ship it?"));
        assert!(at("ship it?") < at("first"));
    }

    #[test]
    fn wrap_draft_breaks_at_spaces_and_covers_every_grapheme() {
        let g: Vec<&str> = "hello there world".split("").filter(|s| !s.is_empty()).collect();
        let rows = wrap_draft(&g, 8);
        assert_eq!(rows, vec![(0, 6), (6, 12), (12, 17)]);
        let long: Vec<&str> = vec!["x"; 10];
        assert_eq!(wrap_draft(&long, 4), vec![(0, 4), (4, 8), (8, 10)]);
        assert_eq!(wrap_draft(&[], 4), vec![(0, 0)]);
    }

    #[test]
    fn empty_draft_puts_the_caret_on_the_turn_row() {
        let (rows, caret) = draft("", 0, 40, crate::config::NametagMode::Standout);
        assert_eq!(rows[0], "you");
        assert_eq!(caret, (1, 0));
        let (rows, caret) = draft("", 0, 40, crate::config::NametagMode::Inlined);
        assert!(rows[0].starts_with(USER_MARK));
        assert_eq!(caret, (0, INLINE_LEFT as u16));
    }

    #[test]
    fn caret_follows_the_wrapped_draft() {
        let mode = crate::config::NametagMode::Standout;
        let (rows, caret) = draft("hello there world", 17, 9, mode);
        assert_eq!(&rows[1..], ["hello ", "there ", "world"]);
        assert_eq!(caret, (3, 5));
        assert_eq!(draft("hello there world", 6, 9, mode).1, (2, 0));
        assert_eq!(draft("hello there world", 2, 9, mode).1, (1, 2));
    }

    #[test]
    fn page_starts_at_content_end_when_bled() {
        assert_eq!(page_trigger(50, 20), 40);
        assert_eq!(page_offset(50, 0, 0, 20), 0);
        assert_eq!(page_offset(50, 0, 30, 20), 30);
        assert_eq!(page_offset(50, 0, 40, 20), 40);
        assert_eq!(page_offset(50, 0, 90, 20), 40);
        assert_eq!(page_offset(50, 1, 0, 20), 50);
        assert_eq!(page_offset(50, 2, 0, 20), 70);
        assert_eq!(page_offset(50, 3, 0, 20), 90);
        assert_eq!(page_offset(0, 1, 0, 20), 20);
    }
}
