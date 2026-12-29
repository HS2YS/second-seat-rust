#[cfg(windows)]
mod win_account {
    use std::ffi::c_void;
    use std::mem::size_of;

    use seat_win::handle::OwnedHandle;
    use seat_win::session::{current_session_id, session_username, sid_to_string};
    use seat_win::{from_wide_ptr, to_wide, WinError};
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::{ERROR_MEMBER_IN_ALIAS, ERROR_MORE_DATA, HANDLE};
    use windows::Win32::NetworkManagement::NetManagement::{
        NERR_Success, NetApiBufferFree, NetLocalGroupAddMembers, NetUserAdd, NetUserEnum,
        FILTER_NORMAL_ACCOUNT, LOCALGROUP_MEMBERS_INFO_0, MAX_PREFERRED_LENGTH, UF_ACCOUNTDISABLE,
        UF_DONT_EXPIRE_PASSWD, UF_SCRIPT, USER_ACCOUNT_FLAGS, USER_INFO_1, USER_PRIV,
        USER_PRIV_USER,
    };
    use windows::Win32::Security::{
        CreateWellKnownSid, LogonUserW, LookupAccountNameW, LookupAccountSidW,
        WinBuiltinUsersSid, LOGON32_LOGON_INTERACTIVE, LOGON32_PROVIDER_DEFAULT, PSID,
        SID_NAME_USE,
    };
    use windows::Win32::System::SystemInformation::{ComputerNameNetBIOS, GetComputerNameExW};

    trait IntoField<T> {
        fn into_field(self) -> T;
    }

    impl<T> IntoField<T> for T {
        fn into_field(self) -> T {
            self
        }
    }

    impl IntoField<u32> for USER_PRIV {
        fn into_field(self) -> u32 {
            self.0
        }
    }

    impl IntoField<u32> for USER_ACCOUNT_FLAGS {
        fn into_field(self) -> u32 {
            self.0
        }
    }

    trait AccountFlagBits {
        fn is_disabled(self) -> bool;
    }

    impl AccountFlagBits for u32 {
        fn is_disabled(self) -> bool {
            (self & UF_ACCOUNTDISABLE.0) != 0
        }
    }

    impl AccountFlagBits for USER_ACCOUNT_FLAGS {
        fn is_disabled(self) -> bool {
            (self.0 & UF_ACCOUNTDISABLE.0) != 0
        }
    }

    struct NetApiBufGuard(*mut u8);

