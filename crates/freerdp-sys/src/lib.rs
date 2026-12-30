#![allow(
    non_camel_case_types,
    non_snake_case,
    non_upper_case_globals,
    dead_code,
    clippy::all
)]

#[cfg(has_freerdp_dist)]
#[allow(
    non_camel_case_types,
    non_snake_case,
    non_upper_case_globals,
    dead_code,
    unsafe_op_in_unsafe_fn,
    clippy::all
)]
mod bindings {
    include!(concat!(env!("OUT_DIR"), "/bindings.rs"));
}

#[cfg(has_freerdp_dist)]
pub use bindings::*;

#[cfg(has_freerdp_dist)]
pub const PIXEL_FORMAT_BGRX32: UINT32 = bindings::SEAT_PIXEL_FORMAT_BGRX32;

#[cfg(not(has_freerdp_dist))]
mod stub {
    use core::ffi::{c_char, c_int, c_uint, c_void};

    pub type BOOL = c_int;
    pub type UINT = c_uint;
    pub type UINT16 = u16;
    pub type UINT32 = u32;
    pub type UINT64 = u64;
    pub type INT16 = i16;
    pub type INT32 = i32;
    pub type DWORD = u32;
    pub type HANDLE = *mut c_void;
    pub type BYTE = u8;

    pub const RDP_CLIENT_INTERFACE_VERSION: u32 = 1;
    pub const PIXEL_FORMAT_BGRX32: u32 = 0x2004_0888;
    pub const CONNECTION_TYPE_LAN: u32 = 6;

    pub const KBD_FLAGS_EXTENDED: u32 = 0x0100;
    pub const KBD_FLAGS_DOWN: u32 = 0x4000;
    pub const KBD_FLAGS_RELEASE: u32 = 0x8000;

    pub const PTR_FLAGS_WHEEL: u32 = 0x0200;
    pub const PTR_FLAGS_WHEEL_NEGATIVE: u32 = 0x0100;
    pub const PTR_FLAGS_HWHEEL: u32 = 0x0400;
    pub const PTR_FLAGS_MOVE: u32 = 0x0800;
    pub const PTR_FLAGS_DOWN: u32 = 0x8000;
    pub const PTR_FLAGS_BUTTON1: u32 = 0x1000;
    pub const PTR_FLAGS_BUTTON2: u32 = 0x2000;
    pub const PTR_FLAGS_BUTTON3: u32 = 0x4000;

    pub const CHANNEL_RC_OK: u32 = 0;
    pub const RDPGFX_DVC_CHANNEL_NAME: &[u8; 34] = b"Microsoft::Windows::RDS::Graphics\0";

    pub type FreeRDP_Settings_Keys_Bool = c_int;
    pub const FreeRDP_DeactivateClientDecoding: FreeRDP_Settings_Keys_Bool = 1;
    pub const FreeRDP_HasRelativeMouseEvent: FreeRDP_Settings_Keys_Bool = 2;
    pub const FreeRDP_ConnectChildSession: FreeRDP_Settings_Keys_Bool = 3;
    pub const FreeRDP_VmConnectMode: FreeRDP_Settings_Keys_Bool = 4;
    pub const FreeRDP_NegotiateSecurityLayer: FreeRDP_Settings_Keys_Bool = 5;
    pub const FreeRDP_NlaSecurity: FreeRDP_Settings_Keys_Bool = 6;
    pub const FreeRDP_ExtSecurity: FreeRDP_Settings_Keys_Bool = 7;
    pub const FreeRDP_AutoLogonEnabled: FreeRDP_Settings_Keys_Bool = 8;
    pub const FreeRDP_NetworkAutoDetect: FreeRDP_Settings_Keys_Bool = 9;
    pub const FreeRDP_SupportGraphicsPipeline: FreeRDP_Settings_Keys_Bool = 10;
    pub const FreeRDP_GfxThinClient: FreeRDP_Settings_Keys_Bool = 11;
    pub const FreeRDP_FastPathInput: FreeRDP_Settings_Keys_Bool = 12;
    pub const FreeRDP_UnicodeInput: FreeRDP_Settings_Keys_Bool = 13;
    pub const FreeRDP_RedirectClipboard: FreeRDP_Settings_Keys_Bool = 14;
    pub const FreeRDP_AudioPlayback: FreeRDP_Settings_Keys_Bool = 15;

