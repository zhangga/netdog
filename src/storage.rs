use std::{
    path::Path,
    thread,
    time::{Duration, Instant},
};

use rusqlite::{Connection, OpenFlags, Result, params, types::Type};

const SCHEMA_VERSION: i64 = 1;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionMetadata {
    pub session_id: String,
    pub started_at_utc_ms: i64,
    pub probe_target: String,
    pub parent_pid: Option<u32>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SampleOutcome {
    Reply,
    Timeout,
    Late,
    Incomplete,
}

impl SampleOutcome {
    fn as_str(self) -> &'static str {
        match self {
            Self::Reply => "reply",
            Self::Timeout => "timeout",
            Self::Late => "late",
            Self::Incomplete => "incomplete",
        }
    }

    fn parse(value: String) -> Result<Self> {
        match value.as_str() {
            "reply" => Ok(Self::Reply),
            "timeout" => Ok(Self::Timeout),
            "late" => Ok(Self::Late),
            "incomplete" => Ok(Self::Incomplete),
            _ => Err(rusqlite::Error::FromSqlConversionFailure(
                4,
                Type::Text,
                format!("unknown probe outcome: {value}").into(),
            )),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProbeSample {
    pub sequence: u64,
    pub elapsed_ms: u64,
    pub observed_at_utc_ms: i64,
    pub outcome: SampleOutcome,
    pub rtt_micros: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EventRecord {
    pub elapsed_ms: u64,
    pub observed_at_utc_ms: i64,
    pub kind: String,
    pub details_json: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InterfaceSampleRecord {
    pub elapsed_ms: u64,
    pub observed_at_utc_ms: i64,
    pub name: String,
    pub index: u32,
    pub is_up: bool,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub rx_errors: u64,
    pub tx_errors: u64,
    pub rx_discards: u64,
    pub tx_discards: u64,
    pub rx_link_speed_bps: u64,
    pub tx_link_speed_bps: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionSummary {
    pub session_id: String,
    pub started_at_utc_ms: i64,
    pub ended_at_utc_ms: Option<i64>,
    pub probe_target: String,
    pub parent_pid: Option<u32>,
    pub status: String,
    pub sample_count: u64,
    pub reply_count: u64,
    pub timeout_count: u64,
    pub late_count: u64,
    pub incomplete_count: u64,
    pub event_count: u64,
    pub mean_rtt_micros: Option<u64>,
}

pub struct SessionStore {
    connection: Connection,
    session_id: String,
}

/// Appends telemetry that was buffered by the launcher while the recorder owned the live writer.
///
/// The launcher calls this only after normal session finalization and before generating the HTML
/// report, keeping the recording hot path single-writer.
pub fn append_session_events(path: impl AsRef<Path>, events: &[EventRecord]) -> Result<()> {
    if events.is_empty() {
        return Ok(());
    }
    let mut connection = Connection::open(path)?;
    connection.execute_batch("PRAGMA foreign_keys=ON; PRAGMA busy_timeout=2000;")?;
    let session_id: String = connection.query_row(
        "SELECT session_id FROM sessions ORDER BY started_at_utc_ms DESC LIMIT 1",
        [],
        |row| row.get(0),
    )?;
    let transaction = connection.transaction()?;
    {
        let mut statement = transaction.prepare(
            "INSERT INTO events(
                session_id, elapsed_ms, observed_at_utc_ms, kind, details_json
             ) VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        for event in events {
            statement.execute(params![
                session_id,
                event.elapsed_ms as i64,
                event.observed_at_utc_ms,
                event.kind,
                event.details_json,
            ])?;
        }
    }
    transaction.commit()
}

impl SessionStore {
    pub fn create(path: impl AsRef<Path>, metadata: SessionMetadata) -> Result<Self> {
        let connection = Connection::open(path)?;
        connection.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             PRAGMA foreign_keys=ON;
             PRAGMA busy_timeout=2000;
             CREATE TABLE IF NOT EXISTS schema_info (
                 version INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS sessions (
                 session_id TEXT PRIMARY KEY,
                 started_at_utc_ms INTEGER NOT NULL,
                 ended_at_utc_ms INTEGER,
                 probe_target TEXT NOT NULL,
                 parent_pid INTEGER,
                 status TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS probe_samples (
                 session_id TEXT NOT NULL,
                 sequence INTEGER NOT NULL,
                 elapsed_ms INTEGER NOT NULL,
                 observed_at_utc_ms INTEGER NOT NULL,
                 outcome TEXT NOT NULL,
                 rtt_micros INTEGER,
                 PRIMARY KEY (session_id, sequence),
                 FOREIGN KEY (session_id) REFERENCES sessions(session_id)
             );
             CREATE TABLE IF NOT EXISTS events (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 session_id TEXT NOT NULL,
                 elapsed_ms INTEGER NOT NULL,
                 observed_at_utc_ms INTEGER NOT NULL,
                 kind TEXT NOT NULL,
                 details_json TEXT NOT NULL,
                 FOREIGN KEY (session_id) REFERENCES sessions(session_id)
             );
             CREATE TABLE IF NOT EXISTS interface_samples (
                 session_id TEXT NOT NULL,
                 elapsed_ms INTEGER NOT NULL,
                 observed_at_utc_ms INTEGER NOT NULL,
                 name TEXT NOT NULL,
                 interface_index INTEGER NOT NULL,
                 is_up INTEGER NOT NULL,
                 rx_bytes INTEGER NOT NULL,
                 tx_bytes INTEGER NOT NULL,
                 rx_errors INTEGER NOT NULL,
                 tx_errors INTEGER NOT NULL,
                 rx_discards INTEGER NOT NULL,
                 tx_discards INTEGER NOT NULL,
                 rx_link_speed_bps INTEGER NOT NULL,
                 tx_link_speed_bps INTEGER NOT NULL,
                 PRIMARY KEY (session_id, elapsed_ms),
                 FOREIGN KEY (session_id) REFERENCES sessions(session_id)
             );
             CREATE INDEX IF NOT EXISTS idx_events_session_elapsed
                 ON events(session_id, elapsed_ms);",
        )?;
        let version_count: i64 =
            connection.query_row("SELECT COUNT(*) FROM schema_info", [], |row| row.get(0))?;
        if version_count == 0 {
            connection.execute(
                "INSERT INTO schema_info(version) VALUES (?1)",
                [SCHEMA_VERSION],
            )?;
        }
        connection.execute(
            "INSERT INTO sessions(
                session_id, started_at_utc_ms, probe_target, parent_pid, status
             ) VALUES (?1, ?2, ?3, ?4, 'recording')",
            params![
                metadata.session_id,
                metadata.started_at_utc_ms,
                metadata.probe_target,
                metadata.parent_pid,
            ],
        )?;

        Ok(Self {
            connection,
            session_id: metadata.session_id,
        })
    }

    pub fn record_probe(&mut self, sample: ProbeSample) -> Result<()> {
        self.connection.execute(
            "INSERT INTO probe_samples(
                session_id, sequence, elapsed_ms, observed_at_utc_ms, outcome, rtt_micros
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(session_id, sequence) DO UPDATE SET
                elapsed_ms=excluded.elapsed_ms,
                observed_at_utc_ms=excluded.observed_at_utc_ms,
                outcome=excluded.outcome,
                rtt_micros=excluded.rtt_micros",
            params![
                self.session_id,
                sample.sequence as i64,
                sample.elapsed_ms as i64,
                sample.observed_at_utc_ms,
                sample.outcome.as_str(),
                sample.rtt_micros.map(|value| value as i64),
            ],
        )?;
        Ok(())
    }

    pub fn record_event(&mut self, event: EventRecord) -> Result<()> {
        self.connection.execute(
            "INSERT INTO events(
                session_id, elapsed_ms, observed_at_utc_ms, kind, details_json
             ) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                self.session_id,
                event.elapsed_ms as i64,
                event.observed_at_utc_ms,
                event.kind,
                event.details_json,
            ],
        )?;
        Ok(())
    }

    pub fn record_interface(&mut self, sample: InterfaceSampleRecord) -> Result<()> {
        self.connection.execute(
            "INSERT INTO interface_samples(
                session_id, elapsed_ms, observed_at_utc_ms, name, interface_index, is_up,
                rx_bytes, tx_bytes, rx_errors, tx_errors, rx_discards, tx_discards,
                rx_link_speed_bps, tx_link_speed_bps
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
             ON CONFLICT(session_id, elapsed_ms) DO UPDATE SET
                observed_at_utc_ms=excluded.observed_at_utc_ms,
                name=excluded.name,
                interface_index=excluded.interface_index,
                is_up=excluded.is_up,
                rx_bytes=excluded.rx_bytes,
                tx_bytes=excluded.tx_bytes,
                rx_errors=excluded.rx_errors,
                tx_errors=excluded.tx_errors,
                rx_discards=excluded.rx_discards,
                tx_discards=excluded.tx_discards,
                rx_link_speed_bps=excluded.rx_link_speed_bps,
                tx_link_speed_bps=excluded.tx_link_speed_bps",
            params![
                self.session_id,
                sample.elapsed_ms as i64,
                sample.observed_at_utc_ms,
                sample.name,
                sample.index,
                sample.is_up,
                sample.rx_bytes as i64,
                sample.tx_bytes as i64,
                sample.rx_errors as i64,
                sample.tx_errors as i64,
                sample.rx_discards as i64,
                sample.tx_discards as i64,
                sample.rx_link_speed_bps as i64,
                sample.tx_link_speed_bps as i64,
            ],
        )?;
        Ok(())
    }

    pub fn finish(&mut self, ended_at_utc_ms: i64) -> Result<()> {
        self.connection.execute(
            "UPDATE sessions
             SET ended_at_utc_ms=?1, status='finalizing'
             WHERE session_id=?2",
            params![ended_at_utc_ms, self.session_id],
        )?;
        let checkpoint_deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let (busy, _, _): (i64, i64, i64) =
                self.connection
                    .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
                        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                    })?;
            if busy == 0 {
                break;
            }
            if Instant::now() >= checkpoint_deadline {
                return Err(database_busy(
                    "unable to checkpoint .ndog because another reader is active",
                ));
            }
            thread::sleep(Duration::from_millis(50));
        }

        let mode_deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let mode: String =
                self.connection
                    .query_row("PRAGMA journal_mode=DELETE", [], |row| row.get(0))?;
            if mode.eq_ignore_ascii_case("delete") {
                break;
            }
            if Instant::now() >= mode_deadline {
                return Err(database_busy(
                    "unable to finalize .ndog as a single file because another reader is active",
                ));
            }
            thread::sleep(Duration::from_millis(50));
        }
        self.connection.execute(
            "UPDATE sessions SET status='completed' WHERE session_id=?1",
            [&self.session_id],
        )?;
        Ok(())
    }
}

