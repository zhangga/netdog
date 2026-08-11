#![forbid(unsafe_code)]

use std::{
    io,
    net::SocketAddr,
    path::PathBuf,
    process::ExitCode,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use clap::{Parser, Subcommand};
use netdog::{
    cookie::CookieKey,
    measurement::ProbeSnapshot,
    network::{ProbeConfig, UdpProbeServer, run_probe},
    recorder::{RecordConfig, record_session_until},
    report::write_html_report,
    storage::SessionReader,
};

#[derive(Debug, Parser)]
#[command(
    name = "netdog",
    version,
    about = "Lightweight game-to-DS network probe"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the stateless-cookie UDP probe endpoint.
    Serve {
        #[arg(long, default_value = "0.0.0.0:39090")]
        listen: SocketAddr,
    },
    /// Measure round-trip health to a NetDog probe endpoint.
    Probe {
        #[arg(long)]
        target: SocketAddr,
        #[arg(long, default_value_t = 10)]
        count: u64,
        #[arg(long, default_value_t = 1_000)]
        interval_ms: u64,
        #[arg(long, default_value_t = 3_000)]
        timeout_ms: u64,
        #[arg(long)]
        json: bool,
    },
    /// Record a probe session until a duration elapses or a parent process exits.
    Record {
        #[arg(long)]
        target: SocketAddr,
        #[arg(long)]
        output: PathBuf,
        #[arg(long)]
        parent_pid: Option<u32>,
        #[arg(long)]
        duration_secs: Option<u64>,
        #[arg(long, default_value_t = 1_000)]
        interval_ms: u64,
        #[arg(long, default_value_t = 3_000)]
        timeout_ms: u64,
        #[arg(long, default_value_t = 150)]
        high_latency_ms: u64,
        #[arg(long)]
        quiet: bool,
    },
    /// Generate a self-contained HTML report from a .ndog file.
    Report {
        #[arg(long)]
        input: PathBuf,
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Print a compact summary of a .ndog file.
    Inspect {
        #[arg(long)]
        input: PathBuf,
        #[arg(long)]
        json: bool,
    },
}

fn main() -> ExitCode {
    if std::env::args_os().nth(1).is_none() {
        return match netdog::gui::run() {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("netdog: {error}");
                ExitCode::from(2)
            }
        };
    }
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("netdog: {error}");
            ExitCode::from(2)
        }
    }
}

