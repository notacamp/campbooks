//! The context of one run: the environment, the messages, the output, the
//! stores and the HTTP client. Everything that touches the machine is here,
//! so tests can stand in for it.

use std::{
    collections::HashMap,
    io::IsTerminal as _,
    path::PathBuf,
    process::{Command, Stdio},
    sync::Arc,
    time::Duration,
};

use reqwest::header::{ACCEPT, ACCEPT_LANGUAGE, HeaderMap, HeaderValue};

use crate::{
    config::{ConfigError, ConfigStore},
    error::{EXIT_API, EXIT_USAGE, Error, Result},
    i18n::{Locale, Messages},
    origin::Origin,
    output::Out,
    secrets::{Secrets, SecretsError, default_secrets},
};

/// The instance used when none is named: Campbooks' own cloud.
pub const DEFAULT_INSTANCE: &str = "https://app.campbooks.not-a-camp.com";

/// Environment variables, as the run sees them.
#[derive(Debug, Default)]
pub struct Vars(HashMap<String, String>);

impl Vars {
    /// Variables from name and value pairs.
    pub fn from_pairs<K: Into<String>, V: Into<String>>(
        pairs: impl IntoIterator<Item = (K, V)>,
    ) -> Self {
        Self(
            pairs
                .into_iter()
                .map(|(name, value)| (name.into(), value.into()))
                .collect(),
        )
    }

    /// The value of `name`, when it is set and not empty.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0
            .get(name)
            .map(String::as_str)
            .filter(|value| !value.is_empty())
    }
}

/// Opens an address in the person's browser; `false` when it can't.
pub type BrowserOpener = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// Everything a run needs from the machine.
pub struct Runtime {
    /// The environment.
    pub vars: Vars,
    /// Where the profile file lives; `None` when there is no home directory.
    pub config_dir: Option<PathBuf>,
    /// Where the refresh token lives.
    pub secrets: Box<dyn Secrets>,
    /// How the browser is opened.
    pub browser: BrowserOpener,
    /// Standard output and error.
    pub out: Out,
    /// How long `login` waits for the browser.
    pub login_timeout: Duration,
}

impl Runtime {
    /// The real process: its environment, keychain and terminal.
    pub fn from_process() -> Self {
        let vars = Vars::from_pairs(std::env::vars());
        let config_dir = config_dir(&vars);
        let force_file = vars.get("CAMPBOOKS_CREDENTIALS") == Some("file");
        let secrets = default_secrets(
            config_dir
                .as_deref()
                .unwrap_or_else(|| std::path::Path::new(".")),
            force_file,
        );
        let tty = std::io::stdout().is_terminal();
        let colour = std::io::stderr().is_terminal()
            && vars.get("NO_COLOR").is_none()
            && vars.get("TERM") != Some("dumb");
        Self {
            vars,
            config_dir,
            secrets,
            browser: Arc::new(open_in_browser),
            out: Out::new(
                Box::new(std::io::stdout()),
                Box::new(std::io::stderr()),
                tty,
                colour,
            ),
            login_timeout: Duration::from_mins(5),
        }
    }
}

/// `~/Library/Application Support/campbooks` on macOS,
/// `$XDG_CONFIG_HOME/campbooks` (or `~/.config/campbooks`) on Linux,
/// `%APPDATA%\campbooks` on Windows; `CAMPBOOKS_CONFIG_DIR` overrides.
fn config_dir(vars: &Vars) -> Option<PathBuf> {
    if let Some(dir) = vars.get("CAMPBOOKS_CONFIG_DIR") {
        return Some(PathBuf::from(dir));
    }
    let home = vars.get("HOME").map(PathBuf::from);
    if cfg!(target_os = "macos") {
        home.map(|home| home.join("Library/Application Support/campbooks"))
    } else if cfg!(windows) {
        vars.get("APPDATA")
            .map(|dir| PathBuf::from(dir).join("campbooks"))
    } else {
        vars.get("XDG_CONFIG_HOME")
            .map(|dir| PathBuf::from(dir).join("campbooks"))
            .or_else(|| home.map(|home| home.join(".config/campbooks")))
    }
}

/// Open `url` in the default browser: `open` on macOS, `xdg-open` on Linux,
/// the shell's protocol handler on Windows.
fn open_in_browser(url: &str) -> bool {
    let mut command = if cfg!(target_os = "macos") {
        let mut command = Command::new("open");
        command.arg(url);
        command
    } else if cfg!(windows) {
        // `cmd /c start` would read the `&` of a query string as its own.
        let mut command = Command::new("rundll32");
        command.args(["url.dll,FileProtocolHandler", url]);
        command
    } else {
        let mut command = Command::new("xdg-open");
        command.arg(url);
        command
    };
    match command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            true
        }
        Err(_) => false,
    }
}

/// One run.
pub struct Ctx {
    /// The environment.
    pub vars: Vars,
    /// The messages, in the person's language.
    pub m: Messages,
    /// Standard output and error.
    pub out: Out,
    /// The profile file.
    pub config: ConfigStore,
    /// The refresh token store.
    pub secrets: Box<dyn Secrets>,
    /// How the browser is opened.
    pub browser: BrowserOpener,
    /// The HTTP client: rustls, timeouts, and no redirect is ever followed.
    pub http: reqwest::Client,
    /// How long `login` waits for the browser.
    pub login_timeout: Duration,
    /// The instance named with `--instance` or `CAMPBOOKS_INSTANCE`.
    pub instance: Option<String>,
    /// The workspace named with `--workspace` or `CAMPBOOKS_WORKSPACE`.
    pub workspace: Option<String>,
}

