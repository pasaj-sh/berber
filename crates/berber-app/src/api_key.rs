//! Saving, finding and removing the Anthropic API key in the system keyring, as
//! `berber auth` does.

use berber_core::llm::keys::{self, ApiKey, KeySource, OsKeyring, SecretStore};
use berber_core::llm::{ApiProvider, LlmError};
use berber_core::settings::LlmModel;
use berber_core::{Error, ErrorKind};
use gpui::SharedString;

use crate::i18n::{self, K};
use crate::theme;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum KeyState {
    Idle,
    Checking,
    /// Saved; with why it could not be checked, if it could not.
    Saved(Option<ErrorKind>),
    NotSaved(ErrorKind),
    Removed,
    NotRemoved(ErrorKind),
}

/// Keeps the key unless `checked` says it was refused.
pub fn save_checked(
    store: &dyn SecretStore,
    key: &ApiKey,
    checked: berber_core::Result<()>,
) -> KeyState {
    if let Err(err @ Error::Llm(LlmError::InvalidApiKey)) = &checked {
        return KeyState::NotSaved(err.kind());
    }
    match store.set(key) {
        Ok(()) => KeyState::Saved(checked.err().map(|err| err.kind())),
        Err(err) => KeyState::NotSaved(err.kind()),
    }
}

/// Checks the key with a call that costs nothing and saves it in the keyring. Blocks.
pub fn check_and_save(key: ApiKey, model: LlmModel) -> KeyState {
    let checked = ApiProvider::new(key.clone(), model).and_then(|api| api.verify_key());
    save_checked(&OsKeyring, &key, checked)
}

/// Where the key berber would use comes from. Blocks.
pub fn find() -> Option<KeySource> {
    keys::resolve(&OsKeyring, keys::env_key())
        .ok()
        .flatten()
        .map(|found| found.source)
}

pub fn remove(store: &dyn SecretStore) -> KeyState {
    match store.delete() {
        Ok(_) => KeyState::Removed,
        Err(err) => KeyState::NotRemoved(err.kind()),
    }
}

pub fn status(state: KeyState, stored: Option<KeySource>) -> Option<(u32, SharedString)> {
    match state {
        KeyState::Idle | KeyState::Removed => match stored {
            Some(KeySource::Keyring) => Some((theme::GREEN, i18n::t(K::KeyStored).into())),
            Some(KeySource::Env) => Some((theme::GREEN, i18n::t(K::KeyFromEnv).into())),
            None if state == KeyState::Removed => {
                Some((theme::MUTED, i18n::t(K::KeyRemoved).into()))
            }
            None => None,
        },
        KeyState::Checking => Some((theme::MUTED, i18n::t(K::KeyChecking).into())),
        KeyState::Saved(None) => Some((theme::GREEN, i18n::t(K::KeySaved).into())),
        KeyState::Saved(Some(problem)) => Some((
            theme::AMBER,
            format!("{} {}", i18n::t(K::KeySavedUnchecked), i18n::error(problem)).into(),
        )),
        KeyState::NotSaved(kind) => Some((
            theme::RED_SOFT,
            format!("{} {}", i18n::t(K::KeyNotSaved), i18n::error(kind)).into(),
        )),
        KeyState::NotRemoved(kind) => Some((
            theme::RED_SOFT,
            format!("{} {}", i18n::t(K::KeyNotRemoved), i18n::error(kind)).into(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use berber_core::llm::keys::MemoryStore;

    use super::*;

    fn key() -> ApiKey {
        ApiKey::new("sk-ant-test-0000").unwrap()
    }

    #[test]
    fn a_refused_key_is_not_saved() {
        let store = MemoryStore::default();
        let state = save_checked(&store, &key(), Err(LlmError::InvalidApiKey.into()));
        assert_eq!(state, KeyState::NotSaved(ErrorKind::InvalidApiKey));
        assert_eq!(store.get().unwrap(), None);
    }

    #[test]
    fn a_key_that_could_not_be_checked_is_saved_with_the_reason() {
        let store = MemoryStore::default();
        let state = save_checked(&store, &key(), Err(LlmError::Overloaded.into()));
        assert!(matches!(state, KeyState::Saved(Some(_))));
        assert_eq!(store.get().unwrap(), Some(key()));

        assert_eq!(remove(&store), KeyState::Removed);
        assert_eq!(store.get().unwrap(), None);
    }

    #[test]
    fn a_working_key_is_saved() {
        let store = MemoryStore::default();
        assert_eq!(save_checked(&store, &key(), Ok(())), KeyState::Saved(None));
        assert_eq!(store.get().unwrap(), Some(key()));
    }
}
