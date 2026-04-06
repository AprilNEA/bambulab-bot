use std::sync::Arc;

use axum::Router;
use axum::routing::get;
use chrono::{Duration, Timelike, Utc, Weekday, Datelike};
use rusqlite::Connection;
use tokio::sync::{Mutex, mpsc};
use tracing::info;

mod alert;
mod config;
mod db;
mod lark;
mod printer;

pub struct AppState {
    pub config: config::AppConfig,
    pub db: Arc<Mutex<Connection>>,
    pub printer_manager: printer::manager::PrinterManager,
    pub lark_bot: Option<Arc<lark::bot::LarkBotClient>>,
    pub http: reqwest::Client,
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .init();

    let config = config::AppConfig::from_env();
    let port = config.port;

    // Database
    let conn = db::open(&config.db_path);
    let db = Arc::new(Mutex::new(conn));

    // HTTP client
    let http = reqwest::Client::new();

    // Lark bot
    let lark_bot = match (&config.lark_app_id, &config.lark_app_secret) {
        (Some(id), Some(secret)) => {
            info!("lark bot enabled");
            Some(Arc::new(lark::bot::LarkBotClient::new(
                id.clone(),
                secret.clone(),
                config.lark_base_url.clone(),
                http.clone(),
            )))
        }
        _ => {
            info!("lark bot disabled (BAMBU_LARK_APP_ID / BAMBU_LARK_APP_SECRET not set)");
            None
        }
    };

    // Alert channel
    let (alert_tx, alert_rx) = mpsc::unbounded_channel();

    // Printer manager
    let printer_manager = printer::manager::PrinterManager::new(db.clone(), alert_tx, http.clone());

    // Initialize cloud credentials if configured
    printer_manager.init_cloud(
        &config.cloud_region,
        config.cloud_email.as_deref(),
        config.cloud_password.as_deref(),
        config.cloud_token.as_deref(),
    ).await;

    // Load printers from config file
    for entry in &config.printers {
        match entry.mode.as_str() {
            "lan" => {
                if let (Some(ip), Some(ac)) = (&entry.ip, &entry.access_code) {
                    match printer_manager.add_printer_lan(&entry.name, ip, ac, &entry.serial, entry.model.as_deref()).await {
                        Ok(()) => info!(printer = %entry.name, "loaded LAN printer from config"),
                        Err(e) => {
                            if e.contains("already exists") || e.contains("UNIQUE") {
                                tracing::debug!(printer = %entry.name, "printer already in DB, skipping");
                            } else {
                                tracing::error!(printer = %entry.name, "failed to add from config: {e}");
                            }
                        }
                    }
                } else {
                    tracing::error!(printer = %entry.name, "LAN printer requires ip and access_code");
                }
            }
            _ => {
                match printer_manager.add_printer_cloud(&entry.name, &entry.serial, entry.ip.as_deref(), entry.access_code.as_deref(), entry.model.as_deref()).await {
                    Ok(()) => info!(printer = %entry.name, "loaded cloud printer from config"),
                    Err(e) => {
                        if e.contains("already exists") || e.contains("UNIQUE") {
                            tracing::debug!(printer = %entry.name, "printer already in DB, skipping");
                        } else {
                            tracing::error!(printer = %entry.name, "failed to add from config: {e}");
                        }
                    }
                }
            }
        }
    }

    // Load remaining printers from DB
    printer_manager.load_from_db().await;

    // Enable RTSP on printers with LAN access (needed for H2D/X1C camera)
    for entry in &config.printers {
        if let (Some(ip), Some(ac)) = (&entry.ip, &entry.access_code) {
            printer::camera::enable_rtsp_via_lan(ip, ac, &entry.serial);
        }
    }

    let state = Arc::new(AppState {
        config,
        db: db.clone(),
        printer_manager,
        lark_bot: lark_bot.clone(),
        http: http.clone(),
    });

    // Spawn alert engine (sends notifications via bot API to chat)
    let alert_bot = lark_bot.clone();
    let alert_chat_id = state.config.lark_chat_id.clone();
    let alert_db = db.clone();
    tokio::spawn(async move {
        alert::run_alert_engine(alert_rx, alert_db, alert_bot, alert_chat_id).await;
    });

    // Spawn Feishu WebSocket long connection
    let ws_state = state.clone();
    tokio::spawn(async move {
        lark::ws::run_ws_client(ws_state).await;
    });

    // Spawn daily/weekly summary scheduler
    let summary_bot = lark_bot.clone();
    let summary_chat_id = state.config.lark_chat_id.clone();
    let summary_db = db.clone();
    tokio::spawn(async move {
        summary_scheduler(summary_db, summary_bot, summary_chat_id).await;
    });

    // HTTP server (health check only)
    let app = Router::new()
        .route("/health", get(|| async { "ok" }))
        .with_state(state);

    let addr = format!("0.0.0.0:{port}");
    info!("bambulab-bot listening on {addr}");

    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .expect("failed to bind");

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .expect("server error");
}

async fn shutdown_signal() {
    tokio::signal::ctrl_c()
        .await
        .expect("failed to install CTRL+C handler");
    info!("shutdown signal received");
}

async fn summary_scheduler(
    db: Arc<Mutex<Connection>>,
    bot: Option<Arc<lark::bot::LarkBotClient>>,
    chat_id: Option<String>,
) {
    let (bot, chat_id) = match (bot, chat_id) {
        (Some(b), Some(c)) => (b, c),
        _ => return,
    };

    let mut interval = tokio::time::interval(std::time::Duration::from_secs(3600));
    loop {
        interval.tick().await;
        let now = Utc::now();

        if now.hour() == 8 && now.minute() < 5 {
            let since = now - Duration::days(1);
            let conn = db.lock().await;
            if let Ok(records) = db::query_history(&conn, since, None) {
                drop(conn);
                if !records.is_empty() {
                    let card = lark::cards::build_summary_card("Daily", &records);
                    let _ = bot.reply_to_chat(&chat_id, &card.card).await;
                }
            }
        }

        if now.weekday() == Weekday::Mon && now.hour() == 8 && now.minute() < 5 {
            let since = now - Duration::days(7);
            let conn = db.lock().await;
            if let Ok(records) = db::query_history(&conn, since, None) {
                drop(conn);
                if !records.is_empty() {
                    let card = lark::cards::build_summary_card("Weekly", &records);
                    let _ = bot.reply_to_chat(&chat_id, &card.card).await;
                }
            }
        }
    }
}
