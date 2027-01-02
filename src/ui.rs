use crate::{
    App, Backend, GraphPoint, LayoutMode,
    engine::Sample,
    gateway::Request,
    settings::{GraphSymbol, Theme},
};
use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Layout, Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Gauge, Paragraph, Row, Table, Wrap},
};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn num(n: Option<f64>) -> String {
    n.map_or_else(|| "—".into(), |n| format!("{n:.1}"))
}
pub fn rounded(n: Option<f64>) -> String {
    n.map_or_else(|| "—".into(), |n| format!("{n:.0}"))
}
pub fn count(n: Option<u64>) -> String {
    n.map_or_else(|| "—".into(), |n| n.to_string())
}
pub fn percent(n: Option<f64>) -> String {
    n.map_or_else(|| "—".into(), |n| format!("{:.0}%", n * 100.0))
}
pub fn safe(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect()
}
pub fn caller(row: &Request) -> String {
    row.caller.map_or_else(|| "—".into(), |ip| ip.to_string())
}
pub fn duration(ms: Option<u64>) -> String {
    match ms {
        Some(ms) if ms < 1000 => format!("{ms}ms"),
        Some(ms) => format!("{:.1}s", ms as f64 / 1000.0),
        None => "—".into(),
    }
}
/// Char-boundary-safe truncation for compact cells: control characters are
/// stripped via `safe()` and "…" is appended only when the text does not fit.
pub fn truncate(s: &str, max_chars: usize) -> String {
    let s = safe(s);
    if s.chars().count() <= max_chars {
        s
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}
/// Char-boundary-safe hard clip without an ellipsis, for cells the compact
/// table would clip anyway (the duration column).
fn clip(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}
/// Compact token count: `None` -> "—", below 1000 -> digits, then k/M with
/// one decimal below 10k/10M and integers above. Values are floored at the
/// band edges (not rounded up) so every result stays at most 4 characters
/// and "999k/999k" fits the 9-column compact token cell.
pub fn short_count(n: Option<u64>) -> String {
    let Some(n) = n else {
        return "—".into();
    };
    if n < 1_000 {
        return n.to_string();
    }
    let (divisor, suffix) = if n < 1_000_000 {
        (1_000_f64, 'k')
    } else {
        (1_000_000_f64, 'M')
    };
    let scaled = n as f64 / divisor;
    if scaled < 10.0 {
        format!("{:.1}{}", (scaled * 10.0).floor() / 10.0, suffix)
    } else {
        format!("{}{}", scaled.floor() as u64, suffix)
    }
}
pub fn models(s: &Sample) -> String {
    if s.models.is_empty() {
        return "—".to_owned();
    }
    let mut names: Vec<_> = s
        .models
        .iter()
        .map(|m| match m.max_model_len {
            Some(max) if max > 0 => format!("{} (ctx {max})", safe(&m.id)),
            _ => safe(&m.id),
        })
        .collect();
    names.sort_unstable();
    names.join(", ")
}

fn gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / (1_u64 << 30) as f64)
}

pub fn capacity(s: &Sample) -> String {
    match s.model_memory {
        Some((used, Some(limit))) => format!("model memory {} / {}", gib(used), gib(limit)),
        Some((used, None)) => format!("model memory {}", gib(used)),
        None => match (s.used_tokens, s.pool_tokens) {
            (Some(used), Some(pool)) if pool > 0 => {
                format!("KV {} ({used} / {pool} tokens)", percent(s.kv_fraction))
            }
            _ => format!("KV {}", percent(s.kv_fraction)),
        },
    }
}

fn capacity_ratio(s: &Sample) -> Option<f64> {
    if let Some((used, limit)) = s.model_memory {
        return limit.map(|max| used as f64 / max as f64);
    }
    s.kv_fraction
}

/// btop-like colour scheme; one per theme.
pub struct Palette {
    pub border: Color,
    pub title: Color,
    pub header: Color,
    pub dim: Color,
    pub input: Color,
    pub output: Color,
    pub running: Color,
    pub queued: Color,
    pub good: Color,
    pub warn: Color,
    pub bad: Color,
    /// Foreground of the capacity/KV gauge label, readable on every
    /// theme's gauge fills (ratatui paints the label over the bar).
    pub gauge_label: Color,
    pub select: Style,
}
impl Theme {
    pub fn palette(self) -> Palette {
        match self {
            Theme::Classic => Palette {
                border: Color::Cyan,
                title: Color::Cyan,
                header: Color::Cyan,
                dim: Color::DarkGray,
                input: Color::LightBlue,
                output: Color::Cyan,
                running: Color::Green,
                queued: Color::Yellow,
                good: Color::Green,
                warn: Color::Yellow,
                bad: Color::Red,
                gauge_label: Color::Black,
                select: Style::new()
                    .bg(Color::DarkGray)
                    .add_modifier(Modifier::BOLD),
            },
            Theme::Nord => Palette {
                border: Color::Rgb(129, 161, 193),
                title: Color::Rgb(143, 188, 187),
                header: Color::Rgb(136, 192, 208),
                dim: Color::Rgb(76, 86, 106),
                input: Color::Rgb(143, 188, 187),
                output: Color::Rgb(136, 192, 208),
                running: Color::Rgb(163, 190, 140),
                queued: Color::Rgb(208, 135, 112),
                good: Color::Rgb(163, 190, 140),
                warn: Color::Rgb(235, 203, 139),
                bad: Color::Rgb(191, 97, 106),
                gauge_label: Color::Rgb(46, 52, 64),
                select: Style::new()
                    .bg(Color::Rgb(59, 66, 82))
                    .add_modifier(Modifier::BOLD),
            },
            Theme::Amber => Palette {
                border: Color::Yellow,
                title: Color::LightYellow,
                header: Color::LightYellow,
                dim: Color::DarkGray,
                input: Color::LightYellow,
                output: Color::Yellow,
                running: Color::Yellow,
                queued: Color::LightRed,
                good: Color::Yellow,
                warn: Color::LightYellow,
                bad: Color::Red,
                gauge_label: Color::Black,
                select: Style::new()
                    .bg(Color::DarkGray)
                    .add_modifier(Modifier::BOLD),
            },
            // Official Dracula palette (draculatheme.com).
            Theme::Dracula => Palette {
                border: Color::Rgb(189, 147, 249),   // purple #bd93f9
                title: Color::Rgb(255, 121, 198),    // pink #ff79c6
                header: Color::Rgb(139, 233, 253),   // cyan #8be9fd
                dim: Color::Rgb(98, 114, 164),       // comment #6272a4
                input: Color::Rgb(139, 233, 253),    // cyan #8be9fd
                output: Color::Rgb(255, 121, 198),   // pink #ff79c6
                running: Color::Rgb(80, 250, 123),   // green #50fa7b
                queued: Color::Rgb(255, 184, 108),   // orange #ffb86c
                good: Color::Rgb(80, 250, 123),      // green #50fa7b
                warn: Color::Rgb(241, 250, 140),     // yellow #f1fa8c
                bad: Color::Rgb(255, 85, 85),        // red #ff5555
                gauge_label: Color::Rgb(40, 42, 54), // background #282a36
                select: Style::new()
                    .bg(Color::Rgb(68, 71, 90)) // current line #44475a
                    .add_modifier(Modifier::BOLD),
            },
            // Official Gruvbox Dark (hard background) palette.
            Theme::Gruvbox => Palette {
                border: Color::Rgb(131, 165, 152),   // bright blue #83a598
                title: Color::Rgb(254, 128, 25),     // bright orange #fe8019
                header: Color::Rgb(131, 165, 152),   // bright blue #83a598
                dim: Color::Rgb(124, 111, 100),      // bg4 #7c6f64
                input: Color::Rgb(131, 165, 152),    // bright blue #83a598
                output: Color::Rgb(211, 134, 155),   // bright purple #d3869b
                running: Color::Rgb(184, 187, 38),   // bright green #b8bb26
                queued: Color::Rgb(254, 128, 25),    // bright orange #fe8019
                good: Color::Rgb(184, 187, 38),      // bright green #b8bb26
                warn: Color::Rgb(250, 189, 47),      // bright yellow #fabd2f
                bad: Color::Rgb(251, 73, 52),        // bright red #fb4934
                gauge_label: Color::Rgb(29, 32, 33), // bg_hard #1d2021
                select: Style::new()
                    .bg(Color::Rgb(80, 73, 69)) // bg2 #504945
                    .add_modifier(Modifier::BOLD),
            },
            // Official Catppuccin Mocha palette.
            Theme::Catppuccin => Palette {
                border: Color::Rgb(203, 166, 247),   // mauve #cba6f7
                title: Color::Rgb(180, 190, 254),    // lavender #b4befe
                header: Color::Rgb(137, 220, 235),   // sky #89dceb
                dim: Color::Rgb(108, 112, 134),      // overlay0 #6c7086
                input: Color::Rgb(148, 226, 213),    // teal #94e2d5
                output: Color::Rgb(137, 180, 250),   // blue #89b4fa
                running: Color::Rgb(166, 227, 161),  // green #a6e3a1
                queued: Color::Rgb(250, 179, 135),   // peach #fab387
                good: Color::Rgb(166, 227, 161),     // green #a6e3a1
                warn: Color::Rgb(249, 226, 175),     // yellow #f9e2af
                bad: Color::Rgb(243, 139, 168),      // red #f38ba8
                gauge_label: Color::Rgb(30, 30, 46), // base #1e1e2e
                select: Style::new()
                    .bg(Color::Rgb(69, 71, 90)) // surface1 #45475a
                    .add_modifier(Modifier::BOLD),
            },
            // Official Tokyo Night palette.
            Theme::TokyoNight => Palette {
                border: Color::Rgb(122, 162, 247),   // blue #7aa2f7
                title: Color::Rgb(125, 207, 255),    // cyan #7dcfff
                header: Color::Rgb(122, 162, 247),   // blue #7aa2f7
                dim: Color::Rgb(65, 72, 104),        // bright black #414868
                input: Color::Rgb(125, 207, 255),    // cyan #7dcfff
                output: Color::Rgb(187, 154, 247),   // magenta #bb9af7
                running: Color::Rgb(158, 206, 106),  // green #9ece6a
                queued: Color::Rgb(224, 175, 104),   // yellow #e0af68
                good: Color::Rgb(158, 206, 106),     // green #9ece6a
                warn: Color::Rgb(224, 175, 104),     // yellow #e0af68
                bad: Color::Rgb(247, 118, 142),      // red #f7768e
                gauge_label: Color::Rgb(26, 27, 38), // background #1a1b26
                select: Style::new()
                    .bg(Color::Rgb(65, 72, 104)) // bright black #414868
                    .add_modifier(Modifier::BOLD),
            },
            // 16-colour ANSI-safe high contrast: white chrome, distinct
            // hues for data, semantic status colours.
            Theme::HighContrast => Palette {
                border: Color::White,
                title: Color::White,
                header: Color::White,
                dim: Color::DarkGray,
                input: Color::LightCyan,
                output: Color::LightMagenta,
                running: Color::LightGreen,
                queued: Color::LightYellow,
                good: Color::LightGreen,
                warn: Color::LightYellow,
                bad: Color::LightRed,
                gauge_label: Color::Black,
                select: Style::new()
                    .bg(Color::DarkGray)
                    .add_modifier(Modifier::BOLD),
            },
        }
    }
}
fn gauge_color(p: &Palette, ratio: Option<f64>) -> Color {
    match ratio {
        Some(r) if r >= 0.8 => p.bad,
        Some(r) if r >= 0.5 => p.warn,
        Some(_) => p.input,
        None => p.dim,
    }
}
fn block<'a>(title: &'static str, p: &Palette, rounded: bool) -> Block<'a> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(if rounded {
            BorderType::Rounded
        } else {
            BorderType::Plain
        })
        .border_style(Style::new().fg(p.border))
        .title_top(
            Line::from(format!(" {title} "))
                .style(Style::new().fg(p.title).add_modifier(Modifier::BOLD)),
        )
}
fn clock() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    format!(
        "{:02}:{:02}:{:02}",
        secs / 3600 % 24,
        secs / 60 % 60,
        secs % 60
    )
}

