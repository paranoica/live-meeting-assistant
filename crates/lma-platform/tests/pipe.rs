#![cfg(windows)]

use std::os::windows::io::RawHandle;

use lma_platform::pipe::{OwnerOnly, client_is_mine, owned_by_me, user_sid};
use windows::Win32::Foundation::{
    CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, HLOCAL, LocalFree,
};
use windows::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
    SE_KERNEL_OBJECT,
};
use windows::Win32::Security::{
    DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_NONE, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Pipes::{CreateNamedPipeW, PIPE_TYPE_BYTE};
use windows::core::{HSTRING, PWSTR};

struct H(HANDLE);

impl Drop for H {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn pipe(name: &str, attrs: Option<*const SECURITY_ATTRIBUTES>) -> H {
    let h = unsafe {
        CreateNamedPipeW(
            &HSTRING::from(name),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_BYTE,
            1,
            512,
            512,
            0,
            attrs,
        )
    };
    assert!(!h.is_invalid(), "CreateNamedPipeW {name}");
    H(h)
}

fn dacl(h: &H) -> String {
    let mut sd = PSECURITY_DESCRIPTOR::default();
    let rc = unsafe {
        GetSecurityInfo(
            h.0,
            SE_KERNEL_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            None,
            None,
            Some(&mut sd),
        )
    };
    assert_eq!(rc.0, 0, "GetSecurityInfo");
    let mut text = PWSTR::null();
    unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            sd,
            SDDL_REVISION_1,
            DACL_SECURITY_INFORMATION,
            &mut text,
            None,
        )
    }
    .unwrap();
    let s = unsafe { text.to_string() }.unwrap();
    unsafe {
        LocalFree(Some(HLOCAL(text.0.cast())));
        LocalFree(Some(HLOCAL(sd.0)));
    }
    s
}

fn name(tag: &str) -> String {
    format!(r"\\.\pipe\lma-platform-test-{}-{tag}", std::process::id())
}

fn others(sddl: &str) -> Vec<&'static str> {
    [";WD)", ";AN)", ";BU)", ";AU)", ";IU)", ";NU)"]
        .into_iter()
        .filter(|t| sddl.contains(t))
        .collect()
}

#[test]
fn only_the_user_may_open_the_pipe() {
    let sid = user_sid().unwrap();
    assert!(sid.starts_with("S-1-5-"), "{sid}");
    let open = pipe(&name("default"), None);
    assert!(!others(&dacl(&open)).is_empty(), "the default DACL lets others in: {}", dacl(&open));
    let guard = OwnerOnly::new().unwrap();
    let closed = pipe(&name("owner"), Some(guard.attributes().cast_const().cast()));
    let sddl = dacl(&closed);
    assert!(sddl.starts_with("D:P"), "{sddl}");
    assert!(sddl.contains(&sid), "{sddl}");
    assert_eq!(others(&sddl), Vec::<&str>::new(), "{sddl}");
}

#[test]
fn both_ends_see_a_process_of_the_same_user() {
    let n = name("peer");
    let guard = OwnerOnly::new().unwrap();
    let server = pipe(&n, Some(guard.attributes().cast_const().cast()));
    let client = H(unsafe {
        CreateFileW(
            &HSTRING::from(n.as_str()),
            (GENERIC_READ | GENERIC_WRITE).0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
    }
    .unwrap());
    assert!(client_is_mine(server.0.0 as RawHandle));
    assert!(owned_by_me(client.0.0 as RawHandle));
    assert!(owned_by_me(server.0.0 as RawHandle));
    assert!(!client_is_mine(std::ptr::null_mut()));
    assert!(!owned_by_me(std::ptr::null_mut()));
}

#[test]
fn a_pipe_owned_by_someone_else_is_not_mine() {
    let sddl = HSTRING::from("O:BAD:(A;;GA;;;WD)");
    let mut sd = PSECURITY_DESCRIPTOR::default();
    unsafe {
        windows::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW(
            &sddl,
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
    }
    .unwrap();
    let attrs = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0,
        bInheritHandle: false.into(),
    };
    let n = name("admins");
    let server = pipe(&n, Some(&attrs));
    assert!(!owned_by_me(server.0.0 as RawHandle), "a pipe owned by Administrators is not ours");
    let guard = OwnerOnly::new().unwrap();
    let mine = pipe(&name("mine"), Some(guard.attributes().cast_const().cast()));
    assert!(owned_by_me(mine.0.0 as RawHandle), "a pipe this process made owner-only is ours");
    unsafe { LocalFree(Some(HLOCAL(sd.0))) };
}
