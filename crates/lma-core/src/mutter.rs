use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

pub const MARKER: &[u8] = b"io.github.sidepanel";

pub const NOTE_UNPATCHED: &str = "Оверлей виден при демонстрации экрана: GNOME работает без пропатченного Mutter, поставьте его или пользуйтесь страницей на телефоне";

pub const NOTE_UNKNOWN: &str = "Оверлей может быть виден при демонстрации экрана: не удалось проверить патч Mutter. Если GNOME только что обновился, выйдите из сеанса и войдите снова";

pub fn note(patched: Option<bool>) -> Option<&'static str> {
    match patched {
        Some(true) => None,
        Some(false) => Some(NOTE_UNPATCHED),
        None => Some(NOTE_UNKNOWN),
    }
}

pub fn patched() -> Option<bool> {
    let uid = std::fs::metadata("/proc/self").ok()?.uid();
    patched_in(Path::new("/proc"), uid)
}

pub fn patched_in(proc_root: &Path, uid: u32) -> Option<bool> {
    let mut seen = std::fs::read_dir(proc_root)
        .ok()?
        .flatten()
        .filter(|e| {
            e.file_name().to_str().is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
                && e.metadata().is_ok_and(|m| m.uid() == uid)
                && std::fs::read_to_string(e.path().join("comm"))
                    .is_ok_and(|c| c.trim_end() == "gnome-shell")
                && !test_shell(&std::fs::read(e.path().join("cmdline")).unwrap_or_default())
        })
        .filter_map(|e| judge(&e.path()));
    let first = seen.next()?;
    seen.all(|v| v == first).then_some(first)
}

fn test_shell(cmdline: &[u8]) -> bool {
    cmdline.split(|&b| b == 0).any(|a| matches!(a, b"--headless" | b"--nested" | b"--devkit"))
}

fn judge(pid_dir: &Path) -> Option<bool> {
    let maps = std::fs::read_to_string(pid_dir.join("maps")).ok()?;
    let lib = libmutter(&maps)?;
    let inside = pid_dir.join("root").join(lib.strip_prefix("/").ok()?);
    let bytes = std::fs::read(inside).ok()?;
    Some(contains(&bytes, MARKER))
}

