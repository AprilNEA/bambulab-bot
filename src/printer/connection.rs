use std::sync::Arc;
use std::time::Duration;

use bambulab::{Client, Command, Message};
use tokio::sync::{RwLock, broadcast, mpsc};
use tracing::{error, info, warn};

use super::models::{GcodeState, PrinterConfig, PrinterStatus};
use super::state::PrinterStateTracker;
use crate::alert::AlertEvent;

/// LAN MQTT connection loop.
pub async fn printer_loop(
    config: PrinterConfig,
    ip: &str,
    access_code: &str,
    serial: &str,
    status: Arc<RwLock<PrinterStatus>>,
    alert_tx: mpsc::UnboundedSender<AlertEvent>,
) {
    let mut state_tracker = PrinterStateTracker::new(config.id, config.name.clone(), config.model.clone());
    let mut consecutive_failures: u32 = 0;
    let ip = ip.to_string();
    let access_code = access_code.to_string();
    let serial = serial.to_string();

    loop {
        info!(printer = %config.name, ip = %ip, "connecting to printer (LAN)");

        let (tx, mut rx) = broadcast::channel::<Message>(25);
        let mut client = Client::new(
            ip.clone(),
            access_code.clone(),
            serial.clone(),
            tx,
        );

        let client_for_push = client.clone();
        let run_handle: tokio::task::JoinHandle<()> = tokio::spawn(async move {
            if let Err(e) = client.run().await {
                tracing::error!("MQTT client error: {e}");
            }
        });

        // Wait for connection or failure
        let connected = loop {
            match rx.recv().await {
                Ok(Message::Connected) => {
                    consecutive_failures = 0;
                    break true;
                }
                Ok(Message::Connecting | Message::Reconnecting) => continue,
                Ok(Message::Disconnected) => {
                    break false;
                }
                Err(_) => break false,
                _ => continue,
            }
        };

        if !connected {
            consecutive_failures += 1;
            let delay = Duration::from_secs((10 * consecutive_failures as u64).min(120));
            warn!(printer = %config.name, attempt = consecutive_failures, "connection failed, retrying in {:?}", delay);
            run_handle.abort();
            if consecutive_failures == 3 {
                let _ = alert_tx.send(AlertEvent::PrinterOffline {
                    printer_name: config.name.clone(),
                    model: config.model.clone(),
                });
            }
            tokio::time::sleep(delay).await;
            continue;
        }

        info!(printer = %config.name, "connected");
        {
            let mut s = status.write().await;
            s.online = true;
        }
        let _ = alert_tx.send(AlertEvent::PrinterOnline {
            printer_name: config.name.clone(),
            model: config.model.clone(),
        });

        // Request full status push
        if let Err(e) = client_for_push.publish(Command::PushAll).await {
            error!(printer = %config.name, "failed to send PushAll: {e}");
        }

        // Message processing loop
        loop {
            match rx.recv().await {
                Ok(Message::Print(print_data)) => {
                    // Update runtime status
                    {
                        let mut s = status.write().await;
                        let d = &print_data.print;
                        if let Some(state_str) = &d.gcode_state {
                            s.gcode_state = GcodeState::from_str(state_str);
                        }
                        if d.mc_percent.is_some() { s.progress_pct = d.mc_percent; }
                        if d.mc_remaining_time.is_some() { s.remaining_minutes = d.mc_remaining_time; }
                        if d.layer_num.is_some() { s.layer_current = d.layer_num; }
                        if d.total_layer_num.is_some() { s.layer_total = d.total_layer_num; }
                        if d.nozzle_temper.is_some() { s.nozzle_temp = d.nozzle_temper; }
                        if d.nozzle_target_temper.is_some() { s.nozzle_target = d.nozzle_target_temper; }
                        if d.bed_temper.is_some() { s.bed_temp = d.bed_temper; }
                        if d.bed_target_temper.is_some() { s.bed_target = d.bed_target_temper; }
                        if d.chamber_temper.is_some() { s.chamber_temp = d.chamber_temper; }
                        if d.subtask_name.is_some() { s.subtask_name = d.subtask_name.clone(); }
                        if d.gcode_file.is_some() { s.gcode_file = d.gcode_file.clone(); }
                        if d.wifi_signal.is_some() { s.wifi_signal = d.wifi_signal.clone(); }
                        if d.spd_lvl.is_some() { s.spd_lvl = d.spd_lvl; }
                        s.last_update = std::time::Instant::now();
                    }

                    // Run state machine
                    let alerts = state_tracker.process(&print_data.print);
                    for alert in alerts {
                        let _ = alert_tx.send(alert);
                    }
                }
                Ok(Message::Disconnected) => {
                    warn!(printer = %config.name, "disconnected");
                    {
                        let mut s = status.write().await;
                        s.online = false;
                    }
                    // The bambulab client handles reconnection internally,
                    // so we continue the loop and wait for Connected
                }
                Ok(Message::Connected) => {
                    info!(printer = %config.name, "reconnected");
                    {
                        let mut s = status.write().await;
                        s.online = true;
                    }
                    let _ = alert_tx.send(AlertEvent::PrinterOnline {
                        printer_name: config.name.clone(),
                        model: config.model.clone(),
                    });
                    if let Err(e) = client_for_push.publish(Command::PushAll).await {
                        error!(printer = %config.name, "failed to send PushAll after reconnect: {e}");
                    }
                }
                Ok(Message::Reconnecting) => {
                    let mut s = status.write().await;
                    s.online = false;
                }
                Err(broadcast::error::RecvError::Closed) => {
                    error!(printer = %config.name, "broadcast channel closed");
                    break;
                }
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    warn!(printer = %config.name, "receiver lagged by {n} messages");
                }
                _ => {}
            }
        }

        // If we get here, the client task ended unexpectedly
        run_handle.abort();
        {
            let mut s = status.write().await;
            s.online = false;
        }
        let _ = alert_tx.send(AlertEvent::PrinterOffline {
            printer_name: config.name.clone(),
            model: config.model.clone(),
        });

        consecutive_failures += 1;
        let delay = Duration::from_secs((10 * consecutive_failures as u64).min(120));
        warn!(printer = %config.name, "connection lost, retrying in {:?}", delay);
        tokio::time::sleep(delay).await;
    }
}
