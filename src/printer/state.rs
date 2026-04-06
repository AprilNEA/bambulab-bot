use std::collections::HashSet;
use std::time::Instant;

use bambulab::PrintData;

use super::models::GcodeState;
use crate::alert::AlertEvent;

const TEMP_ALERT_COOLDOWN_SECS: u64 = 300; // 5 minutes
const NOZZLE_TEMP_THRESHOLD: f64 = 15.0;
const BED_TEMP_THRESHOLD: f64 = 10.0;

pub struct PrinterStateTracker {
    printer_id: i64,
    printer_name: String,
    model: Option<String>,
    prev_gcode_state: GcodeState,
    prev_progress: Option<i64>,
    notified_milestones: HashSet<i64>,
    print_start_time: Option<Instant>,
    current_file: Option<String>,
    last_temp_alert: Option<Instant>,
    last_error_alert: Option<Instant>,
}

impl PrinterStateTracker {
    pub fn new(printer_id: i64, printer_name: String, model: Option<String>) -> Self {
        Self {
            printer_id,
            printer_name,
            model,
            prev_gcode_state: GcodeState::Idle,
            prev_progress: None,
            notified_milestones: HashSet::new(),
            print_start_time: None,
            current_file: None,
            last_temp_alert: None,
            last_error_alert: None,
        }
    }

    pub fn process(&mut self, data: &PrintData) -> Vec<AlertEvent> {
        let mut alerts = Vec::new();

        let new_state = data
            .gcode_state
            .as_deref()
            .map(GcodeState::from_str)
            .unwrap_or_else(|| self.prev_gcode_state.clone());

        let file_name = data
            .subtask_name
            .as_deref()
            .or(data.gcode_file.as_deref())
            .or(self.current_file.as_deref())
            .unwrap_or("unknown")
            .to_string();

        // State transitions
        if new_state != self.prev_gcode_state {
            if let Some(alert) = self.detect_transition(&new_state, &file_name, data) {
                alerts.push(alert);
            }
        }

        // Progress milestones (only while printing)
        if new_state == GcodeState::Running {
            if let Some(pct) = data.mc_percent {
                for milestone in [25, 50, 75] {
                    let crossed = match self.prev_progress {
                        Some(prev) => prev < milestone && pct >= milestone,
                        None => pct >= milestone,
                    };
                    if crossed && !self.notified_milestones.contains(&milestone) {
                        self.notified_milestones.insert(milestone);
                        alerts.push(AlertEvent::ProgressMilestone {
                            printer_name: self.printer_name.clone(),
                            model: self.model.clone(),
                            file_name: file_name.clone(),
                            percent: milestone,
                            remaining_minutes: data.mc_remaining_time,
                            layer_current: data.layer_num,
                            layer_total: data.total_layer_num,
                            nozzle_temp: data.nozzle_temper,
                            bed_temp: data.bed_temper,
                        });
                    }
                }
                self.prev_progress = Some(pct);
            }
        }

        // Temperature anomaly detection
        self.check_temp_anomaly(data, &mut alerts);

        // Error detection
        self.check_errors(data, &mut alerts);

        // Update tracked file
        if data.subtask_name.is_some() || data.gcode_file.is_some() {
            self.current_file = Some(file_name);
        }

        self.prev_gcode_state = new_state;
        alerts
    }

