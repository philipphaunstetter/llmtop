use crate::{
    App, Backend, HISTORY,
    engine::Sample,
    gateway::Request,
    settings::{GraphSymbol, Theme},
};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    symbols::Marker,
    text::{Line, Span},
    widgets::{
        Axis, Block, BorderType, Borders, Chart, Clear, Dataset, Gauge, GraphType, Paragraph, Row,
        Table,
    },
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
    let mut names: Vec<_> = s
        .models
        .iter()
        .map(|m| match (m.max_model_len, s.pool_tokens) {
            (Some(max), _) if max > 0 => format!("{} (ctx {max})", safe(&m.id)),
            (_, Some(pool)) if pool > 0 => format!("{} (ctx {pool})", safe(&m.id)),
            _ => safe(&m.id),
        })
        .collect();
    names.sort();
    names.join(", ")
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
fn marker(symbol: GraphSymbol) -> Marker {
    match symbol {
        GraphSymbol::Braille => Marker::Braille,
        GraphSymbol::Bar => Marker::Bar,
        GraphSymbol::Block => Marker::Block,
        GraphSymbol::Dot => Marker::Dot,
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
    if frame.area().height < 21 || frame.area().width < 64 {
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
    footer_bar(frame, footer, &p);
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
                    Line::from(percent(s.kv_fraction))
                        .style(Style::new().fg(gauge_color(p, s.kv_fraction))),
                    Line::from(num(s.input_tps)),
                    Line::from(num(s.output_tps)),
                ])
            } else {
                let status = if b.status.is_none() {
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
                "kv",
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
    let [models_line, gauge_area, stats_line] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(block("kv / model", p, app.settings.rounded).inner(area));
    let Some(s) = backend.current() else {
        let status = match &backend.status {
            Some(Err(e)) => safe(e),
            Some(Ok(_)) => "sample is stale".into(),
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
    let capacity = match (s.used_tokens, s.pool_tokens) {
        (Some(used), Some(pool)) if pool > 0 => format!("{used} / {pool}"),
        _ => "not exported".into(),
    };
    match s.kv_fraction {
        Some(ratio) => {
            let label = format!(" kv {:.0}%  {capacity} ", ratio * 100.0);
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
                format!(" kv pool: {capacity}"),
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
            Span::raw(format!("{} completed in sample", rounded(s.completions))),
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
    metric: impl Fn(&Sample) -> Option<f64>,
) {
    let mut segments = vec![vec![]];
    let start = HISTORY.saturating_sub(backend.history.len());
    let mut max = 1.0_f64;
    for (i, sample) in backend.history.iter().enumerate() {
        if let Some(value) = sample.as_ref().and_then(&metric) {
            max = max.max(value);
            segments
                .last_mut()
                .unwrap()
                .push(((start + i) as f64, value));
        } else if !segments.last().unwrap().is_empty() {
            segments.push(vec![]);
        }
    }
    let border = block(title, &app.settings.theme.palette(), app.settings.rounded);
    if segments.iter().all(Vec::is_empty) {
        frame.render_widget(
            Paragraph::new(" —").style(Style::new().fg(app.settings.theme.palette().dim)),
            border.inner(area),
        );
        frame.render_widget(border, area);
        return;
    }
    let datasets: Vec<_> = segments
        .iter()
        .filter(|points| !points.is_empty())
        .map(|points| {
            Dataset::default()
                .marker(marker(app.settings.graph_symbol))
                .graph_type(GraphType::Bar)
                .style(Style::new().fg(color))
                .data(points)
        })
        .collect();
    frame.render_widget(
        Chart::new(datasets).block(border).y_axis(
            Axis::default()
                .bounds([0.0, max])
                .labels([Span::raw("0"), Span::raw(format!("{max:.0}"))]),
        ),
        area,
    );
}

fn request_table(frame: &mut Frame, area: Rect, app: &App, sample: Option<&Sample>, p: &Palette) {
    let message = |m: String| {
        Paragraph::new(m).style(Style::new().fg(p.dim)).block(block(
            " request history ",
            p,
            app.settings.rounded,
        ))
    };
    let source = app.backends[app.selected]
        .requests
        .and_then(|i| app.requests.get(i));
    let records = match source {
        None => {
            return frame.render_widget(
                message(" No request history configured for this endpoint.".into()),
                area,
            );
        }
        Some(None) => {
            return frame
                .render_widget(message(" Reading configured request source…".into()), area);
        }
        Some(Some(Err(e))) => {
            return frame.render_widget(message(format!(" {}", safe(e))), area);
        }
        Some(Some(Ok(records))) => records,
    };
    let rows: Vec<_> = records
        .iter()
        .filter(|r| crate::requests::served_model(r, sample.map_or(&[], |s| &s.models)).is_some())
        .collect();
    if rows.is_empty() {
        return frame.render_widget(
            message(" No matching completed requests in the recent sample.".into()),
            area,
        );
    }
    let rows = rows.iter().map(|r| {
        let used = r.input.zip(r.output).and_then(|(i, o)| i.checked_add(o));
        let ctx = match (
            used,
            sample
                .and_then(|s| crate::requests::served_model(r, &s.models))
                .and_then(|m| m.max_model_len.or(sample.and_then(|s| s.pool_tokens))),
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
        Row::new([
            Line::from(safe(&r.time)),
            Line::from(r.app().map_or_else(|| "—".into(), safe)),
            Line::from(safe(r.route.as_deref().unwrap_or(r.model.as_str()))),
            Line::from(count(r.input)),
            Line::from(count(r.output)),
            Line::from(ctx),
            Line::from(duration(r.duration_ms)),
            Line::from(safe(status)).style(status_style),
        ])
    });
    frame.render_widget(
        Table::new(
            rows,
            [
                Constraint::Length(8),
                Constraint::Fill(2),
                Constraint::Fill(1),
                Constraint::Length(7),
                Constraint::Length(7),
                Constraint::Length(5),
                Constraint::Length(8),
                Constraint::Length(7),
            ],
        )
        .header(Row::new(
            [
                "utc",
                "client app",
                "route",
                "input",
                "output",
                "ctx",
                "duration",
                "status",
            ]
            .map(|h| {
                Line::from(h.to_string())
                    .style(Style::new().fg(p.header).add_modifier(Modifier::BOLD))
            }),
        ))
        .block(block(
            "request history · recent completions",
            p,
            app.settings.rounded,
        )),
        area,
    );
}

fn footer_bar(frame: &mut Frame, area: Rect, p: &Palette) {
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
            hint("— unavailable"),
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