    pub type FreeRDP_Settings_Keys_UInt32 = c_int;
    pub const FreeRDP_DesktopWidth: FreeRDP_Settings_Keys_UInt32 = 1;
    pub const FreeRDP_DesktopHeight: FreeRDP_Settings_Keys_UInt32 = 2;
    pub const FreeRDP_AuthenticationLevel: FreeRDP_Settings_Keys_UInt32 = 3;
    pub const FreeRDP_ColorDepth: FreeRDP_Settings_Keys_UInt32 = 4;
    pub const FreeRDP_GfxCapsFilter: FreeRDP_Settings_Keys_UInt32 = 5;
    pub const FreeRDP_DesktopScaleFactor: FreeRDP_Settings_Keys_UInt32 = 6;
    pub const FreeRDP_DeviceScaleFactor: FreeRDP_Settings_Keys_UInt32 = 7;

    pub type FreeRDP_Settings_Keys_String = c_int;
    pub const FreeRDP_ServerHostname: FreeRDP_Settings_Keys_String = 1;
    pub const FreeRDP_ClientAddress: FreeRDP_Settings_Keys_String = 2;
    pub const FreeRDP_AuthenticationServiceClass: FreeRDP_Settings_Keys_String = 3;
    pub const FreeRDP_AuthenticationPackageList: FreeRDP_Settings_Keys_String = 4;
    pub const FreeRDP_Domain: FreeRDP_Settings_Keys_String = 5;
    pub const FreeRDP_Username: FreeRDP_Settings_Keys_String = 6;
    pub const FreeRDP_Password: FreeRDP_Settings_Keys_String = 7;

    #[repr(C)]
    pub struct rdpSettings {
        _private: [u8; 0],
    }

    #[repr(C)]
    pub struct rdpRdp {
        _private: [u8; 0],
    }

    #[repr(C)]
    pub struct rdpInput {
        _private: [u8; 0],
    }

    #[repr(C)]
    pub struct wPubSub {
        _private: [u8; 0],
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    pub struct wEventArgs {
        pub Size: UINT32,
        pub Sender: *mut c_void,
    }

    impl Default for wEventArgs {
        fn default() -> Self {
            Self {
                Size: 0,
                Sender: core::ptr::null_mut(),
            }
        }
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    pub struct ChannelConnectedEventArgs {
        pub e: wEventArgs,
        pub name: *const c_char,
        pub pInterface: *mut c_void,
    }

    impl Default for ChannelConnectedEventArgs {
        fn default() -> Self {
            Self {
                e: wEventArgs::default(),
                name: core::ptr::null(),
                pInterface: core::ptr::null_mut(),
            }
        }
    }

    pub type pEventHandler = Option<unsafe extern "C" fn(*mut c_void, *const wEventArgs)>;
    pub type pChannelConnectedEventHandler =
        Option<unsafe extern "C" fn(*mut c_void, *const ChannelConnectedEventArgs)>;

    #[repr(C)]
    #[derive(Copy, Clone, Default)]
    pub struct RdpgfxClientContext {
        pub OnOpen: Option<
            unsafe extern "C" fn(
                context: *mut RdpgfxClientContext,
                do_caps_advertise: *mut BOOL,
                send_frame_acks: *mut BOOL,
            ) -> UINT,
        >,
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    pub struct rdpGdi {
        pub width: INT32,
        pub height: INT32,
        pub stride: UINT32,
        pub primary_buffer: *mut BYTE,
    }

    impl Default for rdpGdi {
        fn default() -> Self {
            Self {
                width: 0,
                height: 0,
                stride: 0,
                primary_buffer: core::ptr::null_mut(),
            }
        }
    }