    impl Drop for NetApiBufGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was allocated by `NetUserEnum` and must be freed with
                // `NetApiBufferFree`.
                unsafe {
                    let _ = NetApiBufferFree(Some(self.0.cast::<c_void>()));
                }
            }
        }
    }

    fn computer_name() -> String {
        let mut buf = [0u16; 256];
        let mut len = buf.len() as u32;
        // SAFETY: `buf` has capacity `len` wide characters.
        if unsafe { GetComputerNameExW(ComputerNameNetBIOS, PWSTR(buf.as_mut_ptr()), &mut len) }
            .is_ok()
        {
            seat_win::from_wide(&buf[..len as usize])
        } else {
            String::new()
        }
    }

    fn lookup_sid_bytes(account: &str) -> Result<Vec<u64>, String> {
        let account_w = to_wide(account);
        let mut sid_size = 0u32;
        let mut dom_size = 0u32;
        let mut sid_use = SID_NAME_USE::default();
        // SAFETY: queries required buffer sizes for `LookupAccountNameW`.
        let _ = unsafe {
            LookupAccountNameW(
                PCWSTR::null(),
                PCWSTR(account_w.as_ptr()),
                PSID::default(),
                &mut sid_size,
                PWSTR::null(),
                &mut dom_size,
                &mut sid_use,
            )
        };
        if sid_size == 0 {
            return Err(WinError::last(format!("LookupAccountNameW({account})")).to_string());
        }
        let words = (sid_size as usize).div_ceil(size_of::<u64>());
        let mut sid_buf = vec![0u64; words];
        let mut dom_buf = vec![0u16; dom_size.max(1) as usize];
        let psid = PSID(sid_buf.as_mut_ptr().cast());
        // SAFETY: `sid_buf` and `dom_buf` are sized to at least `sid_size` and `dom_size`.
        unsafe {
            LookupAccountNameW(
                PCWSTR::null(),
                PCWSTR(account_w.as_ptr()),
                psid,
                &mut sid_size,
                PWSTR(dom_buf.as_mut_ptr()),
                &mut dom_size,
                &mut sid_use,
            )
        }
        .map_err(|e| WinError::api(format!("LookupAccountNameW({account})"), e).to_string())?;
        Ok(sid_buf)
    }

    fn lookup_sid_string(account: &str) -> Result<String, String> {
        let mut sid_buf = lookup_sid_bytes(account)?;
        let psid = PSID(sid_buf.as_mut_ptr().cast());
        // SAFETY: `psid` was populated by `LookupAccountNameW`.
        unsafe { sid_to_string(psid) }.map_err(|e| e.to_string())
    }

    pub fn at_the_screen() -> Result<String, String> {
        let (user, domain) =
            session_username(current_session_id()).map_err(|e| e.to_string())?;
        if user.is_empty() {
            return Err(
                "Run the setup from the desktop of the person who owns the first seat."
                    .to_string(),
            );
        }
        let full = if domain.is_empty() {
            user
        } else {
            format!("{domain}\\{user}")
        };
        lookup_sid_string(&full)
    }

    pub fn local_accounts() -> Result<Vec<(String, String)>, String> {
        let comp = computer_name();
        let mut out = Vec::new();
        let mut resume = 0u32;

        loop {
            let mut buf: *mut u8 = std::ptr::null_mut();
            let mut read = 0u32;
            let mut total = 0u32;
            // SAFETY: enumerates normal local user accounts at level 1 (`USER_INFO_1`).
            let status = unsafe {
                NetUserEnum(
                    PCWSTR::null(),
                    1,
                    FILTER_NORMAL_ACCOUNT,
                    &mut buf,
                    MAX_PREFERRED_LENGTH,
                    &mut read,
                    &mut total,
                    Some(&mut resume),
                )
            };
            let _guard = NetApiBufGuard(buf);
            if status != NERR_Success && status != ERROR_MORE_DATA.0 {
                return Err(WinError::from_code("NetUserEnum", status).to_string());
            }
            if !buf.is_null() && read > 0 {
                // SAFETY: `NetUserEnum(level = 1)` returned `read` contiguous
                // `USER_INFO_1` structs.
                let slice =
                    unsafe { std::slice::from_raw_parts(buf.cast::<USER_INFO_1>(), read as usize) };
                for entry in slice {
                    if entry.usri1_flags.is_disabled() {
                        continue;
                    }
                    // SAFETY: `entry.usri1_name` is a NUL-terminated UTF-16 string in the buffer.
                    let name = unsafe { from_wide_ptr(PCWSTR(entry.usri1_name.0)) };
                    if name.is_empty() {
                        continue;
                    }
                    let qualified = if comp.is_empty() {
                        name.clone()
                    } else {
                        format!("{comp}\\{name}")
                    };
                    if let Ok(sid) = lookup_sid_string(&qualified) {
                        out.push((name, sid));
                    }
                }
            }
            if status != ERROR_MORE_DATA.0 {
                break;
            }
        }
        Ok(out)
    }

    pub fn others(owner_sid: &str) -> Vec<String> {
        local_accounts()
            .unwrap_or_default()
            .into_iter()
            .filter(|(_, sid)| sid != owner_sid)
            .map(|(name, _)| name)
            .collect()
    }

    fn add_to_builtin_users(username: &str) -> Result<(), String> {
        let mut group_sid_buf = [0u64; 16];
        let mut group_sid_size = size_of::<[u64; 16]>() as u32;
        let group_psid = PSID(group_sid_buf.as_mut_ptr().cast());
        // SAFETY: `group_sid_buf` exceeds `SECURITY_MAX_SID_SIZE`.
        unsafe {
            CreateWellKnownSid(WinBuiltinUsersSid, None, group_psid, &mut group_sid_size)
        }
        .map_err(|e| WinError::api("CreateWellKnownSid(Users)", e).to_string())?;

        let mut cch_name = 0u32;
        let mut cch_domain = 0u32;
        let mut sid_use = SID_NAME_USE::default();
        // SAFETY: queries buffer sizes for localized `Users` group name.
        let _ = unsafe {
            LookupAccountSidW(
                PCWSTR::null(),
                group_psid,
                PWSTR::null(),
                &mut cch_name,
                PWSTR::null(),
                &mut cch_domain,
                &mut sid_use,
            )
        };
        if cch_name == 0 {
            return Err(WinError::last("LookupAccountSidW(Users) size").to_string());
        }

        let mut group_name_w = vec![0u16; cch_name as usize];
        let mut dom_w = vec![0u16; cch_domain.max(1) as usize];
        // SAFETY: buffers match sizes returned by `LookupAccountSidW`.
        unsafe {
            LookupAccountSidW(
                PCWSTR::null(),
                group_psid,
                PWSTR(group_name_w.as_mut_ptr()),
                &mut cch_name,
                PWSTR(dom_w.as_mut_ptr()),
                &mut cch_domain,
                &mut sid_use,
            )
        }
        .map_err(|e| WinError::api("LookupAccountSidW(Users)", e).to_string())?;

        let comp = computer_name();
        let qualified = if comp.is_empty() {
            username.to_string()
        } else {
            format!("{comp}\\{username}")
        };
        let mut user_sid_buf = lookup_sid_bytes(&qualified)?;
        let member = LOCALGROUP_MEMBERS_INFO_0 {
            lgrmi0_sid: PSID(user_sid_buf.as_mut_ptr().cast()),
        };
        // SAFETY: `group_name_w` is NUL-terminated and `member.lgrmi0_sid` points into
        // `user_sid_buf`.
        let status = unsafe {
            NetLocalGroupAddMembers(
                PCWSTR::null(),
                PCWSTR(group_name_w.as_ptr()),
                0,
                (&raw const member).cast(),
                1,
            )
        };
        if status == NERR_Success || status == ERROR_MEMBER_IN_ALIAS.0 {
            Ok(())
        } else {
            Err(WinError::from_code("NetLocalGroupAddMembers(Users)", status).to_string())
        }
    }

    fn create(name: &str, password: &str) -> Result<(), String> {
        let mut name_w = to_wide(name);
        let mut pass_w = to_wide(password);
        let info = USER_INFO_1 {
            usri1_name: PWSTR(name_w.as_mut_ptr()),
            usri1_password: PWSTR(pass_w.as_mut_ptr()),
            usri1_priv: IntoField::into_field(USER_PRIV_USER),
            usri1_flags: IntoField::into_field(UF_SCRIPT | UF_DONT_EXPIRE_PASSWD),
            ..Default::default()
        };
        let mut parm_err = 0u32;
        // SAFETY: `name_w` and `pass_w` remain alive for the duration of `NetUserAdd`.
        let status = unsafe {
            NetUserAdd(
                PCWSTR::null(),
                1,
                (&raw const info).cast(),
                Some(&mut parm_err),
            )
        };
        if status != NERR_Success {
            return Err(WinError::from_code("NetUserAdd", status).to_string());
        }
        add_to_builtin_users(name)
    }

    pub fn ready(name: &str, password: &str, owner_sid: &str) -> Result<(), String> {
        let known = local_accounts()?
            .into_iter()
            .find(|(u, _)| u.eq_ignore_ascii_case(name));
        if let Some((_, sid)) = &known {
            if sid == owner_sid {
                return Err(
                    "The second seat needs an account of its own, not the one you are using now."
                        .to_string(),
                );
            }
        }
        if known.is_none() {
            create(name, password)?;
        }

        let name_w = to_wide(name);
        let dot_w = to_wide(".");
        let pass_w = to_wide(password);
        let mut token = HANDLE::default();
        // SAFETY: validates credentials via `LogonUserW`; `token` is closed via `OwnedHandle`.
        unsafe {
            LogonUserW(
                PCWSTR(name_w.as_ptr()),
                PCWSTR(dot_w.as_ptr()),
                PCWSTR(pass_w.as_ptr()),
                LOGON32_LOGON_INTERACTIVE,
                LOGON32_PROVIDER_DEFAULT,
                &mut token,
            )
        }
        .map_err(|e| format!("Windows did not accept this account: {e}."))?;
        let _guard = unsafe { OwnedHandle::from_raw(token) };
        Ok(())
    }
}

#[cfg(windows)]
pub use win_account::{at_the_screen, others, ready};
