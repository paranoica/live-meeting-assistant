use std::collections::HashMap;
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::Duration;

pub const BRAND: &str = "sidepanel";

#[cfg(target_os = "linux")]
fn label(var: &str) -> String {
    format!("{BRAND}: {var}")
}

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

#[cfg(target_os = "linux")]
fn attributes(var: &str) -> [(&str, &str); 2] {
    [("application", BRAND), ("variable", var)]
}

#[cfg(target_os = "linux")]
async fn migrate_brand_with(keyring: &oo7::Keyring) -> anyhow::Result<()> {
    for item in keyring.search_items(&[("application", "lma")]).await? {
        let attrs = item.attributes().await?;
        let Some(var) = attrs.get("variable") else { continue };
        if item.is_locked().await? {
            item.unlock().await?;
        }
        let secret = item.secret().await?;
        keyring.create_item(&label(var), &attributes(var), secret, true).await?;
        item.delete().await?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub async fn migrate_brand() {
    match oo7::Keyring::new().await {
        Ok(keyring) => {
            if let Err(e) = migrate_brand_with(&keyring).await {
                tracing::warn!("keyring brand migration skipped: {e:#}");
            }
        }
        Err(e) => tracing::warn!("keyring brand migration skipped: {e:#}"),
    }
}

#[cfg(target_os = "linux")]
pub async fn load(vars: &[String], wait: Duration) {
    let read = async {
        let keyring = oo7::Keyring::new().await?;
        if let Err(e) = migrate_brand_with(&keyring).await {
            tracing::warn!("keyring brand migration skipped: {e:#}");
        }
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

#[cfg(target_os = "linux")]
pub async fn store(var: &str, key: &str) -> anyhow::Result<()> {
    let keyring = oo7::Keyring::new().await?;
    keyring.create_item(&label(var), &attributes(var), key, true).await?;
    remember(var, Some(key.to_owned()));
    Ok(())
}

#[cfg(target_os = "linux")]
pub async fn remove(var: &str) -> anyhow::Result<()> {
    let keyring = oo7::Keyring::new().await?;
    keyring.delete(&attributes(var)).await?;
    remember(var, None);
    Ok(())
}

#[cfg(any(windows, test))]
fn decode_blob(blob: &[u8]) -> Option<String> {
    let clean = |t: &String| !t.is_empty() && !t.chars().any(char::is_control);
    if let Some(t) = std::str::from_utf8(blob).ok().map(str::to_owned).filter(clean) {
        return Some(t);
    }
    if !blob.len().is_multiple_of(2) {
        return None;
    }
    let wide: Vec<u16> = blob.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
    String::from_utf16(&wide).ok().filter(clean)
}

#[cfg(windows)]
mod vault {
    use windows::Win32::Foundation::{ERROR_NOT_FOUND, WIN32_ERROR};
    use windows::Win32::Security::Credentials::{
        CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree,
        CredReadW, CredWriteW,
    };
    use windows::core::{HSTRING, PWSTR};

    fn target(var: &str) -> HSTRING {
        HSTRING::from(format!("io.github.{}:{var}", super::BRAND))
    }

    fn missing(e: &windows::core::Error) -> bool {
        e.code() == WIN32_ERROR(ERROR_NOT_FOUND.0).to_hresult()
    }

    fn fetch(var: &str) -> anyhow::Result<Option<(bool, Vec<u8>)>> {
        let mut cred: *mut CREDENTIALW = std::ptr::null_mut();
        match unsafe { CredReadW(&target(var), CRED_TYPE_GENERIC, None, &mut cred) } {
            Err(e) if missing(&e) => return Ok(None),
            Err(e) => return Err(anyhow::anyhow!("Credential Manager read: {e}")),
            Ok(()) => {}
        }
        let (ours, blob) = unsafe {
            let c = &*cred;
            let ours = !c.UserName.is_null() && c.UserName.to_string().is_ok_and(|u| u == var);
            let blob = if c.CredentialBlob.is_null() || c.CredentialBlobSize == 0 {
                Vec::new()
            } else {
                std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize).to_vec()
            };
            (ours, blob)
        };
        unsafe { CredFree(cred as *const core::ffi::c_void) };
        Ok(Some((ours, blob)))
    }

    pub fn read(var: &str) -> anyhow::Result<Option<String>> {
        Ok(fetch(var)?.filter(|(ours, _)| *ours).and_then(|(_, blob)| super::decode_blob(&blob)))
    }

    pub fn write(var: &str, key: &str) -> anyhow::Result<()> {
        if let Some((false, _)) = fetch(var)? {
            anyhow::bail!("Credential Manager already has {var} from another program");
        }
        let name = target(var);
        let mut user: Vec<u16> = var.encode_utf16().chain([0]).collect();
        let mut blob = key.as_bytes().to_vec();
        let cred = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(name.as_ptr() as *mut u16),
            CredentialBlobSize: u32::try_from(blob.len())?,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            UserName: PWSTR(user.as_mut_ptr()),
            ..Default::default()
        };
        unsafe { CredWriteW(&cred, 0) }
            .map_err(|e| anyhow::anyhow!("Credential Manager write: {e}"))
    }

    pub fn delete(var: &str) -> anyhow::Result<()> {
        if !matches!(fetch(var)?, Some((true, _))) {
            return Ok(());
        }
        match unsafe { CredDeleteW(&target(var), CRED_TYPE_GENERIC, None) } {
            Err(e) if !missing(&e) => Err(anyhow::anyhow!("Credential Manager delete: {e}")),
            _ => Ok(()),
        }
    }
}

#[cfg(target_os = "macos")]
mod vault {
    use security_framework::passwords::{
        delete_generic_password, get_generic_password, set_generic_password,
    };
    use security_framework_sys::base::errSecItemNotFound;

    fn service() -> String {
        format!("io.github.{}", super::BRAND)
    }

    pub fn read(var: &str) -> anyhow::Result<Option<String>> {
        match get_generic_password(&service(), var) {
            Ok(blob) => Ok(String::from_utf8(blob).ok().filter(|k| !k.is_empty())),
            Err(e) if e.code() == errSecItemNotFound => Ok(None),
            Err(e) => Err(anyhow::anyhow!("Keychain read: {e}")),
        }
    }

    pub fn write(var: &str, key: &str) -> anyhow::Result<()> {
        set_generic_password(&service(), var, key.as_bytes())
            .map_err(|e| anyhow::anyhow!("Keychain write: {e}"))
    }

    pub fn delete(var: &str) -> anyhow::Result<()> {
        match delete_generic_password(&service(), var) {
            Err(e) if e.code() != errSecItemNotFound => {
                Err(anyhow::anyhow!("Keychain delete: {e}"))
            }
            _ => Ok(()),
        }
    }
}

#[cfg(target_os = "macos")]
pub async fn load(vars: &[String], wait: Duration) {
    let vars = vars.to_vec();
    let read = tokio::task::spawn_blocking(move || {
        for var in vars {
            match vault::read(&var) {
                Ok(Some(key)) => remember(&var, Some(key)),
                Ok(None) => {}
                Err(e) => tracing::warn!("keys not read: {e:#}"),
            }
        }
    });
    if tokio::time::timeout(wait, read).await.is_err() {
        tracing::warn!("Keychain not read within {} s", wait.as_secs());
    }
}

#[cfg(any(windows, target_os = "macos"))]
pub async fn migrate_brand() {}

#[cfg(windows)]
pub async fn load(vars: &[String], _wait: Duration) {
    for var in vars {
        match vault::read(var) {
            Ok(Some(key)) => remember(var, Some(key)),
            Ok(None) => {}
            Err(e) => tracing::warn!("keys not read: {e:#}"),
        }
    }
}

#[cfg(any(windows, target_os = "macos"))]
pub async fn store(var: &str, key: &str) -> anyhow::Result<()> {
    let (name, value) = (var.to_owned(), key.to_owned());
    tokio::task::spawn_blocking(move || vault::write(&name, &value)).await??;
    remember(var, Some(key.to_owned()));
    Ok(())
}

#[cfg(any(windows, target_os = "macos"))]
pub async fn remove(var: &str) -> anyhow::Result<()> {
    let name = var.to_owned();
    tokio::task::spawn_blocking(move || vault::delete(&name)).await??;
    remember(var, None);
    Ok(())
}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
pub async fn migrate_brand() {}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
pub async fn load(_vars: &[String], _wait: Duration) {}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
pub async fn store(_var: &str, _key: &str) -> anyhow::Result<()> {
    anyhow::bail!(
        "saving keys is not supported on this OS yet; set the environment variable instead"
    )
}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
pub async fn remove(var: &str) -> anyhow::Result<()> {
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

    #[cfg(target_os = "linux")]
    #[test]
    fn attributes_and_label_carry_the_brand() {
        assert_eq!(BRAND, "sidepanel");
        assert_eq!(
            attributes("OPENAI_API_KEY"),
            [("application", "sidepanel"), ("variable", "OPENAI_API_KEY")]
        );
        assert_eq!(label("OPENAI_API_KEY"), "sidepanel: OPENAI_API_KEY");
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    #[ignore = "uses the desktop's keyring"]
    async fn an_old_item_migrates_to_the_brand_attributes() {
        let var = "LMA_TEST_KEYRING_MIGRATE";
        let keyring = oo7::Keyring::new().await.unwrap();
        keyring
            .create_item(
                &format!("LMA: {var}"),
                &[("application", "lma"), ("variable", var)],
                "sk-old-1",
                true,
            )
            .await
            .unwrap();
        migrate_brand().await;
        assert!(
            keyring
                .search_items(&[("application", "lma"), ("variable", var)])
                .await
                .unwrap()
                .is_empty(),
            "the old item is gone"
        );
        let items = keyring.search_items(&attributes(var)).await.unwrap();
        assert_eq!(items.len(), 1, "exactly one item now under the brand attributes");
        assert_eq!(items[0].secret().await.unwrap().to_vec(), b"sk-old-1".to_vec());
        assert_eq!(items[0].label().await.unwrap(), label(var));
        keyring.delete(&attributes(var)).await.unwrap();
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

    #[tokio::test]
    #[ignore = "uses the desktop's keyring"]
    async fn a_second_save_replaces_the_key_and_keys_do_not_mix() {
        let (a, b) = ("LMA_TEST_KEYRING_A", "LMA_TEST_KEYRING_B");
        store(a, "first").await.unwrap();
        store(a, "second-ключ").await.unwrap();
        store(b, "other").await.unwrap();
        remember(a, None);
        remember(b, None);
        load(&[a.to_owned(), b.to_owned()], Duration::from_secs(10)).await;
        assert_eq!(get(a).as_deref(), Some("second-ключ"));
        assert_eq!(get(b).as_deref(), Some("other"));
        remove(a).await.unwrap();
        remove(a).await.expect("removing a missing key is fine");
        remember(b, None);
        load(&[a.to_owned(), b.to_owned()], Duration::from_secs(10)).await;
        assert_eq!(get(a), None);
        assert_eq!(get(b).as_deref(), Some("other"), "removing one key keeps the other");
        remove(b).await.unwrap();
    }

    #[test]
    fn a_saved_blob_reads_as_utf8_or_as_utf16_from_windows_tools() {
        assert_eq!(decode_blob(b"sk-abc").as_deref(), Some("sk-abc"));
        assert_eq!(decode_blob("ключ".as_bytes()).as_deref(), Some("ключ"));
        let wide: Vec<u8> = "sk-abc".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(decode_blob(&wide).as_deref(), Some("sk-abc"));
        let wide_ru: Vec<u8> = "ключ".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(decode_blob(&wide_ru).as_deref(), Some("ключ"));
        assert_eq!(decode_blob(b""), None);
        assert_eq!(decode_blob(b"a\0b"), None, "odd length with a NUL is neither");
        assert_eq!(decode_blob(&[0, 0]), None, "only a NUL");
        assert_eq!(decode_blob(&[0x00, 0xD8, 0x41, 0x00]), None, "a lone surrogate");
        assert_eq!(decode_blob(&[0xFF, 0xFE, 0xFD]), None, "not UTF-8");
    }

    #[cfg(windows)]
    fn plant(target: &str, user: &str, blob: &[u8]) {
        use windows::Win32::Security::Credentials::{
            CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredWriteW,
        };
        use windows::core::PWSTR;
        let mut name: Vec<u16> = target.encode_utf16().chain([0]).collect();
        let mut who: Vec<u16> = user.encode_utf16().chain([0]).collect();
        let mut data = blob.to_vec();
        let cred = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(name.as_mut_ptr()),
            CredentialBlobSize: data.len() as u32,
            CredentialBlob: data.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            UserName: PWSTR(who.as_mut_ptr()),
            ..Default::default()
        };
        unsafe { CredWriteW(&cred, 0) }.unwrap();
    }

    #[cfg(windows)]
    fn gone(target: &str) {
        use windows::Win32::Security::Credentials::{CRED_TYPE_GENERIC, CredDeleteW};
        let _ =
            unsafe { CredDeleteW(&windows::core::HSTRING::from(target), CRED_TYPE_GENERIC, None) };
    }

    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "uses the desktop's keyring"]
    async fn a_key_added_by_hand_in_utf16_reads_back() {
        let var = "LMA_TEST_KEYRING_WIDE";
        let target = format!("io.github.sidepanel:{var}");
        let wide: Vec<u8> = "sk-wide-1".encode_utf16().flat_map(u16::to_le_bytes).collect();
        plant(&target, var, &wide);
        remember(var, None);
        load(&[var.to_owned()], Duration::from_secs(5)).await;
        assert_eq!(get(var).as_deref(), Some("sk-wide-1"));
        remove(var).await.unwrap();
        gone(&target);
    }

    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "uses the desktop's keyring"]
    async fn a_credential_of_another_app_is_neither_read_nor_deleted() {
        let var = "LMA_TEST_KEYRING_FOREIGN";
        let target = format!("io.github.sidepanel:{var}");
        plant(&target, "someone-else", b"not-ours");
        remember(var, None);
        load(&[var.to_owned()], Duration::from_secs(5)).await;
        assert_eq!(get(var), None, "a credential under another user name is not ours");
        remove(var).await.unwrap();
        use windows::Win32::Security::Credentials::{
            CRED_TYPE_GENERIC, CREDENTIALW, CredFree, CredReadW,
        };
        let mut cred: *mut CREDENTIALW = std::ptr::null_mut();
        let still = unsafe {
            CredReadW(
                &windows::core::HSTRING::from(target.as_str()),
                CRED_TYPE_GENERIC,
                None,
                &mut cred,
            )
        };
        assert!(still.is_ok(), "remove must not delete another app's credential");
        unsafe { CredFree(cred as *const core::ffi::c_void) };
        gone(&target);
    }
}
