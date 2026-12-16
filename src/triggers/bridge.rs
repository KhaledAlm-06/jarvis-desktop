use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

const WS_MAGIC: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

#[derive(Debug, Clone)]
pub enum BridgeCommand {
    Wake { mode: String, prompt: Option<String> },
    ToggleHud,
    Stop,
    Restart,
    Sleep,
    SleepGpu,
    ToggleMute,
    ScreenInspect { prompt: Option<String> },
    Test,
}

pub trait BridgeHandler: Send + Sync + 'static {
    fn pid(&self) -> u32 {
        std::process::id()
    }
    fn state_label(&self) -> String;
    fn hud_visible(&self) -> bool;
    fn auth_token(&self) -> Option<String>;
    fn diagnostics_json(&self) -> Value {
        json!({})
    }
    fn handle_command(&self, cmd: BridgeCommand);
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() || ab.is_empty() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn extract_auth_token(headers: &str) -> Option<String> {
    for line in headers.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            if key.eq_ignore_ascii_case("x-jarvis-token") {
                return Some(val.to_string());
            }
            if key.eq_ignore_ascii_case("authorization") {
                if let Some(rest) = val.strip_prefix("Bearer ").or_else(|| val.strip_prefix("bearer ")) {
                    return Some(rest.trim().to_string());
                }
            }
        }
    }
    None
}

fn extract_header(headers: &str, name: &str) -> Option<String> {
    for line in headers.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case(name) {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

pub async fn start_bridge_server(
    port: u16,
    handler: Arc<dyn BridgeHandler>,
) -> Result<u16, String> {
    start_bridge_server_with_shutdown(port, handler, CancellationToken::new()).await
}

pub async fn start_bridge_server_with_shutdown(
    port: u16,
    handler: Arc<dyn BridgeHandler>,
    shutdown: CancellationToken,
) -> Result<u16, String> {
    let listener = TcpListener::bind(("127.0.0.1", port))
        .await
        .map_err(|e| format!("Stream Deck bridge bind failed on 127.0.0.1:{port}: {e}"))?;
    let bound_port = listener.local_addr().map(|a| a.port()).unwrap_or(port);

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                res = listener.accept() => match res {
                    Ok((stream, _)) => {
                        let h = Arc::clone(&handler);
                        tokio::spawn(async move {
                            let _ = handle_conn(stream, bound_port, h).await;
                        });
                    }
                    Err(_) => {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                }
            }
        }
    });

    Ok(bound_port)
}

async fn read_full_http_request(stream: &mut TcpStream) -> std::io::Result<(String, Vec<u8>)> {
    let mut raw = Vec::with_capacity(2048);
    let mut tmp = [0u8; 2048];
    let header_end;
    loop {
        if raw.len() > 65_536 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "HTTP headers exceed 64KB",
            ));
        }
        let n = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut tmp))
            .await
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "HTTP read timeout"))??;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "Connection closed",
            ));
        }
        raw.extend_from_slice(&tmp[..n]);
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
        if let Some(pos) = raw.windows(2).position(|w| w == b"\n\n") {
            header_end = pos + 2;
            break;
        }
    }

    let header_str = String::from_utf8_lossy(&raw[..header_end]).to_string();
    let content_len = extract_header(&header_str, "content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0)
        .min(65_536);

    let mut body = raw[header_end..].to_vec();
    while body.len() < content_len {
        let n = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut tmp))
            .await
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "HTTP body timeout"))??;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(content_len);
    Ok((header_str, body))
}

