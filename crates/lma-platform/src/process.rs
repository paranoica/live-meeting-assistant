use std::process::{Child, Command};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnParentDeath {
    Kill,
    Term,
}

fn die_with_parent(cmd: &mut Command, how: OnParentDeath) {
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

pub fn no_window(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(windows::Win32::System::Threading::CREATE_NO_WINDOW.0);
    }
    cmd
}

#[cfg(windows)]
static BORROWED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn shared_stderr() -> std::process::Stdio {
    #[cfg(windows)]
    if BORROWED.load(std::sync::atomic::Ordering::SeqCst) {
        return std::process::Stdio::null();
    }
    std::process::Stdio::inherit()
}

#[cfg(windows)]
pub struct ParentConsole(bool);

#[cfg(windows)]
pub fn borrow_parent_console() -> ParentConsole {
    use windows::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
    };
    let set =
        |which| unsafe { GetStdHandle(which) }.is_ok_and(|h| !h.is_invalid() && !h.0.is_null());
    if set(STD_OUTPUT_HANDLE) || set(STD_ERROR_HANDLE) {
        return ParentConsole(false);
    }
    if unsafe { AttachConsole(ATTACH_PARENT_PROCESS) }.is_err() {
        return ParentConsole(false);
    }
    BORROWED.store(true, std::sync::atomic::Ordering::SeqCst);
    if !set(STD_ERROR_HANDLE) {
        point_std_at_console();
    }
    ParentConsole(true)
}

#[cfg(windows)]
fn point_std_at_console() {
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_GENERIC_WRITE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows::Win32::System::Console::{STD_ERROR_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle};
    use windows::core::w;
    let Ok(out) = (unsafe {
        CreateFileW(
            w!("CONOUT$"),
            FILE_GENERIC_WRITE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    }) else {
        return;
    };
    unsafe {
        let _ = SetStdHandle(STD_OUTPUT_HANDLE, out);
        let _ = SetStdHandle(STD_ERROR_HANDLE, out);
    }
}

#[cfg(windows)]
impl ParentConsole {
    pub fn release(self) {
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::Console::{
            FreeConsole, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
        };
        if !self.0 {
            return;
        }
        unsafe {
            for which in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
                let _ = SetStdHandle(which, HANDLE::default());
            }
            let _ = FreeConsole();
        }
        BORROWED.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

pub fn spawn_tied(cmd: &mut Command, how: OnParentDeath) -> std::io::Result<Child> {
    die_with_parent(cmd, how);
    no_window(cmd);
    let mut child = cmd.spawn()?;
    if let Err(e) = adopt(&child) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(e);
    }
    Ok(child)
}

#[cfg(windows)]
fn job() -> std::io::Result<windows::Win32::Foundation::HANDLE> {
    use std::sync::OnceLock;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::{
        CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };

    static JOB: OnceLock<Result<usize, String>> = OnceLock::new();
    let made = JOB.get_or_init(|| unsafe {
        let job = CreateJobObjectW(None, None).map_err(|e| format!("CreateJobObject: {e}"))?;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&raw const info).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
        .map_err(|e| format!("SetInformationJobObject: {e}"))?;
        Ok(job.0 as usize)
    });
    match made {
        Ok(h) => Ok(HANDLE(*h as *mut core::ffi::c_void)),
        Err(e) => Err(std::io::Error::other(e.clone())),
    }
}

#[cfg(windows)]
fn adopt(child: &Child) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::AssignProcessToJobObject;

    let job = job()?;
    unsafe { AssignProcessToJobObject(job, HANDLE(child.as_raw_handle())) }
        .map_err(|e| std::io::Error::other(format!("AssignProcessToJobObject: {e}")))
}

#[cfg(not(windows))]
fn adopt(_child: &Child) -> std::io::Result<()> {
    Ok(())
}