/// What `resolve_layout` decided for one frame: the two real layouts plus
/// the two too-small fallbacks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ResolvedLayout {
    Full,
    Compact,
    GuardFull,
    TooSmallCompact,
}

/// Pure per-frame layout decision (LL-105-v1): auto switches to the full
/// layout at 100x30 and above, forced full keeps the 64x26 guard, forced
/// compact has a 36x14 floor. Auto below the compact floor resolves to
/// Compact; the compact draw path renders the too-small message there.
pub fn resolve_layout(mode: LayoutMode, area: Rect) -> ResolvedLayout {
    match mode {
        LayoutMode::Auto => {
            if area.width >= 100 && area.height >= 30 {
                ResolvedLayout::Full
            } else {
                ResolvedLayout::Compact
            }
        }
        LayoutMode::Full => {
            if area.width < 64 || area.height < 26 {
                ResolvedLayout::GuardFull
            } else {
                ResolvedLayout::Full
            }
        }
        LayoutMode::Compact => {
            if area.width < 36 || area.height < 14 {
                ResolvedLayout::TooSmallCompact
            } else {
                ResolvedLayout::Compact
            }
        }
    }
}

const FULL_GUARD: [&str; 2] = [
    "llmtop • enlarge the terminal (q quits)",
    "plain text: llmtop --once",
];
const COMPACT_TOO_SMALL: [&str; 2] = [
    "llmtop • terminal too small (need 36x14, q quits)",
    "plain text: llmtop --once",
];

fn too_small(frame: &mut Frame, lines: [&'static str; 2]) {
    frame.render_widget(
        Paragraph::new(lines.map(Line::from).to_vec()).wrap(Wrap { trim: true }),
        frame.area(),
    );
}

pub fn draw(frame: &mut Frame, app: &App) {
    match resolve_layout(app.layout, frame.area()) {
        ResolvedLayout::GuardFull => too_small(frame, FULL_GUARD),
        ResolvedLayout::TooSmallCompact => too_small(frame, COMPACT_TOO_SMALL),
        ResolvedLayout::Full => draw_full(frame, app),
        ResolvedLayout::Compact => {
            // Auto resolves here even below the compact floor; the floor
            // renders the same wrapped message as forced compact.
            if frame.area().width < 36 || frame.area().height < 14 {
                too_small(frame, COMPACT_TOO_SMALL)
            } else {
                draw_compact(frame, app)
            }
        }
    }
}

fn draw_full(frame: &mut Frame, app: &App) {
    let p = app.settings.theme.palette();
    let area = frame.area();
    let outer = block("llmtop", &p, app.settings.rounded);
    let inner = outer.inner(area);
    frame.render_widget(outer, area);
    let [top, mid, throughput, queue, history, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(8),
        Constraint::Length(6),
        Constraint::Length(5),
        Constraint::Min(3),
        Constraint::Length(1),
    ])
    .areas(inner);
    top_bar(frame, top, app, &p);
    let [endpoints_area, kv_area] =
        Layout::horizontal([Constraint::Percentage(46), Constraint::Fill(1)]).areas(mid);
    backend_table(frame, endpoints_area, app, &p);
    kv_panel(frame, kv_area, app, &p);
    let backend = &app.backends[app.selected];
    let [in_area, out_area] = Layout::horizontal([Constraint::Fill(1); 2]).areas(throughput);
    graph(
        frame,
        in_area,
        backend,
        " input tok/s ",
        p.input,
        app,
        |s| s.input_tps,
    );
    graph(
        frame,
        out_area,
        backend,
        " output tok/s ",
        p.output,
        app,
        |s| s.output_tps,
    );
    let [run_area, q_area] = Layout::horizontal([Constraint::Fill(1); 2]).areas(queue);
    graph(frame, run_area, backend, " running ", p.running, app, |s| {
        s.running
    });
    graph(frame, q_area, backend, " queued ", p.queued, app, |s| {
        s.queued
    });
    request_table(frame, history, app, backend.current(), &p);
    footer_bar(frame, footer, &p, app.settings_error);
    if app.menu.is_some() {
        menu_overlay(frame, area, app, &p);
    }
}

/// Compact single-column layout (LL-105-v1): no outer frame, full-width
/// rows — top bar, selected-endpoint summary, model/capacity, one bordered
/// output graph, request history and footer.
fn draw_compact(frame: &mut Frame, app: &App) {
    let p = app.settings.theme.palette();
    let area = frame.area();
    let [top, summary, model, graph_area, history, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(3),
        Constraint::Length(2),
        Constraint::Length(5),
        Constraint::Min(2),
        Constraint::Length(1),
    ])
    .areas(area);
    compact_top_bar(frame, top, app, &p);
    compact_summary(frame, summary, app, &p);
    compact_model_capacity(frame, model, app, &p);
    let backend = &app.backends[app.selected];
    graph(
        frame,
        graph_area,
        backend,
        " output tok/s ",
        p.output,
        app,
        |s| s.output_tps,
    );
    compact_history(frame, history, app, backend.current(), &p);
    compact_footer(frame, footer, &p, app.settings_error);
    if app.menu.is_some() {
        menu_overlay(frame, area, app, &p);
    }
}

fn compact_top_bar(frame: &mut Frame, area: Rect, app: &App, p: &Palette) {
    let clock_w = area.width.min(8);
    let left_w = area.width.saturating_sub(clock_w);
    let backend = &app.backends[app.selected];
    let label = format!(
        " {}/{} {}",
        app.selected + 1,
        app.backends.len(),
        backend.name
    );
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                " llmtop ",
                Style::new().fg(p.title).add_modifier(Modifier::BOLD),
            ),
            Span::raw(truncate(&label, left_w.saturating_sub(8) as usize)),
        ])),
        Rect::new(area.x, area.y, left_w, 1),
    );
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(clock(), Style::new().fg(p.header)))),
        Rect::new(area.right().saturating_sub(clock_w), area.y, clock_w, 1),
    );
}

