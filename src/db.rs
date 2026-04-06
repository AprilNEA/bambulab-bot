use chrono::{DateTime, Utc};
use rusqlite::{Connection, params};

use crate::printer::models::{ConnectionMode, PrintRecord, PrintResult, PrinterConfig};

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS printers (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    name        TEXT NOT NULL UNIQUE,
    serial      TEXT NOT NULL UNIQUE,
    mode        TEXT NOT NULL DEFAULT 'lan' CHECK(mode IN ('lan','cloud')),
    model       TEXT,
    ip          TEXT,
    access_code TEXT,
    cloud_region TEXT,
    added_at    TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE IF NOT EXISTS print_history (
    id               TEXT PRIMARY KEY,
    printer_id       INTEGER NOT NULL REFERENCES printers(id) ON DELETE CASCADE,
    printer_name     TEXT NOT NULL,
    file_name        TEXT NOT NULL,
    started_at       TEXT NOT NULL,
    finished_at      TEXT NOT NULL,
    result           TEXT NOT NULL CHECK(result IN ('completed','failed','cancelled')),
    total_layers     INTEGER,
    duration_minutes INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_print_history_finished
    ON print_history(finished_at);
"#;

pub fn open(path: &str) -> Connection {
    let conn = Connection::open(path).expect("failed to open database");
    conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;")
        .expect("failed to set pragmas");
    conn.execute_batch(SCHEMA).expect("failed to run migrations");
    conn
}

pub fn insert_printer_lan(conn: &Connection, name: &str, ip: &str, access_code: &str, serial: &str, model: Option<&str>) -> rusqlite::Result<PrinterConfig> {
    conn.execute(
        "INSERT INTO printers (name, serial, mode, ip, access_code, model) VALUES (?1, ?2, 'lan', ?3, ?4, ?5)",
        params![name, serial, ip, access_code, model],
    )?;
    let id = conn.last_insert_rowid();
    Ok(PrinterConfig {
        id, name: name.into(), serial: serial.into(),
        mode: ConnectionMode::Lan { ip: ip.clone().into(), access_code: access_code.clone().into() },
        model: model.map(Into::into),
        lan_ip: Some(ip.into()), lan_access_code: Some(access_code.into()),
    })
}

pub fn insert_printer_cloud(conn: &Connection, name: &str, serial: &str, region: &str, lan_ip: Option<&str>, lan_ac: Option<&str>, model: Option<&str>) -> rusqlite::Result<PrinterConfig> {
    conn.execute(
        "INSERT INTO printers (name, serial, mode, cloud_region, ip, access_code, model) VALUES (?1, ?2, 'cloud', ?3, ?4, ?5, ?6)",
        params![name, serial, region, lan_ip, lan_ac, model],
    )?;
    let id = conn.last_insert_rowid();
    Ok(PrinterConfig {
        id, name: name.into(), serial: serial.into(),
        mode: ConnectionMode::Cloud { region: region.into() },
        model: model.map(Into::into),
        lan_ip: lan_ip.map(Into::into), lan_access_code: lan_ac.map(Into::into),
    })
}

pub fn remove_printer(conn: &Connection, name: &str) -> rusqlite::Result<bool> {
    let count = conn.execute("DELETE FROM printers WHERE name = ?1", params![name])?;
    Ok(count > 0)
}

pub fn list_printers(conn: &Connection) -> rusqlite::Result<Vec<PrinterConfig>> {
    let mut stmt = conn.prepare("SELECT id, name, serial, mode, ip, access_code, cloud_region, model FROM printers")?;
    let rows = stmt.query_map([], row_to_config)?;
    rows.collect()
}

pub fn get_printer_by_name(conn: &Connection, name: &str) -> rusqlite::Result<Option<PrinterConfig>> {
    let mut stmt = conn.prepare("SELECT id, name, serial, mode, ip, access_code, cloud_region, model FROM printers WHERE name = ?1")?;
    let mut rows = stmt.query_map(params![name], row_to_config)?;
    match rows.next() {
        Some(r) => Ok(Some(r?)),
        None => Ok(None),
    }
}

fn row_to_config(row: &rusqlite::Row) -> rusqlite::Result<PrinterConfig> {
    let mode_str: String = row.get(3)?;
    let ip: Option<String> = row.get(4)?;
    let access_code: Option<String> = row.get(5)?;
    let mode = match mode_str.as_str() {
        "cloud" => ConnectionMode::Cloud {
            region: row.get::<_, Option<String>>(6)?.unwrap_or_else(|| "us".into()),
        },
        _ => ConnectionMode::Lan {
            ip: ip.clone().unwrap_or_default(),
            access_code: access_code.clone().unwrap_or_default(),
        },
    };
    Ok(PrinterConfig {
        id: row.get(0)?,
        name: row.get(1)?,
        serial: row.get(2)?,
        mode,
        model: row.get(7)?,
        lan_ip: ip,
        lan_access_code: access_code,
    })
}

pub fn insert_print_record(conn: &Connection, record: &PrintRecord) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO print_history (id, printer_id, printer_name, file_name, started_at, finished_at, result, total_layers, duration_minutes)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            record.id,
            record.printer_id,
            record.printer_name,
            record.file_name,
            record.started_at.to_rfc3339(),
            record.finished_at.to_rfc3339(),
            record.result.as_str(),
            record.total_layers,
            record.duration_minutes,
        ],
    )?;
    Ok(())
}

pub fn query_history(conn: &Connection, since: DateTime<Utc>, printer_name: Option<&str>) -> rusqlite::Result<Vec<PrintRecord>> {
    let since_str = since.to_rfc3339();
    if let Some(name) = printer_name {
        let mut stmt = conn.prepare(
            "SELECT id, printer_id, printer_name, file_name, started_at, finished_at, result, total_layers, duration_minutes
             FROM print_history WHERE finished_at >= ?1 AND printer_name = ?2 ORDER BY finished_at DESC"
        )?;
        let rows = stmt.query_map(params![since_str, name], row_to_record)?;
        rows.collect()
    } else {
        let mut stmt = conn.prepare(
            "SELECT id, printer_id, printer_name, file_name, started_at, finished_at, result, total_layers, duration_minutes
             FROM print_history WHERE finished_at >= ?1 ORDER BY finished_at DESC"
        )?;
        let rows = stmt.query_map(params![since_str], row_to_record)?;
        rows.collect()
    }
}

fn row_to_record(row: &rusqlite::Row) -> rusqlite::Result<PrintRecord> {
    let started_str: String = row.get(4)?;
    let finished_str: String = row.get(5)?;
    let result_str: String = row.get(6)?;
    Ok(PrintRecord {
        id: row.get(0)?,
        printer_id: row.get(1)?,
        printer_name: row.get(2)?,
        file_name: row.get(3)?,
        started_at: DateTime::parse_from_rfc3339(&started_str)
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_default(),
        finished_at: DateTime::parse_from_rfc3339(&finished_str)
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_default(),
        result: PrintResult::from_str(&result_str),
        total_layers: row.get(7)?,
        duration_minutes: row.get(8)?,
    })
}
