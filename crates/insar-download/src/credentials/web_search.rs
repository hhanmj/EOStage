//! Web search provider API keys in the system credential store, one generic
//! credential per provider: target `eostage:agent-web-search:<provider>`,
//! user name = `<provider>`. Secrets never cross IPC responses or trace files.

use std::sync::{Mutex, MutexGuard, PoisonError};

use zeroize::Zeroizing;

use super::{platform_keyring, DesktopCredentialError, AGENT_WEB_SEARCH_KEYRING_SERVICE};

trait KeyTargets {
    fn read(
        &self,
        target: &str,
        username: &str,
    ) -> Result<Option<Zeroizing<String>>, DesktopCredentialError>;
    fn write(
        &self,
        target: &str,
        username: &str,
        secret: &str,
    ) -> Result<(), DesktopCredentialError>;
    fn delete(&self, target: &str, username: &str) -> Result<bool, DesktopCredentialError>;
}

struct SystemTargets;

impl KeyTargets for SystemTargets {
    fn read(
        &self,
        target: &str,
        username: &str,
    ) -> Result<Option<Zeroizing<String>>, DesktopCredentialError> {
        Ok(platform_keyring::read_owned(target, username)?
            .map(Zeroizing::new)
            .filter(|value| !value.trim().is_empty()))
    }

    fn write(
        &self,
        target: &str,
        username: &str,
        secret: &str,
    ) -> Result<(), DesktopCredentialError> {
        platform_keyring::write_owned(target, username, secret)
    }

    fn delete(&self, target: &str, username: &str) -> Result<bool, DesktopCredentialError> {
        platform_keyring::delete_owned(target, username)
    }
}

static WEB_SEARCH_KEY_LOCK: Mutex<()> = Mutex::new(());

fn key_guard() -> MutexGuard<'static, ()> {
    WEB_SEARCH_KEY_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

fn validate_provider_id(provider_id: &str) -> Result<&str, DesktopCredentialError> {
    if provider_id.is_empty()
        || provider_id.len() > 32
        || !provider_id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
    {
        return Err(DesktopCredentialError::InvalidInput);
    }
    Ok(provider_id)
}

fn target_for(provider_id: &str) -> Result<(&str, String), DesktopCredentialError> {
    let provider = validate_provider_id(provider_id)?;
    Ok((
        provider,
        format!("{AGENT_WEB_SEARCH_KEYRING_SERVICE}:{provider}"),
    ))
}

fn store_with(
    targets: &impl KeyTargets,
    provider_id: &str,
    key: &str,
) -> Result<(), DesktopCredentialError> {
    let (provider, target) = target_for(provider_id)?;
    let trimmed = key.trim();
    if trimmed.is_empty() || trimmed.len() > 4_096 {
        return Err(DesktopCredentialError::InvalidInput);
    }
    let _guard = key_guard();
    targets.write(&target, provider, trimmed)
}

fn ready_with(
    targets: &impl KeyTargets,
    provider_id: &str,
) -> Result<bool, DesktopCredentialError> {
    let (provider, target) = target_for(provider_id)?;
    let _guard = key_guard();
    Ok(targets.read(&target, provider)?.is_some())
}

fn with_key_with<T>(
    targets: &impl KeyTargets,
    provider_id: &str,
    action: impl FnOnce(&str) -> T,
) -> Result<Option<T>, DesktopCredentialError> {
    let (provider, target) = target_for(provider_id)?;
    let key = {
        let _guard = key_guard();
        targets.read(&target, provider)?
    };
    Ok(key.map(|secret| action(secret.as_str())))
}

fn delete_with(
    targets: &impl KeyTargets,
    provider_id: &str,
) -> Result<bool, DesktopCredentialError> {
    let (provider, target) = target_for(provider_id)?;
    let _guard = key_guard();
    targets.delete(&target, provider)
}

/// Save a web search provider API key in the OS credential store only.
pub fn store_desktop_web_search_api_key(
    provider_id: &str,
    key: &str,
) -> Result<(), DesktopCredentialError> {
    store_with(&SystemTargets, provider_id, key)
}

/// Whether a web search API key is configured for `provider_id`.
pub fn desktop_web_search_api_key_ready(provider_id: &str) -> Result<bool, DesktopCredentialError> {
    ready_with(&SystemTargets, provider_id)
}

/// Borrow a web search provider API key inside a native closure for a single request.
pub fn with_desktop_web_search_api_key<T>(
    provider_id: &str,
    action: impl FnOnce(&str) -> T,
) -> Result<Option<T>, DesktopCredentialError> {
    with_key_with(&SystemTargets, provider_id, action)
}

/// Remove a stored web search provider API key from the OS credential store.
pub fn delete_desktop_web_search_api_key(
    provider_id: &str,
) -> Result<bool, DesktopCredentialError> {
    delete_with(&SystemTargets, provider_id)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    use super::*;

    #[derive(Default)]
    struct MemoryTargets {
        entries: RefCell<BTreeMap<String, (String, String)>>,
    }

    impl KeyTargets for MemoryTargets {
        fn read(
            &self,
            target: &str,
            username: &str,
        ) -> Result<Option<Zeroizing<String>>, DesktopCredentialError> {
            Ok(match self.entries.borrow().get(target) {
                Some((owner, secret)) if owner == username && !secret.trim().is_empty() => {
                    Some(Zeroizing::new(secret.clone()))
                }
                _ => None,
            })
        }

        fn write(
            &self,
            target: &str,
            username: &str,
            secret: &str,
        ) -> Result<(), DesktopCredentialError> {
            self.entries
                .borrow_mut()
                .insert(target.to_owned(), (username.to_owned(), secret.to_owned()));
            Ok(())
        }

        fn delete(&self, target: &str, username: &str) -> Result<bool, DesktopCredentialError> {
            let mut map = self.entries.borrow_mut();
            if map.get(target).is_some_and(|(owner, _)| owner == username) {
                map.remove(target);
                return Ok(true);
            }
            Ok(false)
        }
    }

    #[test]
    fn store_read_and_delete_web_search_api_key() {
        let store = MemoryTargets::default();
        assert!(!ready_with(&store, "tavily").unwrap());

        store_with(&store, "tavily", "  tvly-example-key  ").unwrap();
        assert!(ready_with(&store, "tavily").unwrap());
        assert!(!ready_with(&store, "exa").unwrap());

        let observed = with_key_with(&store, "tavily", str::to_owned).unwrap();
        assert_eq!(observed.as_deref(), Some("tvly-example-key"));

        assert!(delete_with(&store, "tavily").unwrap());
        assert!(!ready_with(&store, "tavily").unwrap());
        assert!(!delete_with(&store, "tavily").unwrap());
    }

    #[test]
    fn rejects_invalid_provider_and_empty_key() {
        let store = MemoryTargets::default();
        assert!(matches!(
            store_with(&store, "../tavily", "secret"),
            Err(DesktopCredentialError::InvalidInput)
        ));
        assert!(matches!(
            store_with(&store, "Tavily", "secret"),
            Err(DesktopCredentialError::InvalidInput)
        ));
        assert!(matches!(
            store_with(&store, "tavily", "   "),
            Err(DesktopCredentialError::InvalidInput)
        ));
    }
}
