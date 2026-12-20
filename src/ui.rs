use crate::{App, Backend, HISTORY, engine::Sample, gateway::Request};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    symbols::Marker,
    widgets::{Axis, Block, Chart, Dataset, GraphType, Paragraph, Row, Table},
};
use std::collections::BTreeSet;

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

pub fn draw(frame: &mut Frame, app: &App) {
    if frame.area().height < 19 || frame.area().width < 64 {
        frame.render_widget(
            Paragraph::new("llmtop • enlarge the terminal (q quits)"),
            frame.area(),
        );
        return;
    }
    let (input, ni) = app.total(|s| s.input_tps);
    let (output, no) = app.total(|s| s.output_tps);
    let [title, backends, summary, throughput, queue, callers, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(5),
        Constraint::Length(2),
        Constraint::Length(5),
        Constraint::Length(4),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(frame.area());
    frame.render_widget(
        Paragraph::new(format!(
            " llmtop  │  All reporting: IN {} tok/s [{ni}]  OUT {} tok/s [{no}/{}]",
            num(input),
            num(output),
            app.backends.len(),
        ))
        .style(Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
        title,
    );
    backend_table(frame, backends, app);
    let backend = &app.backends[app.selected];
    if let Some(s) = backend.current() {
        let capacity = match (s.used_tokens, s.pool_tokens) {
            (Some(used), Some(pool)) if pool > 0 => format!("{} / {pool}", count(Some(used))),
            _ => "not exported".into(),
        };
        frame.render_widget(Paragraph::new(format!(
            " {} │ {}\n mean/req: {} in / {} out  │  TTFT {} s  E2E {} s  │  {} completed in sample  │  KV tokens {capacity}",
            backend.name, models(s), rounded(s.mean_input), rounded(s.mean_output),
            num(s.mean_ttft), num(s.mean_e2e), rounded(s.completions),
        )), summary);
    } else {
        let status = match &backend.status {
            Some(Err(e)) => safe(e),
            Some(Ok(_)) => "sample is stale".into(),
            None => "waiting for first scrape".into(),
        };
        frame.render_widget(
            Paragraph::new(format!(" {} │ {status}", backend.name)),
            summary,
        );
    }
    let [input_area, output_area] = Layout::horizontal([Constraint::Fill(1); 2]).areas(throughput);
    let [running_area, queued_area] = Layout::horizontal([Constraint::Fill(1); 2]).areas(queue);
    graph(
        frame,
        input_area,
        backend,
        " Input tok/s ",
        Color::Green,
        |s| s.input_tps,
    );
    graph(
        frame,
        output_area,
        backend,
        " Output tok/s ",
        Color::Cyan,
        |s| s.output_tps,
    );
    graph(
        frame,
        running_area,
        backend,
        " Running ",
        Color::Blue,
        |s| s.running,
    );
    graph(
        frame,
        queued_area,
        backend,
        " Queued ",
        Color::Yellow,
        |s| s.queued,
    );
    request_table(frame, callers, app, backend.current());
    frame.render_widget(
        Paragraph::new(" ↑/↓ select endpoint · q quit · 60 samples / ~2 min · — unavailable"),
        footer,
    );
}
fn backend_table(frame: &mut Frame, area: Rect, app: &App) {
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
                    label,
                    b.engine.to_string(),
                    rounded(s.running),
                    rounded(s.queued),
                    percent(s.kv_fraction),
                    num(s.input_tps),
                    num(s.output_tps),
                ])
            } else {
                let status = if b.status.is_none() {
                    "polling"
                } else {
                    "unavailable"
                };
                Row::new([label, status.into()]).style(Style::new().fg(Color::DarkGray))
            };
            if app.selected == i {
                row.style(Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD))
            } else {
                row
            }
        });
    frame.render_widget(
        Table::new(
            rows,
            [
                Constraint::Fill(1),
                Constraint::Length(11),
                Constraint::Length(5),
                Constraint::Length(6),
                Constraint::Length(4),
                Constraint::Length(9),
                Constraint::Length(9),
            ],
        )
        .header(
            Row::new([
                "  Endpoint",
                "Engine",
                "Run",
                "Queue",
                "KV",
                "In tok/s",
                "Out tok/s",
            ])
            .style(Style::new().fg(Color::Gray)),
        ),
        area,
    );
}
fn graph(
    frame: &mut Frame,
    area: Rect,
    backend: &Backend,
    title: &str,
    color: Color,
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
    let block = Block::bordered().title(title);
    if segments.iter().all(Vec::is_empty) {
        frame.render_widget(Paragraph::new(" —").block(block), area);
        return;
    }
    let all_points: Vec<Vec<(f64, f64)>> = segments;
    let datasets: Vec<_> = all_points
        .iter()
        .filter(|points| !points.is_empty())
        .map(|points| {
            Dataset::default()
                .marker(Marker::Braille)
                .graph_type(GraphType::Line)
                .style(Style::new().fg(color))
                .data(points)
        })
        .collect();
    frame.render_widget(
        Chart::new(datasets)
            .block(block)
            .x_axis(Axis::default().bounds([0.0, (HISTORY - 1) as f64]))
            .y_axis(Axis::default().bounds([0.0, max]).labels([
                ratatui::text::Span::raw("0"),
                ratatui::text::Span::raw(format!("{max:.0}")),
            ])),
        area,
    );
}
fn request_table(frame: &mut Frame, area: Rect, app: &App, sample: Option<&Sample>) {
    let message = |m: String| Paragraph::new(m).block(Block::bordered().title(" Request history "));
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
    let distinct = rows
        .iter()
        .filter_map(|r| Request::app(r))
        .collect::<BTreeSet<_>>()
        .len();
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
        Row::new([
            safe(&r.time),
            r.app().map_or_else(|| "—".into(), safe),
            safe(r.route.as_deref().unwrap_or(r.model.as_str())),
            count(r.input),
            count(r.output),
            ctx,
            duration(r.duration_ms),
            safe(r.status.as_deref().unwrap_or("—")),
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
        .header(
            Row::new([
                "UTC",
                "Client app",
                "Route",
                "Input",
                "Output",
                "Ctx",
                "Duration",
                "Status",
            ])
            .style(Style::new().fg(Color::Gray)),
        )
        .block(Block::bordered().title(format!(
            " Request history · {distinct} reported apps · recent completions "
        ))),
        area,
    );
}
