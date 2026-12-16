use crate::config::{app_data_dir, dpapi_decrypt, dpapi_encrypt, AppConfig};
use crate::privacy::record_external_audit;
use crate::tools::system::shell_execute_open;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

pub const GOOGLE_AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
pub const GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
pub const GOOGLE_USERINFO_URL: &str = "https://www.googleapis.com/oauth2/v2/userinfo";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoogleAuthError {
    NotConnected(String),
    MissingCredentials(String),
    TokenExpiredInvalidGrant(String),
    Offline(String),
    Cancelled,
    Other(String),
}

impl std::fmt::Display for GoogleAuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GoogleAuthError::NotConnected(s)
            | GoogleAuthError::MissingCredentials(s)
            | GoogleAuthError::TokenExpiredInvalidGrant(s)
            | GoogleAuthError::Offline(s)
            | GoogleAuthError::Other(s) => write!(f, "{s}"),
            GoogleAuthError::Cancelled => write!(f, "Cancelled"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OAuthTokenResponse {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_in: Option<i64>,
    pub scope: Option<String>,
    pub token_type: Option<String>,
}

/// Pure-Rust FIPS 180-4 SHA-256 for PKCE S256 (`BASE64URL(SHA256(code_verifier))`).
pub fn sha256_bytes(input: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (input.len() as u64) * 8;
    let mut msg = input.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for block in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (idx, val) in [a, b, c, d, e, f, g, hh].iter().enumerate() {
            h[idx] = h[idx].wrapping_add(*val);
        }
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

pub fn generate_pkce_pair() -> (String, String) {
    let raw = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let verifier = URL_SAFE_NO_PAD.encode(raw.as_bytes());
    let digest = sha256_bytes(verifier.as_bytes());
    let challenge = URL_SAFE_NO_PAD.encode(digest);
    (verifier, challenge)
}

/// Request ONLY least-privilege scopes corresponding to user-enabled Google services.
pub fn build_least_privilege_scopes(cfg: &AppConfig) -> Vec<&'static str> {
    let mut scopes = vec!["openid", "https://www.googleapis.com/auth/userinfo.email"];
    if cfg.google_enable_calendar {
        scopes.push("https://www.googleapis.com/auth/calendar.events");
    }
    if cfg.google_enable_tasks {
        scopes.push("https://www.googleapis.com/auth/tasks");
    }
    if cfg.google_enable_gmail {
        scopes.push("https://www.googleapis.com/auth/gmail.readonly");
        scopes.push("https://www.googleapis.com/auth/gmail.compose");
    }
    if cfg.google_enable_contacts {
        scopes.push("https://www.googleapis.com/auth/contacts.readonly");
    }
    if cfg.google_enable_drive {
        scopes.push("https://www.googleapis.com/auth/drive.readonly");
    }
    scopes
}

/// Parses standard Google Cloud Desktop `credentials.json` (`installed` or `web` object).
pub fn parse_google_credentials_json(raw: &str) -> Result<(String, String), String> {
    let v: Value = serde_json::from_str(raw)
        .map_err(|e| format!("Invalid Google credentials JSON: {e}"))?;
    let root = v
        .get("installed")
        .or_else(|| v.get("web"))
        .unwrap_or(&v);
    let cid = root
        .get("client_id")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let csec = root
        .get("client_secret")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if cid.is_empty() {
        return Err("Missing 'client_id' in Google OAuth credentials JSON".into());
    }
    Ok((cid, csec))
}

pub fn build_authorization_url(
    client_id: &str,
    redirect_uri: &str,
    scopes: &[&str],
    state: &str,
    code_challenge: &str,
) -> Result<String, String> {
    let scope_joined = scopes.join(" ");
    let url = reqwest::Url::parse_with_params(
        GOOGLE_AUTH_URL,
        &[
            ("client_id", client_id),
            ("redirect_uri", redirect_uri),
            ("response_type", "code"),
            ("scope", scope_joined.as_str()),
            ("access_type", "offline"),
            ("prompt", "consent"),
            ("state", state),
            ("code_challenge", code_challenge),
            ("code_challenge_method", "S256"),
        ],
    )
    .map_err(|e| e.to_string())?;
    Ok(url.into())
}

pub async fn exchange_code_for_tokens_at(
    http: &reqwest::Client,
    token_endpoint: &str,
    client_id: &str,
    client_secret: &str,
    code: &str,
    redirect_uri: &str,
    code_verifier: &str,
    cancel: &CancellationToken,
) -> Result<OAuthTokenResponse, GoogleAuthError> {
    record_external_audit(
        "google_oauth:token_exchange",
        "calendar_or_api",
        "allow",
        "PKCE authorization_code exchange",
    );
    let mut form = vec![
        ("code", code),
        ("client_id", client_id),
        ("redirect_uri", redirect_uri),
        ("grant_type", "authorization_code"),
        ("code_verifier", code_verifier),
    ];
    if !client_secret.trim().is_empty() {
        form.push(("client_secret", client_secret));
    }
    let fut = http
        .post(token_endpoint)
        .form(&form)
        .timeout(Duration::from_secs(12))
        .send();
    let resp = tokio::select! {
        _ = cancel.cancelled() => return Err(GoogleAuthError::Cancelled),
        r = fut => r.map_err(|e| GoogleAuthError::Offline(format!("Offline: Google OAuth unreachable ({e})")))?,
    };
    let status = resp.status();
    let body = resp
        .text()
        .await
        .map_err(|e| GoogleAuthError::Other(e.to_string()))?;
    if !status.is_success() {
        if body.contains("invalid_grant") {
            return Err(GoogleAuthError::TokenExpiredInvalidGrant(
                "Google OAuth authorization code invalid or expired (`invalid_grant`). Please sign in again.".into(),
            ));
        }
        return Err(GoogleAuthError::Other(format!(
            "Google OAuth token exchange HTTP {status}: {body}"
        )));
    }
    serde_json::from_str::<OAuthTokenResponse>(&body)
        .map_err(|e| GoogleAuthError::Other(format!("Invalid OAuth token JSON: {e}")))
}

pub async fn refresh_access_token_at(
    http: &reqwest::Client,
    token_endpoint: &str,
    client_id: &str,
    client_secret: &str,
    refresh_token: &str,
    cancel: &CancellationToken,
) -> Result<OAuthTokenResponse, GoogleAuthError> {
    record_external_audit(
        "google_oauth:refresh",
        "calendar_or_api",
        "allow",
        "OAuth refresh_token grant",
    );
    let mut form = vec![
        ("client_id", client_id),
        ("refresh_token", refresh_token),
        ("grant_type", "refresh_token"),
    ];
    if !client_secret.trim().is_empty() {
        form.push(("client_secret", client_secret));
    }
    let fut = http
        .post(token_endpoint)
        .form(&form)
        .timeout(Duration::from_secs(12))
        .send();
    let resp = tokio::select! {
        _ = cancel.cancelled() => return Err(GoogleAuthError::Cancelled),
        r = fut => r.map_err(|e| GoogleAuthError::Offline(format!("Offline: cannot refresh Google token ({e})")))?,
    };
    let status = resp.status();
    let body = resp
        .text()
        .await
        .map_err(|e| GoogleAuthError::Other(e.to_string()))?;
    if !status.is_success() {
        if body.contains("invalid_grant") || status.as_u16() == 400 || status.as_u16() == 401 {
            if body.contains("invalid_grant") {
                return Err(GoogleAuthError::TokenExpiredInvalidGrant(
                    "Google sign-in expired (`invalid_grant` — Google Testing consent apps expire refresh tokens after 7 days). Please reconnect in Settings -> Google Account.".into(),
                ));
            }
        }
        return Err(GoogleAuthError::Other(format!(
            "Google OAuth refresh HTTP {status}: {body}"
        )));
    }
    serde_json::from_str::<OAuthTokenResponse>(&body)
        .map_err(|e| GoogleAuthError::Other(format!("Invalid OAuth refresh JSON: {e}")))
}

/// Interactive loopback Desktop OAuth 2.0 + PKCE flow on `127.0.0.1:0/oauth2callback`.
pub async fn run_loopback_oauth_flow(
    http: &reqwest::Client,
    cfg: &mut AppConfig,
    cancel: &CancellationToken,
) -> Result<String, String> {
    let cid = cfg
        .google_client_id_enc
        .as_deref()
        .and_then(dpapi_decrypt)
        .unwrap_or_default();
    let csec = cfg
        .google_client_secret_enc
        .as_deref()
        .and_then(dpapi_decrypt)
        .unwrap_or_default();
    if cid.is_empty() {
        return Err("Missing Google OAuth Client ID. Import credentials.json or enter Client ID in Settings -> Google Account.".into());
    }

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| format!("Failed binding OAuth loopback port: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}/oauth2callback");
    let (verifier, challenge) = generate_pkce_pair();
    let state = uuid::Uuid::new_v4().simple().to_string();
    let scopes = build_least_privilege_scopes(cfg);
    let auth_url = build_authorization_url(&cid, &redirect_uri, &scopes, &state, &challenge)?;

    shell_execute_open(&auth_url)?;

    let code = tokio::select! {
        _ = cancel.cancelled() => return Err("Cancelled".into()),
        res = tokio::time::timeout(Duration::from_secs(180), wait_for_oauth_callback(&listener, &state)) => {
            res.map_err(|_| "Timed out waiting 180s for Google browser sign-in callback".to_string())??
        }
    };

    let tok = exchange_code_for_tokens_at(
        http,
        GOOGLE_TOKEN_URL,
        &cid,
        &csec,
        &code,
        &redirect_uri,
        &verifier,
        cancel,
    )
    .await
    .map_err(|e| e.to_string())?;

    let email = fetch_userinfo_email(http, &tok.access_token, cancel).await;
    let now = chrono::Utc::now().timestamp();
    let exp = now + tok.expires_in.unwrap_or(3600);

    cfg.google_access_token_enc = Some(dpapi_encrypt(&tok.access_token)?);
    if let Some(ref rf) = tok.refresh_token {
        cfg.google_refresh_token_enc = Some(dpapi_encrypt(rf)?);
    }
    cfg.google_access_expires_at = exp;
    cfg.google_token_expired = false;
    cfg.google_connected_email = email.clone();
    cfg.save()?;

    // Keep legacy DPAPI `google-tokens.json` in sync for seamless compatibility
    let bundle = json!({
        "access_token": tok.access_token,
        "refresh_token": tok.refresh_token.or_else(|| cfg.google_refresh_token_enc.as_deref().and_then(dpapi_decrypt)),
        "expiry_epoch_sec": exp,
        "email": email,
    });
    if let Ok(enc) = dpapi_encrypt(&bundle.to_string()) {
        let p = app_data_dir().join("google-tokens.json");
        if let Some(par) = p.parent() {
            let _ = fs::create_dir_all(par);
        }
        let _ = fs::write(p, json!({ "encrypted": enc }).to_string());
    }

    Ok(cfg
        .google_connected_email
        .clone()
        .unwrap_or_else(|| "Connected".into()))
}

async fn wait_for_oauth_callback(listener: &TcpListener, expected_state: &str) -> Result<String, String> {
    loop {
        let (mut sock, _) = listener.accept().await.map_err(|e| e.to_string())?;
        let mut buf = [0u8; 4096];
        let n = sock.read(&mut buf).await.unwrap_or(0);
        if n == 0 {
            continue;
        }
        let req_txt = String::from_utf8_lossy(&buf[..n]);
        let first_line = req_txt.lines().next().unwrap_or("");
        let path = first_line.split_whitespace().nth(1).unwrap_or("/");
        if !path.starts_with("/oauth2callback") {
            let _ = sock
                .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await;
            continue;
        }
        let full_url = format!("http://127.0.0.1{path}");
        let parsed = reqwest::Url::parse(&full_url).map_err(|e| e.to_string())?;
        let mut code = None;
        let mut got_state = None;
        let mut err = None;
        for (k, v) in parsed.query_pairs() {
            match k.as_ref() {
                "code" => code = Some(v.into_owned()),
                "state" => got_state = Some(v.into_owned()),
                "error" => err = Some(v.into_owned()),
                _ => {}
            }
        }
        if let Some(e) = err {
            let html = format!(
                "<html><body style='font-family:sans-serif;padding:24px'><h2>Google Sign-In Cancelled</h2><p>{e}</p><p>You may close this tab.</p></body></html>"
            );
            let resp = format!(
                "HTTP/1.1 400 Bad Request\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                html.len(),
                html
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            return Err(format!("Google OAuth denied: {e}"));
        }
        if got_state.as_deref() != Some(expected_state) {
            let _ = sock
                .write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 14\r\nConnection: close\r\n\r\nInvalid state.")
                .await;
            return Err("OAuth CSRF state mismatch".into());
        }
        let html = "<html><body style='font-family:sans-serif;padding:24px'><h2>J.A.R.V.I.S. Connected</h2><p>Google OAuth sign-in succeeded. You may close this browser tab.</p></body></html>";
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            html.len(),
            html
        );
        let _ = sock.write_all(resp.as_bytes()).await;
        return code.ok_or_else(|| "OAuth callback missing authorization code".to_string());
    }
}

async fn fetch_userinfo_email(
    http: &reqwest::Client,
    access_token: &str,
    cancel: &CancellationToken,
) -> Option<String> {
    let fut = http
        .get(GOOGLE_USERINFO_URL)
        .bearer_auth(access_token)
        .timeout(Duration::from_secs(6))
        .send();
    let resp = tokio::select! {
        _ = cancel.cancelled() => return None,
        r = fut => r.ok()?,
    };
    let v: Value = resp.json().await.ok()?;
    v.get("email").and_then(|x| x.as_str()).map(String::from)
}

pub fn disconnect_google(cfg: &mut AppConfig) -> Result<(), String> {
    cfg.google_refresh_token_enc = None;
    cfg.google_access_token_enc = None;
    cfg.google_access_expires_at = 0;
    cfg.google_connected_email = None;
    cfg.google_token_expired = false;
    cfg.save()?;
    let p = app_data_dir().join("google-tokens.json");
    if p.exists() {
        let _ = fs::remove_file(p);
    }
    Ok(())
}
