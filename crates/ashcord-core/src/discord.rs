use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CoreEvent {
    GatewayConnected,
    GatewayDisconnected {
        reason: String,
    },
    MessageReceived(Message),
    PresenceUpdated {
        user_id: String,
        status: PresenceStatus,
    },
    Notification(String),
    Error(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Message {
    pub id: String,
    pub channel_id: String,
    pub author: String,
    pub content: String,
    pub timestamp_ms: i64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum PresenceStatus {
    Online,
    Idle,
    Dnd,
    Offline,
}

/// Discord auth/client seam.
///
/// - connect_placeholder: validates that a token is present (step B will do real Gateway/REST).
/// - login_with_password: performs Discord's /auth/login REST call and returns a token
///   (or MFA ticket). The password is never stored by this module.
#[derive(Debug, Default)]
pub struct DiscordClient {
    connected: bool,
    token_present: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LoginResult {
    pub token: Option<String>,
    pub mfa_required: bool,
    pub mfa_ticket: Option<String>,
    pub message: String,
}

impl DiscordClient {
    pub fn new() -> Self {
        Self {
            connected: false,
            token_present: false,
        }
    }

    pub fn is_connected(&self) -> bool {
        self.connected
    }

    pub fn token_present(&self) -> bool {
        self.token_present
    }

    pub fn set_token(&mut self, token: Option<String>) {
        self.token_present = token
            .as_ref()
            .map(|t| !t.trim().is_empty())
            .unwrap_or(false);
        // Real implementation: store in secure storage and use for REST/Gateway auth.
        if !self.token_present {
            self.connected = false;
        }
    }

    /// Step B: real Discord Gateway/REST connection will be implemented here.
    /// For now this validates local state only (no network/auth performed).
    pub fn connect_placeholder(&mut self) -> Result<(), String> {
        if !self.token_present {
            self.connected = false;
            return Err(
                "No Discord token set. Log in or paste a token in Account settings.".into(),
            );
        }
        // Intentional seam: real gateway identify/resume goes here.
        self.connected = false;
        Err("Discord Gateway/REST connection is not implemented yet (step B). Token is saved locally.".into())
    }

    /// Login with email/password via Discord REST API.
    ///
    /// This is best-effort: Discord may require captcha or additional challenges.
    /// On success returns a token; on MFA returns an MFA ticket (not fully handled yet).
    /// The password is used only for this request and is not persisted.
    pub fn login_with_password(
        email: &str,
        password: &str,
        mfa_code: Option<&str>,
        mfa_ticket: Option<&str>,
    ) -> Result<LoginResult, String> {
        let email = email.trim();
        let password = password.trim();
        let mfa_code = mfa_code.map(str::trim).filter(|s| !s.is_empty());
        let mfa_ticket = mfa_ticket.map(str::trim).filter(|s| !s.is_empty());

        if mfa_code.is_none() && (email.is_empty() || password.is_empty()) {
            return Err("Email and password are required.".into());
        }

        let client = reqwest::blocking::Client::builder()
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) Ashcord/0.1")
            .timeout(std::time::Duration::from_secs(25))
            .build()
            .map_err(|e| format!("HTTP client error: {e}"))?;

        // If an MFA code + ticket is provided, submit it instead of email/password.
        if let Some(code) = mfa_code {
            let ticket = mfa_ticket.ok_or_else(|| {
                "MFA ticket is required. Log in with email/password first.".to_string()
            })?;
            let resp = client
                .post("https://discord.com/api/v9/auth/mfa/totp")
                .json(&serde_json::json!({
                    "code": code,
                    "ticket": ticket,
                    "login_source": null,
                    "gift_code_sku_id": null
                }))
                .send()
                .map_err(|e| format!("MFA request failed: {e}"))?;
            return parse_login_response(resp);
        }

        let body = serde_json::json!({
            "login": email,
            "password": password,
            "undelete": false,
            "login_source": null,
            "gift_code_sku_id": null
        });

        let resp = client
            .post("https://discord.com/api/v9/auth/login")
            .json(&body)
            .send()
            .map_err(|e| format!("Login request failed: {e}"))?;

        parse_login_response(resp)
    }
}

fn parse_login_response(resp: reqwest::blocking::Response) -> Result<LoginResult, String> {
    let status = resp.status();
    let value: serde_json::Value = resp
        .json()
        .map_err(|e| format!("Login response parse error: {e}"))?;

    if let Some(token) = value.get("token").and_then(|v| v.as_str()) {
        if !token.is_empty() {
            return Ok(LoginResult {
                token: Some(token.to_string()),
                mfa_required: false,
                mfa_ticket: None,
                message: "Login successful. Token received.".into(),
            });
        }
    }

    let mfa = value.get("mfa").and_then(|v| v.as_bool()).unwrap_or(false);
    let ticket = value
        .get("ticket")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    if mfa {
        return Ok(LoginResult {
            token: None,
            mfa_required: true,
            mfa_ticket: ticket,
            message: "MFA required. Enter your 2FA code (MFA flow is partial in this MVP).".into(),
        });
    }

    // Error shapes from Discord.
    let message = value
        .get("message")
        .and_then(|v| v.as_str())
        .unwrap_or("Login failed.");
    let captcha = value.get("captcha_key").is_some() || value.get("captcha_sitekey").is_some();
    if captcha {
        return Err(
            "Login blocked by captcha/challenge. Use the token option for now (or try later)."
                .into(),
        );
    }

    if !status.is_success() {
        return Err(format!("Login failed ({status}): {message}"));
    }

    Err(format!("Login failed: {message}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholder_requires_token() {
        let mut client = DiscordClient::new();
        assert!(!client.token_present());
        assert!(client.connect_placeholder().is_err());

        client.set_token(Some("local-test-token".into()));
        assert!(client.token_present());
        let err = client.connect_placeholder().unwrap_err();
        assert!(err.contains("not implemented"));

        client.set_token(None);
        assert!(!client.token_present());
    }

    #[test]
    fn login_rejects_empty_credentials() {
        let err = DiscordClient::login_with_password("", "", None, None).unwrap_err();
        assert!(err.contains("required"));
    }
}