    #[repr(C)]
    #[derive(Copy, Clone, Default)]
    pub struct rdpUpdate {
        pub DesktopResize: Option<unsafe extern "C" fn(*mut rdpContext) -> BOOL>,
        pub SetKeyboardIndicators: Option<unsafe extern "C" fn(*mut rdpContext, UINT16) -> BOOL>,
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    pub struct rdpContext {
        pub instance: *mut freerdp,
        pub rdp: *mut rdpRdp,
        pub settings: *mut rdpSettings,
        pub pubSub: *mut wPubSub,
        pub update: *mut rdpUpdate,
        pub gdi: *mut rdpGdi,
        pub input: *mut rdpInput,
    }

    impl Default for rdpContext {
        fn default() -> Self {
            Self {
                instance: core::ptr::null_mut(),
                rdp: core::ptr::null_mut(),
                settings: core::ptr::null_mut(),
                pubSub: core::ptr::null_mut(),
                update: core::ptr::null_mut(),
                gdi: core::ptr::null_mut(),
                input: core::ptr::null_mut(),
            }
        }
    }

    #[repr(C)]
    #[derive(Copy, Clone, Default)]
    pub struct rdpClientContext {
        pub context: rdpContext,
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    pub struct freerdp {
        pub context: *mut rdpContext,
        pub PreConnect: Option<unsafe extern "C" fn(instance: *mut freerdp) -> BOOL>,
        pub PostConnect: Option<unsafe extern "C" fn(instance: *mut freerdp) -> BOOL>,
        pub PostDisconnect: Option<unsafe extern "C" fn(instance: *mut freerdp)>,
        pub VerifyCertificateEx: Option<
            unsafe extern "C" fn(
                instance: *mut freerdp,
                host: *const c_char,
                port: UINT16,
                common_name: *const c_char,
                subject: *const c_char,
                issuer: *const c_char,
                fingerprint: *const c_char,
                flags: DWORD,
            ) -> DWORD,
        >,
    }

    impl Default for freerdp {
        fn default() -> Self {
            Self {
                context: core::ptr::null_mut(),
                PreConnect: None,
                PostConnect: None,
                PostDisconnect: None,
                VerifyCertificateEx: None,
            }
        }
    }

    #[repr(C)]
    #[derive(Copy, Clone)]
    pub struct RDP_CLIENT_ENTRY_POINTS_V1 {
        pub Size: DWORD,
        pub Version: DWORD,
        pub settings: *mut rdpSettings,
        pub ContextSize: DWORD,
        pub ClientNew: Option<unsafe extern "C" fn(*mut freerdp, *mut rdpContext) -> BOOL>,
        pub ClientFree: Option<unsafe extern "C" fn(*mut freerdp, *mut rdpContext)>,
    }

    impl Default for RDP_CLIENT_ENTRY_POINTS_V1 {
        fn default() -> Self {
            Self {
                Size: 0,
                Version: 0,
                settings: core::ptr::null_mut(),
                ContextSize: 0,
                ClientNew: None,
                ClientFree: None,
            }
        }
    }

    pub type RDP_CLIENT_ENTRY_POINTS = RDP_CLIENT_ENTRY_POINTS_V1;

    pub unsafe extern "C" fn freerdp_client_context_new(
        _pEntryPoints: *const RDP_CLIENT_ENTRY_POINTS,
    ) -> *mut rdpContext {
        unimplemented!("freerdp-sys built without FreeRDP libs")
    }

    pub unsafe extern "C" fn freerdp_client_context_free(_context: *mut rdpContext) {
        unimplemented!("freerdp-sys built without FreeRDP libs")
    }

    pub unsafe extern "C" fn freerdp_client_add_static_channel(
        _settings: *mut rdpSettings,
        _count: usize,
        _params: *const *const c_char,
    ) -> BOOL {
        unimplemented!("freerdp-sys built without FreeRDP libs")
    }

    pub unsafe extern "C" fn freerdp_client_add_dynamic_channel(
        _settings: *mut rdpSettings,
        _count: usize,
        _params: *const *const c_char,
    ) -> BOOL {
        unimplemented!("freerdp-sys built without FreeRDP libs")
    }

    pub unsafe extern "C" fn freerdp_connect(_instance: *mut freerdp) -> BOOL {
        unimplemented!("freerdp-sys built without FreeRDP libs")
    }

    pub unsafe extern "C" fn freerdp_disconnect(_instance: *mut freerdp) -> BOOL {
        unimplemented!("freerdp-sys built without FreeRDP libs")
    }

