use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::Command;
use std::time::Duration;

/// Capture a JPEG snapshot from a Bambu Lab printer.
/// Tries port 6000 TLS protocol first (P1/A1), falls back to RTSP (X1/H2).
pub fn capture_snapshot(ip: &str, access_code: &str) -> Result<Vec<u8>, String> {
    // Try port 6000 first (P1P, P1S, A1, A1 Mini)
    match capture_via_port6000(ip, access_code) {
        Ok(data) => return Ok(data),
        Err(e) => {
            tracing::debug!(ip, "port 6000 failed: {e}, trying RTSP");
        }
    }

    // Fallback: RTSP via ffmpeg (X1C, H2D, etc.)
    capture_via_rtsp(ip, access_code)
}

/// Port 6000 TLS JPEG stream protocol (P1/A1 series).
fn capture_via_port6000(ip: &str, access_code: &str) -> Result<Vec<u8>, String> {
    let mut auth = [0u8; 80];
    auth[0..4].copy_from_slice(&0x40u32.to_le_bytes());
    auth[4..8].copy_from_slice(&0x3000u32.to_le_bytes());
    auth[16..20].copy_from_slice(b"bblp");
    let ac = access_code.as_bytes();
    let ac_len = ac.len().min(32);
    auth[48..48 + ac_len].copy_from_slice(&ac[..ac_len]);

    let addr = format!("{ip}:6000");
    let tcp = TcpStream::connect_timeout(
        &addr.parse().map_err(|e| format!("bad address: {e}"))?,
        Duration::from_secs(5),
    )
    .map_err(|e| format!("TCP connect: {e}"))?;

    tcp.set_read_timeout(Some(Duration::from_secs(10)))
        .map_err(|e| format!("set timeout: {e}"))?;

    let connector = native_tls::TlsConnector::builder()
        .danger_accept_invalid_certs(true)
        .danger_accept_invalid_hostnames(true)
        .build()
        .map_err(|e| format!("TLS builder: {e}"))?;

    let mut tls = connector
        .connect(ip, tcp)
        .map_err(|e| format!("TLS handshake: {e}"))?;

    tls.write_all(&auth)
        .map_err(|e| format!("auth send: {e}"))?;

    let mut header = [0u8; 16];
    tls.read_exact(&mut header)
        .map_err(|e| format!("header read: {e}"))?;

    let payload_size =
        u32::from_le_bytes([header[0], header[1], header[2], header[3]]) as usize;
    if payload_size == 0 || payload_size > 10_000_000 {
        return Err(format!("invalid payload size: {payload_size}"));
    }

    let mut data = vec![0u8; payload_size];
    tls.read_exact(&mut data)
        .map_err(|e| format!("payload read: {e}"))?;

    if data.len() >= 2 && data[0] == 0xFF && data[1] == 0xD8 {
        Ok(data)
    } else {
        Err(format!(
            "not JPEG (first bytes: {:02x}{:02x})",
            data.get(0).copied().unwrap_or(0),
            data.get(1).copied().unwrap_or(0)
        ))
    }
}

/// Enable RTSP on a printer via LAN MQTT (needed for H2D/X1C before RTSP capture).
/// This is a fire-and-forget operation.
pub fn enable_rtsp_via_lan(ip: &str, access_code: &str, serial: &str) {
    let ip = ip.to_string();
    let ac = access_code.to_string();
    let serial = serial.to_string();

    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        let Ok(rt) = rt else { return };
        rt.block_on(async {
            let create_opts = paho_mqtt::CreateOptionsBuilder::new()
                .server_uri(format!("mqtts://{}:8883", ip))
                .client_id(format!("bambu-rtsp-{}", serial))
                .finalize();

            let mqtt = match paho_mqtt::AsyncClient::new(create_opts) {
                Ok(c) => c,
                Err(_) => return,
            };

            let ssl = paho_mqtt::SslOptionsBuilder::new()
                .enable_server_cert_auth(false)
                .verify(false)
                .finalize();

            let conn = paho_mqtt::ConnectOptionsBuilder::new()
                .ssl_options(ssl)
                .keep_alive_interval(Duration::from_secs(5))
                .connect_timeout(Duration::from_secs(5))
                .user_name("bblp")
                .password(&ac)
                .finalize();

            if mqtt.connect(conn).await.is_err() { return; }

            let topic = format!("device/{}/request", serial);
            let cmd = r#"{"camera":{"command":"ipcam_rtsp_url","sequence_id":"0","param":"enable"}}"#;
            let msg = paho_mqtt::Message::new(&topic, cmd, paho_mqtt::QOS_0);
            let _ = mqtt.publish(msg).await;
            tokio::time::sleep(Duration::from_secs(1)).await;
            let _ = mqtt.disconnect(None).await;
            tracing::info!(printer_ip = %ip, "RTSP enable command sent via LAN");
        });
    });
}

/// RTSP snapshot via ffmpeg (X1C, H2D, P2S, etc.).
fn capture_via_rtsp(ip: &str, access_code: &str) -> Result<Vec<u8>, String> {
    let url = format!("rtsps://bblp:{access_code}@{ip}:322/streaming/live/1");
    let tmp = format!("/tmp/bambu_snap_{}.jpg", std::process::id());

    let output = Command::new("ffmpeg")
        .args([
            "-y",
            "-loglevel", "error",
            "-rtsp_transport", "tcp",
            "-i", &url,
            "-frames:v", "1",
            &tmp,
        ])
        .output()
        .map_err(|e| format!("ffmpeg not found or failed to start: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("ffmpeg failed: {stderr}"));
    }

    let data = std::fs::read(&tmp).map_err(|e| format!("read snapshot: {e}"))?;
    let _ = std::fs::remove_file(&tmp);

    if data.len() >= 2 && data[0] == 0xFF && data[1] == 0xD8 {
        Ok(data)
    } else {
        Err("ffmpeg output is not JPEG".into())
    }
}