    fn detect_transition(
        &mut self,
        new_state: &GcodeState,
        file_name: &str,
        data: &PrintData,
    ) -> Option<AlertEvent> {
        let prev = &self.prev_gcode_state;

        match (prev, new_state) {
            (GcodeState::Idle | GcodeState::Finish | GcodeState::Failed, GcodeState::Prepare | GcodeState::Running) => {
                self.print_start_time = Some(Instant::now());
                self.notified_milestones.clear();
                self.prev_progress = None;
                Some(AlertEvent::PrintStarted {
                    printer_name: self.printer_name.clone(),
                    model: self.model.clone(),
                    file_name: file_name.to_string(),
                    nozzle_target: data.nozzle_target_temper,
                    bed_target: data.bed_target_temper,
                    layer_total: data.total_layer_num,
                })
            }
            (GcodeState::Running | GcodeState::Pause, GcodeState::Finish) => {
                let duration = self.print_start_time.map(|t| t.elapsed().as_secs() / 60).unwrap_or(0) as i64;
                let alert = AlertEvent::PrintCompleted {
                    printer_id: self.printer_id,
                    printer_name: self.printer_name.clone(),
                    model: self.model.clone(),
                    file_name: file_name.to_string(),
                    duration_minutes: duration,
                    total_layers: data.total_layer_num,
                };
                self.print_start_time = None;
                Some(alert)
            }
            (GcodeState::Running | GcodeState::Pause, GcodeState::Failed) => {
                let duration = self.print_start_time.map(|t| t.elapsed().as_secs() / 60).unwrap_or(0) as i64;
                let hms_messages = extract_hms_messages(data);
                let alert = AlertEvent::PrintFailed {
                    printer_id: self.printer_id,
                    printer_name: self.printer_name.clone(),
                    model: self.model.clone(),
                    file_name: file_name.to_string(),
                    duration_minutes: duration,
                    error_code: data.print_error,
                    hms_messages,
                };
                self.print_start_time = None;
                Some(alert)
            }
            (GcodeState::Running | GcodeState::Prepare, GcodeState::Idle) => {
                let duration = self.print_start_time.map(|t| t.elapsed().as_secs() / 60).unwrap_or(0) as i64;
                let alert = AlertEvent::PrintCancelled {
                    printer_id: self.printer_id,
                    printer_name: self.printer_name.clone(),
                    model: self.model.clone(),
                    file_name: file_name.to_string(),
                    duration_minutes: duration,
                };
                self.print_start_time = None;
                Some(alert)
            }
            (GcodeState::Running, GcodeState::Pause) => {
                Some(AlertEvent::PrintPaused {
                    printer_name: self.printer_name.clone(),
                    model: self.model.clone(),
                    file_name: file_name.to_string(),
                })
            }
            (GcodeState::Pause, GcodeState::Running) => {
                Some(AlertEvent::PrintResumed {
                    printer_name: self.printer_name.clone(),
                    model: self.model.clone(),
                    file_name: file_name.to_string(),
                })
            }
            _ => None,
        }
    }

    fn check_temp_anomaly(&mut self, data: &PrintData, alerts: &mut Vec<AlertEvent>) {
        if let Some(last) = self.last_temp_alert {
            if last.elapsed().as_secs() < TEMP_ALERT_COOLDOWN_SECS {
                return;
            }
        }

        // Nozzle
        if let (Some(current), Some(target)) = (data.nozzle_temper, data.nozzle_target_temper) {
            if target > 0 && (current - target as f64).abs() > NOZZLE_TEMP_THRESHOLD {
                self.last_temp_alert = Some(Instant::now());
                alerts.push(AlertEvent::TempAnomaly {
                    printer_name: self.printer_name.clone(),
                    model: self.model.clone(),
                    component: "Nozzle".into(),
                    current,
                    target: target as f64,
                });
                return;
            }
        }

        // Bed
        if let (Some(current), Some(target)) = (data.bed_temper, data.bed_target_temper) {
            if target > 0 && (current - target as f64).abs() > BED_TEMP_THRESHOLD {
                self.last_temp_alert = Some(Instant::now());
                alerts.push(AlertEvent::TempAnomaly {
                    printer_name: self.printer_name.clone(),
                    model: self.model.clone(),
                    component: "Bed".into(),
                    current,
                    target: target as f64,
                });
            }
        }
    }

    fn check_errors(&mut self, data: &PrintData, alerts: &mut Vec<AlertEvent>) {
        let has_error = data.print_error.is_some_and(|e| e != 0);
        let has_hms = data.hms.as_ref().is_some_and(|h| !h.is_empty());

        if !has_error && !has_hms {
            return;
        }

        if let Some(last) = self.last_error_alert {
            if last.elapsed().as_secs() < TEMP_ALERT_COOLDOWN_SECS {
                return;
            }
        }

        self.last_error_alert = Some(Instant::now());
        alerts.push(AlertEvent::PrintError {
            printer_name: self.printer_name.clone(),
            model: self.model.clone(),
            error_code: data.print_error,
            hms_messages: extract_hms_messages(data),
        });
    }
}

fn extract_hms_messages(data: &PrintData) -> Vec<String> {
    data.hms
        .as_ref()
        .map(|hms| {
            hms.iter()
                .filter_map(|v| serde_json::to_string(v).ok())
                .collect()
        })
        .unwrap_or_default()
}
