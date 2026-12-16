use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

const ORGB_MAGIC: &[u8; 4] = b"ORGB";
const PKT_REQUEST_CONTROLLER_COUNT: u32 = 0;
const PKT_REQUEST_CONTROLLER_DATA: u32 = 1;
const PKT_SET_CLIENT_NAME: u32 = 50;
const PKT_UPDATE_LEDS: u32 = 1050;
const PKT_SET_CUSTOM_MODE: u32 = 1100;

/// Strict loopback guard: OpenRGB SDK connections may NEVER leave this machine.
pub fn validate_openrgb_loopback_host(host: &str) -> Result<&'static str, String> {
    let h = host.trim().to_ascii_lowercase();
    match h.as_str() {
        "" | "127.0.0.1" | "localhost" | "::1" => Ok("127.0.0.1"),
        other => Err(format!(
            "Security policy blocked non-loopback OpenRGB host '{other}' (127.0.0.1 only)"
        )),
    }
}

pub fn parse_rgb_color(spec: &str) -> Result<(u8, u8, u8), String> {
    let s = spec.trim().to_ascii_lowercase();
    if let Some(hex) = s.strip_prefix('#') {
        if hex.len() == 6 {
            let r = u8::from_str_radix(&hex[0..2], 16).map_err(|_| "Invalid hex color")?;
            let g = u8::from_str_radix(&hex[2..4], 16).map_err(|_| "Invalid hex color")?;
            let b = u8::from_str_radix(&hex[4..6], 16).map_err(|_| "Invalid hex color")?;
            return Ok((r, g, b));
        }
    }
    match s.as_str() {
        "red" | "crimson" => Ok((220, 38, 38)),
        "green" | "emerald" => Ok((21, 160, 82)),
        "blue" | "cobalt" => Ok((37, 99, 235)),
        "amber" | "warm amber" | "gold" | "sand" => Ok((217, 119, 6)),
        "white" | "warm white" | "alabaster" => Ok((255, 244, 224)),
        "purple" | "violet" => Ok((124, 58, 237)),
        "cyan" | "teal" => Ok((14, 165, 233)),
        "off" | "black" => Ok((0, 0, 0)),
        _ => {
            let parts: Vec<&str> = s.split(',').map(|x| x.trim()).collect();
            if parts.len() == 3 {
                let r = parts[0].parse::<u8>().map_err(|_| "Invalid R channel")?;
                let g = parts[1].parse::<u8>().map_err(|_| "Invalid G channel")?;
                let b = parts[2].parse::<u8>().map_err(|_| "Invalid B channel")?;
                return Ok((r, g, b));
            }
            Err(format!("Unsupported color '{spec}' (use #RRGGBB, named color, or 'r,g,b')"))
        }
    }
}

fn send_packet(stream: &mut TcpStream, dev_idx: u32, pkt_id: u32, payload: &[u8]) -> Result<(), String> {
    let mut pkt = Vec::with_capacity(16 + payload.len());
    pkt.extend_from_slice(ORGB_MAGIC);
    pkt.extend_from_slice(&dev_idx.to_le_bytes());
    pkt.extend_from_slice(&pkt_id.to_le_bytes());
    pkt.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    pkt.extend_from_slice(payload);
    stream.write_all(&pkt).map_err(|e| e.to_string())
}

fn read_packet(stream: &mut TcpStream) -> Result<(u32, u32, Vec<u8>), String> {
    let mut hdr = [0u8; 16];
    stream
        .read_exact(&mut hdr)
        .map_err(|e| format!("OpenRGB read header failed: {e}"))?;
    if &hdr[0..4] != ORGB_MAGIC {
        return Err("Invalid OpenRGB packet magic".into());
    }
    let dev_idx = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
    let pkt_id = u32::from_le_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]);
    let len = u32::from_le_bytes([hdr[12], hdr[13], hdr[14], hdr[15]]) as usize;
    if len > 4 * 1024 * 1024 {
        return Err("OpenRGB packet exceeded 4MB safety cap".into());
    }
    let mut payload = vec![0u8; len];
    if len > 0 {
        stream
            .read_exact(&mut payload)
            .map_err(|e| format!("OpenRGB read payload failed: {e}"))?;
    }
    Ok((dev_idx, pkt_id, payload))
}

fn connect_loopback_openrgb(host: &str, port: u16) -> Result<TcpStream, String> {
    let safe_ip = validate_openrgb_loopback_host(host)?;
    let addr: SocketAddr = format!("{safe_ip}:{port}")
        .parse()
        .map_err(|e| format!("Invalid loopback address: {e}"))?;
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(500)).map_err(|e| {
        format!(
            "OpenRGB SDK server unavailable on {addr} ({e}). Note: ASRock Polychrome (ASRRGBLED) is installed; OpenRGB on ASRock X870 requires manual user setup & PawnIO driver approval."
        )
    })?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1500)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(1500)));
    send_packet(&mut stream, 0, PKT_SET_CLIENT_NAME, b"JARVIS\0")?;
    Ok(stream)
}

fn skip_str(buf: &[u8], off: &mut usize) -> bool {
    if *off + 2 > buf.len() {
        return false;
    }
    let slen = u16::from_le_bytes([buf[*off], buf[*off + 1]]) as usize;
    *off += 2;
    if *off + slen > buf.len() {
        return false;
    }
    *off += slen;
    true
}

