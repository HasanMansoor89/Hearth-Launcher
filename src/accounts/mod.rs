//! Account management separating Microsoft-authenticated accounts from offline profiles.

use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::storage::{
    JsonStorageError, SecretError, SecretStore, load_json_or_recover, save_json_atomic,
};

/// Mandatory warning shown when an offline profile is selected (FR-02, FR-08).
pub const OFFLINE_COMPATIBILITY_WARNING: &str = "Offline profile selected: This session is not Microsoft-authenticated. Online servers may reject it.";

/// Errors returned by account validation and persistence.
#[derive(Debug, Error)]
pub enum AccountError {
    #[error("Player name must be 3-16 characters using only letters, numbers, and underscores.")]
    InvalidPlayerName,
    #[error("An offline profile named '{0}' already exists.")]
    DuplicateOfflineProfile(String),
    #[error("Account '{0}' was not found.")]
    NotFound(String),
    #[error("Cannot rename a Microsoft account locally; refresh from Microsoft services instead.")]
    CannotRenameMicrosoftAccount,
    #[error(transparent)]
    Storage(#[from] JsonStorageError),
    #[error(transparent)]
    Secret(#[from] SecretError),
}

/// Validates a Minecraft: Java Edition player name (3-16 `[A-Za-z0-9_]`).
pub fn validate_player_name(name: &str) -> Result<String, AccountError> {
    let trimmed = name.trim();
    let len = trimmed.len();
    if !(3..=16).contains(&len)
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err(AccountError::InvalidPlayerName);
    }
    Ok(trimmed.to_string())
}

/// Public, non-secret metadata for a Microsoft-authenticated account.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MicrosoftAccountMeta {
    pub id: String,
    pub username: String,
    pub minecraft_uuid: String,
    pub entitlement_verified: bool,
    pub credential_target: String,
    pub needs_reauth: bool,
}

/// Local offline profile metadata (not Microsoft-authenticated or ownership-verified).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OfflineProfile {
    pub id: String,
    pub player_name: String,
    pub local_uuid: String,
}

/// Shared account abstraction keeping Microsoft and Offline accounts distinct.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Account {
    Microsoft(MicrosoftAccountMeta),
    Offline(OfflineProfile),
}

impl Account {
    pub fn id(&self) -> &str {
        match self {
            Self::Microsoft(m) => &m.id,
            Self::Offline(o) => &o.id,
        }
    }

    pub fn display_name(&self) -> &str {
        match self {
            Self::Microsoft(m) => &m.username,
            Self::Offline(o) => &o.player_name,
        }
    }

    pub fn uuid_str(&self) -> &str {
        match self {
            Self::Microsoft(m) => &m.minecraft_uuid,
            Self::Offline(o) => &o.local_uuid,
        }
    }

    pub const fn is_offline(&self) -> bool {
        matches!(self, Self::Offline(_))
    }

    pub const fn badge(&self) -> &'static str {
        match self {
            Self::Microsoft(_) => "Microsoft",
            Self::Offline(_) => "Offline",
        }
    }
}

/// Persisted account registry (`accounts.json`); contains no tokens or secrets.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(default)]
pub struct AccountRegistry {
    pub schema_version: u32,
    pub active_account_id: Option<String>,
    pub accounts: Vec<Account>,
}

impl AccountRegistry {
    pub const SCHEMA_VERSION: u32 = 1;

    pub fn load(path: &Path) -> Result<Self, AccountError> {
        let mut reg = load_json_or_recover::<Self>(path)?.into_value();
        if reg.schema_version == 0 {
            reg.schema_version = Self::SCHEMA_VERSION;
        }
        // Ensure active_account_id still exists
        if let Some(active) = &reg.active_account_id
            && !reg.accounts.iter().any(|a| a.id() == active)
        {
            reg.active_account_id = reg.accounts.first().map(|a| a.id().to_string());
        }
        Ok(reg)
    }

    pub fn save(&self, path: &Path) -> Result<(), AccountError> {
        save_json_atomic(path, self)?;
        Ok(())
    }

    pub fn active_account(&self) -> Option<&Account> {
        let id = self.active_account_id.as_deref()?;
        self.accounts.iter().find(|a| a.id() == id)
    }

    /// Creates a clearly labelled offline profile with a stable generated UUID.
    pub fn create_offline_profile(&mut self, raw_name: &str) -> Result<&Account, AccountError> {
        let player_name = validate_player_name(raw_name)?;
        if self.accounts.iter().any(|a| match a {
            Account::Offline(o) => o.player_name.eq_ignore_ascii_case(&player_name),
            Account::Microsoft(_) => false,
        }) {
            return Err(AccountError::DuplicateOfflineProfile(player_name));
        }

        let id = format!("offline_{}", Uuid::new_v4().simple());
        let local_uuid = Uuid::new_v4().hyphenated().to_string();
        self.accounts.push(Account::Offline(OfflineProfile {
            id: id.clone(),
            player_name,
            local_uuid,
        }));
        self.active_account_id = Some(id);
        Ok(self.accounts.last().expect("just pushed"))
    }