    pub unsafe extern "C" fn freerdp_get_last_error(_context: *const rdpContext) -> UINT32 {
        unimplemented!("freerdp-sys built without FreeRDP libs")
    }

    pub unsafe extern "C" fn freerdp_get_last_error_string(_code: UINT32) -> *const c_char {
        unimplemented!("freerdp-sys built without FreeRDP libs")
    }

    pub unsafe extern "C" fn freerdp_get_stats(
        _rdp: *const rdpRdp,
        _inBytes: *mut UINT64,
        _outBytes: *mut UINT64,
        _inPackets: *mut UINT64,
        _outPackets: *mut UINT64,
    ) -> BOOL {
        unimplemented!("freerdp-sys built without FreeRDP libs")
    }

    pub unsafe extern "C" fn freerdp_get_event_handles(
        _context: *mut rdpContext,
        _events: *mut HANDLE,
        _count: DWORD,
    ) -> DWORD {
        unimplemented!("freerdp-sys built without FreeRDP libs")
    }

    pub unsafe extern "C" fn freerdp_check_event_handles(_context: *mut rdpContext) -> BOOL {
        unimplemented!("freerdp-sys built without FreeRDP libs")
    }

    pub unsafe extern "C" fn freerdp_shall_disconnect_context(_context: *const rdpContext) -> BOOL {
        unimplemented!("freerdp-sys built without FreeRDP libs")
    }

    pub unsafe extern "C" fn freerdp_set_connection_type(
        _settings: *mut rdpSettings,
        _connectionType: UINT32,
    ) -> BOOL {
        unimplemented!("freerdp-sys built without FreeRDP libs")
    }

    pub unsafe extern "C" fn freerdp_performance_flags_make(_settings: *mut rdpSettings) {
        unimplemented!("freerdp-sys built without FreeRDP libs")
    }

    pub unsafe extern "C" fn freerdp_settings_set_bool(
        _settings: *mut rdpSettings,
        _id: FreeRDP_Settings_Keys_Bool,
        _param: BOOL,
    ) -> BOOL {
        unimplemented!("freerdp-sys built without FreeRDP libs")
    }

    pub unsafe extern "C" fn freerdp_settings_get_bool(
        _settings: *const rdpSettings,
        _id: FreeRDP_Settings_Keys_Bool,
    ) -> BOOL {
        unimplemented!("freerdp-sys built without FreeRDP libs")
    }

    pub unsafe extern "C" fn freerdp_settings_set_uint32(
        _settings: *mut rdpSettings,
        _id: FreeRDP_Settings_Keys_UInt32,
        _val: UINT32,
    ) -> BOOL {
        unimplemented!("freerdp-sys built without FreeRDP libs")
    }

    pub unsafe extern "C" fn freerdp_settings_get_uint32(
        _settings: *const rdpSettings,
        _id: FreeRDP_Settings_Keys_UInt32,
    ) -> UINT32 {
        unimplemented!("freerdp-sys built without FreeRDP libs")
    }

    pub unsafe extern "C" fn freerdp_settings_set_string(
        _settings: *mut rdpSettings,
        _id: FreeRDP_Settings_Keys_String,
        _val: *const c_char,
    ) -> BOOL {
        unimplemented!("freerdp-sys built without FreeRDP libs")
    }

    pub unsafe extern "C" fn freerdp_settings_get_string(
        _settings: *const rdpSettings,
        _id: FreeRDP_Settings_Keys_String,
    ) -> *const c_char {
        unimplemented!("freerdp-sys built without FreeRDP libs")
    }

    pub unsafe extern "C" fn freerdp_input_send_unicode_keyboard_event(
        _input: *mut rdpInput,
        _flags: UINT16,
        _code: UINT16,
    ) -> BOOL {
        unimplemented!("freerdp-sys built without FreeRDP libs")
    }

    pub unsafe extern "C" fn freerdp_input_send_rel_mouse_event(
        _input: *mut rdpInput,
        _flags: UINT16,
        _xDelta: INT16,
        _yDelta: INT16,
    ) -> BOOL {
        unimplemented!("freerdp-sys built without FreeRDP libs")
    }