async fn handle_conn(
    mut stream: TcpStream,
    port: u16,
    handler: Arc<dyn BridgeHandler>,
) -> std::io::Result<()> {
    let Ok((header_part, body_bytes)) = read_full_http_request(&mut stream).await else {
        return Ok(());
    };
    let body_raw = String::from_utf8_lossy(&body_bytes);

    let first_line = header_part.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("GET");
    let raw_path = parts.next().unwrap_or("/");
    let path = raw_path.split('?').next().unwrap_or(raw_path);

    // Unauthenticated minimal liveness endpoint only (zero secrets/logs)
    if method == "GET" && path == "/health" {
        return write_json(
            &mut stream,
            "200 OK",
            json!({
                "ok": true,
                "app": "jarvis-v5",
                "state": handler.state_label(),
                "hudVisible": handler.hud_visible(),
                "port": port
            }),
        )
        .await;
    }

    // All control & WebSocket routes require a valid DPAPI bearer/X-Jarvis-Token
    let expected = handler.auth_token().unwrap_or_default();
    let provided = extract_auth_token(&header_part).unwrap_or_default();
    if expected.is_empty() || !constant_time_eq(&expected, &provided) {
        return write_json(
            &mut stream,
            "401 Unauthorized",
            json!({ "ok": false, "error": "Invalid or missing X-Jarvis-Token / Bearer token" }),
        )
        .await;
    }

    // Authenticated WebSocket upgrade for Stream Deck real-time control
    if method == "GET"
        && path == "/ws"
        && extract_header(&header_part, "upgrade")
            .map(|u| u.eq_ignore_ascii_case("websocket"))
            .unwrap_or(false)
    {
        if let Some(ws_key) = extract_header(&header_part, "sec-websocket-key") {
            return handle_websocket(stream, ws_key, handler).await;
        }
    }

    let body_json: Value = if body_raw.trim().is_empty() {
        Value::Null
    } else {
        serde_json::from_str(body_raw.trim()).unwrap_or(Value::Null)
    };

    let (status, payload) = match (method, path) {
        ("GET", "/diag") => (
            "200 OK",
            json!({
                "ok": true,
                "pid": handler.pid(),
                "diag": handler.diagnostics_json()
            }),
        ),
        ("POST", "/wake") => {
            let mode = body_json
                .get("mode")
                .and_then(|v| v.as_str())
                .unwrap_or("voice")
                .to_string();
            let prompt = body_json
                .get("prompt")
                .and_then(|v| v.as_str())
                .map(String::from);
            handler.handle_command(BridgeCommand::Wake { mode, prompt });
            ("200 OK", json!({ "ok": true }))
        }
        ("POST", "/toggle") => {
            handler.handle_command(BridgeCommand::ToggleHud);
            ("200 OK", json!({ "ok": true }))
        }
        ("POST", "/stop") => {
            handler.handle_command(BridgeCommand::Stop);
            ("200 OK", json!({ "ok": true }))
        }
        ("POST", "/restart") => {
            handler.handle_command(BridgeCommand::Restart);
            ("200 OK", json!({ "ok": true }))
        }
        ("POST", "/sleep") => {
            handler.handle_command(BridgeCommand::Sleep);
            ("200 OK", json!({ "ok": true }))
        }
        ("POST", "/sleep-gpu") => {
            handler.handle_command(BridgeCommand::SleepGpu);
            ("200 OK", json!({ "ok": true }))
        }
        ("POST", "/mute") => {
            handler.handle_command(BridgeCommand::ToggleMute);
            ("200 OK", json!({ "ok": true }))
        }
        ("POST", "/screen") => {
            let prompt = body_json
                .get("prompt")
                .and_then(|v| v.as_str())
                .map(String::from);
            handler.handle_command(BridgeCommand::ScreenInspect { prompt });
            ("200 OK", json!({ "ok": true }))
        }
        ("POST", "/test") => {
            handler.handle_command(BridgeCommand::Test);
            ("200 OK", json!({ "ok": true, "state": handler.state_label() }))
        }
        _ => ("404 Not Found", json!({ "ok": false, "error": "Not found" })),
    };

    write_json(&mut stream, status, payload).await
}

async fn write_json(stream: &mut TcpStream, status: &str, payload: Value) -> std::io::Result<()> {
    let body_str = payload.to_string();
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body_str.len()
    );
    stream.write_all(header.as_bytes()).await?;
    stream.write_all(body_str.as_bytes()).await?;
    Ok(())
}

