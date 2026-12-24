//! Microsoft OAuth 2.0 Device Code, Xbox Live, XSTS, and Minecraft Services verification.
//!
//! Secrets (OAuth refresh tokens and Minecraft access tokens) are stored exclusively
//! in the OS credential store (`SecretStore`), never in plain JSON or logs.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::accounts::MicrosoftAccountMeta;
use crate::storage::{SecretError, SecretStore};

/// Public OAuth 2.0 Application (client) ID registered for Hearth Launcher.
/// Can be overridden at compile time via `HEARTH_AZURE_CLIENT_ID`.
pub const DEFAULT_AZURE_CLIENT_ID: &str = match option_env!("HEARTH_AZURE_CLIENT_ID") {
    Some(id) if !id.is_empty() => id,
    _ => "adbe51ce-a0ee-4113-adcf-0f16221354fd",
};

const MS_DEVICE_CODE_URL: &str =
    "https://login.microsoftonline.com/consumers/oauth2/v2.0/devicecode";
const MS_TOKEN_URL: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0/token";
const XBL_AUTH_URL: &str = "https://user.auth.xboxlive.com/user/authenticate";
const XSTS_AUTH_URL: &str = "https://xsts.auth.xboxlive.com/xsts/authorize";
const MC_LOGIN_XBOX_URL: &str = "https://api.minecraftservices.com/authentication/login_with_xbox";
const MC_ENTITLEMENTS_URL: &str = "https://api.minecraftservices.com/entitlements/mcstore";
const MC_PROFILE_URL: &str = "https://api.minecraftservices.com/minecraft/profile";

#[derive(Debug, Error)]
pub enum AuthError {
    #[error("Azure Application Client ID is not configured in settings.json (`azure_client_id`).")]
    MissingClientId,
    #[error("Microsoft device-code login expired before completion.")]
    DeviceCodeExpired,
    #[error("Microsoft sign-in was declined or revoked; please sign in again.")]
    ReauthRequired,
    #[error("Xbox Live authentication failed: {0}")]
    XboxError(String),
    #[error("This Microsoft account does not own Minecraft: Java Edition.")]
    MissingEntitlement,
    #[error("HTTP error during authentication: {0}")]
    Http(#[from] reqwest::Error),
    #[error("JSON parse error during authentication: {0}")]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Secret(#[from] SecretError),
}

/// Device-code prompt shown to the user so they can sign in via browser.
#[derive(Debug, Clone, Deserialize)]
pub struct DeviceCodePrompt {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in: u64,
    pub interval: u64,
    pub message: String,
}

/// Secret token payload stored only inside Windows Credential Manager.
#[derive(Clone, Serialize, Deserialize)]
pub struct StoredMicrosoftTokens {
    pub ms_refresh_token: String,
    pub mc_access_token: String,
    pub mc_expires_at_epoch: u64,
    pub xuid: String,
}

impl std::fmt::Debug for StoredMicrosoftTokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredMicrosoftTokens")
            .field("ms_refresh_token", &"<REDACTED>")
            .field("mc_access_token", &"<REDACTED>")
            .field("mc_expires_at_epoch", &self.mc_expires_at_epoch)
            .field("xuid", &"<REDACTED>")
            .finish()
    }
}

