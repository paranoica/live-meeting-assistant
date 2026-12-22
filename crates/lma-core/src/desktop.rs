pub const NOTE_NO_WAY: &str = "Оверлей виден при демонстрации экрана: на этом рабочем столе его нельзя скрыть, показывайте одно окно или пользуйтесь страницей на телефоне";
pub const NOTE_REFUSED: &str = "Оверлей может быть виден при демонстрации экрана: система не скрыла его окно, пользуйтесь страницей на телефоне";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Desktop {
    Gnome,
    Kde,
    Hyprland,
    Other,
}

impl Desktop {
    pub fn current() -> Self {
        Self::from_env(std::env::var("XDG_CURRENT_DESKTOP").ok().as_deref())
    }

    pub fn from_env(value: Option<&str>) -> Self {
        for part in value.unwrap_or_default().split(':') {
            match part.trim().to_ascii_lowercase().as_str() {
                "gnome" => return Self::Gnome,
                "kde" => return Self::Kde,
                "hyprland" => return Self::Hyprland,
                _ => {}
            }
        }
        Self::Other
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_desktop_is_read_from_any_part_of_the_list() {
        assert_eq!(Desktop::from_env(Some("GNOME")), Desktop::Gnome);
        assert_eq!(Desktop::from_env(Some("ubuntu:GNOME")), Desktop::Gnome);
        assert_eq!(Desktop::from_env(Some("KDE")), Desktop::Kde);
        assert_eq!(Desktop::from_env(Some("kde")), Desktop::Kde);
        assert_eq!(Desktop::from_env(Some("Hyprland")), Desktop::Hyprland);
        assert_eq!(Desktop::from_env(Some("X-Cinnamon")), Desktop::Other);
        assert_eq!(Desktop::from_env(Some("COSMIC")), Desktop::Other);
    }

    #[test]
    fn a_name_that_only_contains_a_desktop_is_not_that_desktop() {
        assert_eq!(Desktop::from_env(Some("KDEish")), Desktop::Other);
        assert_eq!(Desktop::from_env(Some("GNOME-Flashback")), Desktop::Other);
        assert_eq!(Desktop::from_env(Some("")), Desktop::Other);
        assert_eq!(Desktop::from_env(None), Desktop::Other);
    }
}