async fn handle_websocket(
    mut stream: TcpStream,
    ws_key: String,
    handler: Arc<dyn BridgeHandler>,
) -> std::io::Result<()> {
    let accept = compute_ws_accept(&ws_key);
    let handshake = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    stream.write_all(handshake.as_bytes()).await?;
    send_ws_text(
        &mut stream,
        &json!({ "ok": true, "state": handler.state_label(), "hudVisible": handler.hud_visible() }).to_string(),
    )
    .await?;

    let mut hdr = [0u8; 2];
    loop {
        if stream.read_exact(&mut hdr).await.is_err() {
            break;
        }
        let opcode = hdr[0] & 0x0f;
        if opcode == 0x8 {
            break; // Close frame
        }
        let masked = (hdr[1] & 0x80) != 0;
        let mut len = (hdr[1] & 0x7f) as usize;
        if len == 126 {
            let mut ext = [0u8; 2];
            if stream.read_exact(&mut ext).await.is_err() {
                break;
            }
            len = u16::from_be_bytes(ext) as usize;
        } else if len > 126 {
            break; // Reject oversized frames cleanly
        }
        let mut mask = [0u8; 4];
        if masked && stream.read_exact(&mut mask).await.is_err() {
            break;
        }
        let mut payload = vec![0u8; len];
        if len > 0 && stream.read_exact(&mut payload).await.is_err() {
            break;
        }
        if masked {
            for (i, b) in payload.iter_mut().enumerate() {
                *b ^= mask[i % 4];
            }
        }
        if opcode == 0x9 {
            // Reply Pong (0xA) cleanly so client heartbeats never drop
            let _ = send_ws_frame(&mut stream, 0x8A, &payload).await;
            continue;
        }
        if opcode == 0x1 {
            if let Ok(v) = serde_json::from_slice::<Value>(&payload) {
                let action = v.get("action").and_then(|a| a.as_str()).unwrap_or("");
                let mut known = true;
                match action {
                    "wake" => {
                        let mode = v.get("mode").and_then(|x| x.as_str()).unwrap_or("voice").to_string();
                        let prompt = v.get("prompt").and_then(|x| x.as_str()).map(String::from);
                        handler.handle_command(BridgeCommand::Wake { mode, prompt });
                    }
                    "toggle" => handler.handle_command(BridgeCommand::ToggleHud),
                    "stop" => handler.handle_command(BridgeCommand::Stop),
                    "restart" => handler.handle_command(BridgeCommand::Restart),
                    "sleep" => handler.handle_command(BridgeCommand::Sleep),
                    "sleep-gpu" => handler.handle_command(BridgeCommand::SleepGpu),
                    "mute" => handler.handle_command(BridgeCommand::ToggleMute),
                    "screen" => {
                        let prompt = v.get("prompt").and_then(|x| x.as_str()).map(String::from);
                        handler.handle_command(BridgeCommand::ScreenInspect { prompt });
                    }
                    "test" => handler.handle_command(BridgeCommand::Test),
                    _ => {
                        known = false;
                    }
                }
                let reply = if known {
                    json!({ "ok": true, "action": action, "state": handler.state_label() })
                } else {
                    json!({ "ok": false, "error": format!("Unknown action '{action}'"), "state": handler.state_label() })
                };
                send_ws_text(&mut stream, &reply.to_string()).await?;
            }
        }
    }
    Ok(())
}

async fn send_ws_frame(stream: &mut TcpStream, first_byte: u8, b: &[u8]) -> std::io::Result<()> {
    let mut frame = Vec::with_capacity(10 + b.len());
    frame.push(first_byte);
    if b.len() < 126 {
        frame.push(b.len() as u8);
    } else if b.len() <= u16::MAX as usize {
        frame.push(126);
        frame.extend_from_slice(&(b.len() as u16).to_be_bytes());
    } else {
        frame.push(127);
        frame.extend_from_slice(&(b.len() as u64).to_be_bytes());
    }
    frame.extend_from_slice(b);
    stream.write_all(&frame).await
}

async fn send_ws_text(stream: &mut TcpStream, text: &str) -> std::io::Result<()> {
    send_ws_frame(stream, 0x81, text.as_bytes()).await
}

fn compute_ws_accept(client_key: &str) -> String {
    let mut msg = format!("{}{}", client_key.trim(), WS_MAGIC).into_bytes();
    let bit_len = (msg.len() as u64) * 8;
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[4 * i], chunk[4 * i + 1], chunk[4 * i + 2], chunk[4 * i + 3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for i in 0..80 {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(w[i]);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }

    let mut digest = [0u8; 20];
    for i in 0..5 {
        digest[4 * i..4 * i + 4].copy_from_slice(&h[i].to_be_bytes());
    }
    B64.encode(digest)
}