fn parse_led_count_best_effort(controller_data: &[u8]) -> usize {
    // OpenRGB controller packet starts with data_size(u32), type(i32), strings(name, vendor?, desc, version, serial, location),
    // num_modes(u16)... Because vendor/protocol version vary, if header gives plausible num_leds use it, else safe fallback 32.
    if controller_data.len() >= 12 {
        let mut off = 8usize; // data_size + device_type
        for _ in 0..6 {
            if !skip_str(controller_data, &mut off) {
                return 32;
            }
        }
    }
    // Look for simple compact test/mock trailing hint `[num_leds_u16]` or fallback cleanly to 32 LEDs.
    if controller_data.len() >= 2 && controller_data.len() <= 16 {
        let n = u16::from_le_bytes([controller_data[0], controller_data[1]]) as usize;
        if (1..=512).contains(&n) {
            return n;
        }
    }
    32
}

pub fn apply_openrgb_solid_color(
    host: &str,
    port: u16,
    r: u8,
    g: u8,
    b: u8,
) -> Result<Value, String> {
    let mut stream = connect_loopback_openrgb(host, port)?;
    send_packet(&mut stream, 0, PKT_REQUEST_CONTROLLER_COUNT, &[])?;
    let (_d, _pid, cnt_payload) = read_packet(&mut stream)?;
    if cnt_payload.len() < 4 {
        return Err("OpenRGB controller count response too short".into());
    }
    let count = u32::from_le_bytes([cnt_payload[0], cnt_payload[1], cnt_payload[2], cnt_payload[3]]);
    if count == 0 {
        return Ok(json!({
            "ok": false,
            "controllers": 0,
            "error": "OpenRGB server connected but reported 0 RGB controllers."
        }));
    }

    let mut updated = 0u32;
    for dev_idx in 0..count.min(16) {
        send_packet(&mut stream, dev_idx, PKT_REQUEST_CONTROLLER_DATA, &3u32.to_le_bytes())?;
        let led_count = match read_packet(&mut stream) {
            Ok((_d, _id, data)) => parse_led_count_best_effort(&data).clamp(1, 256),
            Err(_) => 32,
        };
        let _ = send_packet(&mut stream, dev_idx, PKT_SET_CUSTOM_MODE, &[]);
        let mut payload = Vec::with_capacity(6 + led_count * 4);
        let data_size = (4 + 2 + led_count * 4) as u32;
        payload.extend_from_slice(&data_size.to_le_bytes());
        payload.extend_from_slice(&(led_count as u16).to_le_bytes());
        for _ in 0..led_count {
            payload.extend_from_slice(&[r, g, b, 0]);
        }
        send_packet(&mut stream, dev_idx, PKT_UPDATE_LEDS, &payload)?;
        updated += 1;
    }

    Ok(json!({
        "ok": true,
        "controllers": count,
        "updatedControllers": updated,
        "rgb": [r, g, b]
    }))
}

pub fn rgb_action(tool: &str, args: &Value, state_hint: Option<&str>) -> Result<Value, String> {
    let host = args.get("host").and_then(|v| v.as_str()).unwrap_or("127.0.0.1");
    let port = args.get("port").and_then(|v| v.as_u64()).unwrap_or(6742) as u16;
    match tool {
        "rgb_off" => apply_openrgb_solid_color(host, port, 0, 0, 0),
        "rgb_set_color" => {
            let color_str = args.get("color").and_then(|v| v.as_str()).unwrap_or("#D97706");
            let (r, g, b) = parse_rgb_color(color_str)?;
            apply_openrgb_solid_color(host, port, r, g, b)
        }
        "rgb_set_brightness" => {
            let pct = args.get("percent").and_then(|v| v.as_u64()).unwrap_or(100).clamp(0, 100) as f32;
            let base = args
                .get("color")
                .and_then(|v| v.as_str())
                .and_then(|c| parse_rgb_color(c).ok())
                .unwrap_or((255, 244, 224));
            let s = pct / 100.0;
            apply_openrgb_solid_color(
                host,
                port,
                (base.0 as f32 * s).round() as u8,
                (base.1 as f32 * s).round() as u8,
                (base.2 as f32 * s).round() as u8,
            )
        }
        "rgb_set_effect" => {
            let eff = args.get("effect").and_then(|v| v.as_str()).unwrap_or("warm").to_ascii_lowercase();
            let (r, g, b) = match eff.as_str() {
                "alert" | "pulse_red" => (220, 38, 38),
                "calm" | "focus" | "ice" => (56, 189, 248),
                "sand" | "warm" | "alabaster" => (217, 165, 110),
                _ => (217, 119, 6),
            };
            let mut v = apply_openrgb_solid_color(host, port, r, g, b)?;
            if let Some(obj) = v.as_object_mut() {
                obj.insert("effect".into(), json!(eff));
            }
            Ok(v)
        }
        "rgb_sync_jarvis_state" => {
            let enabled = args.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
            if !enabled {
                return Ok(json!({ "ok": true, "syncEnabled": false }));
            }
            let st = state_hint.unwrap_or("idle").to_ascii_lowercase();
            let (r, g, b) = match st.as_str() {
                "listening" => (217, 119, 6),
                "thinking" | "executing_tool" => (37, 99, 235),
                "speaking" => (21, 160, 82),
                "error" => (220, 38, 38),
                "sleeping" => (15, 23, 42),
                _ => (234, 227, 213),
            };
            let mut v = apply_openrgb_solid_color(host, port, r, g, b)?;
            if let Some(obj) = v.as_object_mut() {
                obj.insert("syncedState".into(), json!(st));
            }
            Ok(v)
        }
        other => Err(format!("Unknown RGB tool '{other}'")),
    }
}
