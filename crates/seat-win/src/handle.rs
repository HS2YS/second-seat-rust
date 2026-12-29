use std::ffi::c_void;
use std::mem::ManuallyDrop;

use windows::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, HLOCAL, INVALID_HANDLE_VALUE};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, PSID};
use windows::Win32::System::Environment::DestroyEnvironmentBlock;
use windows::Win32::System::RemoteDesktop::WTSFreeMemory;

/// RAII wrapper for a Win32 kernel `HANDLE` closed via `CloseHandle`.
#[derive(Debug)]
pub struct OwnedHandle(HANDLE);

impl OwnedHandle {
    /// Wraps a raw `HANDLE`, returning `None` if null or `INVALID_HANDLE_VALUE`.
    ///
    /// # Safety
    /// `handle` must be an owned Win32 kernel handle or invalid/null.
    pub unsafe fn from_raw(handle: HANDLE) -> Option<Self> {
        if handle.is_invalid() || handle == INVALID_HANDLE_VALUE || handle.0.is_null() {
            None
        } else {
            Some(Self(handle))
        }
    }

    pub fn as_raw(&self) -> HANDLE {
        self.0
    }

    pub fn into_raw(self) -> HANDLE {
        let me = ManuallyDrop::new(self);
        me.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() && self.0 != INVALID_HANDLE_VALUE && !self.0.0.is_null() {
            // SAFETY: `self.0` is a valid owned handle.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

// SAFETY: Win32 kernel handles are thread-safe to move and share across threads.
unsafe impl Send for OwnedHandle {}
// SAFETY: Win32 kernel handles are thread-safe to reference across threads.
unsafe impl Sync for OwnedHandle {}

/// RAII guard for memory allocated by `LocalAlloc` and freed via `LocalFree`.
#[derive(Debug)]
pub struct LocalAllocGuard(*mut c_void);

impl LocalAllocGuard {
    /// Wraps a `LocalAlloc`-allocated pointer, returning `None` if null.
    ///
    /// # Safety
    /// `ptr` must be null or owned memory freed via `LocalFree`.
    pub unsafe fn from_raw(ptr: *mut c_void) -> Option<Self> {
        if ptr.is_null() {
            None
        } else {
            Some(Self(ptr))
        }
    }

    pub fn as_raw(&self) -> *mut c_void {
        self.0
    }

    pub fn into_raw(self) -> *mut c_void {
        let me = ManuallyDrop::new(self);
        me.0
    }
}

impl Drop for LocalAllocGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was allocated by `LocalAlloc`.
            unsafe {
                let _ = LocalFree(Some(HLOCAL(self.0)));
            }
        }
    }
}

// SAFETY: `LocalFree` may be called from any thread for an owned `LocalAlloc` pointer.
unsafe impl Send for LocalAllocGuard {}

/// RAII guard for a `PSID` allocated via `LocalAlloc` (e.g. `ConvertStringSidToSidW`).
#[derive(Debug)]
pub struct SidGuard(PSID);

impl SidGuard {
    /// Wraps an owned `PSID` allocated by `LocalAlloc`, returning `None` if null.
    ///
    /// # Safety
    /// `sid` must be null or an owned `PSID` that must be freed via `LocalFree`.
    pub unsafe fn from_raw(sid: PSID) -> Option<Self> {
        if sid.0.is_null() {
            None
        } else {
            Some(Self(sid))
        }
    }

    pub fn as_raw(&self) -> PSID {
        self.0
    }

    pub fn into_raw(self) -> PSID {
        let me = ManuallyDrop::new(self);
        me.0
    }
}

impl Drop for SidGuard {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            // SAFETY: `self.0.0` was allocated via `LocalAlloc`.
            unsafe {
                let _ = LocalFree(Some(HLOCAL(self.0 .0)));
            }
        }
    }
}

// SAFETY: `LocalFree` may be called from any thread.
unsafe impl Send for SidGuard {}

/// RAII guard for a `PSECURITY_DESCRIPTOR` allocated via `LocalAlloc`.
#[derive(Debug)]
pub struct SecDescGuard(PSECURITY_DESCRIPTOR);

impl SecDescGuard {
    /// Wraps an owned `PSECURITY_DESCRIPTOR` allocated by `LocalAlloc`, returning `None` if null.
    ///
    /// # Safety
    /// `sd` must be null or an owned `PSECURITY_DESCRIPTOR` freed via `LocalFree`.
    pub unsafe fn from_raw(sd: PSECURITY_DESCRIPTOR) -> Option<Self> {
        if sd.0.is_null() {
            None
        } else {
            Some(Self(sd))
        }
    }

    pub fn as_raw(&self) -> PSECURITY_DESCRIPTOR {
        self.0
    }

    pub fn into_raw(self) -> PSECURITY_DESCRIPTOR {
        let me = ManuallyDrop::new(self);
        me.0
    }
}

impl Drop for SecDescGuard {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            // SAFETY: `self.0.0` was allocated via `LocalAlloc`.
            unsafe {
                let _ = LocalFree(Some(HLOCAL(self.0 .0)));
            }
        }
    }
}

// SAFETY: `LocalFree` may be called from any thread.
unsafe impl Send for SecDescGuard {}

/// RAII guard for an environment block created by `CreateEnvironmentBlock`.
#[derive(Debug)]
pub struct EnvBlockGuard(*mut c_void);

impl EnvBlockGuard {
    /// Wraps an environment block pointer, returning `None` if null.
    ///
    /// # Safety
    /// `ptr` must be null or created by `CreateEnvironmentBlock`.
    pub unsafe fn from_raw(ptr: *mut c_void) -> Option<Self> {
        if ptr.is_null() {
            None
        } else {
            Some(Self(ptr))
        }
    }

    pub fn as_raw(&self) -> *mut c_void {
        self.0
    }

    pub fn into_raw(self) -> *mut c_void {
        let me = ManuallyDrop::new(self);
        me.0
    }
}

impl Drop for EnvBlockGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was returned by `CreateEnvironmentBlock`.
            unsafe {
                let _ = DestroyEnvironmentBlock(self.0);
            }
        }
    }
}

// SAFETY: `DestroyEnvironmentBlock` may be called from any thread.
unsafe impl Send for EnvBlockGuard {}

/// RAII guard for memory allocated by WTS APIs and freed via `WTSFreeMemory`.
#[derive(Debug)]
pub struct WtsMemGuard(*mut c_void);

impl WtsMemGuard {
    /// Wraps a WTS-allocated memory pointer, returning `None` if null.
    ///
    /// # Safety
    /// `ptr` must be null or allocated by a WTS function such as `WTSQuerySessionInformationW`.
    pub unsafe fn from_raw(ptr: *mut c_void) -> Option<Self> {
        if ptr.is_null() {
            None
        } else {
            Some(Self(ptr))
        }
    }

    pub fn as_raw(&self) -> *mut c_void {
        self.0
    }

    pub fn into_raw(self) -> *mut c_void {
        let me = ManuallyDrop::new(self);
        me.0
    }
}

impl Drop for WtsMemGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was allocated by WTS and must be freed with `WTSFreeMemory`.
            unsafe {
                WTSFreeMemory(self.0);
            }
        }
    }
}

// SAFETY: `WTSFreeMemory` may be called from any thread.
unsafe impl Send for WtsMemGuard {}