fn database_busy(message: &str) -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
        Some(message.to_owned()),
    )
}

pub struct SessionReader {
    connection: Connection,
}

impl SessionReader {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let connection = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        Ok(Self { connection })
    }

    pub fn summary(&self) -> Result<SessionSummary> {
        self.connection.query_row(
            "SELECT
                 s.session_id,
                 s.started_at_utc_ms,
                 s.ended_at_utc_ms,
                 s.probe_target,
                 s.parent_pid,
                 s.status,
                 (SELECT COUNT(*) FROM probe_samples p
                    WHERE p.session_id=s.session_id AND p.outcome!='incomplete'),
                 (SELECT COUNT(*) FROM probe_samples p
                    WHERE p.session_id=s.session_id AND p.outcome='reply'),
                 (SELECT COUNT(*) FROM probe_samples p
                    WHERE p.session_id=s.session_id AND p.outcome='timeout'),
                 (SELECT COUNT(*) FROM probe_samples p
                    WHERE p.session_id=s.session_id AND p.outcome='late'),
                 (SELECT COUNT(*) FROM probe_samples p
                    WHERE p.session_id=s.session_id AND p.outcome='incomplete'),
                 (SELECT COUNT(*) FROM events e WHERE e.session_id=s.session_id),
                 (SELECT CAST(AVG(p.rtt_micros) AS INTEGER) FROM probe_samples p
                    WHERE p.session_id=s.session_id AND p.outcome='reply')
             FROM sessions s
             ORDER BY s.started_at_utc_ms DESC
             LIMIT 1",
            [],
            |row| {
                Ok(SessionSummary {
                    session_id: row.get(0)?,
                    started_at_utc_ms: row.get(1)?,
                    ended_at_utc_ms: row.get(2)?,
                    probe_target: row.get(3)?,
                    parent_pid: row.get::<_, Option<i64>>(4)?.map(|value| value as u32),
                    status: row.get(5)?,
                    sample_count: row.get::<_, i64>(6)? as u64,
                    reply_count: row.get::<_, i64>(7)? as u64,
                    timeout_count: row.get::<_, i64>(8)? as u64,
                    late_count: row.get::<_, i64>(9)? as u64,
                    incomplete_count: row.get::<_, i64>(10)? as u64,
                    event_count: row.get::<_, i64>(11)? as u64,
                    mean_rtt_micros: row.get::<_, Option<i64>>(12)?.map(|value| value as u64),
                })
            },
        )
    }

    pub fn probe_samples(&self) -> Result<Vec<ProbeSample>> {
        let mut statement = self.connection.prepare(
            "SELECT sequence, elapsed_ms, observed_at_utc_ms, outcome, rtt_micros
             FROM probe_samples
             ORDER BY sequence",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(ProbeSample {
                sequence: row.get::<_, i64>(0)? as u64,
                elapsed_ms: row.get::<_, i64>(1)? as u64,
                observed_at_utc_ms: row.get(2)?,
                outcome: SampleOutcome::parse(row.get(3)?)?,
                rtt_micros: row.get::<_, Option<i64>>(4)?.map(|value| value as u64),
            })
        })?;
        rows.collect()
    }

    pub fn events(&self) -> Result<Vec<EventRecord>> {
        let mut statement = self.connection.prepare(
            "SELECT elapsed_ms, observed_at_utc_ms, kind, details_json
             FROM events
             ORDER BY elapsed_ms, id",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(EventRecord {
                elapsed_ms: row.get::<_, i64>(0)? as u64,
                observed_at_utc_ms: row.get(1)?,
                kind: row.get(2)?,
                details_json: row.get(3)?,
            })
        })?;
        rows.collect()
    }

    pub fn interface_samples(&self) -> Result<Vec<InterfaceSampleRecord>> {
        let mut statement = self.connection.prepare(
            "SELECT elapsed_ms, observed_at_utc_ms, name, interface_index, is_up,
                    rx_bytes, tx_bytes, rx_errors, tx_errors, rx_discards, tx_discards,
                    rx_link_speed_bps, tx_link_speed_bps
             FROM interface_samples
             ORDER BY elapsed_ms",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(InterfaceSampleRecord {
                elapsed_ms: row.get::<_, i64>(0)? as u64,
                observed_at_utc_ms: row.get(1)?,
                name: row.get(2)?,
                index: row.get::<_, i64>(3)? as u32,
                is_up: row.get(4)?,
                rx_bytes: row.get::<_, i64>(5)? as u64,
                tx_bytes: row.get::<_, i64>(6)? as u64,
                rx_errors: row.get::<_, i64>(7)? as u64,
                tx_errors: row.get::<_, i64>(8)? as u64,
                rx_discards: row.get::<_, i64>(9)? as u64,
                tx_discards: row.get::<_, i64>(10)? as u64,
                rx_link_speed_bps: row.get::<_, i64>(11)? as u64,
                tx_link_speed_bps: row.get::<_, i64>(12)? as u64,
            })
        })?;
        rows.collect()
    }
}
