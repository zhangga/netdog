use std::{fmt::Write as _, fs, io, path::Path};

use crate::storage::{EventRecord, ProbeSample, SampleOutcome, SessionReader};

#[derive(Debug)]
pub enum ReportError {
    Storage(rusqlite::Error),
    Io(io::Error),
    SameInputAndOutput,
}

impl std::fmt::Display for ReportError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Storage(error) => write!(formatter, "unable to read .ndog data: {error}"),
            Self::Io(error) => write!(formatter, "unable to write HTML report: {error}"),
            Self::SameInputAndOutput => {
                write!(formatter, "input and output resolve to the same path")
            }
        }
    }
}

impl std::error::Error for ReportError {}

impl From<rusqlite::Error> for ReportError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Storage(error)
    }
}

impl From<io::Error> for ReportError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

pub fn write_html_report(
    ndog_path: impl AsRef<Path>,
    output_path: impl AsRef<Path>,
) -> Result<(), ReportError> {
    let ndog_path = ndog_path.as_ref();
    let output_path = output_path.as_ref();
    if output_path.exists() && fs::canonicalize(ndog_path)? == fs::canonicalize(output_path)? {
        return Err(ReportError::SameInputAndOutput);
    }

    let reader = SessionReader::open(ndog_path)?;
    let summary = reader.summary()?;
    let samples = reader.probe_samples()?;
    let events = reader.events()?;
    let interface_samples = reader.interface_samples()?;
    let is_icmp = events.iter().any(|event| {
        event.kind == "session_started"
            && event
                .details_json
                .contains(r#""measurement_kind":"icmp_echo""#)
    });
    let (method_label, loss_label, sample_heading, measurement_note) = if is_icmp {
        (
            "ICMP Echo",
            "ICMP loss",
            "ICMP echo samples",
            "ICMP echo is measured entirely from the client and does not require NetDog on the DS. ICMP filtering and prioritization can differ from the game path, so ICMP loss does not equal UE game-UDP packet loss.",
        )
    } else {
        (
            "NetDog UDP Probe",
            "Probe loss",
            "Probe samples",
            "Probe loss measures NetDog round trips, not UE game-packet loss.",
        )
    };
    let loss_count = summary.timeout_count + summary.late_count;
    let loss_display = if summary.sample_count == 0 {
        "N/A".to_owned()
    } else {
        format!(
            "{:.1}%",
            loss_count as f64 * 100.0 / summary.sample_count as f64
        )
    };
    let mean_rtt = summary.mean_rtt_micros.map_or_else(
        || "N/A".to_owned(),
        |value| format!("{:.1} ms", value as f64 / 1_000.0),
    );
    let game_ping_values: Vec<u64> = events.iter().filter_map(game_reported_ping_ms).collect();
    let game_ping_display = if game_ping_values.is_empty() {
        "N/A".to_owned()
    } else {
        format!(
            "{:.1} ms",
            game_ping_values.iter().sum::<u64>() as f64 / game_ping_values.len() as f64
        )
    };
    let game_warning_count = events
        .iter()
        .filter(|event| event.kind == "game_network_warning")
        .count();

    let mut html = String::with_capacity(32_768);
    write!(
        html,
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>NetDog Network Report</title><style>
:root{{--bg:#0b1020;--panel:#141b2f;--line:#263352;--text:#e8edf7;--muted:#9baccc;--good:#55d6a0;--bad:#ff6b7a;--accent:#7aa2ff}}
*{{box-sizing:border-box}}body{{margin:0;background:var(--bg);color:var(--text);font:14px/1.5 system-ui,-apple-system,Segoe UI,sans-serif}}
main{{max-width:1180px;margin:auto;padding:28px}}h1{{margin:0 0 4px;font-size:28px}}h2{{margin:28px 0 12px;font-size:18px}}
.muted{{color:var(--muted)}}.grid{{display:grid;grid-template-columns:repeat(auto-fit,minmax(160px,1fr));gap:12px;margin-top:20px}}
.card,.panel{{background:var(--panel);border:1px solid var(--line);border-radius:12px;padding:16px}}.value{{font-size:24px;font-weight:700;margin-top:4px}}
table{{width:100%;border-collapse:collapse}}th,td{{padding:9px 10px;border-bottom:1px solid var(--line);text-align:left;vertical-align:top}}
th{{color:var(--muted);font-weight:600}}code{{white-space:pre-wrap;word-break:break-word;color:#c9d6f2}}svg{{width:100%;height:auto;display:block}}
.reply{{color:var(--good)}}.timeout,.late{{color:var(--bad)}}.incomplete{{color:var(--muted)}}
</style></head><body><main><h1>NetDog Network Report</h1>
<div class="muted">Session {} · Target {} · Method {}</div>
<div class="grid">
<div class="card"><div class="muted">Status</div><div class="value">{}</div></div>
<div class="card"><div class="muted">Samples</div><div class="value">{}</div></div>
<div class="card"><div class="muted">{}</div><div class="value">{}</div></div>
<div class="card"><div class="muted">Mean RTT</div><div class="value">{}</div></div>
<div class="card"><div class="muted">Game-reported ping</div><div class="value">{}</div><div class="muted">{} log samples</div></div>
<div class="card"><div class="muted">Game network warnings</div><div class="value">{}</div></div>
<div class="card"><div class="muted">Incomplete at stop</div><div class="value">{}</div></div>
<div class="card"><div class="muted">Events</div><div class="value">{}</div></div>
</div>"#,
        escape_html(&summary.session_id),
        escape_html(&summary.probe_target),
        method_label,
        escape_html(&summary.status),
        summary.sample_count,
        loss_label,
        loss_display,
        mean_rtt,
        game_ping_display,
        game_ping_values.len(),
        game_warning_count,
        summary.incomplete_count,
        summary.event_count,
    )
    .expect("writing to String cannot fail");

    write!(
        html,
        "<h2>RTT timeline</h2><div class=\"panel\">{}</div>",
        rtt_svg(&samples)
    )
    .expect("writing to String cannot fail");
    html.push_str("<h2>Route interface</h2><div class=\"panel\">");
    if let Some(last) = interface_samples.last() {
        let first = interface_samples
            .iter()
            .find(|sample| sample.index == last.index)
            .unwrap_or(last);
        let rx_delta = last.rx_bytes.saturating_sub(first.rx_bytes);
        let tx_delta = last.tx_bytes.saturating_sub(first.tx_bytes);
        let errors_delta = last
            .rx_errors
            .saturating_add(last.tx_errors)
            .saturating_sub(first.rx_errors.saturating_add(first.tx_errors));
        let discards_delta = last
            .rx_discards
            .saturating_add(last.tx_discards)
            .saturating_sub(first.rx_discards.saturating_add(first.tx_discards));
        write!(
            html,
            concat!(
                "<table><tbody><tr><th>Name</th><td>{}</td><th>Index</th><td>{}</td></tr>",
                "<tr><th>Status</th><td>{}</td><th>Link speed</th><td>RX {} / TX {}</td></tr>",
                "<tr><th>Interface traffic during session</th><td>RX {} / TX {}<br>",
                "<span class=\"muted\">all processes and protocols</span></td>",
                "<th>Errors / discards</th><td>{} / {}</td></tr></tbody></table>"
            ),
            escape_html(&last.name),
            last.index,
            if last.is_up { "up" } else { "down" },
            format_bps(last.rx_link_speed_bps),
            format_bps(last.tx_link_speed_bps),
            format_bytes(rx_delta),
            format_bytes(tx_delta),
            errors_delta,
            discards_delta,
        )
        .expect("writing to String cannot fail");
    } else {
        html.push_str("<div class=\"muted\">No route-interface samples were available</div>");
    }
    html.push_str("</div>");
    if let Some(settings) = events.iter().find(|event| event.kind == "session_started") {
        write!(
            html,
            "<h2>Capture settings</h2><div class=\"panel\"><code>{}</code></div>",
            escape_html(&settings.details_json),
        )
        .expect("writing to String cannot fail");
    }
    html.push_str("<h2>Events</h2><div class=\"panel\"><table><thead><tr><th>Elapsed</th><th>Event</th><th>Details</th></tr></thead><tbody>");
    if events.is_empty() {
        html.push_str("<tr><td colspan=\"3\" class=\"muted\">No events recorded</td></tr>");
    } else {
        for event in &events {
            append_event_row(&mut html, event);
        }
    }
    html.push_str("</tbody></table></div>");

    write!(
        html,
        "<h2>{sample_heading}</h2><div class=\"panel\"><table><thead><tr><th>Sequence</th><th>Elapsed</th><th>Outcome</th><th>RTT</th></tr></thead><tbody>"
    )
    .expect("writing to String cannot fail");
    for sample in samples.iter().rev().take(200).rev() {
        let outcome = match sample.outcome {
            SampleOutcome::Reply => "reply",
            SampleOutcome::Timeout => "timeout",
            SampleOutcome::Late => "late",
            SampleOutcome::Incomplete => "incomplete",
        };
        let rtt = sample.rtt_micros.map_or_else(
            || "—".to_owned(),
            |value| format!("{:.3} ms", value as f64 / 1_000.0),
        );
        write!(
            html,
            "<tr><td>{}</td><td>{:.3} s</td><td class=\"{}\">{}</td><td>{}</td></tr>",
            sample.sequence,
            sample.elapsed_ms as f64 / 1_000.0,
            outcome,
            outcome,
            rtt,
        )
        .expect("writing to String cannot fail");
    }
    write!(
        html,
        "</tbody></table></div><p class=\"muted\">{measurement_note}</p></main></body></html>"
    )
    .expect("writing to String cannot fail");
    fs::write(output_path, html)?;
    Ok(())
}

fn rtt_svg(samples: &[ProbeSample]) -> String {
    let mut points: Vec<(u64, u64)> = samples
        .iter()
        .filter(|sample| sample.outcome == SampleOutcome::Reply)
        .filter_map(|sample| sample.rtt_micros.map(|rtt| (sample.elapsed_ms, rtt)))
        .collect();
    if points.is_empty() {
        return "<div class=\"muted\">No successful RTT samples</div>".to_owned();
    }
    points.sort_unstable_by_key(|point| point.0);
    let min_x = points.first().map_or(0, |point| point.0);
    let max_x = points
        .last()
        .map_or(min_x + 1, |point| point.0)
        .max(min_x + 1);
    let max_y = points.iter().map(|point| point.1).max().unwrap_or(1).max(1);
    let mut polyline = String::new();
    for (elapsed, rtt) in &points {
        let x = 40.0 + (*elapsed - min_x) as f64 * 920.0 / (max_x - min_x) as f64;
        let y = 230.0 - *rtt as f64 * 200.0 / max_y as f64;
        write!(polyline, "{x:.1},{y:.1} ").expect("writing to String cannot fail");
    }
    format!(
        "<svg viewBox=\"0 0 1000 260\" role=\"img\" aria-label=\"RTT timeline\"><line x1=\"40\" y1=\"230\" x2=\"960\" y2=\"230\" stroke=\"#263352\"/><line x1=\"40\" y1=\"30\" x2=\"40\" y2=\"230\" stroke=\"#263352\"/><polyline fill=\"none\" stroke=\"#7aa2ff\" stroke-width=\"3\" points=\"{}\"/><text x=\"45\" y=\"24\" fill=\"#9baccc\">max {:.1} ms</text></svg>",
        polyline,
        max_y as f64 / 1_000.0,
    )
}

fn append_event_row(html: &mut String, event: &EventRecord) {
    write!(
        html,
        "<tr><td>{:.3} s</td><td>{}</td><td><code>{}</code></td></tr>",
        event.elapsed_ms as f64 / 1_000.0,
        escape_html(&event.kind),
        escape_html(&event.details_json),
    )
    .expect("writing to String cannot fail");
}

fn game_reported_ping_ms(event: &EventRecord) -> Option<u64> {
    if event.kind != "game_reported_ping" {
        return None;
    }
    event
        .details_json
        .strip_prefix(r#"{"rtt_ms":"#)?
        .strip_suffix('}')?
        .parse()
        .ok()
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn format_bytes(value: u64) -> String {
    const KIB: f64 = 1_024.0;
    const MIB: f64 = KIB * 1_024.0;
    const GIB: f64 = MIB * 1_024.0;
    match value {
        value if value >= GIB as u64 => format!("{:.2} GiB", value as f64 / GIB),
        value if value >= MIB as u64 => format!("{:.2} MiB", value as f64 / MIB),
        value if value >= KIB as u64 => format!("{:.2} KiB", value as f64 / KIB),
        value => format!("{value} B"),
    }
}

fn format_bps(value: u64) -> String {
    const MBPS: f64 = 1_000_000.0;
    const GBPS: f64 = 1_000.0 * MBPS;
    if value >= GBPS as u64 {
        format!("{:.1} Gbps", value as f64 / GBPS)
    } else if value >= MBPS as u64 {
        format!("{:.1} Mbps", value as f64 / MBPS)
    } else {
        format!("{value} bps")
    }
}