#[derive(Debug, Deserialize)]
struct MsTokenResponse {
    access_token: Option<String>,
    refresh_token: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

#[derive(Debug, Deserialize)]
struct XblResponse {
    #[serde(rename = "Token")]
    token: String,
    #[serde(rename = "DisplayClaims")]
    display_claims: XblClaims,
}

#[derive(Debug, Deserialize)]
struct XblClaims {
    xui: Vec<XblXui>,
}

#[derive(Debug, Deserialize)]
struct XblXui {
    uhs: String,
    #[serde(default)]
    xid: Option<String>,
}

#[derive(Debug, Deserialize)]
struct XstsErrorBody {
    #[serde(rename = "XErr")]
    xerr: Option<u64>,
    #[serde(rename = "Message")]
    message: Option<String>,
}

#[derive(Debug, Deserialize)]
struct McLoginResponse {
    access_token: String,
    expires_in: u64,
}

#[derive(Debug, Deserialize)]
struct McEntitlementsResponse {
    items: Vec<McEntitlementItem>,
}

#[derive(Debug, Deserialize)]
struct McEntitlementItem {
    name: String,
}

#[derive(Debug, Deserialize)]
struct McProfileResponse {
    id: String,
    name: String,
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Starts the Microsoft OAuth 2.0 Device Code flow.
pub async fn begin_device_code_flow(
    client: &reqwest::Client,
    client_id: &str,
) -> Result<DeviceCodePrompt, AuthError> {
    if client_id.trim().is_empty() {
        return Err(AuthError::MissingClientId);
    }

    let resp = client
        .post(MS_DEVICE_CODE_URL)
        .form(&[
            ("client_id", client_id.trim()),
            ("scope", "XboxLive.signin offline_access"),
        ])
        .send()
        .await?
        .error_for_status()?;

    Ok(resp.json().await?)
}

/// Polls Microsoft token endpoint until sign-in completes, then verifies Xbox + Minecraft entitlement.
pub async fn complete_device_code_flow(
    client: &reqwest::Client,
    client_id: &str,
    prompt: &DeviceCodePrompt,
    secrets: &dyn SecretStore,
) -> Result<MicrosoftAccountMeta, AuthError> {
    let deadline = now_epoch_secs() + prompt.expires_in;
    let mut poll_interval = Duration::from_secs(prompt.interval.max(5));

    let (ms_access, ms_refresh) = loop {
        if now_epoch_secs() >= deadline {
            return Err(AuthError::DeviceCodeExpired);
        }
        tokio::time::sleep(poll_interval).await;

        let resp = client
            .post(MS_TOKEN_URL)
            .form(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ("client_id", client_id.trim()),
                ("device_code", &prompt.device_code),
            ])
            .send()
            .await?;

        let body: MsTokenResponse = resp.json().await?;
        match body.error.as_deref() {
            None => {
                let access = body.access_token.ok_or(AuthError::ReauthRequired)?;
                let refresh = body.refresh_token.ok_or(AuthError::ReauthRequired)?;
                break (access, refresh);
            }
            Some("authorization_pending") => continue,
            Some("slow_down") => {
                poll_interval += Duration::from_secs(5);
                continue;
            }
            Some("expired_token") => return Err(AuthError::DeviceCodeExpired),
            Some(err_code) => {
                tracing::warn!(error = err_code, desc = ?body.error_description, "OAuth token error");
                return Err(AuthError::ReauthRequired);
            }
        }
    };