pub fn libmutter(maps: &str) -> Option<PathBuf> {
    maps.lines().find_map(|line| {
        let path = line.split_whitespace().skip(5).collect::<Vec<_>>().join(" ");
        let name = Path::new(&path).file_name()?.to_str()?;
        let rest = name.strip_prefix("libmutter-")?;
        if !rest.starts_with(|c: char| c.is_ascii_digit()) || !rest.contains(".so") {
            return None;
        }
        if path.ends_with(" (deleted)") {
            return Some(None);
        }
        Some(Some(PathBuf::from(path)))
    })?
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIB: &str = "/usr/lib/x86_64-linux-gnu/libmutter-18.so.0.0.0";

    fn line(path: &str) -> String {
        format!("7f1c2a000000-7f1c2a100000 r--p 00000000 103:02 1234567                   {path}")
    }

    struct Proc(PathBuf);

    impl Proc {
        fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("lma-mutter-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            Self(root)
        }
        fn shell(&self, pid: u32, args: &[&str], lib: Option<&[u8]>) {
            self.process(pid, "gnome-shell", args, lib);
        }
        fn process(&self, pid: u32, comm: &str, args: &[&str], lib: Option<&[u8]>) {
            let dir = self.0.join(pid.to_string());
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("comm"), format!("{comm}\n")).unwrap();
            let cmdline: Vec<u8> =
                args.iter().flat_map(|a| a.bytes().chain(std::iter::once(0))).collect();
            std::fs::write(dir.join("cmdline"), cmdline).unwrap();
            if let Some(body) = lib {
                std::fs::write(dir.join("maps"), line(LIB)).unwrap();
                let at = dir.join("root").join(LIB.trim_start_matches('/'));
                std::fs::create_dir_all(at.parent().unwrap()).unwrap();
                std::fs::write(at, body).unwrap();
            }
        }
        fn me(&self) -> u32 {
            std::fs::metadata(&self.0).unwrap().uid()
        }
        fn judge(&self) -> Option<bool> {
            patched_in(&self.0, self.me())
        }
    }

    impl Drop for Proc {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const PATCHED: &[u8] = b"\x7fELF ... io.github.sidepanel ... more";
    const STOCK: &[u8] = b"\x7fELF stock mutter code";

    #[test]
    fn only_a_patched_mutter_leaves_no_warning() {
        assert_eq!(note(Some(true)), None);
        assert_eq!(note(Some(false)), Some(NOTE_UNPATCHED));
        assert_eq!(note(None), Some(NOTE_UNKNOWN));
    }

    #[test]
    fn the_core_library_is_picked_not_clutter_cogl_or_mtk() {
        let maps = [
            line("/usr/lib/mutter-18/libmutter-clutter-18.so.0.0.0"),
            line("/usr/lib/mutter-18/libmutter-cogl-18.so.0.0.0"),
            line("/usr/lib/mutter-18/libmutter-mtk-18.so.0.0.0"),
            line(LIB),
        ]
        .join("\n");
        assert_eq!(libmutter(&maps), Some(PathBuf::from(LIB)));
        assert_eq!(
            libmutter(&line("/opt/my mutter/usr/lib/libmutter-51.so.0")),
            Some(PathBuf::from("/opt/my mutter/usr/lib/libmutter-51.so.0"))
        );
        assert_eq!(libmutter(&line("/usr/lib/libmutter-clutter-18.so.0")), None);
        assert_eq!(libmutter(""), None);
    }

    #[test]
    fn a_library_replaced_on_disk_is_not_judged() {
        assert_eq!(libmutter(&line("/usr/lib/libmutter-18.so.0.0.0 (deleted)")), None);
    }

    #[test]
    fn the_library_the_shell_loaded_decides() {
        let p = Proc::new("stock");
        p.shell(4100, &["/usr/bin/gnome-shell"], Some(STOCK));
        assert_eq!(p.judge(), Some(false));
        let q = Proc::new("patched");
        q.shell(4200, &["/usr/bin/gnome-shell"], Some(PATCHED));
        assert_eq!(q.judge(), Some(true));
    }

    #[test]
    fn the_library_is_read_from_the_shells_own_root() {
        let p = Proc::new("root");
        p.shell(4250, &["gnome-shell"], Some(PATCHED));
        assert_eq!(p.judge(), Some(true), "the path in maps is opened under /proc/<pid>/root");
    }

    #[test]
    fn no_shell_of_ours_means_unknown() {
        let p = Proc::new("none");
        p.process(4300, "gnome-shell-cal", &["gnome-shell-calendar-server"], Some(PATCHED));
        assert_eq!(p.judge(), None);
        let q = Proc::new("other-user");
        q.shell(4400, &["gnome-shell"], Some(STOCK));
        assert_eq!(
            patched_in(&q.0, q.me() + 1),
            None,
            "another user's shell says nothing about ours"
        );
    }

    #[test]
    fn test_shells_are_not_the_session() {
        let p = Proc::new("headless");
        p.shell(4500, &["gnome-shell", "--headless"], Some(STOCK));
        p.shell(4510, &["gnome-shell", "--nested"], Some(STOCK));
        p.shell(4520, &["gnome-shell", "--devkit"], Some(STOCK));
        p.shell(4600, &["/usr/bin/gnome-shell"], Some(PATCHED));
        assert_eq!(p.judge(), Some(true));
    }

    #[test]
    fn session_shells_that_disagree_give_no_answer() {
        let p = Proc::new("disagree");
        p.shell(4700, &["gnome-shell"], Some(STOCK));
        p.shell(4800, &["gnome-shell"], Some(PATCHED));
        assert_eq!(p.judge(), None);
        let q = Proc::new("agree");
        q.shell(4700, &["gnome-shell"], Some(PATCHED));
        q.shell(4800, &["gnome-shell"], Some(PATCHED));
        assert_eq!(q.judge(), Some(true));
    }

    #[test]
    fn a_shell_whose_maps_cannot_be_read_does_not_hide_the_others() {
        let p = Proc::new("unreadable");
        p.shell(4900, &["gnome-shell"], None);
        p.shell(5000, &["gnome-shell"], Some(STOCK));
        assert_eq!(p.judge(), Some(false));
    }

    #[test]
    fn the_marker_is_the_one_the_patches_compile_in() {
        let patch = include_str!(
            "../../../apps/mutter-patch/0003-screencast-hide-windows-by-app-id-marker.patch"
        );
        let literal = format!("\"{}\"", std::str::from_utf8(MARKER).unwrap());
        assert!(patch.contains(&format!("strstr (wm_class, {literal})")));
        assert!(patch.contains(&format!("strstr (window->res_class, {literal})")));
    }

    #[test]
    fn a_marker_split_across_the_end_is_not_found() {
        assert!(contains(b"xxio.github.sidepanel", MARKER));
        assert!(!contains(b"io.github.sidepane", MARKER));
        assert!(!contains(b"", MARKER));
    }
}