    pub unsafe extern "C" fn freerdp_input_send_mouse_event(
        _input: *mut rdpInput,
        _flags: UINT16,
        _x: UINT16,
        _y: UINT16,
    ) -> BOOL {
        unimplemented!("freerdp-sys built without FreeRDP libs")
    }

    pub unsafe extern "C" fn freerdp_input_send_keyboard_event_ex(
        _input: *mut rdpInput,
        _down: BOOL,
        _repeat: BOOL,
        _rdp_scancode: UINT32,
    ) -> BOOL {
        unimplemented!("freerdp-sys built without FreeRDP libs")
    }

    pub unsafe extern "C" fn gdi_init(_instance: *mut freerdp, _format: UINT32) -> BOOL {
        unimplemented!("freerdp-sys built without FreeRDP libs")
    }

    pub unsafe extern "C" fn gdi_resize(
        _gdi: *mut rdpGdi,
        _width: UINT32,
        _height: UINT32,
    ) -> BOOL {
        unimplemented!("freerdp-sys built without FreeRDP libs")
    }

    pub unsafe extern "C" fn gdi_free(_instance: *mut freerdp) {
        unimplemented!("freerdp-sys built without FreeRDP libs")
    }

    pub unsafe extern "C" fn gdi_graphics_pipeline_init(
        _gdi: *mut rdpGdi,
        _gfx: *mut RdpgfxClientContext,
    ) -> BOOL {
        unimplemented!("freerdp-sys built without FreeRDP libs")
    }

    pub unsafe extern "C" fn PubSub_Subscribe(
        _pubSub: *mut wPubSub,
        _EventName: *const c_char,
        _EventHandler: pEventHandler,
    ) -> c_int {
        unimplemented!("freerdp-sys built without FreeRDP libs")
    }

    pub unsafe extern "C" fn PubSub_Unsubscribe(
        _pubSub: *mut wPubSub,
        _EventName: *const c_char,
        _EventHandler: pEventHandler,
    ) -> c_int {
        unimplemented!("freerdp-sys built without FreeRDP libs")
    }
}

#[cfg(not(has_freerdp_dist))]
pub use stub::*;

/// Subscribes `event_handler` to `ChannelConnected` events on `pub_sub`.
///
/// Mirrors WinPR's `static inline PubSub_SubscribeChannelConnected` helper.
///
/// # Safety
/// `pub_sub` must be a valid `wPubSub` pointer from `rdpContext::pubSub` (or null), and
/// `event_handler` must satisfy the WinPR `ChannelConnected` callback contract.
pub unsafe fn PubSub_SubscribeChannelConnected(
    pub_sub: *mut wPubSub,
    event_handler: pChannelConnectedEventHandler,
) -> core::ffi::c_int {
    let name = b"ChannelConnected\0".as_ptr().cast::<core::ffi::c_char>();
    // SAFETY: `pChannelConnectedEventHandler` shares the exact C ABI of `pEventHandler`
    // (differing only in the typed `ChannelConnectedEventArgs` pointer parameter), matching
    // WinPR's `DEFINE_EVENT_SUBSCRIBE` cast.
    let handler = unsafe {
        core::mem::transmute::<pChannelConnectedEventHandler, pEventHandler>(event_handler)
    };
    // SAFETY: Caller guarantees `pub_sub` and `handler` are valid for WinPR `PubSub_Subscribe`.
    unsafe { PubSub_Subscribe(pub_sub, name, handler) }
}

#[cfg(all(test, has_freerdp_dist))]
mod tests {
    use core::ffi::CStr;

    use super::*;

    #[test]
    fn links_and_queries_error_string() {
        assert_ne!(RDP_CLIENT_INTERFACE_VERSION, 0);
        assert_ne!(PIXEL_FORMAT_BGRX32, 0);
        // SAFETY: `freerdp_get_last_error_string` returns a static NUL-terminated C string.
        let msg = unsafe {
            let ptr = freerdp_get_last_error_string(0);
            assert!(!ptr.is_null());
            CStr::from_ptr(ptr).to_str().expect("valid UTF-8")
        };
        let _ = msg;
    }
}
