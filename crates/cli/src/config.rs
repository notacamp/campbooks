//! The profile: what the CLI remembers about a sign-in, apart from secrets.
//! One profile per instance origin; the last one signed in is current.

use std::{collections::BTreeMap, fs, io::ErrorKind, path::PathBuf};

use serde::{Deserialize, Serialize};

use crate::fsutil;

/// The instance's endpoints, from its authorization server metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Endpoints {
    /// Where the browser is sent to sign in.
    pub authorization: String,
    /// Where codes and refresh tokens are redeemed.
    pub token: String,
    /// Where a refresh token is revoked.
    pub revocation: String,
}

/// One sign-in.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Profile {
    /// The instance's issuer.
    pub issuer: String,
    /// The API's resource identifier (RFC 8707).
    pub resource: String,
    /// The account's id (the ID token's `sub`).
    pub sub: String,
    /// The account's email, if it was released.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// The account's name, if it was released.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The scopes the person allowed.
    pub scopes: Vec<String>,
    /// The default workspace's id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// The default workspace's name, as it was when it was chosen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_name: Option<String>,
    /// Its endpoints (last: TOML writes tables after plain values).
    pub endpoints: Endpoints,
}

impl Profile {
    /// The account as a person would name it: `Name <email>`, or what is
    /// known of it.
    pub fn account(&self) -> String {
        match (&self.name, &self.email) {
            (Some(name), Some(email)) => format!("{name} <{email}>"),
            (None, Some(email)) => email.clone(),
            (Some(name), None) => name.clone(),
            (None, None) => self.sub.clone(),
        }
    }
}

/// `config.toml`.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Config {
    /// The instance origin used when none is named.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    /// The profiles, by instance origin.
    #[serde(default)]
    pub profiles: BTreeMap<String, Profile>,
}

/// Why the profile file couldn't be read or saved.
#[derive(Debug)]
pub struct ConfigError(pub PathBuf);

/// The profile file.
pub struct ConfigStore {
    path: PathBuf,
}

impl ConfigStore {
    /// The store at `path`.
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    /// The profiles; none yet when there is no file.
    pub fn load(&self) -> Result<Config, ConfigError> {
        match fs::read_to_string(&self.path) {
            Ok(text) => toml::from_str(&text).map_err(|_| ConfigError(self.path.clone())),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Config::default()),
            Err(_) => Err(ConfigError(self.path.clone())),
        }
    }

    /// Save `config`; an empty one removes the file.
    pub fn save(&self, config: &Config) -> Result<(), ConfigError> {
        if config.profiles.is_empty() && config.current.is_none() {
            return match fs::remove_file(&self.path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
                Err(_) => Err(ConfigError(self.path.clone())),
            };
        }
        let text = toml::to_string_pretty(config).map_err(|_| ConfigError(self.path.clone()))?;
        fsutil::write_private(&self.path, text.as_bytes())
            .map_err(|_| ConfigError(self.path.clone()))
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::fsutil::tests::TestDir;

    pub fn profile(issuer: &str) -> Profile {
        Profile {
            issuer: issuer.to_owned(),
            endpoints: Endpoints {
                authorization: format!("{issuer}/oauth2/authorize"),
                token: format!("{issuer}/oauth2/token"),
                revocation: format!("{issuer}/oauth2/revoke"),
            },
            resource: format!("{issuer}/api"),
            sub: "account-1".to_owned(),
            email: Some("ada@example.com".to_owned()),
            name: None,
            scopes: vec!["openid".to_owned(), "tasks:read".to_owned()],
            workspace_id: Some("w-1".to_owned()),
            workspace_name: Some("Home".to_owned()),
        }
    }

    #[test]
    fn a_profile_round_trips_through_toml_and_holds_no_secret() {
        let dir = TestDir::new();
        let file = dir.0.join("campbooks").join("config.toml");
        let store = ConfigStore::new(file.clone());
        assert!(store.load().unwrap().profiles.is_empty());
        let config = Config {
            current: Some("https://app.example.com".to_owned()),
            profiles: BTreeMap::from([(
                "https://app.example.com".to_owned(),
                profile("https://app.example.com"),
            )]),
        };
        store.save(&config).unwrap();
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.contains("tasks:read"));
        assert!(!text.contains("refresh"), "{text}");
        let loaded = store.load().unwrap();
        assert_eq!(loaded.current.as_deref(), Some("https://app.example.com"));
        let profile = &loaded.profiles["https://app.example.com"];
        assert_eq!(profile.name, None);
        assert_eq!(profile.workspace_id.as_deref(), Some("w-1"));
        store.save(&Config::default()).unwrap();
        assert!(!file.exists());
    }

    #[test]
    fn a_broken_file_is_an_error_not_an_empty_config() {
        let dir = TestDir::new();
        let path = dir.0.join("config.toml");
        fs::write(&path, "this is = not [valid").unwrap();
        assert!(ConfigStore::new(path).load().is_err());
    }
}
