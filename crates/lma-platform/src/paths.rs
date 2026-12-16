use std::ffi::OsString;
use std::path::PathBuf;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Paths {
    home: Option<PathBuf>,
    config: Option<PathBuf>,
    data: Option<PathBuf>,
    state: Option<PathBuf>,
    runtime: Option<PathBuf>,
    renamed_from_lma: bool,
}

fn absolute(value: Option<OsString>) -> Option<PathBuf> {
    value.map(PathBuf::from).filter(|p| p.is_absolute())
}

fn windows_absolute(value: Option<OsString>) -> Option<PathBuf> {
    let v = value?;
    let s = v.to_str()?;
    let b = s.as_bytes();
    let drive = b.len() >= 3
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && (b[2] == b'\\' || b[2] == b'/');
    let unc = s.starts_with("\\\\") || s.starts_with("//");
    (drive || unc).then(|| PathBuf::from(s))
}

impl Paths {
    pub fn current() -> Self {
        #[cfg(windows)]
        return Self::from_windows_lookup(|k| std::env::var_os(k));
        #[cfg(target_os = "macos")]
        return Self::from_macos_lookup(|k| std::env::var_os(k));
        #[cfg(not(any(windows, target_os = "macos")))]
        Self::from_lookup(|k| std::env::var_os(k))
    }

    pub fn from_windows_lookup(get: impl Fn(&str) -> Option<OsString>) -> Self {
        let home = windows_absolute(get("USERPROFILE"));
        let roaming = windows_absolute(get("APPDATA"))
            .or_else(|| home.as_ref().map(|h| h.join("AppData").join("Roaming")));
        let local = windows_absolute(get("LOCALAPPDATA"))
            .or_else(|| home.as_ref().map(|h| h.join("AppData").join("Local")));
        Self {
            home: None,
            config: roaming,
            data: local.clone(),
            state: local,
            runtime: None,
            renamed_from_lma: false,
        }
    }

    pub fn from_macos_lookup(get: impl Fn(&str) -> Option<OsString>) -> Self {
        let home = absolute(get("HOME"));
        let support = home.as_ref().map(|h| h.join("Library").join("Application Support"));
        Self {
            home,
            config: support.clone(),
            data: support.clone(),
            state: support,
            runtime: absolute(get("TMPDIR")),
            renamed_from_lma: false,
        }
    }

    pub fn from_lookup(get: impl Fn(&str) -> Option<OsString>) -> Self {
        Self {
            home: get("HOME").map(PathBuf::from),
            config: absolute(get("XDG_CONFIG_HOME")),
            data: absolute(get("XDG_DATA_HOME")),
            state: absolute(get("XDG_STATE_HOME")),
            runtime: absolute(get("XDG_RUNTIME_DIR")),
            renamed_from_lma: true,
        }
    }

    fn under_home(&self, own: &Option<PathBuf>, fallback: &str) -> Option<PathBuf> {
        own.clone().or_else(|| self.home.as_ref().map(|h| h.join(fallback)))
    }

    pub fn config_home(&self) -> Option<PathBuf> {
        self.under_home(&self.config, ".config")
    }

    pub fn data_home(&self) -> Option<PathBuf> {
        self.under_home(&self.data, ".local/share")
    }

    pub fn state_home(&self) -> Option<PathBuf> {
        self.under_home(&self.state, ".local/state")
    }

    pub fn runtime_dir(&self) -> Option<PathBuf> {
        self.runtime.clone()
    }

    pub fn user_bin(&self) -> Option<PathBuf> {
        self.home.as_ref().map(|h| h.join(".local/bin"))
    }

    pub fn brand_bases(&self) -> Vec<PathBuf> {
        if !self.renamed_from_lma {
            return Vec::new();
        }
        [self.config_home(), self.data_home(), self.state_home()].into_iter().flatten().collect()
    }
}

#[cfg(windows)]
pub fn windows_dir() -> Option<PathBuf> {
    use windows::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
    let mut buf = [0u16; 512];
    let n = unsafe { GetSystemWindowsDirectoryW(Some(&mut buf)) } as usize;
    (n > 0 && n < buf.len()).then(|| PathBuf::from(String::from_utf16_lossy(&buf[..n])))
}