fn compact_summary(frame: &mut Frame, area: Rect, app: &App, p: &Palette) {
    let backend = &app.backends[app.selected];
    let current = backend.current();
    // Error text never appears here: only the one-word status.
    let status = if current.is_some() {
        "live"
    } else if backend.history_only {
        "history"
    } else if backend.status.is_none() {
        "polling"
    } else {
        "unavailable"
    };
    let engine = safe(&backend.engine.to_string());
    // The name shrinks first so engine and status stay visible at 36-40 columns.
    let reserved = 1 + 3 + engine.chars().count() + 3 + status.chars().count();
    let name_w = area.width.saturating_sub(reserved as u16) as usize;
    let queued_warn = current.is_some_and(|s| s.queued.is_some_and(|q| q > 0.0));
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(vec![
                Span::raw(" "),
                Span::raw(truncate(&backend.name, name_w)),
                Span::styled(format!(" · {engine} · {status}"), Style::new().fg(p.dim)),
            ]),
            Line::from(vec![
                Span::styled(" run ", Style::new().fg(p.dim)),
                Span::raw(current.map_or_else(|| "—".into(), |s| rounded(s.running))),
                Span::styled("  queue ", Style::new().fg(p.dim)),
                Span::styled(
                    current.map_or_else(|| "—".into(), |s| rounded(s.queued)),
                    if queued_warn {
                        Style::new().fg(p.warn)
                    } else {
                        Style::new()
                    },
                ),
                Span::styled("  load ", Style::new().fg(p.dim)),
                Span::styled(
                    percent(current.and_then(capacity_ratio)),
                    Style::new().fg(gauge_color(p, current.and_then(capacity_ratio))),
                ),
            ]),
            Line::from(vec![
                Span::styled(" in ", Style::new().fg(p.dim)),
                Span::styled(
                    num(current.and_then(|s| s.input_tps)),
                    Style::new().fg(p.input),
                ),
                Span::styled(" tok/s", Style::new().fg(p.dim)),
                Span::styled("  out ", Style::new().fg(p.dim)),
                Span::styled(
                    num(current.and_then(|s| s.output_tps)),
                    Style::new().fg(p.output),
                ),
                Span::styled(" tok/s", Style::new().fg(p.dim)),
            ]),
        ]),
        area,
    );
}

fn compact_model_capacity(frame: &mut Frame, area: Rect, app: &App, p: &Palette) {
    let backend = &app.backends[app.selected];
    let w = area.width as usize;
    let [models_line, gauge_line] =
        Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(area);
    let Some(s) = backend.current() else {
        // Same status text the full kv panel shows, truncated to the frame.
        let status = match &backend.status {
            Some(Err(e)) => safe(e),
            Some(Ok(_)) => "sample is stale".into(),
            None if backend.history_only => "request history only".into(),
            None => "waiting for first scrape".into(),
        };
        return frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                truncate(&status, w),
                Style::new().fg(p.dim),
            ))),
            models_line,
        );
    };
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" model: ", Style::new().fg(p.dim)),
            Span::raw(truncate(&models(s), w.saturating_sub(8))),
        ])),
        models_line,
    );
    match capacity_ratio(s) {
        Some(ratio) => {
            let label = format!(" {} ", capacity(s));
            frame.render_widget(
                Gauge::default()
                    .ratio(ratio.clamp(0.0, 1.0))
                    .gauge_style(Style::new().fg(gauge_color(p, Some(ratio))).bg(p.dim))
                    .label(Span::styled(
                        label,
                        Style::new()
                            .fg(p.gauge_label)
                            .bg(gauge_color(p, Some(ratio)))
                            .add_modifier(Modifier::BOLD),
                    )),
                gauge_line,
            );
        }
        None => frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                truncate(&format!(" {}", capacity(s)), w),
                Style::new().fg(p.dim),
            ))),
            gauge_line,
        ),
    }
}

fn compact_history(frame: &mut Frame, area: Rect, app: &App, sample: Option<&Sample>, p: &Palette) {
    if !app.requests.is_configured() {
        return compact_history_message(frame, area, "Request history off or unavailable.", p);
    }
    let backend = &app.backends[app.selected];
    let models = sample.map_or(&[][..], |s| s.models.as_slice());
    let mut rows = app.requests.matching(&backend.name, models).peekable();
    if rows.peek().is_none() {
        let text = if let Some((_, e)) = app.requests.messages().next() {
            if app.requests.pending() && e == "no sample" {
                " Reading request sources…".to_owned()
            } else {
                format!(" {}", safe(e))
            }
        } else {
            " No matching completions. Set up a collector for request history.".to_owned()
        };
        return compact_history_message(frame, area, &text, p);
    }
    frame.render_widget(
        Paragraph::new(Line::from(" recent requests").style(Style::new().fg(p.dim))),
        Rect::new(area.x, area.y, area.width, 1),
    );
    let rows_area = Rect::new(
        area.x,
        area.y + 1,
        area.width,
        area.height.saturating_sub(1),
    );
    // Fill(1) width once the fixed columns and the four spacing cells are removed.
    let fill_w = rows_area.width.saturating_sub(8 + 9 + 6 + 4 + 4) as usize;
    let rows = rows.take(rows_area.height as usize).map(|r| {
        let status = match r.status.as_deref() {
            None => Line::from("—").style(Style::new().fg(p.dim)),
            Some("success") => Line::from("ok").style(Style::new().fg(p.good)),
            Some(s) if !s.is_empty() => Line::from("err").style(Style::new().fg(p.bad)),
            Some(_) => Line::from("—").style(Style::new().fg(p.dim)),
        };
        Row::new([
            Line::from(r.time.get(11..19).unwrap_or("—")),
            Line::from(truncate(
                r.route.as_deref().unwrap_or(r.model.as_str()),
                fill_w,
            )),
            Line::from(format!(
                "{}/{}",
                short_count(r.input),
                short_count(r.output)
            )),
            Line::from(clip(&duration(r.duration_ms), 6)),
            status,
        ])
    });
    frame.render_widget(
        Table::new(
            rows,
            [
                Constraint::Length(8),
                Constraint::Fill(1),
                Constraint::Length(9),
                Constraint::Length(6),
                Constraint::Length(4),
            ],
        )
        .column_spacing(1),
        rows_area,
    );
}

fn compact_history_message(frame: &mut Frame, area: Rect, text: &str, p: &Palette) {
    frame.render_widget(
        Paragraph::new(truncate(text, area.width as usize)).style(Style::new().fg(p.dim)),
        area,
    );
}

fn compact_footer(frame: &mut Frame, area: Rect, p: &Palette, settings_error: bool) {
    let key =
        |s: &'static str| Span::styled(s, Style::new().fg(p.title).add_modifier(Modifier::BOLD));
    let hint = |s: &'static str| Span::styled(s, Style::new().fg(p.dim));
    let mut spans = vec![key(" m "), hint("options  "), key("↑/↓"), hint("  q quit")];
    if settings_error {
        spans.push(hint("  !save failed"));
    }
    // The area clips the save-failed suffix at the 36-column floor; the
    // footer never overflows the frame.
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn top_bar(frame: &mut Frame, area: Rect, app: &App, p: &Palette) {
    let [left, right] =
        Layout::horizontal([Constraint::Fill(1), Constraint::Length(24)]).areas(area);
    let menu_style = if app.menu.is_some() {
        p.select
    } else {
        Style::new().fg(p.dim)
    };
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                " llmtop ",
                Style::new().fg(p.title).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" m options ", menu_style),
            Span::styled("│", Style::new().fg(p.dim)),
            Span::styled(" ", Style::new()),
            Span::styled(
                format!(
                    "all reporting: IN {} tok/s  OUT {} tok/s",
                    num(app.total(|s| s.input_tps).0),
                    num(app.total(|s| s.output_tps).0)
                ),
                Style::new(),
            ),
        ])),
        left,
    );
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(clock(), Style::new().fg(p.header)),
            Span::styled(
                format!("  − {}ms + ", app.settings.update_ms),
                Style::new().fg(p.dim),
            ),
        ]))
        .alignment(ratatui::layout::Alignment::Right),
        right,
    );
}

fn backend_table(frame: &mut Frame, area: Rect, app: &App, p: &Palette) {
    let start = app.selected.saturating_sub(2);
    let rows = app
        .backends
        .iter()
        .enumerate()
        .skip(start)
        .take(3)
        .map(|(i, b)| {
            let label = if app.selected == i {
                format!("› {}", b.name)
            } else {
                format!("  {}", b.name)
            };
            let row = if let Some(s) = b.current() {
                Row::new([
                    Line::from(safe(&label)),
                    Line::from(safe(&b.engine.to_string())).style(Style::new().fg(p.dim)),
                    Line::from(rounded(s.running)),
                    Line::from(rounded(s.queued)).style(if s.queued > Some(0.0) {
                        Style::new().fg(p.warn)
                    } else {
                        Style::new()
                    }),
                    Line::from(percent(capacity_ratio(s)))
                        .style(Style::new().fg(gauge_color(p, capacity_ratio(s)))),
                    Line::from(num(s.input_tps)),
                    Line::from(num(s.output_tps)),
                ])
            } else {
                let status = if b.history_only {
                    "history"
                } else if b.status.is_none() {
                    "polling"
                } else {
                    "unavailable"
                };
                Row::new([
                    Line::from(safe(&label)),
                    Line::from(status).style(Style::new().fg(p.dim)),
                ])
            };
            if app.selected == i {
                row.style(p.select)
            } else {
                row
            }
        });
    frame.render_widget(
        Table::new(
            rows,
            [
                Constraint::Fill(1),
                Constraint::Length(9),
                Constraint::Length(5),
                Constraint::Length(6),
                Constraint::Length(5),
                Constraint::Length(8),
                Constraint::Length(8),
            ],
        )
        .header(Row::new(
            [
                "endpoint",
                "engine",
                "run",
                "queue",
                "%load",
                "in tok/s",
                "out tok/s",
            ]
            .map(|h| {
                Line::from(h.to_string())
                    .style(Style::new().fg(p.header).add_modifier(Modifier::BOLD))
            }),
        ))
        .block(block("endpoints", p, app.settings.rounded)),
        area,
    );
}