    pub fn rename_offline_profile(
        &mut self,
        account_id: &str,
        raw_name: &str,
    ) -> Result<(), AccountError> {
        let new_name = validate_player_name(raw_name)?;
        if self.accounts.iter().any(|a| match a {
            Account::Offline(o) => {
                o.id != account_id && o.player_name.eq_ignore_ascii_case(&new_name)
            }
            Account::Microsoft(_) => false,
        }) {
            return Err(AccountError::DuplicateOfflineProfile(new_name));
        }

        let account = self
            .accounts
            .iter_mut()
            .find(|a| a.id() == account_id)
            .ok_or_else(|| AccountError::NotFound(account_id.to_string()))?;

        match account {
            Account::Offline(profile) => {
                profile.player_name = new_name;
                Ok(())
            }
            Account::Microsoft(_) => Err(AccountError::CannotRenameMicrosoftAccount),
        }
    }

    pub fn select_account(&mut self, account_id: &str) -> Result<(), AccountError> {
        if !self.accounts.iter().any(|a| a.id() == account_id) {
            return Err(AccountError::NotFound(account_id.to_string()));
        }
        self.active_account_id = Some(account_id.to_string());
        Ok(())
    }

    /// Upserts a Microsoft account record (never stores tokens in JSON).
    pub fn upsert_microsoft_account(&mut self, meta: MicrosoftAccountMeta) {
        let id = meta.id.clone();
        if let Some(existing) = self.accounts.iter_mut().find(|a| a.id() == id) {
            *existing = Account::Microsoft(meta);
        } else {
            self.accounts.push(Account::Microsoft(meta));
        }
        self.active_account_id = Some(id);
    }

    /// Removes an account and deletes any associated OS secret if Microsoft-backed.
    pub fn delete_account(
        &mut self,
        account_id: &str,
        secrets: &dyn SecretStore,
    ) -> Result<(), AccountError> {
        let idx = self
            .accounts
            .iter()
            .position(|a| a.id() == account_id)
            .ok_or_else(|| AccountError::NotFound(account_id.to_string()))?;

        let removed = self.accounts.remove(idx);
        if let Account::Microsoft(meta) = removed {
            secrets.delete_secret(&meta.credential_target)?;
        }

        if self.active_account_id.as_deref() == Some(account_id) {
            self.active_account_id = self.accounts.first().map(|a| a.id().to_string());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::MemorySecretStore;

    #[test]
    fn validates_minecraft_player_names() {
        assert!(validate_player_name("ab").is_err());
        assert!(validate_player_name("this_name_is_too_long").is_err());
        assert!(validate_player_name("bad name!").is_err());
        assert_eq!(validate_player_name("  Steve_01 ").unwrap(), "Steve_01");
    }

    #[test]
    fn offline_profile_crud_preserves_uuid_and_separation() {
        let mut reg = AccountRegistry::default();
        let secrets = MemorySecretStore::default();

        let created = reg.create_offline_profile("Builder_99").unwrap().clone();
        assert!(created.is_offline());
        assert_eq!(created.badge(), "Offline");
        let uuid = created.uuid_str().to_string();

        reg.rename_offline_profile(created.id(), "Miner_42")
            .unwrap();
        let updated = reg.active_account().unwrap();
        assert_eq!(updated.display_name(), "Miner_42");
        assert_eq!(updated.uuid_str(), uuid);

        assert!(reg.create_offline_profile("miner_42").is_err());

        reg.delete_account(created.id(), &secrets).unwrap();
        assert!(reg.accounts.is_empty());
        assert!(reg.active_account().is_none());
    }

    #[test]
    fn deleting_microsoft_account_clears_secret_store() {
        let mut reg = AccountRegistry::default();
        let secrets = MemorySecretStore::default();
        secrets
            .set_secret("mc-launcher/ms/acc1", "refresh-token-xyz")
            .unwrap();

        reg.upsert_microsoft_account(MicrosoftAccountMeta {
            id: "ms_acc1".into(),
            username: "VerifiedPlayer".into(),
            minecraft_uuid: "00000000-0000-0000-0000-000000000001".into(),
            entitlement_verified: true,
            credential_target: "mc-launcher/ms/acc1".into(),
            needs_reauth: false,
        });

        reg.delete_account("ms_acc1", &secrets).unwrap();
        assert_eq!(secrets.get_secret("mc-launcher/ms/acc1").unwrap(), None);
    }
}
