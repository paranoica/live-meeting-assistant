use std::collections::HashMap;
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::Duration;

fn cache() -> &'static RwLock<HashMap<String, String>> {
    static KEYS: OnceLock<RwLock<HashMap<String, String>>> = OnceLock::new();
    KEYS.get_or_init(RwLock::default)
}

pub fn get(var: &str) -> Option<String> {
    cache().read().expect("keys lock").get(var).cloned()
}

fn remember(var: &str, key: Option<String>) {
    let mut keys = cache().write().expect("keys lock");
    match key {
        Some(k) => keys.insert(var.to_owned(), k),
        None => keys.remove(var),
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Environment,
    Keyring,
    None,
}

pub fn source(var: &str) -> Source {
    if std::env::var(var).is_ok_and(|v| !v.trim().is_empty()) {
        Source::Environment
    } else if get(var).is_some() {
        Source::Keyring
    } else {
        Source::None
    }
}

fn attributes(var: &str) -> [(&str, &str); 2] {
    [("application", "lma"), ("variable", var)]
}

pub async fn load(vars: &[String], wait: Duration) {
    let read = async {
        let keyring = oo7::Keyring::new().await?;
        for var in vars {
            for item in keyring.search_items(&attributes(var)).await? {
                if item.is_locked().await? {
                    item.unlock().await?;
                }
                let secret = item.secret().await?;
                if let Ok(key) = std::str::from_utf8(&secret) {
                    remember(var, Some(key.to_owned()));
                }
            }
        }
        anyhow::Ok(())
    };
    match tokio::time::timeout(wait, read).await {
        Ok(Ok(())) => {}
        Ok(Err(e)) => tracing::warn!("keyring not read: {e:#}"),
        Err(_) => tracing::warn!("keyring not read within {} s", wait.as_secs()),
    }
}

pub async fn store(var: &str, key: &str) -> anyhow::Result<()> {
    let keyring = oo7::Keyring::new().await?;
    let label = format!("LMA: {var}");
    keyring.create_item(&label, &attributes(var), key, true).await?;
    remember(var, Some(key.to_owned()));
    Ok(())
}

pub async fn remove(var: &str) -> anyhow::Result<()> {
    let keyring = oo7::Keyring::new().await?;
    keyring.delete(&attributes(var)).await?;
    remember(var, None);
    Ok(())
}

#[derive(Clone, Default)]
pub struct Saver {
    pub last: std::sync::Arc<Mutex<Option<Result<String, String>>>>,
}

impl Saver {
    pub fn save(&self, var: String, key: Option<String>, done: impl FnOnce() + Send + 'static) {
        let last = self.last.clone();
        let _ = std::thread::Builder::new().name("lma-keys".into()).spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
                return;
            };
            let result = rt.block_on(async {
                match &key {
                    Some(k) => store(&var, k).await,
                    None => remove(&var).await,
                }
            });
            *last.lock().expect("keys outcome lock") = Some(match result {
                Ok(()) => Ok(var),
                Err(e) => Err(format!("{e:#}")),
            });
            done();
        });
    }
}

pub fn remember_for_test(var: &str, key: Option<&str>) {
    remember(var, key.map(str::to_owned));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_environment_wins_over_a_saved_key() {
        let var = "LMA_TEST_KEYS_SOURCE";
        assert_eq!(source(var), Source::None);
        remember(var, Some("from-keyring".into()));
        assert_eq!(source(var), Source::Keyring);
        assert_eq!(get(var).as_deref(), Some("from-keyring"));
        remember(var, None);
        assert_eq!(source(var), Source::None);
        assert_eq!(source("PATH"), Source::Environment);
    }

    #[tokio::test]
    #[ignore = "uses the desktop's keyring"]
    async fn a_key_saved_comes_back_from_the_keyring_and_goes() {
        let var = "LMA_TEST_KEYRING_ROUNDTRIP";
        store(var, "sk-test-123").await.unwrap();
        remember(var, None);
        load(&[var.to_owned()], Duration::from_secs(10)).await;
        assert_eq!(get(var).as_deref(), Some("sk-test-123"));
        remove(var).await.unwrap();
        remember(var, None);
        load(&[var.to_owned()], Duration::from_secs(10)).await;
        assert_eq!(get(var), None, "removed from the keyring");
    }
}
