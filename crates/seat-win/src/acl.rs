use std::io::Write;
use std::os::windows::io::FromRawHandle;
use std::path::Path;

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{ERROR_SUCCESS, FALSE};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW,
    GetNamedSecurityInfoW, SetEntriesInAclW, SetNamedSecurityInfoW, ACCESS_MODE, EXPLICIT_ACCESS_W,
    GRANT_ACCESS, NO_MULTIPLE_TRUSTEE, SDDL_REVISION_1, SET_ACCESS, SE_FILE_OBJECT, TRUSTEE_IS_SID,
    TRUSTEE_IS_USER, TRUSTEE_IS_WELL_KNOWN_GROUP, TRUSTEE_TYPE, TRUSTEE_W,
};
use windows::Win32::Security::{
    CreateWellKnownSid, WinBuiltinAdministratorsSid, WinBuiltinUsersSid, WinLocalSystemSid,
    WinNetworkServiceSid, ACE_FLAGS, ACL, CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION,
    OBJECT_INHERIT_ACE, OBJECT_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, WELL_KNOWN_SID_TYPE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, CREATE_NEW, DELETE, FILE_ALL_ACCESS, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_EXECUTE,
    FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_MODE,
};

use crate::handle::{LocalAllocGuard, OwnedHandle, SecDescGuard, SidGuard};
use crate::{to_wide, to_wide_os, WinError};

const FILE_MODIFY_RIGHTS: u32 =
    FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0 | FILE_GENERIC_EXECUTE.0 | DELETE.0;
const FILE_RX_RIGHTS: u32 = FILE_GENERIC_READ.0 | FILE_GENERIC_EXECUTE.0;
const SECRET_FILE_SDDL: &str = "D:P(A;;FA;;;SY)(A;;FA;;;BA)";

#[repr(C)]
struct SidBuf([u64; 16]);

impl SidBuf {
    fn new(kind: WELL_KNOWN_SID_TYPE) -> Result<Self, WinError> {
        let mut buf = Self([0u64; 16]);
        let mut size = std::mem::size_of::<Self>() as u32;
        // SAFETY: `buf` is 128-byte aligned storage exceeding `SECURITY_MAX_SID_SIZE`.
        unsafe {
            CreateWellKnownSid(kind, None, PSID(buf.0.as_mut_ptr().cast()), &mut size)
                .map_err(|e| WinError::api("CreateWellKnownSid", e))?;
        }
        Ok(buf)
    }

    fn as_psid(&mut self) -> PSID {
        PSID(self.0.as_mut_ptr().cast())
    }
}

fn explicit_access(
    sid: PSID,
    rights: u32,
    mode: ACCESS_MODE,
    inheritance: ACE_FLAGS,
    trustee_type: TRUSTEE_TYPE,
) -> EXPLICIT_ACCESS_W {
    EXPLICIT_ACCESS_W {
        grfAccessPermissions: rights,
        grfAccessMode: mode,
        grfInheritance: inheritance,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: std::ptr::null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_SID,
            TrusteeType: trustee_type,
            ptstrName: PWSTR(sid.0.cast()),
        },
    }
}

