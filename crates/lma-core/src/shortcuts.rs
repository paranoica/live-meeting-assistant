use crate::control::Command;

pub const APP_ID: &str = "io.github.sidepanel.App";

#[derive(Clone)]
pub struct Shortcut {
    pub id: &'static str,
    pub description: &'static str,
    pub trigger: String,
    pub command: Command,
}

#[derive(Clone, Default)]
pub struct Wish {
    pub shortcuts: Vec<Shortcut>,
    pub suspended: bool,
}