fn run(cli: Cli) -> io::Result<()> {
    match cli.command {
        Command::Serve { listen } => serve(listen),
        Command::Probe {
            target,
            count,
            interval_ms,
            timeout_ms,
            json,
        } => {
            let snapshot = run_probe(
                target,
                ProbeConfig {
                    count,
                    interval: Duration::from_millis(interval_ms),
                    timeout: Duration::from_millis(timeout_ms),
                    cookie_refresh_interval: Duration::from_secs(20),
                },
            )?;
            if json {
                println!("{}", snapshot_json(&snapshot));
            } else {
                print_snapshot(&snapshot);
            }
            Ok(())
        }
        Command::Record {
            target,
            output,
            parent_pid,
            duration_secs,
            interval_ms,
            timeout_ms,
            high_latency_ms,
            quiet,
        } => {
            let cancelled = Arc::new(AtomicBool::new(false));
            let handler_flag = Arc::clone(&cancelled);
            ctrlc::set_handler(move || handler_flag.store(true, Ordering::Relaxed))
                .map_err(|error| io::Error::other(format!("Ctrl+C handler failed: {error}")))?;
            let result = record_session_until(
                RecordConfig {
                    target,
                    game_endpoint: None,
                    output,
                    parent_pid,
                    duration: duration_secs.map(Duration::from_secs),
                    interval: Duration::from_millis(interval_ms),
                    timeout: Duration::from_millis(timeout_ms),
                    high_latency_threshold: Duration::from_millis(high_latency_ms),
                },
                move || cancelled.load(Ordering::Relaxed),
            )
            .map_err(io::Error::other)?;
            if !quiet {
                println!(
                    "session={} file={}",
                    result.session_id,
                    result.output.display()
                );
            }
            Ok(())
        }
        Command::Report { input, output } => {
            let output = output.unwrap_or_else(|| input.with_extension("html"));
            write_html_report(&input, &output).map_err(io::Error::other)?;
            println!("report={}", output.display());
            Ok(())
        }
        Command::Inspect { input, json } => {
            let reader = SessionReader::open(input).map_err(io::Error::other)?;
            let summary = reader.summary().map_err(io::Error::other)?;
            let loss_ratio = if summary.sample_count == 0 {
                None
            } else {
                Some(
                    (summary.timeout_count + summary.late_count) as f64
                        / summary.sample_count as f64,
                )
            };
            if json {
                println!(
                    concat!(
                        "{{\"session_id\":\"{}\",\"status\":\"{}\",",
                        "\"probe_target\":\"{}\",\"sample_count\":{},",
                        "\"reply_count\":{},\"timeout_count\":{},\"late_count\":{},",
                        "\"incomplete_count\":{},\"probe_loss_ratio\":{},",
                        "\"event_count\":{}}}"
                    ),
                    json_escape(&summary.session_id),
                    json_escape(&summary.status),
                    json_escape(&summary.probe_target),
                    summary.sample_count,
                    summary.reply_count,
                    summary.timeout_count,
                    summary.late_count,
                    summary.incomplete_count,
                    optional_ratio(loss_ratio),
                    summary.event_count,
                );
            } else {
                println!(
                    concat!(
                        "session={} status={} samples={} replies={} timeouts={} late={} ",
                        "incomplete={} loss={}"
                    ),
                    summary.session_id,
                    summary.status,
                    summary.sample_count,
                    summary.reply_count,
                    summary.timeout_count,
                    summary.late_count,
                    summary.incomplete_count,
                    optional_ratio(loss_ratio),
                );
            }
            Ok(())
        }
    }
}

fn serve(listen: SocketAddr) -> io::Result<()> {
    let mut secret = [0_u8; 32];
    getrandom::fill(&mut secret).map_err(|error| {
        io::Error::other(format!("operating-system randomness failed: {error}"))
    })?;
    let mut server = UdpProbeServer::bind(listen, CookieKey::from_bytes(secret))?;
    eprintln!("netdog probe server listening on {}", server.local_addr()?);
    loop {
        server.serve_one()?;
    }
}

fn snapshot_json(snapshot: &ProbeSnapshot) -> String {
    format!(
        concat!(
            "{{\"sent\":{},\"received\":{},\"lost\":{},\"late\":{},",
            "\"probe_loss_ratio\":{},\"rtt_sample_count\":{},",
            "\"latest_rtt_ms\":{},\"mean_rtt_ms\":{},",
            "\"p50_rtt_ms\":{},\"p95_rtt_ms\":{},\"rtt_variation_ms\":{}}}"
        ),
        snapshot.sent,
        snapshot.received,
        snapshot.lost,
        snapshot.late,
        optional_ratio(snapshot.loss_ratio),
        snapshot.rtt_sample_count,
        optional_duration_ms(snapshot.latest_rtt),
        optional_duration_ms(snapshot.mean_rtt),
        optional_duration_ms(snapshot.p50_rtt),
        optional_duration_ms(snapshot.p95_rtt),
        optional_duration_ms(snapshot.rtt_variation),
    )
}

fn optional_ratio(value: Option<f64>) -> String {
    value.map_or_else(|| "null".to_owned(), |value| format!("{value:.6}"))
}

fn optional_duration_ms(value: Option<Duration>) -> String {
    value.map_or_else(
        || "null".to_owned(),
        |value| format!("{:.3}", value.as_secs_f64() * 1_000.0),
    )
}

fn json_escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

fn print_snapshot(snapshot: &ProbeSnapshot) {
    println!(
        "sent={} received={} lost={} late={} loss={} rtt_samples={} mean_rtt={}",
        snapshot.sent,
        snapshot.received,
        snapshot.lost,
        snapshot.late,
        optional_ratio(snapshot.loss_ratio),
        snapshot.rtt_sample_count,
        optional_duration_ms(snapshot.mean_rtt),
    );
}