fn set_dacl(
    path: &Path,
    entries: &[EXPLICIT_ACCESS_W],
    preserve_existing: bool,
    sec_info: OBJECT_SECURITY_INFORMATION,
) -> Result<(), WinError> {
    let path_w = to_wide_os(path.as_os_str());
    let mut sd = PSECURITY_DESCRIPTOR::default();
    let mut old_dacl: *mut ACL = std::ptr::null_mut();

    let _sd_guard = if preserve_existing {
        // SAFETY: `path_w` is NUL-terminated; `sd` receives a LocalAlloc-owned security
        // descriptor freed via `SecDescGuard`. `old_dacl` points inside `sd`.
        let err = unsafe {
            GetNamedSecurityInfoW(
                PCWSTR(path_w.as_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(&mut old_dacl),
                None,
                &mut sd,
            )
        };
        if err != ERROR_SUCCESS {
            return Err(WinError::from_code(
                format!("GetNamedSecurityInfoW({})", path.display()),
                err.0,
            ));
        }
        // SAFETY: `sd` was allocated by `GetNamedSecurityInfoW` via `LocalAlloc`.
        unsafe { SecDescGuard::from_raw(sd) }
    } else {
        None
    };

    let old = if old_dacl.is_null() {
        None
    } else {
        Some(old_dacl.cast_const())
    };
    let mut new_acl: *mut ACL = std::ptr::null_mut();
    // SAFETY: `entries` and optional `old` are valid for the duration of `SetEntriesInAclW`.
    let err = unsafe { SetEntriesInAclW(Some(entries), old, &mut new_acl) };
    if err != ERROR_SUCCESS {
        return Err(WinError::from_code(
            format!("SetEntriesInAclW({})", path.display()),
            err.0,
        ));
    }
    // SAFETY: `new_acl` was allocated by `SetEntriesInAclW` via `LocalAlloc`.
    let _acl_guard = unsafe { LocalAllocGuard::from_raw(new_acl.cast()) };

    // SAFETY: `path_w` is NUL-terminated and `new_acl` is a valid ACL owned by `_acl_guard`.
    let err = unsafe {
        SetNamedSecurityInfoW(
            PCWSTR(path_w.as_ptr()),
            SE_FILE_OBJECT,
            sec_info,
            None,
            None,
            Some(new_acl.cast_const()),
            None,
        )
    };
    if err != ERROR_SUCCESS {
        return Err(WinError::from_code(
            format!("SetNamedSecurityInfoW({})", path.display()),
            err.0,
        ));
    }
    Ok(())
}

/// Sets a protected DACL on `path` granting SYSTEM and Administrators FullControl and Users RX,
/// inherited by subfolders and files.
pub fn protect_dir_system_admins_users_rx(path: &Path) -> Result<(), WinError> {
    let mut system = SidBuf::new(WinLocalSystemSid)?;
    let mut admins = SidBuf::new(WinBuiltinAdministratorsSid)?;
    let mut users = SidBuf::new(WinBuiltinUsersSid)?;
    let inherit = CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE;

    let entries = [
        explicit_access(
            system.as_psid(),
            FILE_ALL_ACCESS.0,
            SET_ACCESS,
            inherit,
            TRUSTEE_IS_WELL_KNOWN_GROUP,
        ),
        explicit_access(
            admins.as_psid(),
            FILE_ALL_ACCESS.0,
            SET_ACCESS,
            inherit,
            TRUSTEE_IS_WELL_KNOWN_GROUP,
        ),
        explicit_access(
            users.as_psid(),
            FILE_RX_RIGHTS,
            SET_ACCESS,
            inherit,
            TRUSTEE_IS_WELL_KNOWN_GROUP,
        ),
    ];
    set_dacl(
        path,
        &entries,
        false,
        DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
    )
}

/// Grants `BUILTIN\Users` Modify access on `path` (inherited by subfolders and files).
pub fn allow_users_modify(path: &Path) -> Result<(), WinError> {
    let mut users = SidBuf::new(WinBuiltinUsersSid)?;
    let entries = [explicit_access(
        users.as_psid(),
        FILE_MODIFY_RIGHTS,
        GRANT_ACCESS,
        CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE,
        TRUSTEE_IS_WELL_KNOWN_GROUP,
    )];
    set_dacl(path, &entries, true, DACL_SECURITY_INFORMATION)
}

/// Grants `NT AUTHORITY\NETWORK SERVICE` Modify access on `path` (inherited by children).
pub fn allow_network_service_modify(path: &Path) -> Result<(), WinError> {
    let mut network = SidBuf::new(WinNetworkServiceSid)?;
    let entries = [explicit_access(
        network.as_psid(),
        FILE_MODIFY_RIGHTS,
        GRANT_ACCESS,
        CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE,
        TRUSTEE_IS_WELL_KNOWN_GROUP,
    )];
    set_dacl(path, &entries, true, DACL_SECURITY_INFORMATION)
}

/// Atomically creates `path` with a protected DACL granting FullControl only to SYSTEM and
/// Administrators, then writes `data`. Fails if `path` already exists.
pub fn write_secret_file(path: &Path, data: &[u8]) -> Result<(), WinError> {
    let path_w = to_wide_os(path.as_os_str());
    let sddl_w = to_wide(SECRET_FILE_SDDL);

    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: `sddl_w` is NUL-terminated; `sd` is freed via `SecDescGuard`.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl_w.as_ptr()),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
        .map_err(|e| WinError::api("ConvertStringSecurityDescriptorToSecurityDescriptorW", e))?;
    }
    // SAFETY: `sd` was allocated by `ConvertStringSecurityDescriptorToSecurityDescriptorW`.
    let _sd_guard = unsafe { SecDescGuard::from_raw(sd) }
        .ok_or_else(|| WinError::msg("Failed to allocate secret file security descriptor"))?;

    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0,
        bInheritHandle: FALSE,
    };

    // SAFETY: `path_w` is NUL-terminated and `sa.lpSecurityDescriptor` stays valid for the call.
    // `CREATE_NEW` ensures the protected DACL is attached before any handle can be opened on
    // `path`, and `FILE_SHARE_MODE(0)` denies concurrent access while writing.
    let raw = unsafe {
        CreateFileW(
            PCWSTR(path_w.as_ptr()),
            FILE_GENERIC_WRITE.0,
            FILE_SHARE_MODE(0),
            Some(&sa),
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    }
    .map_err(|e| WinError::api(format!("CreateFileW({})", path.display()), e))?;
    // SAFETY: `raw` is an owned file handle returned by `CreateFileW`.
    let owned = unsafe { OwnedHandle::from_raw(raw) }.ok_or_else(|| {
        WinError::msg(format!(
            "CreateFileW({}) returned invalid handle",
            path.display()
        ))
    })?;

    // SAFETY: `owned` is a valid exclusive file handle; transfer ownership to `std::fs::File`.
    let mut file = unsafe { std::fs::File::from_raw_handle(owned.into_raw().0) };
    if let Err(err) = file.write_all(data) {
        drop(file);
        let _ = std::fs::remove_file(path);
        return Err(WinError::Io(err));
    }
    Ok(())
}