/// The options every command takes.
pub struct Globals {
    /// `--json`.
    pub json: bool,
    /// `--locale`.
    pub locale: Option<String>,
    /// `--instance`.
    pub instance: Option<String>,
    /// `--workspace`.
    pub workspace: Option<String>,
}

impl Ctx {
    /// The context of a run of `runtime` with `globals`. When it can't be
    /// made, the output comes back with the error so it can still be told.
    pub fn new(runtime: Runtime, globals: Globals) -> std::result::Result<Self, Box<(Out, Error)>> {
        let Runtime {
            vars,
            config_dir,
            secrets,
            browser,
            mut out,
            login_timeout,
        } = runtime;
        out.json = globals.json;
        let m = Messages::new(Locale::detect(globals.locale.as_deref(), &vars));
        let internal = |reason: &str| {
            Error::new(
                EXIT_API,
                "internal",
                m.t("errors.internal", &[("reason", reason)]),
            )
        };
        let Some(config_dir) = config_dir else {
            return Err(Box::new((out, internal("no home directory"))));
        };
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        if let Ok(tag) = HeaderValue::from_str(m.locale().tag()) {
            headers.insert(ACCEPT_LANGUAGE, tag);
        }
        let built = reqwest::Client::builder()
            .user_agent(concat!("campbooks-cli/", env!("CARGO_PKG_VERSION")))
            .default_headers(headers)
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build();
        let Ok(http) = built else {
            return Err(Box::new((out, internal("http client"))));
        };
        let instance = globals
            .instance
            .or_else(|| vars.get("CAMPBOOKS_INSTANCE").map(str::to_owned));
        let workspace = globals
            .workspace
            .or_else(|| vars.get("CAMPBOOKS_WORKSPACE").map(str::to_owned));
        Ok(Self {
            config: ConfigStore::new(config_dir.join("config.toml")),
            vars,
            m,
            out,
            secrets,
            browser,
            http,
            login_timeout,
            instance,
            workspace,
        })
    }

    /// An error for something that went wrong on this machine.
    pub fn internal(&self, reason: &str) -> Error {
        Error::new(
            EXIT_API,
            "internal",
            self.m.t("errors.internal", &[("reason", reason)]),
        )
    }

    /// The error for a stored sign-in that couldn't be read or saved.
    pub fn secrets_error(&self, error: &SecretsError) -> Error {
        match error {
            SecretsError::Readable(path) => Error::new(
                EXIT_API,
                "credentials_readable",
                self.m.t(
                    "errors.credentials_readable",
                    &[("path", &path.display().to_string())],
                ),
            ),
            SecretsError::Failed(reason) => Error::new(
                EXIT_API,
                "credentials_failed",
                self.m.t("errors.credentials_failed", &[("reason", reason)]),
            ),
        }
    }

    /// The error for a profile file that couldn't be read or saved.
    pub fn config_error(&self, error: &ConfigError) -> Error {
        Error::new(
            EXIT_API,
            "config_failed",
            self.m.t(
                "errors.config_failed",
                &[("path", &error.0.display().to_string())],
            ),
        )
    }

    /// The instance named with `--instance` or `CAMPBOOKS_INSTANCE`, if any.
    pub fn named_origin(&self) -> Result<Option<Origin>> {
        self.instance
            .as_deref()
            .map(|value| {
                Origin::parse(value).ok_or_else(|| {
                    Error::new(
                        EXIT_USAGE,
                        "bad_instance",
                        self.m.t("errors.bad_instance", &[("value", value)]),
                    )
                })
            })
            .transpose()
    }

    /// The instance to sign in to: the named one, or Campbooks' cloud.
    pub fn login_origin(&self) -> Result<Origin> {
        match self.named_origin()? {
            Some(origin) => Ok(origin),
            None => {
                Origin::parse(DEFAULT_INSTANCE).ok_or_else(|| self.internal("default instance"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_config_directory_follows_the_system_and_can_be_overridden() {
        let vars = Vars::from_pairs([("CAMPBOOKS_CONFIG_DIR", "/x/y"), ("HOME", "/home/ada")]);
        assert_eq!(config_dir(&vars), Some(PathBuf::from("/x/y")));
        let home = Vars::from_pairs([("HOME", "/home/ada")]);
        let dir = config_dir(&home).unwrap();
        assert!(dir.starts_with("/home/ada"), "{dir:?}");
        assert!(dir.ends_with("campbooks"), "{dir:?}");
        if cfg!(all(unix, not(target_os = "macos"))) {
            let xdg = Vars::from_pairs([("XDG_CONFIG_HOME", "/xdg"), ("HOME", "/home/ada")]);
            assert_eq!(config_dir(&xdg), Some(PathBuf::from("/xdg/campbooks")));
        }
        assert!(config_dir(&Vars::default()).is_none());
    }

    #[test]
    fn empty_variables_are_unset() {
        let vars = Vars::from_pairs([("A", ""), ("B", "x")]);
        assert_eq!(vars.get("A"), None);
        assert_eq!(vars.get("B"), Some("x"));
        assert_eq!(vars.get("C"), None);
    }
}
