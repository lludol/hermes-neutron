//! The machines that run Hermes, and how to sign in to them.
//!
//! A machine's password is only in the keyring of the OS. Everything else is in a file.

use anyhow::{Context, Result, bail};
use gpui::{App, AppContext, SharedString, Task};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use ureq::http::Uri;

/// Marks this app's entries in the keyring. The username there is always the same, so that a new password
/// replaces the old one, even if the login's name changed.
const KEYRING_USER: &str = "hermes-neutron";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Machine {
    /// It never changes, so chats and the password stay with the machine when the rest is edited.
    pub id: SharedString,
    pub name: SharedString,
    /// The gateway's address, without a trailing slash.
    pub url: String,
    pub username: String,
}

/// What signing in needs. It has no `Debug`, so the password can't end up in a log.
#[derive(Clone)]
pub struct Config {
    pub url: String,
    pub username: String,
    pub password: String,
}

impl Machine {
    pub fn config(&self, password: String) -> Config {
        Config { url: self.url.clone(), username: self.username.clone(), password }
    }

    /// Whether both lead to the same Hermes with the same login. The name is only for the user.
    pub fn is_same_login(&self, other: &Self) -> bool {
        (&self.id, &self.url, &self.username) == (&other.id, &other.url, &other.username)
    }

    fn keyring_url(id: &str) -> String {
        format!("hermes-neutron://{id}")
    }

    pub fn read_password(&self, cx: &App) -> Task<Result<String>> {
        let reading = cx.read_credentials(&Self::keyring_url(&self.id));
        cx.background_spawn(async move {
            let entry = reading.await.context("Can't open the keyring")?;
            let (_, password) = entry.context("The keyring has no password for this machine.")?;
            String::from_utf8(password).context("The password in the keyring can't be read.")
        })
    }

    pub fn save_password(&self, password: &str, cx: &App) -> Task<Result<()>> {
        let saving = cx.write_credentials(&Self::keyring_url(&self.id), KEYRING_USER, password.as_bytes());
        cx.background_spawn(async move { saving.await.context("Can't save the password in the keyring") })
    }

    pub fn delete_password(&self, cx: &App) -> Task<Result<()>> {
        cx.delete_credentials(&Self::keyring_url(&self.id))
    }
}

pub fn new_id() -> SharedString {
    uuid::Uuid::new_v4().to_string().into()
}

/// Completes and checks an address that the user typed.
pub fn address(typed: &str) -> Result<String> {
    let typed = typed.trim();
    let full = if typed.contains("://") { typed.to_owned() } else { format!("https://{typed}") };
    let uri: Uri = full.parse().ok().context("This address is not valid.")?;
    let host = uri.host().filter(|host| !host.is_empty()).context("This address is not valid.")?;
    if uri.authority().is_some_and(|authority| authority.as_str().contains('@')) {
        bail!("Put the username and password in their own fields, not in the address.");
    }
    let address = full.trim_end_matches('/').to_owned();
    match uri.scheme_str() {
        Some("https") => Ok(address),
        Some("http") if is_local(host) => Ok(address),
        Some("http") => bail!("Use https, or else the password would cross the network unprotected."),
        _ => bail!("The address must start with https://."),
    }
}

/// This computer, where an unencrypted connection doesn't cross a network.
pub fn is_local(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1")
}

/// The part of an address that names the machine.
pub fn host(url: &str) -> String {
    url.parse::<Uri>().ok().and_then(|uri| uri.host().map(str::to_owned)).unwrap_or_else(|| url.to_owned())
}

/// The machine of the `.env` file, which earlier versions used.
pub fn from_env_file() -> Option<Config> {
    let values = dotenvy::dotenv_iter().ok()?.collect::<Result<HashMap<_, _>, _>>().ok()?;
    from_values(&values)
}

fn from_values(values: &HashMap<String, String>) -> Option<Config> {
    let get = |key: &str| values.get(key).filter(|value| !value.trim().is_empty());
    Some(Config {
        url: address(get("HERMES_URL")?).ok()?,
        username: get("HERMES_USERNAME")?.trim().to_owned(),
        password: get("HERMES_PASSWORD")?.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completes_addresses() {
        assert_eq!(address(" hermes.example/ ").unwrap(), "https://hermes.example");
        assert_eq!(address("https://h:8443").unwrap(), "https://h:8443");
        assert_eq!(address("http://127.0.0.1:9119").unwrap(), "http://127.0.0.1:9119");
        assert_eq!(host("https://hermes.example:8443"), "hermes.example");
    }

    #[test]
    fn another_name_is_the_same_login() {
        let machine = |name: &'static str, url: &str, username: &str| Machine {
            id: "1".into(),
            name: name.into(),
            url: url.into(),
            username: username.into(),
        };
        let home = machine("Home", "https://h", "demo");
        assert!(home.is_same_login(&machine("Server", "https://h", "demo")));
        assert!(!home.is_same_login(&machine("Home", "https://h:8443", "demo")));
        assert!(!home.is_same_login(&machine("Home", "https://h", "admin")));
    }

    #[test]
    fn refuses_unsafe_addresses() {
        for wrong in ["", "http://hermes.example", "ftp://h", "https://", "https://admin:pw@h", "a b"] {
            assert!(address(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn reads_the_old_file() {
        let mut values: HashMap<String, String> =
            [("HERMES_URL", "https://h/"), ("HERMES_USERNAME", "admin"), ("HERMES_PASSWORD", " p$#")]
                .map(|(key, value)| (key.to_owned(), value.to_owned()))
                .into();
        let config = from_values(&values).unwrap();
        assert_eq!((config.url.as_str(), config.password.as_str()), ("https://h", " p$#"));
        values.insert("HERMES_PASSWORD".into(), "".into());
        assert!(from_values(&values).is_none());
    }

    #[test]
    fn files_have_no_password() {
        let machine =
            Machine { id: "1".into(), name: "n".into(), url: "https://h".into(), username: "admin".into() };
        let text = serde_json::to_string(&machine).unwrap();
        assert_eq!(text, r#"{"id":"1","name":"n","url":"https://h","username":"admin"}"#);
    }
}
