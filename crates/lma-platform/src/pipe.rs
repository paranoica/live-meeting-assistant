use std::ffi::c_void;
use std::io;
use std::os::windows::io::RawHandle;

use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SDDL_REVISION_1, SE_KERNEL_OBJECT,
};
use windows::Win32::Security::{
    GetTokenInformation, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, RevertToSelf,
    SECURITY_ATTRIBUTES, TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER, TokenElevation, TokenUser,
};
use windows::Win32::System::Pipes::ImpersonateNamedPipeClient;
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, OpenProcessToken, OpenThreadToken,
};
use windows::core::{HSTRING, PWSTR};

fn os(e: windows::core::Error) -> io::Error {
    io::Error::from_raw_os_error(e.code().0 & 0xFFFF)
}

struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn sid_of(process: HANDLE) -> io::Result<String> {
    let mut token = HANDLE::default();
    unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) }.map_err(os)?;
    token_sid(&Owned(token))
}

fn token_sid(token: &Owned) -> io::Result<String> {
    let mut len = 0u32;
    let _ = unsafe { GetTokenInformation(token.0, TokenUser, None, 0, &mut len) };
    if len == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    unsafe {
        GetTokenInformation(token.0, TokenUser, Some(buf.as_mut_ptr().cast()), len, &mut len)
    }
    .map_err(os)?;
    let user = unsafe { &*buf.as_ptr().cast::<TOKEN_USER>() };
    sid_text(user.User.Sid)
}

fn sid_text(sid: PSID) -> io::Result<String> {
    let mut text = PWSTR::null();
    unsafe { ConvertSidToStringSidW(sid, &mut text) }.map_err(os)?;
    let out = unsafe { text.to_string() };
    unsafe { LocalFree(Some(HLOCAL(text.0.cast()))) };
    out.map_err(|_| io::Error::other("the SID is not valid UTF-16"))
}

fn elevated() -> io::Result<bool> {
    let mut token = HANDLE::default();
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }.map_err(os)?;
    let token = Owned(token);
    let mut info = TOKEN_ELEVATION::default();
    let mut len = 0u32;
    unsafe {
        GetTokenInformation(
            token.0,
            TokenElevation,
            Some((&raw mut info).cast()),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
    }
    .map_err(os)?;
    Ok(info.TokenIsElevated != 0)
}

fn owner_only_sddl(sid: &str, elevated: bool) -> String {
    let label = if elevated { "S:(ML;;NW;;;HI)" } else { "" };
    format!("O:{sid}D:P(A;;GA;;;{sid}){label}")
}

pub fn user_sid() -> io::Result<String> {
    sid_of(unsafe { GetCurrentProcess() })
}

fn client_sid(pipe: RawHandle) -> io::Result<String> {
    unsafe { ImpersonateNamedPipeClient(HANDLE(pipe)) }.map_err(os)?;
    let mut token = HANDLE::default();
    let opened = unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, true, &mut token) };
    if unsafe { RevertToSelf() }.is_err() {
        std::process::abort();
    }
    opened.map_err(os)?;
    token_sid(&Owned(token))
}

pub fn client_is_mine(pipe: RawHandle) -> bool {
    let Ok(me) = user_sid() else { return false };
    client_sid(pipe).is_ok_and(|sid| sid == me)
}

pub fn owned_by_me(handle: RawHandle) -> bool {
    let Ok(me) = user_sid() else { return false };
    let mut owner = PSID::default();
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    let rc = unsafe {
        GetSecurityInfo(
            HANDLE(handle),
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            None,
            None,
            Some(&mut descriptor),
        )
    };
    if rc.0 != 0 {
        return false;
    }
    let same = sid_text(owner).is_ok_and(|sid| sid == me);
    unsafe { LocalFree(Some(HLOCAL(descriptor.0))) };
    same
}

pub struct OwnerOnly {
    descriptor: PSECURITY_DESCRIPTOR,
    attrs: SECURITY_ATTRIBUTES,
}

unsafe impl Send for OwnerOnly {}
unsafe impl Sync for OwnerOnly {}

impl OwnerOnly {
    pub fn new() -> io::Result<Self> {
        let sddl = HSTRING::from(owner_only_sddl(&user_sid()?, elevated()?));
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                &sddl,
                SDDL_REVISION_1,
                &mut descriptor,
                None,
            )
        }
        .map_err(os)?;
        let attrs = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: false.into(),
        };
        Ok(Self { descriptor, attrs })
    }

    pub fn attributes(&self) -> *mut c_void {
        (&raw const self.attrs).cast_mut().cast()
    }
}

impl Drop for OwnerOnly {
    fn drop(&mut self) {
        unsafe { LocalFree(Some(HLOCAL(self.descriptor.0))) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_elevated_owner_keeps_lower_integrity_writers_out() {
        assert_eq!(owner_only_sddl("S-1-5-21-1", false), "O:S-1-5-21-1D:P(A;;GA;;;S-1-5-21-1)");
        assert_eq!(
            owner_only_sddl("S-1-5-21-1", true),
            "O:S-1-5-21-1D:P(A;;GA;;;S-1-5-21-1)S:(ML;;NW;;;HI)"
        );
    }
}