fn kv_panel(frame: &mut Frame, area: Rect, app: &App, p: &Palette) {
    let backend = &app.backends[app.selected];
    let border = block("model / capacity", p, app.settings.rounded);
    let [models_line, gauge_area, stats_line] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(border.inner(area));
    frame.render_widget(border, area);
    let Some(s) = backend.current() else {
        let status = match &backend.status {
            Some(Err(e)) => safe(e),
            Some(Ok(_)) => "sample is stale".into(),
            None if backend.history_only => "request history only".into(),
            None => "waiting for first scrape".into(),
        };
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!(" {} │ {status}", backend.name),
                Style::new().fg(p.dim),
            ))),
            models_line,
        );
        return;
    };
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" model: ", Style::new().fg(p.dim)),
            Span::raw(models(s)),
        ])),
        models_line,
    );
    let capacity = capacity(s);
    match capacity_ratio(s) {
        Some(ratio) => {
            let label = format!(" {capacity} ");
            frame.render_widget(
                Gauge::default()
                    .ratio(ratio.clamp(0.0, 1.0))
                    .gauge_style(Style::new().fg(gauge_color(p, Some(ratio))).bg(p.dim))
                    .label(Span::styled(
                        label,
                        Style::new()
                            .fg(p.gauge_label)
                            .bg(gauge_color(p, Some(ratio)))
                            .add_modifier(Modifier::BOLD),
                    )),
                gauge_area,
            );
        }
        None => frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!(" {capacity}"),
                Style::new().fg(p.dim),
            ))),
            gauge_area,
        ),
    }
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" mean/req: ", Style::new().fg(p.dim)),
            Span::raw(format!(
                "{} in / {} out",
                rounded(s.mean_input),
                rounded(s.mean_output)
            )),
            Span::styled("  │  TTFT ", Style::new().fg(p.dim)),
            Span::raw(format!("{} s", num(s.mean_ttft))),
            Span::styled("  E2E ", Style::new().fg(p.dim)),
            Span::raw(format!("{} s", num(s.mean_e2e))),
            Span::styled("  │  ", Style::new().fg(p.dim)),
            Span::raw(format!("{} reported requests", rounded(s.completions))),
        ])),
        stats_line,
    );
}

fn graph(
    frame: &mut Frame,
    area: Rect,
    backend: &Backend,
    title: &'static str,
    color: Color,
    app: &App,
    metric: impl Fn(&GraphPoint) -> Option<f64>,
) {
    let p = app.settings.theme.palette();
    let border = block(title, &p, app.settings.rounded);
    let inner = border.inner(area);
    let values: Vec<Option<f64>> = backend
        .history
        .iter()
        .map(|s| s.as_ref().and_then(&metric))
        .collect();
    frame.render_widget(border, area);
    if values.iter().all(Option::is_none) {
        frame.render_widget(Paragraph::new(" —").style(Style::new().fg(p.dim)), inner);
        return;
    }
    let max = values.iter().flatten().copied().fold(1.0_f64, f64::max);
    let label = if max >= 1e9 {
        format!("{:.1}G", max / 1e9)
    } else if max >= 1e6 {
        format!("{:.1}M", max / 1e6)
    } else if max >= 1e4 {
        format!("{:.1}k", max / 1e3)
    } else {
        format!("{max:.0}")
    };
    let label_w = (label.len().max(3) as u16).min(inner.width.saturating_sub(4));
    let plot_w = inner.width.saturating_sub(label_w);
    if plot_w < 2 || inner.height < 3 {
        return;
    }
    // Y-axis labels in the left gutter.
    frame.render_widget(
        Paragraph::new(Span::raw(label))
            .style(Style::new().fg(p.dim))
            .alignment(Alignment::Right),
        Rect::new(inner.x, inner.y, label_w, 1),
    );
    frame.render_widget(
        Paragraph::new(Span::raw("0"))
            .style(Style::new().fg(p.dim))
            .alignment(Alignment::Right),
        Rect::new(inner.x, inner.bottom() - 1, label_w, 1),
    );
    let buf = frame.buffer_mut();
    let mut put = |x: u16, y: u16, symbol: &str, fg: Color| {
        if let Some(cell) = buf.cell_mut(Position::new(x, y)) {
            cell.set_symbol(symbol);
            cell.set_fg(fg);
        }
    };
    // Baseline.
    let base_y = inner.bottom() - 1;
    for x in inner.x + label_w..inner.x + label_w + plot_w {
        put(x, base_y, "─", p.dim);
    }
    // Samples across the plot. When the plot is wider than the sample
    // count, spread the samples evenly over the full width; otherwise keep
    // the newest samples right-aligned, one column each.
    let n = values.len().min(plot_w as usize);
    let start_i = values.len() - n;
    let rows = inner.height - 1;
    let plot_x = inner.x + label_w;
    let spread = (plot_w as usize) > n;
    // Column of sample i. When spreading, samples land evenly from the
    // first to the last plot column (a lone sample sits on the last
    // column, as before); otherwise columns are contiguous from the plot
    // edge, which is full in that case.
    let col_of = |i: usize| -> u16 {
        if !spread {
            return plot_x + i as u16;
        }
        if n == 1 {
            return plot_x + plot_w - 1;
        }
        plot_x + ((i * (plot_w - 1) as usize + (n - 1) / 2) / (n - 1)) as u16
    };
    let row_of = |v: f64| -> u16 {
        base_y - 1 - ((v / max).clamp(0.0, 1.0) * (rows - 1) as f64).round() as u16
    };
    let ramp = ["▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
    for i in 0..n {
        let Some(v) = values[start_i + i] else {
            continue;
        };
        match app.settings.graph_symbol {
            GraphSymbol::Bar => {
                let fh = (v / max).clamp(0.0, 1.0) * rows as f64;
                let solid = fh.floor() as u16;
                let rem = fh - fh.floor();
                // The columns this sample owns: up to the next sample's
                // column, or the plot's right edge for the last one.
                let end = if i + 1 < n {
                    col_of(i + 1)
                } else {
                    plot_x + plot_w
                };
                for x in col_of(i)..end {
                    for r in 0..solid.min(rows) {
                        let y = base_y - 1 - r;
                        if y >= inner.y {
                            put(x, y, "█", color);
                        }
                    }
                    if rem > 0.08 {
                        let y = base_y - 1 - solid;
                        if y >= inner.y {
                            let idx = ((rem * 8.0).ceil() as usize).clamp(1, 8);
                            put(x, y, ramp[idx - 1], color);
                        }
                    }
                }
            }
            GraphSymbol::Line | GraphSymbol::Dot => {
                let x = col_of(i);
                let y = row_of(v).max(inner.y);
                let dot = matches!(app.settings.graph_symbol, GraphSymbol::Dot);
                put(x, y, if dot { "·" } else { "•" }, color);
                if !dot
                    && i > 0
                    && let Some(prev) = values[start_i + i - 1]
                {
                    let px = col_of(i - 1);
                    let my = (row_of(prev).max(inner.y) + y) / 2;
                    put(px + (x - px) / 2, my, "·", p.dim);
                }
            }
        }
    }
}

fn request_table(frame: &mut Frame, area: Rect, app: &App, sample: Option<&Sample>, p: &Palette) {
    let message = |m: String| {
        Paragraph::new(m).style(Style::new().fg(p.dim)).block(block(
            " request history ",
            p,
            app.settings.rounded,
        ))
    };
    if !app.requests.is_configured() {
        return frame.render_widget(message(" Request history off or unavailable.".into()), area);
    }
    let backend = &app.backends[app.selected];
    let models = sample.map_or(&[][..], |s| s.models.as_slice());
    let mut rows = app.requests.matching(&backend.name, models).peekable();
    if rows.peek().is_none() {
        let text = if let Some((_, e)) = app.requests.messages().next() {
            if app.requests.pending() && e == "no sample" {
                " Reading request sources…".into()
            } else {
                format!(" {}", safe(e))
            }
        } else {
            " No matching completions. Set up a collector for request history.".into()
        };
        return frame.render_widget(message(text), area);
    }
    let wide = area.width >= 104;
    let rows = rows
        .take(usize::from(area.height.saturating_sub(3)))
        .map(|r| {
            let used = r.input.zip(r.output).and_then(|(i, o)| i.checked_add(o));
            let ctx = match (
                used,
                crate::requests::served_model(r, models).and_then(|m| m.max_model_len),
            ) {
                (Some(n), Some(max)) if max > 0 => format!("{:.0}%", n as f64 * 100.0 / max as f64),
                _ => "—".into(),
            };
            let status = r.status.as_deref().unwrap_or("—");
            let status_style = if status == "success" {
                Style::new().fg(p.good)
            } else {
                Style::new().fg(p.bad)
            };
            let mut cells = vec![
                Line::from(r.time.get(11..19).unwrap_or("—")),
                Line::from(r.app().map_or_else(|| "—".into(), safe)),
                Line::from(safe(r.route.as_deref().unwrap_or(r.model.as_str()))),
                Line::from(count(r.input)),
                Line::from(count(r.output)),
                Line::from(ctx),
                Line::from(duration(r.duration_ms)),
                Line::from(safe(status)).style(status_style),
            ];
            if wide {
                cells.push(Line::from(caller(r)));
            }
            Row::new(cells)
        });
    let mut columns = vec![
        Constraint::Length(8),
        Constraint::Fill(1),
        Constraint::Fill(2),
        Constraint::Length(7),
        Constraint::Length(7),
        Constraint::Length(5),
        Constraint::Length(8),
        Constraint::Length(7),
    ];
    let mut headers = vec![
        "UTC",
        "client app",
        "route",
        "input",
        "output",
        "ctx",
        "duration",
        "status",
    ];
    if wide {
        columns.push(Constraint::Length(19));
        headers.push("caller IP");
    }
    frame.render_widget(
        Table::new(rows, columns)
            .header(Row::new(headers.into_iter().map(|h| {
                Line::from(h).style(Style::new().fg(p.header).add_modifier(Modifier::BOLD))
            })))
            .block(block(
                "request history · recent completions",
                p,
                app.settings.rounded,
            )),
        area,
    );
}

fn footer_bar(frame: &mut Frame, area: Rect, p: &Palette, settings_error: bool) {
    let key =
        |s: &'static str| Span::styled(s, Style::new().fg(p.title).add_modifier(Modifier::BOLD));
    let hint = |s: &'static str| Span::styled(s, Style::new().fg(p.dim));
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            key(" m "),
            hint("options   "),
            key("↑/↓"),
            hint(" select endpoint   "),
            key("q"),
            hint(" quit   "),
            hint(if settings_error {
                "cannot save settings"
            } else {
                "— unavailable"
            }),
        ])),
        area,
    );
}

