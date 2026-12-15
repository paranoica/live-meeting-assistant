use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnParentDeath {
    Kill,
    Term,
}

pub fn die_with_parent(cmd: &mut Command, how: OnParentDeath) {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;

        let signal = match how {
            OnParentDeath::Kill => libc::SIGKILL,
            OnParentDeath::Term => libc::SIGTERM,
        };
        let parent = unsafe { libc::getpid() };
        unsafe {
            cmd.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, signal) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::getppid() != parent {
                    return Err(std::io::Error::from_raw_os_error(libc::ESRCH));
                }
                Ok(())
            });
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (cmd, how);
}