#[cfg(windows)]
pub fn system_dir() -> Option<PathBuf> {
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
    let mut buf = [0u16; 512];
    let n = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    (n > 0 && n < buf.len()).then(|| PathBuf::from(String::from_utf16_lossy(&buf[..n])))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn win(vars: &[(&str, &str)]) -> Paths {
        let map: HashMap<String, OsString> =
            vars.iter().map(|(k, v)| (k.to_string(), OsString::from(v))).collect();
        Paths::from_windows_lookup(|k| map.get(k).cloned())
    }

    #[test]
    fn paths_windows_layout() {
        let p = win(&[
            ("USERPROFILE", r"C:\Users\u"),
            ("APPDATA", r"C:\Users\u\AppData\Roaming"),
            ("LOCALAPPDATA", r"D:\Local"),
            ("HOME", "/home/u"),
            ("XDG_CONFIG_HOME", "/x/config"),
            ("XDG_RUNTIME_DIR", "/run/user/1000"),
        ]);
        assert_eq!(p.config_home(), Some(PathBuf::from(r"C:\Users\u\AppData\Roaming")));
        assert_eq!(p.data_home(), Some(PathBuf::from(r"D:\Local")));
        assert_eq!(p.state_home(), Some(PathBuf::from(r"D:\Local")));
        assert_eq!(p.runtime_dir(), None);
        assert_eq!(p.user_bin(), None);
        assert_eq!(p.brand_bases(), Vec::<PathBuf>::new());
    }

    #[test]
    fn paths_windows_falls_back_to_the_profile() {
        let p =
            win(&[("USERPROFILE", r"C:\Users\u"), ("APPDATA", "relative"), ("LOCALAPPDATA", "")]);
        let home = PathBuf::from(r"C:\Users\u");
        assert_eq!(p.config_home(), Some(home.join("AppData").join("Roaming")));
        assert_eq!(p.data_home(), Some(home.join("AppData").join("Local")));
        assert_eq!(win(&[("USERPROFILE", "u")]).config_home(), None);
        assert_eq!(win(&[]), Paths::default());
        assert_eq!(win(&[]).brand_bases(), Vec::<PathBuf>::new());
    }

    #[test]
    fn paths_windows_accepts_drive_and_unc_only() {
        for ok in [r"C:\a", "c:/a", r"\\srv\share", "//srv/share"] {
            assert_eq!(win(&[("APPDATA", ok)]).config_home(), Some(PathBuf::from(ok)), "{ok}");
        }
        for bad in ["", "C:", "C:a", r"\a", "/a", "a", "1:\\a"] {
            assert_eq!(win(&[("APPDATA", bad)]).config_home(), None, "{bad}");
        }
    }

    fn mac(vars: &[(&str, &str)]) -> Paths {
        let map: HashMap<String, OsString> =
            vars.iter().map(|(k, v)| (k.to_string(), OsString::from(v))).collect();
        Paths::from_macos_lookup(|k| map.get(k).cloned())
    }

    #[test]
    fn paths_macos_layout() {
        let p = mac(&[
            ("HOME", "/Users/u"),
            ("TMPDIR", "/var/folders/ab/xyz/T/"),
            ("XDG_CONFIG_HOME", "/x/config"),
            ("XDG_DATA_HOME", "/x/data"),
            ("XDG_RUNTIME_DIR", "/run/user/501"),
        ]);
        let support = PathBuf::from("/Users/u/Library/Application Support");
        assert_eq!(p.config_home(), Some(support.clone()));
        assert_eq!(p.data_home(), Some(support.clone()));
        assert_eq!(p.state_home(), Some(support));
        assert_eq!(p.runtime_dir(), Some(PathBuf::from("/var/folders/ab/xyz/T/")));
        assert_eq!(p.user_bin(), Some(PathBuf::from("/Users/u/.local/bin")));
        assert_eq!(p.brand_bases(), Vec::<PathBuf>::new());
    }

    #[test]
    fn paths_macos_needs_absolute_values() {
        let p = mac(&[("HOME", "Users/u"), ("TMPDIR", "tmp")]);
        assert_eq!(p.config_home(), None);
        assert_eq!(p.runtime_dir(), None);
        assert_eq!(p.user_bin(), None);
        assert_eq!(mac(&[]), Paths::default());
        let no_tmp = mac(&[("HOME", "/Users/u")]);
        assert_eq!(no_tmp.runtime_dir(), None);
        assert!(no_tmp.data_home().is_some());
    }

    #[cfg(windows)]
    #[test]
    fn current_paths_on_windows_are_appdata() {
        let p = Paths::current();
        assert_eq!(p.config_home(), std::env::var_os("APPDATA").map(PathBuf::from));
        assert_eq!(p.data_home(), std::env::var_os("LOCALAPPDATA").map(PathBuf::from));
        assert_eq!(p.runtime_dir(), None);
        assert!(p.config_home().unwrap().is_absolute());
    }
}
