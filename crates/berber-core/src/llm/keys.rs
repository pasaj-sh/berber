//! Where the Anthropic API key lives: the OS secret store, or `ANTHROPIC_API_KEY`.

use std::fmt;

use crate::Result;
use crate::llm::LlmError;

const SERVICE: &str = "sh.pasaj.berber";
const ACCOUNT: &str = "anthropic-api-key";
pub const ENV_VAR: &str = "ANTHROPIC_API_KEY";

/// An API key. Its `Debug` and `Display` never show it.
#[derive(Clone, PartialEq, Eq)]
pub struct ApiKey(String);

impl ApiKey {
    /// `None` for text that is empty after trimming.
    pub fn new(text: &str) -> Option<Self> {
        let text = text.trim();
        (!text.is_empty()).then(|| Self(text.to_string()))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiKey(<hidden>)")
    }
}

text_enum! {
    pub enum KeySource {
        Keyring => "keyring",
        Env => "env",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundKey {
    pub key: ApiKey,
    pub source: KeySource,
}

pub trait SecretStore {
    fn get(&self) -> Result<Option<ApiKey>>;
    fn set(&self, key: &ApiKey) -> Result<()>;
    /// Returns whether there was a key to delete.
    fn delete(&self) -> Result<bool>;
}

/// The platform's store: Keychain on macOS, Credential Manager on Windows, Secret Service
/// elsewhere.
pub struct OsKeyring;

impl OsKeyring {
    fn entry() -> Result<keyring::Entry> {
        keyring::Entry::new(SERVICE, ACCOUNT).map_err(keyring_error)
    }
}

impl SecretStore for OsKeyring {
    fn get(&self) -> Result<Option<ApiKey>> {
        match Self::entry()?.get_password() {
            Ok(text) => Ok(ApiKey::new(&text)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(keyring_error(err)),
        }
    }

    fn set(&self, key: &ApiKey) -> Result<()> {
        Self::entry()?
            .set_password(key.expose())
            .map_err(keyring_error)
    }

    fn delete(&self) -> Result<bool> {
        match Self::entry()?.delete_credential() {
            Ok(()) => Ok(true),
            Err(keyring::Error::NoEntry) => Ok(false),
            Err(err) => Err(keyring_error(err)),
        }
    }
}

fn keyring_error(err: keyring::Error) -> crate::Error {
    LlmError::Keyring(err.to_string()).into()
}

/// For tests, and for callers that keep the key themselves.
#[derive(Default)]
pub struct MemoryStore(std::sync::Mutex<Option<ApiKey>>);

impl SecretStore for MemoryStore {
    fn get(&self) -> Result<Option<ApiKey>> {
        Ok(self.0.lock().unwrap().clone())
    }

    fn set(&self, key: &ApiKey) -> Result<()> {
        *self.0.lock().unwrap() = Some(key.clone());
        Ok(())
    }

    fn delete(&self) -> Result<bool> {
        Ok(self.0.lock().unwrap().take().is_some())
    }
}

pub fn env_key() -> Option<ApiKey> {
    std::env::var(ENV_VAR)
        .ok()
        .and_then(|text| ApiKey::new(&text))
}

/// The stored key first, then the environment. A store that cannot be reached is an error only
/// when the environment has no key either, as on a headless Linux box without Secret Service.
pub fn resolve(store: &dyn SecretStore, env: Option<ApiKey>) -> Result<Option<FoundKey>> {
    let stored = store.get();
    if let Ok(Some(key)) = &stored {
        return Ok(Some(FoundKey {
            key: key.clone(),
            source: KeySource::Keyring,
        }));
    }
    if let Some(key) = env {
        return Ok(Some(FoundKey {
            key,
            source: KeySource::Env,
        }));
    }
    stored.map(|_| None)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Broken;

    impl SecretStore for Broken {
        fn get(&self) -> Result<Option<ApiKey>> {
            Err(LlmError::Keyring("no Secret Service on the bus".into()).into())
        }
        fn set(&self, _: &ApiKey) -> Result<()> {
            self.get().map(|_| ())
        }
        fn delete(&self) -> Result<bool> {
            self.get().map(|_| false)
        }
    }

    fn key(text: &str) -> ApiKey {
        ApiKey::new(text).unwrap()
    }

    #[test]
    fn stored_key_wins_over_env() {
        let store = MemoryStore::default();
        assert_eq!(resolve(&store, None).unwrap(), None);

        let found = resolve(&store, Some(key("from-env"))).unwrap().unwrap();
        assert_eq!(found.source, KeySource::Env);
        assert_eq!(found.key.expose(), "from-env");

        store.set(&key("  stored\n")).unwrap();
        let found = resolve(&store, Some(key("from-env"))).unwrap().unwrap();
        assert_eq!(found.source, KeySource::Keyring);
        assert_eq!(found.key.expose(), "stored");

        assert!(store.delete().unwrap());
        assert!(!store.delete().unwrap());
        let found = resolve(&store, Some(key("from-env"))).unwrap().unwrap();
        assert_eq!(found.source, KeySource::Env);
    }

    #[test]
    fn unreachable_store_falls_back_to_env() {
        let found = resolve(&Broken, Some(key("from-env"))).unwrap().unwrap();
        assert_eq!(found.source, KeySource::Env);
        let err = resolve(&Broken, None).unwrap_err();
        assert_eq!(
            err.to_string(),
            "the system keyring is not available: no Secret Service on the bus"
        );
    }

    #[test]
    fn keys_are_hidden_and_blank_is_none() {
        assert_eq!(format!("{:?}", key("sk-ant-secret")), "ApiKey(<hidden>)");
        assert!(ApiKey::new(" \n").is_none());
    }
}