/// Overlay rect per LL-105-v1: at most 84x18, centered, never larger than
/// the frame (the old `clamp(46, 84)` underflowed below 46 columns).
/// `None` when the frame has no room at all.
fn overlay_rect(area: Rect) -> Option<Rect> {
    let w = area.width.min(84);
    let h = area.height.min(18);
    if w == 0 || h == 0 {
        return None;
    }
    Some(Rect {
        x: area.x + area.width.saturating_sub(w) / 2,
        y: area.y + area.height.saturating_sub(h) / 2,
        width: w,
        height: h,
    })
}

fn menu_overlay(frame: &mut Frame, area: Rect, app: &App, p: &Palette) {
    let Some(rect) = overlay_rect(area) else {
        return;
    };
    frame.render_widget(Clear, rect);
    let overlay = block("options", p, app.settings.rounded).title_top(
        Line::from(" options ")
            .style(Style::new().fg(p.title).add_modifier(Modifier::BOLD))
            .alignment(ratatui::layout::Alignment::Center),
    );
    let inner = overlay.inner(rect);
    frame.render_widget(overlay, rect);
    let selected = app.menu.unwrap_or(0);
    let items = app.settings.items();
    let rows = items.iter().enumerate().map(|(i, (label, value, _))| {
        let row = Row::new([
            Line::from(format!(" {label} ")),
            Line::from(value.clone()).style(Style::new().fg(p.title)),
        ]);
        if i == selected {
            row.style(p.select)
        } else {
            row
        }
    });
    let list = Table::new(rows, [Constraint::Fill(1), Constraint::Length(14)]).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::new().fg(p.dim)),
    );
    if rect.width >= 46 {
        let [list_area, help] =
            Layout::horizontal([Constraint::Percentage(52), Constraint::Fill(1)]).areas(inner);
        frame.render_widget(list, list_area);
        let (_, _, help_text) = items[selected.min(items.len() - 1)];
        frame.render_widget(
            Paragraph::new(help_text)
                .wrap(ratatui::widgets::Wrap { trim: true })
                .style(Style::new().fg(p.dim))
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .border_style(Style::new().fg(p.dim)),
                ),
            help,
        );
    } else {
        // Below 46 columns the help pane does not fit: settings list only.
        frame.render_widget(list, inner);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};
    use std::time::Instant;

    fn app_with_history() -> App {
        let mut backend = Backend::new("t".into(), crate::gateway::Engine::Sglang);
        for i in 0..30 {
            backend.history.push_back(Some(GraphPoint {
                running: Some(1.0),
                queued: Some(0.0),
                input_tps: Some(10.0 + i as f64),
                output_tps: Some(5.0 + i as f64),
            }));
        }
        App {
            backends: vec![backend],
            selected: 0,
            requests: crate::requests::History::default(),
            settings: crate::settings::Settings::default(),
            settings_error: false,
            menu: None,
            layout: LayoutMode::Auto,
        }
    }

    /// One backend with `n` graph samples on a rising input_tps ramp
    /// (10..10+n); `app_with_history` is the 30-sample case.
    fn app_with_n_samples(n: usize) -> App {
        let mut backend = Backend::new("t".into(), crate::gateway::Engine::Sglang);
        for i in 0..n {
            backend.history.push_back(Some(GraphPoint {
                running: Some(1.0),
                queued: Some(0.0),
                input_tps: Some(10.0 + i as f64),
                output_tps: Some(5.0 + i as f64),
            }));
        }
        App {
            backends: vec![backend],
            selected: 0,
            requests: crate::requests::History::default(),
            settings: crate::settings::Settings::default(),
            settings_error: false,
            menu: None,
            layout: LayoutMode::Auto,
        }
    }

    fn sample() -> Sample {
        Sample {
            models: vec![crate::engine::LoadedModel {
                id: "m1".into(),
                max_model_len: None,
            }],
            running: Some(2.0),
            queued: Some(0.0),
            kv_fraction: Some(0.42),
            model_memory: None,
            used_tokens: None,
            pool_tokens: None,
            input_tps: Some(12.34),
            output_tps: Some(45.67),
            mean_input: None,
            mean_output: None,
            mean_ttft: None,
            mean_e2e: None,
            completions: None,
            token_source: "test",
        }
    }

    fn backend(
        name: &str,
        engine: crate::gateway::Engine,
        status: Option<Result<Sample, String>>,
    ) -> Backend {
        let mut backend = Backend::new(name.into(), engine);
        backend.status = status;
        backend.last_update = Some(Instant::now());
        backend.history.push_back(Some(GraphPoint {
            running: Some(2.0),
            queued: Some(0.0),
            input_tps: Some(12.34),
            output_tps: Some(45.67),
        }));
        backend
    }

    fn app_with(backends: Vec<Backend>, layout: LayoutMode) -> App {
        App {
            backends,
            selected: 0,
            requests: crate::requests::History::default(),
            settings: crate::settings::Settings::default(),
            settings_error: false,
            menu: None,
            layout,
        }
    }

    fn request(
        route: &str,
        endpoint: &str,
        input: Option<u64>,
        output: Option<u64>,
        duration_ms: Option<u64>,
        status: Option<&str>,
    ) -> Request {
        Request {
            time: "2026-01-02T12:34:56.000000000Z".into(),
            model: "m1".into(),
            app: None,
            route: Some(route.into()),
            input,
            output,
            duration_ms,
            status: status.map(str::to_owned),
            caller: None,
            endpoint: Some(endpoint.into()),
        }
    }

    fn history_with(rows: Vec<Request>) -> crate::requests::History {
        let mut requests = crate::requests::History::new(1);
        requests.update(0, Ok(rows));
        requests
    }

    /// One backend with a live sample and one history row, the fixture the
    /// compact-content assertions are written against.
    fn compact_app() -> App {
        let mut app = app_with(
            vec![backend(
                "t",
                crate::gateway::Engine::Sglang,
                Some(Ok(sample())),
            )],
            LayoutMode::Auto,
        );
        app.requests = history_with(vec![request(
            "openai/very-long-route-name",
            "t",
            Some(512),
            Some(128),
            Some(1234),
            Some("success"),
        )]);
        app
    }

    fn lines_of(term: &Terminal<TestBackend>) -> Vec<String> {
        let buf = term.backend().buffer();
        let area = buf.area();
        (0..area.height)
            .map(|y| {
                (0..area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect()
    }

    fn draw_to(app: &App, width: u16, height: u16) -> Vec<String> {
        let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
        term.draw(|frame| draw(frame, app)).unwrap();
        lines_of(&term)
    }

    fn joined(lines: &[String]) -> String {
        lines.join("\n")
    }

    fn rect(width: u16, height: u16) -> Rect {
        Rect::new(0, 0, width, height)
    }

    /// Bar-fill glyphs: solid blocks plus the fractional ramp.
    const BAR_GLYPHS: [&str; 8] = ["█", "▁", "▂", "▃", "▄", "▅", "▆", "▇"];

    /// Distinct buffer columns holding any of `glyphs`, ascending.
    fn glyph_columns(term: &Terminal<TestBackend>, glyphs: &[&str]) -> Vec<u16> {
        let buf = term.backend().buffer();
        let area = buf.area();
        let mut cols: Vec<u16> = Vec::new();
        for y in area.top()..area.bottom() {
            for x in area.left()..area.right() {
                if glyphs.contains(&buf[(x, y)].symbol()) && !cols.contains(&x) {
                    cols.push(x);
                }
            }
        }
        cols.sort_unstable();
        cols
    }

    /// Leftmost and rightmost columns holding any of `glyphs`.
    fn glyph_extent(term: &Terminal<TestBackend>, glyphs: &[&str]) -> Option<(u16, u16)> {
        let cols = glyph_columns(term, glyphs);
        Some((*cols.first()?, *cols.last()?))
    }

    #[test]
    fn graph_renders_pixels() {
        let app = app_with_history();
        let mut term = Terminal::new(TestBackend::new(80, 8)).unwrap();
        let area = Rect::new(0, 0, 80, 8);
        term.draw(|frame| {
            graph(
                frame,
                area,
                &app.backends[0],
                "input tok/s",
                Color::Cyan,
                &app,
                |s| s.input_tps,
            )
        })
        .unwrap();
        let buf = term.backend().buffer();
        let bars = buf.content().iter().filter(|c| c.symbol() == "█").count();
        assert!(bars > 5, "chart drew too few bar cells (got {bars})");
        assert_eq!(buf[(3, area.bottom() - 2)].symbol(), "0");
        assert_eq!(buf[(4, area.bottom() - 1)].symbol(), "─");
    }

    #[test]
    fn graph_spreads_samples_across_full_width() {
        // LL-118: 60 samples (the HISTORY cap) on wide panels must spread
        // across the full plot width — bar and line glyphs reach from the
        // first plot column to the last, with no blank left half. Covers
        // the full layout at 250x30, compact at 250x18 and narrow 100x30.
        for (width, height) in [(250, 30), (250, 18), (100, 30)] {
            // One-cell border; the fixture max label "69" floors to the
            // 3-column gutter, so the plot spans column 4 to width - 2.
            let plot_x = 4;
            let plot_right = width - 2;
            for symbol in [GraphSymbol::Bar, GraphSymbol::Line] {
                let mut app = app_with_n_samples(60);
                app.settings.graph_symbol = symbol;
                let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
                term.draw(|frame| {
                    graph(
                        frame,
                        rect(width, height),
                        &app.backends[0],
                        "input tok/s",
                        Color::Cyan,
                        &app,
                        |s| s.input_tps,
                    )
                })
                .unwrap();
                let glyphs = match symbol {
                    GraphSymbol::Bar => BAR_GLYPHS.to_vec(),
                    _ => vec!["•"],
                };
                let (first, last) = glyph_extent(&term, &glyphs).expect("no data glyphs drawn");
                assert_eq!(
                    (first, last),
                    (plot_x, plot_right),
                    "{symbol:?} glyphs span {first}..={last} at {width}x{height}, \
                     expected {plot_x}..={plot_right}"
                );
            }
        }
    }

    #[test]
    fn graph_keeps_one_column_per_sample_when_plot_is_full() {
        // LL-118 regression guard: when samples outnumber plot columns
        // (60 samples on a 40x8 panel → 35 plot columns), the newest
        // samples keep filling every plot column, one column each.
        let mut app = app_with_n_samples(60);
        app.settings.graph_symbol = GraphSymbol::Bar;
        let mut term = Terminal::new(TestBackend::new(40, 8)).unwrap();
        term.draw(|frame| {
            graph(
                frame,
                rect(40, 8),
                &app.backends[0],
                "input tok/s",
                Color::Cyan,
                &app,
                |s| s.input_tps,
            )
        })
        .unwrap();
        // 3-column gutter; the plot spans columns 4..=38, i.e. 35 columns.
        let cols = glyph_columns(&term, &BAR_GLYPHS);
        assert_eq!(cols.first().copied(), Some(4));
        assert_eq!(cols.last().copied(), Some(38));
        assert_eq!(
            cols.len(),
            35,
            "expected one column per sample, got {cols:?}"
        );
    }

    #[test]
    fn resolve_layout_follows_the_spec_boundaries() {
        // Auto: full iff at least 100x30.
        assert_eq!(
            resolve_layout(LayoutMode::Auto, rect(99, 30)),
            ResolvedLayout::Compact
        );
        assert_eq!(
            resolve_layout(LayoutMode::Auto, rect(100, 29)),
            ResolvedLayout::Compact
        );
        assert_eq!(
            resolve_layout(LayoutMode::Auto, rect(100, 30)),
            ResolvedLayout::Full
        );
        assert_eq!(
            resolve_layout(LayoutMode::Auto, rect(120, 40)),
            ResolvedLayout::Full
        );
        assert_eq!(
            resolve_layout(LayoutMode::Auto, rect(64, 26)),
            ResolvedLayout::Compact
        );
        assert_eq!(
            resolve_layout(LayoutMode::Auto, rect(36, 14)),
            ResolvedLayout::Compact
        );
        assert_eq!(
            resolve_layout(LayoutMode::Auto, rect(20, 6)),
            ResolvedLayout::Compact
        );
        // Forced full: guard below 64x26.
        assert_eq!(
            resolve_layout(LayoutMode::Full, rect(63, 26)),
            ResolvedLayout::GuardFull
        );
        assert_eq!(
            resolve_layout(LayoutMode::Full, rect(64, 26)),
            ResolvedLayout::Full
        );
        assert_eq!(
            resolve_layout(LayoutMode::Full, rect(40, 16)),
            ResolvedLayout::GuardFull
        );
        assert_eq!(
            resolve_layout(LayoutMode::Full, rect(120, 40)),
            ResolvedLayout::Full
        );
        // Forced compact: floor 36x14.
        assert_eq!(
            resolve_layout(LayoutMode::Compact, rect(35, 14)),
            ResolvedLayout::TooSmallCompact
        );
        assert_eq!(
            resolve_layout(LayoutMode::Compact, rect(36, 14)),
            ResolvedLayout::Compact
        );
        assert_eq!(
            resolve_layout(LayoutMode::Compact, rect(120, 40)),
            ResolvedLayout::Compact
        );
        assert_eq!(
            resolve_layout(LayoutMode::Compact, rect(20, 6)),
            ResolvedLayout::TooSmallCompact
        );
        assert_eq!(
            resolve_layout(LayoutMode::Compact, rect(10, 3)),
            ResolvedLayout::TooSmallCompact
        );
    }

    #[test]
    fn compact_layout_replaces_full_below_the_breakpoint() {
        for (w, h) in [(40, 16), (40, 20), (50, 24), (64, 26), (36, 14)] {
            let text = joined(&draw_to(&compact_app(), w, h));
            // Compact markers.
            assert!(text.contains(" llmtop "), "{w}x{h}");
            assert!(text.contains("1/1 t"), "{w}x{h}");
            assert!(text.contains("output tok/s "), "{w}x{h}");
            assert!(text.contains(" recent requests"), "{w}x{h}");
            assert!(text.contains("options  ↑/↓  q quit"), "{w}x{h}");
            // No full-layout markers.
            assert!(!text.contains("endpoints"), "{w}x{h}");
            assert!(!text.contains("model / capacity"), "{w}x{h}");
            assert!(!text.contains(" input tok/s "), "{w}x{h}");
            assert!(!text.contains(" running "), "{w}x{h}");
            assert!(!text.contains(" queued "), "{w}x{h}");
            assert!(!text.contains("select endpoint"), "{w}x{h}");
            assert!(!text.contains("recent completions"), "{w}x{h}");
        }
    }

    #[test]
    fn compact_handles_missing_samples_and_errors() {
        // Polling: no status yet.
        let app = app_with(
            vec![backend("t", crate::gateway::Engine::Sglang, None)],
            LayoutMode::Auto,
        );
        let lines = draw_to(&app, 40, 16);
        let text = joined(&lines);
        assert!(text.contains("polling"));
        assert!(text.contains("waiting for first scrape"));
        // Error: one-word summary status, error text only on the model line.
        let app = app_with(
            vec![backend(
                "t",
                crate::gateway::Engine::Sglang,
                Some(Err("connection refused".into())),
            )],
            LayoutMode::Auto,
        );
        let lines = draw_to(&app, 40, 16);
        assert!(lines[1].contains("· unavailable"), "{}", lines[1]);
        assert!(joined(&lines).contains("connection refused"));
        // History-only backend.
        let mut b = backend("t", crate::gateway::Engine::Other, None);
        b.history_only = true;
        let app = app_with(vec![b], LayoutMode::Auto);
        let lines = draw_to(&app, 40, 16);
        assert!(lines[1].contains("· history"), "{}", lines[1]);
        assert!(joined(&lines).contains("request history only"));
        // A stale sample reports stale like the full kv panel.
        let mut b = backend("t", crate::gateway::Engine::Sglang, Some(Ok(sample())));
        b.last_update = None;
        let app = app_with(vec![b], LayoutMode::Auto);
        assert!(joined(&draw_to(&app, 40, 16)).contains("sample is stale"));
    }

    #[test]
    fn compact_history_messages_match_the_full_text() {
        // Configured source, no matching rows yet.
        let mut app = compact_app();
        app.requests = crate::requests::History::new(1);
        app.requests.update(0, Ok(vec![]));
        let text = joined(&draw_to(&app, 40, 16));
        assert!(text.contains("No matching completions"));
        // Pending source: reading message.
        let mut app = compact_app();
        app.requests = crate::requests::History::new(1);
        let text = joined(&draw_to(&app, 40, 16));
        assert!(text.contains("Reading request sources"));
        // Unconfigured.
        let mut app = compact_app();
        app.requests = crate::requests::History::default();
        let text = joined(&draw_to(&app, 40, 16));
        assert!(text.contains("Request history off or unavailable."));
    }

    #[test]
    fn compact_content_matches_the_existing_helpers() {
        let lines = draw_to(&compact_app(), 40, 16);
        let text = joined(&lines);
        assert!(lines[1].contains("t · SGLang · live"), "{}", lines[1]);
        assert!(text.contains("run 2"));
        assert!(text.contains("queue 0"));
        assert!(text.contains("load 42%"));
        assert!(text.contains("in 12.3 tok/s"));
        assert!(text.contains("out 45.7 tok/s"));
        assert!(text.contains("model: "));
        assert!(text.contains("m1"));
        assert!(text.contains("KV 42%")); // gauge label from capacity()
        assert!(text.contains("recent requests"));
        assert!(text.contains("12:34:56"));
        // AC7: the route cell starts with "openai/" and ends with "…".
        let row = lines
            .iter()
            .find(|l| l.contains("12:34:56"))
            .unwrap_or_else(|| panic!("no history row: {text}"));
        assert!(row.contains("openai/") && row.contains('…'), "{row}");
        assert!(text.contains("512/128"));
        assert!(text.contains("1.2s"));
        assert!(text.contains("ok"));
        // Error and missing statuses; missing tokens show "—".
        let mut app = compact_app();
        app.requests = history_with(vec![
            request("r1", "t", None, None, None, Some("failed")),
            request("r2", "t", None, Some(7), Some(5), None),
        ]);
        let text = joined(&draw_to(&app, 40, 20));
        assert!(text.contains("err"));
        assert!(text.contains("—/7"));
        assert!(text.contains("—/—"));
    }

    #[test]
    fn compact_has_no_clipping_garbage_at_the_floor() {
        let mut s = sample();
        s.models[0].id = format!("model-{}", "x".repeat(80));
        let mut b = backend(
            "backend-é-name-".repeat(6).as_str(),
            crate::gateway::Engine::Vllm,
            Some(Ok(s)),
        );
        b.history.push_back(None);
        let mut app = app_with(vec![b], LayoutMode::Auto);
        app.requests = history_with(vec![request(
            "openai/route-".repeat(12).as_str(),
            "backend-é-name-".repeat(6).as_str(),
            Some(999_999),
            Some(888_888),
            Some(1_234_567),
            Some("failed"),
        )]);
        for (w, h) in [(40, 16), (36, 14)] {
            let lines = draw_to(&app, w, h);
            // No control characters anywhere.
            for line in &lines {
                assert!(
                    !line.chars().any(char::is_control),
                    "control char rendered at {w}x{h}: {line:?}"
                );
            }
            // Long cells end in "…" on char boundaries.
            assert!(lines[0].contains('…'), "{w}x{h} top bar: {}", lines[0]);
            let model_line = lines
                .iter()
                .find(|l| l.contains("model: "))
                .unwrap_or_else(|| panic!("no model line at {w}x{h}"));
            assert!(model_line.ends_with('…'), "{w}x{h} model: {model_line}");
            let row = lines
                .iter()
                .find(|l| l.contains("12:34:56"))
                .unwrap_or_else(|| panic!("no history row at {w}x{h}"));
            assert!(row.contains('…'), "{w}x{h} route: {row}");
            assert!(row.contains("999k/888k"), "{w}x{h} tokens: {row}");
            assert!(row.contains("1234.6"), "{w}x{h} duration clipped: {row}");
            assert!(row.contains("err"), "{w}x{h} status: {row}");
            // The engine and status stay visible next to a truncated name.
            assert!(lines[1].contains(" · vLLM · live"), "{w}x{h}: {}", lines[1]);
            // Footer fits within 36 columns.
            let footer = lines.last().unwrap();
            assert!(footer.chars().count() <= 36, "{w}x{h} footer: {footer:?}");
        }
    }

    #[test]
    fn full_layout_is_unchanged_at_and_above_the_breakpoint() {
        for (w, h) in [(100, 30), (120, 40)] {
            let text = joined(&draw_to(&compact_app(), w, h));
            assert!(text.contains("endpoints"), "{w}x{h}");
            assert!(text.contains("model / capacity"), "{w}x{h}");
            assert!(text.contains(" input tok/s "), "{w}x{h}");
            assert!(text.contains(" output tok/s "), "{w}x{h}");
            assert!(text.contains(" running "), "{w}x{h}");
            assert!(text.contains(" queued "), "{w}x{h}");
            assert!(
                text.contains("request history · recent completions"),
                "{w}x{h}"
            );
            assert!(text.contains("select endpoint"), "{w}x{h}");
            // No compact markers.
            assert!(!text.contains(" recent requests"), "{w}x{h}");
            assert!(!text.contains("options  ↑/↓  q quit"), "{w}x{h}");
            // Caller IP only at 104+ columns.
            assert_eq!(text.contains("caller IP"), w >= 104, "{w}x{h}");
        }
        // Two backends still draw the full layout at 100x30 and 120x40.
        let app = app_with(
            vec![
                backend("alpha", crate::gateway::Engine::Ollama, Some(Ok(sample()))),
                backend("beta", crate::gateway::Engine::Sglang, Some(Ok(sample()))),
            ],
            LayoutMode::Auto,
        );
        let text = joined(&draw_to(&app, 100, 30));
        assert!(text.contains("endpoints"));
        let text = joined(&draw_to(&app, 120, 40));
        assert!(text.contains("endpoints"));
        assert!(text.contains("Ollama") && text.contains("SGLang"), "{text}");
    }

    #[test]
    fn forced_full_renders_full_and_guards_below_64x26() {
        // 64x26 is the full guard boundary: full renders, unchanged.
        let app = app_with(
            vec![backend(
                "t",
                crate::gateway::Engine::Sglang,
                Some(Ok(sample())),
            )],
            LayoutMode::Full,
        );
        let text = joined(&draw_to(&app, 64, 26));
        assert!(text.contains("endpoints"));
        assert!(text.contains("model / capacity"));
        assert!(!text.contains("llmtop • enlarge"));
        // 63x26 and 40x16 show the wrapped guard message.
        for (w, h) in [(63, 26), (40, 16)] {
            let text = joined(&draw_to(&app, w, h));
            assert!(
                text.contains("llmtop • enlarge the terminal (q quits)"),
                "{w}x{h}"
            );
            assert!(text.contains("plain text: llmtop --once"), "{w}x{h}");
            assert!(!text.contains("endpoints"), "{w}x{h}");
        }
    }

    #[test]
    fn forced_compact_overrides_the_breakpoint() {
        let mut app = compact_app();
        app.layout = LayoutMode::Compact;
        let text = joined(&draw_to(&app, 120, 40));
        assert!(text.contains(" recent requests"));
        assert!(text.contains("options  ↑/↓  q quit"));
        assert!(!text.contains("endpoints"));
        assert!(!text.contains("model / capacity"));
        assert!(!text.contains(" input tok/s "));
    }

    #[test]
    fn too_small_frames_render_a_wrapped_hint_without_panicking() {
        let auto = compact_app();
        let mut forced = compact_app();
        forced.layout = LayoutMode::Compact;
        for (w, h) in [(20, 6), (35, 13)] {
            for app in [&auto, &forced] {
                let lines = draw_to(app, w, h);
                let text = joined(&lines);
                // Words wrap, so assert on tokens that survive wrapping here.
                assert!(text.contains("llmtop"), "{w}x{h}: {text}");
                assert!(text.contains("36x14"), "{w}x{h}: {text}");
                assert!(text.contains("q quits"), "{w}x{h}: {text}");
                assert!(text.contains("--once"), "{w}x{h}: {text}");
                assert!(!text.contains("endpoints"), "{w}x{h}");
            }
        }
        // 10x3 shows only the first wrapped words; the draw must not panic.
        let text = joined(&draw_to(&auto, 10, 3));
        assert!(text.contains("llmtop"), "10x3: {text}");
        assert!(!text.contains("endpoints"));
        // Auto at 40x16 never shows a guard or too-small message.
        let text = joined(&draw_to(&auto, 40, 16));
        assert!(!text.contains("enlarge the terminal"));
        assert!(!text.contains("too small"));
    }

    #[test]
    fn overlay_rect_stays_inside_the_frame() {
        let cases = [
            ((40, 16), (0, 0, 40, 16)),
            ((36, 14), (0, 0, 36, 14)),
            ((30, 10), (0, 0, 30, 10)),
            ((20, 6), (0, 0, 20, 6)),
            ((60, 20), (0, 1, 60, 18)),
            ((120, 40), (18, 11, 84, 18)),
            ((100, 30), (8, 6, 84, 18)),
        ];
        for ((w, h), (x, y, ow, oh)) in cases {
            let area = rect(w, h);
            let r = overlay_rect(area).unwrap();
            assert_eq!((r.x, r.y, r.width, r.height), (x, y, ow, oh), "{w}x{h}");
            assert!(r.x + r.width <= w, "{w}x{h}");
            assert!(r.y + r.height <= h, "{w}x{h}");
            assert!(r.width <= w.min(84), "{w}x{h}");
            assert!(r.height <= h.min(18), "{w}x{h}");
        }
        assert!(overlay_rect(rect(0, 5)).is_none());
        assert!(overlay_rect(rect(5, 0)).is_none());
    }

    #[test]
    fn overlay_drops_the_help_pane_below_46_columns() {
        // Drawn directly: below 36x14 the draw() path shows the too-small
        // fallback instead, so the narrow sizes are exercised here.
        let mut app = compact_app();
        app.menu = Some(0);
        let p = app.settings.theme.palette();
        for (w, h) in [(40, 16), (36, 14), (30, 10), (20, 6)] {
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            term.draw(|frame| menu_overlay(frame, frame.area(), &app, &p))
                .unwrap();
            let text = joined(&lines_of(&term));
            // Single pane: no help text at any narrow size.
            assert!(!text.contains("Color palette for borders"), "{w}x{h}");
            // The list rows render; label cells clip on very narrow frames
            // and the table clips rows it has no height for, as before
            // (no scroll in v1). Values and labels assert per size.
            if (w, h) == (20, 6) {
                // 6 rows minus two borders leave room for the first rows only.
                assert!(text.contains("classic"), "{w}x{h}");
                assert!(text.contains("500"), "{w}x{h}");
            } else {
                for value in ["classic", "500", "bar", "true"] {
                    assert!(text.contains(value), "{w}x{h} missing {value}");
                }
                if w >= 36 {
                    for label in [
                        "Color theme",
                        "Update ms",
                        "Graph symbol",
                        "Rounded corners",
                    ] {
                        assert!(text.contains(label), "{w}x{h} missing {label}");
                    }
                } else {
                    assert!(text.contains("Rounded"), "{w}x{h}");
                }
            }
        }
        // 60x20 keeps the two-pane layout with help text.
        let mut term = Terminal::new(TestBackend::new(60, 20)).unwrap();
        term.draw(|frame| menu_overlay(frame, frame.area(), &app, &p))
            .unwrap();
        let text = joined(&lines_of(&term));
        assert!(text.contains("Color theme"));
        assert!(text.contains("Color palette for borders"));
    }

    #[test]
    fn compact_draws_the_menu_overlay_over_the_compact_frame() {
        for (w, h) in [(40, 16), (36, 14)] {
            let mut app = compact_app();
            app.menu = Some(0);
            let text = joined(&draw_to(&app, w, h));
            assert!(text.contains("Color theme"), "{w}x{h}");
            assert!(text.contains("Rounded corners"), "{w}x{h}");
            assert!(!text.contains("Color palette for borders"), "{w}x{h}");
        }
    }

    #[test]
    fn compact_follows_the_selected_backend() {
        let mut app = app_with(
            vec![
                backend("alpha", crate::gateway::Engine::Ollama, Some(Ok(sample()))),
                backend("beta", crate::gateway::Engine::Sglang, Some(Ok(sample()))),
            ],
            LayoutMode::Auto,
        );
        app.selected = 1;
        app.requests = history_with(vec![
            request(
                "route-alpha",
                "alpha",
                Some(1),
                Some(1),
                Some(1),
                Some("success"),
            ),
            request(
                "route-beta",
                "beta",
                Some(2),
                Some(2),
                Some(2),
                Some("success"),
            ),
        ]);
        let text = joined(&draw_to(&app, 40, 16));
        assert!(text.contains("2/2"));
        assert!(text.contains("beta"));
        assert!(!text.contains("alpha"));
        assert!(text.contains("route-be…"), "{text}");
        assert!(!text.contains("route-alph"));
        // Moving selection back (key handling unchanged) shows backend 1.
        app.selected = 0;
        let text = joined(&draw_to(&app, 40, 16));
        assert!(text.contains("1/2"));
        assert!(text.contains("alpha"));
        assert!(!text.contains("beta"));
        assert!(text.contains("route-al…"), "{text}");
    }

    #[test]
    fn compact_footer_flags_save_failures_and_fits_the_floor() {
        let mut app = compact_app();
        app.settings_error = true;
        let lines = draw_to(&app, 36, 14);
        let footer = lines.last().unwrap();
        // Clipped at the floor, never overflowing the frame.
        assert!(footer.contains("!save"), "{footer:?}");
        assert!(footer.chars().count() <= 36, "{footer:?}");
        // At 40 columns the suffix is fully visible.
        let lines = draw_to(&app, 40, 16);
        assert!(lines.last().unwrap().contains("!save failed"));
        // Without the error the plain footer shows.
        let app = compact_app();
        let lines = draw_to(&app, 40, 16);
        assert!(lines.last().unwrap().contains("options  ↑/↓  q quit"));
        assert!(!lines.last().unwrap().contains("!save"));
    }

    #[test]
    fn truncate_and_short_count_helpers() {
        assert_eq!(truncate("hello", 10), "hello");
        assert_eq!(truncate("hello", 5), "hello"); // exact fit, no ellipsis
        assert_eq!(truncate("hello world", 6), "hello…");
        assert_eq!(truncate("日本語です", 3), "日本…"); // char boundary safe
        assert_eq!(truncate("ab\u{7}cd", 10), "abcd"); // control stripped via safe()
        assert_eq!(truncate("abc", 0), "…");
        assert_eq!(short_count(None), "—");
        assert_eq!(short_count(Some(0)), "0");
        assert_eq!(short_count(Some(999)), "999");
        assert_eq!(short_count(Some(1000)), "1.0k");
        assert_eq!(short_count(Some(1234)), "1.2k");
        assert_eq!(short_count(Some(9999)), "9.9k");
        assert_eq!(short_count(Some(10_000)), "10k");
        assert_eq!(short_count(Some(12_345)), "12k");
        assert_eq!(short_count(Some(999_999)), "999k");
        assert_eq!(short_count(Some(1_000_000)), "1.0M");
        assert_eq!(short_count(Some(1_234_567)), "1.2M");
        assert_eq!(short_count(Some(9_999_999)), "9.9M");
        assert_eq!(short_count(Some(10_000_000)), "10M");
        assert_eq!(short_count(Some(999_999_999)), "999M");
        for v in [
            0,
            999,
            1000,
            1234,
            9999,
            10_000,
            999_999,
            1_000_000,
            9_999_999,
            999_999_999,
        ] {
            assert!(
                short_count(Some(v)).chars().count() <= 4,
                "{v} exceeded 4 characters"
            );
        }
    }

    /// Every theme defines a gauge-label colour that differs from each fill
    /// the capacity gauge can take, so the label stays readable on any ratio.
    #[test]
    fn every_theme_defines_a_readable_gauge_label() {
        for theme in crate::settings::Settings::THEMES {
            let p = theme.palette();
            assert_ne!(p.gauge_label, p.input, "{theme}: label == input fill");
            assert_ne!(p.gauge_label, p.warn, "{theme}: label == warn fill");
            assert_ne!(p.gauge_label, p.bad, "{theme}: label == bad fill");
        }
    }

    /// The capacity gauge label is painted with the theme's `gauge_label`
    /// foreground on the fill colour — never the old hard-coded black.
    #[test]
    fn gauge_label_renders_on_the_capacity_gauge() {
        for theme in crate::settings::Settings::THEMES {
            let mut app = compact_app();
            app.settings.theme = theme;
            let p = theme.palette();
            // The compact fixture's kv_fraction is 0.42, below the warn band.
            let fill = gauge_color(&p, Some(0.42));
            let mut term = Terminal::new(TestBackend::new(40, 16)).unwrap();
            term.draw(|frame| draw(frame, &app)).unwrap();
            let buf = term.backend().buffer();
            let area = buf.area();
            let mut label = String::new();
            for y in area.top()..area.bottom() {
                for x in area.left()..area.right() {
                    let cell = &buf[(x, y)];
                    if cell.fg == p.gauge_label && cell.bg == fill {
                        label.push_str(cell.symbol());
                    }
                }
            }
            assert!(
                label.contains("KV 42"),
                "{theme}: gauge label not rendered (got {label:?})"
            );
        }
    }
}
