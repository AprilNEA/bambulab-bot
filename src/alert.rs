use std::sync::Arc;

use chrono::Utc;
use rusqlite::Connection;
use tokio::sync::{Mutex, mpsc};
use tracing::{error, info};

use crate::db;
use crate::lark;
use crate::printer::models::{PrintRecord, PrintResult};

#[derive(Debug, Clone)]
pub enum AlertEvent {
    PrintStarted {
        printer_name: String,
        model: Option<String>,
        file_name: String,
        nozzle_target: Option<i64>,
        bed_target: Option<i64>,
        layer_total: Option<i64>,
    },
    PrintCompleted {
        printer_id: i64,
        printer_name: String,
        model: Option<String>,
        file_name: String,
        duration_minutes: i64,
        total_layers: Option<i64>,
    },
    PrintFailed {
        printer_id: i64,
        printer_name: String,
        model: Option<String>,
        file_name: String,
        duration_minutes: i64,
        error_code: Option<i64>,
        hms_messages: Vec<String>,
    },
    PrintCancelled {
        printer_id: i64,
        printer_name: String,
        model: Option<String>,
        file_name: String,
        duration_minutes: i64,
    },
    PrintPaused {
        printer_name: String,
        model: Option<String>,
        file_name: String,
    },
    PrintResumed {
        printer_name: String,
        model: Option<String>,
        file_name: String,
    },
    ProgressMilestone {
        printer_name: String,
        model: Option<String>,
        file_name: String,
        percent: i64,
        remaining_minutes: Option<i64>,
        layer_current: Option<i64>,
        layer_total: Option<i64>,
        nozzle_temp: Option<f64>,
        bed_temp: Option<f64>,
    },
    TempAnomaly {
        printer_name: String,
        model: Option<String>,
        component: String,
        current: f64,
        target: f64,
    },
    PrintError {
        printer_name: String,
        model: Option<String>,
        error_code: Option<i64>,
        hms_messages: Vec<String>,
    },
    PrinterOffline {
        printer_name: String,
        model: Option<String>,
    },
    PrinterOnline {
        printer_name: String,
        model: Option<String>,
    },
}

pub async fn run_alert_engine(
    mut rx: mpsc::UnboundedReceiver<AlertEvent>,
    db: Arc<Mutex<Connection>>,
    bot: Option<Arc<lark::bot::LarkBotClient>>,
    chat_id: Option<String>,
) {
    info!("alert engine started");

    // Suppress notifications during startup to avoid spamming the group
    let startup = std::time::Instant::now();
    let startup_grace = std::time::Duration::from_secs(15);

    while let Some(event) = rx.recv().await {
        // Write history for terminal print events (always)
        if let Some(record) = event_to_record(&event) {
            let conn = db.lock().await;
            if let Err(e) = db::insert_print_record(&conn, &record) {
                error!("failed to write print record: {e}");
            }
        }

        // Suppress notifications during startup grace period
        if startup.elapsed() < startup_grace {
            tracing::debug!("suppressing startup alert: {:?}", event);
            continue;
        }

        // Send notification via bot API
        if let (Some(bot), Some(cid)) = (&bot, &chat_id) {
            let card_msg = lark::cards::build_alert_card(&event);
            if let Err(e) = bot.reply_to_chat(cid, &card_msg.card).await {
                error!("failed to send alert: {e}");
            }
        }
    }

    info!("alert engine stopped");
}

fn event_to_record(event: &AlertEvent) -> Option<PrintRecord> {
    let now = Utc::now();
    match event {
        AlertEvent::PrintCompleted {
            printer_id,
            printer_name,
            file_name,
            duration_minutes,
            total_layers,
            ..
        } => Some(PrintRecord {
            id: gen_id(),
            printer_id: *printer_id,
            printer_name: printer_name.clone(),
            file_name: file_name.clone(),
            started_at: now - chrono::Duration::minutes(*duration_minutes),
            finished_at: now,
            result: PrintResult::Completed,
            total_layers: *total_layers,
            duration_minutes: *duration_minutes,
        }),
        AlertEvent::PrintFailed {
            printer_id,
            printer_name,
            file_name,
            duration_minutes,
            ..
        } => Some(PrintRecord {
            id: gen_id(),
            printer_id: *printer_id,
            printer_name: printer_name.clone(),
            file_name: file_name.clone(),
            started_at: now - chrono::Duration::minutes(*duration_minutes),
            finished_at: now,
            result: PrintResult::Failed,
            total_layers: None,
            duration_minutes: *duration_minutes,
        }),
        AlertEvent::PrintCancelled {
            printer_id,
            printer_name,
            file_name,
            duration_minutes,
            ..
        } => Some(PrintRecord {
            id: gen_id(),
            printer_id: *printer_id,
            printer_name: printer_name.clone(),
            file_name: file_name.clone(),
            started_at: now - chrono::Duration::minutes(*duration_minutes),
            finished_at: now,
            result: PrintResult::Cancelled,
            total_layers: None,
            duration_minutes: *duration_minutes,
        }),
        _ => None,
    }
}

fn gen_id() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("{nanos:x}")
}