/// Sets a protected DACL on `path` granting FullControl only to SYSTEM and Administrators.
pub fn protect_secret_file(path: &Path) -> Result<(), WinError> {
    let mut system = SidBuf::new(WinLocalSystemSid)?;
    let mut admins = SidBuf::new(WinBuiltinAdministratorsSid)?;

    let entries = [
        explicit_access(
            system.as_psid(),
            FILE_ALL_ACCESS.0,
            SET_ACCESS,
            ACE_FLAGS(0),
            TRUSTEE_IS_WELL_KNOWN_GROUP,
        ),
        explicit_access(
            admins.as_psid(),
            FILE_ALL_ACCESS.0,
            SET_ACCESS,
            ACE_FLAGS(0),
            TRUSTEE_IS_WELL_KNOWN_GROUP,
        ),
    ];
    set_dacl(
        path,
        &entries,
        false,
        DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
    )
}

/// Grants Modify access to `sid_str` on `path` while keeping existing ACEs.
pub fn allow_sid_modify(path: &Path, sid_str: &str) -> Result<(), WinError> {
    let sid_w = to_wide(sid_str);
    let mut raw_sid = PSID::default();
    // SAFETY: `sid_w` is NUL-terminated; `raw_sid` is freed via `SidGuard`.
    unsafe {
        ConvertStringSidToSidW(PCWSTR(sid_w.as_ptr()), &mut raw_sid)
            .map_err(|e| WinError::api(format!("ConvertStringSidToSidW({sid_str})"), e))?;
    }
    // SAFETY: `raw_sid` was allocated by `ConvertStringSidToSidW`.
    let sid_guard = unsafe { SidGuard::from_raw(raw_sid) }
        .ok_or_else(|| WinError::msg(format!("ConvertStringSidToSidW({sid_str}) returned null")))?;

    let entries = [explicit_access(
        sid_guard.as_raw(),
        FILE_MODIFY_RIGHTS,
        GRANT_ACCESS,
        ACE_FLAGS(0),
        TRUSTEE_IS_USER,
    )];
    set_dacl(path, &entries, true, DACL_SECURITY_INFORMATION)
}
