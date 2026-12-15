use std::ffi::OsString;
use std::path::PathBuf;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Paths {
    home: Option<PathBuf>,
    config: Option<PathBuf>,
    data: Option<PathBuf>,
    state: Option<PathBuf>,
    runtime: Option<PathBuf>,
}

fn absolute(value: Option<OsString>) -> Option<PathBuf> {
    value.map(PathBuf::from).filter(|p| p.is_absolute())
}

impl Paths {
    pub fn current() -> Self {
        Self::from_lookup(|k| std::env::var_os(k))
    }

    pub fn from_lookup(get: impl Fn(&str) -> Option<OsString>) -> Self {
        Self {
            home: get("HOME").map(PathBuf::from),
            config: absolute(get("XDG_CONFIG_HOME")),
            data: absolute(get("XDG_DATA_HOME")),
            state: absolute(get("XDG_STATE_HOME")),
            runtime: absolute(get("XDG_RUNTIME_DIR")),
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
        [self.config_home(), self.data_home(), self.state_home()].into_iter().flatten().collect()
    }
}
