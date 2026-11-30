//! Where the refresh token lives: the macOS keychain, or a credentials file
//! only its owner can read. Access tokens are never stored.

use std::{
    collections::BTreeMap,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use secrecy::{ExposeSecret as _, SecretString};

use crate::fsutil;

/// Why the stored sign-in couldn't be read or saved. Never holds a token.
#[derive(Debug)]
pub enum SecretsError {
    /// The credentials file can be read by others; refused.
    Readable(PathBuf),
    /// Anything else, in a few words.
    Failed(&'static str),
}

/// A store of refresh tokens, one per instance origin.
pub trait Secrets: Send + Sync {
    /// The refresh token kept for `instance`, if any.
    fn load(&self, instance: &str) -> Result<Option<SecretString>, SecretsError>;
    /// Keep `token` for `instance`, replacing any other.
    fn save(&self, instance: &str, token: &SecretString) -> Result<(), SecretsError>;
    /// Forget the token of `instance`; nothing to forget is not an error.
    fn delete(&self, instance: &str) -> Result<(), SecretsError>;
}

/// A JSON file of `{ "<instance origin>": "<refresh token>" }`, created
/// `0600` on Unix and refused when others can read it.
pub struct FileSecrets {
    path: PathBuf,
}

impl FileSecrets {
    /// The store at `path`.
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn read(&self) -> Result<BTreeMap<String, String>, SecretsError> {
        match fsutil::is_shared(&self.path) {
            Ok(true) => return Err(SecretsError::Readable(self.path.clone())),
            Ok(false) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(_) => return Err(SecretsError::Failed("credentials file")),
        }
        let text =
            fs::read_to_string(&self.path).map_err(|_| SecretsError::Failed("credentials file"))?;
        serde_json::from_str(&text).map_err(|_| SecretsError::Failed("credentials file format"))
    }

    fn write(&self, tokens: &BTreeMap<String, String>) -> Result<(), SecretsError> {
        let text = serde_json::to_vec_pretty(tokens)
            .map_err(|_| SecretsError::Failed("credentials file format"))?;
        fsutil::write_private(&self.path, &text)
            .map_err(|_| SecretsError::Failed("credentials file"))
    }
}

impl Secrets for FileSecrets {
    fn load(&self, instance: &str) -> Result<Option<SecretString>, SecretsError> {
        Ok(self.read()?.remove(instance).map(SecretString::from))
    }

    fn save(&self, instance: &str, token: &SecretString) -> Result<(), SecretsError> {
        let mut tokens = self.read()?;
        tokens.insert(instance.to_owned(), token.expose_secret().to_owned());
        self.write(&tokens)
    }

    fn delete(&self, instance: &str) -> Result<(), SecretsError> {
        let mut tokens = self.read()?;
        if tokens.remove(instance).is_none() {
            return Ok(());
        }
        if tokens.is_empty() {
            return fs::remove_file(&self.path)
                .or_else(|error| {
                    if error.kind() == ErrorKind::NotFound {
                        Ok(())
                    } else {
                        Err(error)
                    }
                })
                .map_err(|_| SecretsError::Failed("credentials file"));
        }
        self.write(&tokens)
    }
}

/// The macOS keychain: service `campbooks-cli`, account = instance origin.
#[cfg(target_os = "macos")]
pub struct Keychain;

#[cfg(target_os = "macos")]
impl Keychain {
    const SERVICE: &'static str = "campbooks-cli";

    fn entry(instance: &str) -> Result<keyring::Entry, SecretsError> {
        keyring::Entry::new(Self::SERVICE, instance).map_err(|_| SecretsError::Failed("keychain"))
    }
}

#[cfg(target_os = "macos")]
impl Secrets for Keychain {
    fn load(&self, instance: &str) -> Result<Option<SecretString>, SecretsError> {
        match Self::entry(instance)?.get_password() {
            Ok(token) => Ok(Some(SecretString::from(token))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(_) => Err(SecretsError::Failed("keychain")),
        }
    }

    fn save(&self, instance: &str, token: &SecretString) -> Result<(), SecretsError> {
        Self::entry(instance)?
            .set_password(token.expose_secret())
            .map_err(|_| SecretsError::Failed("keychain"))
    }

    fn delete(&self, instance: &str) -> Result<(), SecretsError> {
        match Self::entry(instance)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => Err(SecretsError::Failed("keychain")),
        }
    }
}

/// The store this system uses: the keychain on macOS (unless
/// `CAMPBOOKS_CREDENTIALS=file`), the credentials file in `config_dir`
/// everywhere else.
pub fn default_secrets(config_dir: &Path, force_file: bool) -> Box<dyn Secrets> {
    let file =
        || -> Box<dyn Secrets> { Box::new(FileSecrets::new(config_dir.join("credentials.json"))) };
    #[cfg(target_os = "macos")]
    {
        if force_file {
            file()
        } else {
            Box::new(Keychain)
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = force_file;
        file()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsutil::tests::TestDir;

    fn token(text: &str) -> SecretString {
        SecretString::from(text.to_owned())
    }

    #[test]
    fn tokens_are_kept_per_instance_and_forgotten() {
        let dir = TestDir::new();
        let store = FileSecrets::new(dir.0.join("credentials.json"));
        assert!(store.load("https://a.example.com").unwrap().is_none());
        store.save("https://a.example.com", &token("one")).unwrap();
        store.save("https://b.example.com", &token("two")).unwrap();
        store
            .save("https://a.example.com", &token("three"))
            .unwrap();
        assert_eq!(
            store
                .load("https://a.example.com")
                .unwrap()
                .unwrap()
                .expose_secret(),
            "three"
        );
        store.delete("https://a.example.com").unwrap();
        assert!(store.load("https://a.example.com").unwrap().is_none());
        assert!(store.load("https://b.example.com").unwrap().is_some());
        store.delete("https://b.example.com").unwrap();
        assert!(!dir.0.join("credentials.json").exists());
        store.delete("https://b.example.com").unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_owner_only_and_a_shared_one_is_refused() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = TestDir::new();
        let path = dir.0.join("credentials.json");
        let store = FileSecrets::new(path.clone());
        store.save("https://a.example.com", &token("one")).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        for mode in [0o640, 0o604, 0o644, 0o660] {
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            assert!(
                matches!(
                    store.load("https://a.example.com"),
                    Err(SecretsError::Readable(_))
                ),
                "{mode:o}"
            );
            assert!(store.save("https://a.example.com", &token("x")).is_err());
        }
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(store.load("https://a.example.com").unwrap().is_some());
    }
}
