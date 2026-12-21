use crate::{
    App, Backend, GraphPoint,
    engine::Sample,
    gateway::Request,
    settings::{GraphSymbol, Theme},
};
use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Layout, Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Gauge, Paragraph, Row, Table},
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

pub fn draw(frame: &mut Frame, app: &App) {
    if frame.area().height < 26 || frame.area().width < 64 {
        frame.render_widget(
            Paragraph::new("llmtop • enlarge the terminal (q quits)"),
            frame.area(),
        );
        return;
    }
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
                    .style(Style::new().fg(Color::Black).add_modifier(Modifier::BOLD))
                    .label(label),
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
    // Newest samples, right-aligned, one column each.
    let n = values.len().min(plot_w as usize);
    let start_i = values.len() - n;
    let rows = inner.height - 1;
    let x0 = inner.x + label_w + (plot_w - n as u16);
    let row_of = |v: f64| -> u16 {
        base_y - 1 - ((v / max).clamp(0.0, 1.0) * (rows - 1) as f64).round() as u16
    };
    let ramp = ["▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
    for i in 0..n {
        let Some(v) = values[start_i + i] else {
            continue;
        };
        let x = (x0 + i as u16).min(inner.right() - 1);
        match app.settings.graph_symbol {
            GraphSymbol::Bar => {
                let fh = (v / max).clamp(0.0, 1.0) * rows as f64;
                let solid = fh.floor() as u16;
                let rem = fh - fh.floor();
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
            GraphSymbol::Line | GraphSymbol::Dot => {
                let y = row_of(v).max(inner.y);
                let dot = matches!(app.settings.graph_symbol, GraphSymbol::Dot);
                put(x, y, if dot { "·" } else { "•" }, color);
                if !dot
                    && i > 0
                    && x > x0
                    && let Some(prev) = values[start_i + i - 1]
                {
                    let my = (row_of(prev).max(inner.y) + y) / 2;
                    put(x - 1, my, "·", p.dim);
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

fn menu_overlay(frame: &mut Frame, area: Rect, app: &App, p: &Palette) {
    let w = area.width.clamp(46, 84);
    let h = area.height.clamp(10, 18);
    let rect = Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + (area.height - h) / 2,
        width: w,
        height: h,
    };
    frame.render_widget(Clear, rect);
    let overlay = block("options", p, app.settings.rounded).title_top(
        Line::from(" options ")
            .style(Style::new().fg(p.title).add_modifier(Modifier::BOLD))
            .alignment(ratatui::layout::Alignment::Center),
    );
    let inner = overlay.inner(rect);
    frame.render_widget(overlay, rect);
    let [list, help] =
        Layout::horizontal([Constraint::Percentage(52), Constraint::Fill(1)]).areas(inner);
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
    frame.render_widget(
        Table::new(rows, [Constraint::Fill(1), Constraint::Length(12)]).block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::new().fg(p.dim)),
        ),
        list,
    );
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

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
        }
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
}