    exchange_and_verify_minecraft(client, &ms_access, &ms_refresh, secrets).await
}

/// Ensures a valid Minecraft access token is ready for launch, refreshing if expired.
pub async fn ensure_fresh_microsoft_session(
    client: &reqwest::Client,
    client_id: &str,
    meta: &mut MicrosoftAccountMeta,
    secrets: &dyn SecretStore,
) -> Result<StoredMicrosoftTokens, AuthError> {
    let raw = secrets
        .get_secret(&meta.credential_target)?
        .ok_or(AuthError::ReauthRequired)?;
    let stored: StoredMicrosoftTokens =
        serde_json::from_str(&raw).map_err(|_| AuthError::ReauthRequired)?;

    // Reuse if still valid with 120s buffer
    if stored.mc_expires_at_epoch > now_epoch_secs() + 120 {
        return Ok(stored);
    }

    if client_id.trim().is_empty() {
        return Err(AuthError::MissingClientId);
    }

    let resp = client
        .post(MS_TOKEN_URL)
        .form(&[
            ("client_id", client_id.trim()),
            ("refresh_token", stored.ms_refresh_token.as_str()),
            ("grant_type", "refresh_token"),
            ("scope", "XboxLive.signin offline_access"),
        ])
        .send()
        .await?;

    let body: MsTokenResponse = resp.json().await?;
    if body.error.is_some() {
        meta.needs_reauth = true;
        return Err(AuthError::ReauthRequired);
    }

    let new_access = body.access_token.ok_or(AuthError::ReauthRequired)?;
    let new_refresh = body
        .refresh_token
        .unwrap_or_else(|| stored.ms_refresh_token.clone());

    let updated = exchange_and_verify_minecraft(client, &new_access, &new_refresh, secrets).await?;
    *meta = updated;

    let raw_new = secrets
        .get_secret(&meta.credential_target)?
        .ok_or(AuthError::ReauthRequired)?;
    serde_json::from_str(&raw_new).map_err(|_| AuthError::ReauthRequired)
}

async fn exchange_and_verify_minecraft(
    client: &reqwest::Client,
    ms_access_token: &str,
    ms_refresh_token: &str,
    secrets: &dyn SecretStore,
) -> Result<MicrosoftAccountMeta, AuthError> {
    // 1. Xbox Live authentication
    let xbl_payload = serde_json::json!({
        "Properties": {
            "AuthMethod": "RPS",
            "SiteName": "user.auth.xboxlive.com",
            "RpsTicket": format!("d={ms_access_token}")
        },
        "RelyingParty": "http://auth.xboxlive.com",
        "TokenType": "JWT"
    });
    let xbl: XblResponse = client
        .post(XBL_AUTH_URL)
        .json(&xbl_payload)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    let user_hash = xbl
        .display_claims
        .xui
        .first()
        .map(|u| u.uhs.clone())
        .ok_or_else(|| AuthError::XboxError(String::from("missing user hash")))?;

    // 2. XSTS token for Minecraft Services
    let xsts_payload = serde_json::json!({
        "Properties": {
            "SandboxId": "RETAIL",
            "UserTokens": [xbl.token]
        },
        "RelyingParty": "rp://api.minecraftservices.com/",
        "TokenType": "JWT"
    });
    let xsts_resp = client
        .post(XSTS_AUTH_URL)
        .json(&xsts_payload)
        .send()
        .await?;
    if !xsts_resp.status().is_success() {
        let err_body: XstsErrorBody = xsts_resp.json().await.unwrap_or(XstsErrorBody {
            xerr: None,
            message: None,
        });
        return Err(AuthError::XboxError(describe_xsts_error(&err_body)));
    }
    let xsts: XblResponse = xsts_resp.json().await?;
    let xuid = xsts
        .display_claims
        .xui
        .first()
        .and_then(|u| u.xid.clone())
        .unwrap_or_default();

    // 3. Minecraft Services login
    let mc_login: McLoginResponse = client
        .post(MC_LOGIN_XBOX_URL)
        .json(&serde_json::json!({
            "identityToken": format!("XBL3.0 x={user_hash};{}", xsts.token)
        }))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    // 4. Entitlement check
    let ent: McEntitlementsResponse = client
        .get(MC_ENTITLEMENTS_URL)
        .bearer_auth(&mc_login.access_token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let owns_mc = ent
        .items
        .iter()
        .any(|item| item.name == "product_minecraft" || item.name == "game_minecraft");
    if !owns_mc {
        return Err(AuthError::MissingEntitlement);
    }

    // 5. Minecraft profile
    let prof_resp = client
        .get(MC_PROFILE_URL)
        .bearer_auth(&mc_login.access_token)
        .send()
        .await?;
    if prof_resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Err(AuthError::MissingEntitlement);
    }
    let profile: McProfileResponse = prof_resp.error_for_status()?.json().await?;

    let account_id = format!("ms_{}", profile.id);
    let credential_target = format!("hearth-launcher/ms/{}", profile.id);
    let tokens = StoredMicrosoftTokens {
        ms_refresh_token: ms_refresh_token.to_string(),
        mc_access_token: mc_login.access_token,
        mc_expires_at_epoch: now_epoch_secs() + mc_login.expires_in,
        xuid,
    };
    secrets.set_secret(&credential_target, &serde_json::to_string(&tokens)?)?;

    Ok(MicrosoftAccountMeta {
        id: account_id,
        username: profile.name,
        minecraft_uuid: profile.id,
        entitlement_verified: true,
        credential_target,
        needs_reauth: false,
    })
}

fn describe_xsts_error(body: &XstsErrorBody) -> String {
    match body.xerr {
        Some(2_148_916_233) => {
            String::from("Microsoft account has no Xbox profile; create one on xbox.com first.")
        }
        Some(2_148_916_235) => String::from("Xbox Live is unavailable in this region."),
        Some(2_148_916_236 | 2_148_916_237) => {
            String::from("Adult verification is required on this Xbox account.")
        }
        Some(2_148_916_238) => {
            String::from("Child account requires family group consent on xbox.com.")
        }
        _ => body
            .message
            .clone()
            .unwrap_or_else(|| String::from("Unknown Xbox XSTS authorization error")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_tokens_debug_redacts_secrets() {
        let tokens = StoredMicrosoftTokens {
            ms_refresh_token: "super-secret-refresh".into(),
            mc_access_token: "super-secret-jwt".into(),
            mc_expires_at_epoch: 123456,
            xuid: "999999".into(),
        };
        let formatted = format!("{tokens:?}");
        assert!(!formatted.contains("super-secret"));
        assert!(!formatted.contains("999999"));
        assert!(formatted.contains("<REDACTED>"));
    }
}
