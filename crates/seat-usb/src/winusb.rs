use std::collections::HashMap;
use std::fmt::Write as _;

use seat_core::hid::{Lamps, Layout};
use seat_win::handle::OwnedHandle;
use seat_win::to_wide;
use windows::core::PCWSTR;
use windows::Win32::Devices::Usb::{
    WinUsb_AbortPipe, WinUsb_ControlTransfer, WinUsb_Free, WinUsb_GetAssociatedInterface,
    WinUsb_GetDescriptor, WinUsb_Initialize, WinUsb_QueryInterfaceSettings, WinUsb_ReadPipe,
    USB_CONFIGURATION_DESCRIPTOR_TYPE, USB_INTERFACE_DESCRIPTOR, WINUSB_INTERFACE_HANDLE,
    WINUSB_SETUP_PACKET,
};
use windows::Win32::Foundation::{GetLastError, GENERIC_READ, GENERIC_WRITE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};

use crate::UsbError;

#[derive(Debug, Clone)]
pub struct HidEndpoint {
    face_idx: usize,
    pub endpoint: u8,
    pub max_packet_size: usize,
    pub layout: Layout,
}

#[derive(Debug, Clone, Copy)]
pub struct LampsConfig {
    face_idx: usize,
    pub interface_number: u8,
    pub report_id: u8,
}

#[derive(Debug)]
pub struct Discovery {
    pub endpoints: Vec<HidEndpoint>,
    pub lamps: Option<LampsConfig>,
    pub notes: Vec<String>,
}

/// Safe RAII wrapper over a WinUSB device handle and all associated interface handles.
pub struct WinUsbDevice {
    handles: Vec<WINUSB_INTERFACE_HANDLE>,
    interfaces: HashMap<u8, usize>,
    _file: OwnedHandle,
}

// SAFETY: WinUSB interface handles support concurrent pipe reads/aborts and control transfers
// across threads; `Drop` runs only after the last `Arc<WinUsbDevice>` reference is dropped.
unsafe impl Send for WinUsbDevice {}
// SAFETY: WinUSB interface handles are thread-safe for pipe and control operations.
unsafe impl Sync for WinUsbDevice {}

impl Drop for WinUsbDevice {
    fn drop(&mut self) {
        for handle in self.handles.drain(..).rev() {
            // SAFETY: each handle in `self.handles` was returned by `WinUsb_Initialize` or
            // `WinUsb_GetAssociatedInterface` and has not yet been freed.
            unsafe {
                let _ = WinUsb_Free(handle);
            }
        }
    }
}

impl WinUsbDevice {
    /// Opens `interface_path` with `FILE_FLAG_OVERLAPPED` and initializes WinUSB and all
    /// associated USB interfaces.
    pub fn open(interface_path: &str) -> Result<Self, UsbError> {
        let path_w = to_wide(interface_path);
        // SAFETY: `path_w` is NUL-terminated.
        let raw_file = unsafe {
            CreateFileW(
                PCWSTR(path_w.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                None,
            )
        }
        .map_err(|e| UsbError::api("open", e))?;
        // SAFETY: `raw_file` is an owned file handle returned by `CreateFileW`.
        let file = unsafe { OwnedHandle::from_raw(raw_file) }
            .ok_or_else(|| UsbError::last("open"))?;

        let mut first = WINUSB_INTERFACE_HANDLE::default();
        // SAFETY: `file` is opened with `FILE_FLAG_OVERLAPPED`; `first` receives the primary
        // interface handle.
        unsafe { WinUsb_Initialize(file.as_raw(), &mut first) }
            .map_err(|e| UsbError::api("WinUsb_Initialize", e))?;

        let mut handles = vec![first];
        let mut interfaces = HashMap::new();

        let mut current_idx = 0usize;
        for assoc_idx in 0u8..=u8::MAX {
            let mut about = USB_INTERFACE_DESCRIPTOR::default();
            // SAFETY: `handles[current_idx]` is a valid WinUSB interface handle.
            if unsafe { WinUsb_QueryInterfaceSettings(handles[current_idx], 0, &mut about) }
                .is_ok()
            {
                interfaces.insert(about.bInterfaceNumber, current_idx);
            }

            let mut next = WINUSB_INTERFACE_HANDLE::default();
            // SAFETY: queries associated interface `assoc_idx` from `first`.
            if unsafe { WinUsb_GetAssociatedInterface(first, assoc_idx, &mut next) }.is_err() {
                break;
            }
            handles.push(next);
            current_idx = handles.len() - 1;
        }

        Ok(Self {
            handles,
            interfaces,
            _file: file,
        })
    }

    pub fn discover_hid_endpoints(&self) -> Result<Discovery, UsbError> {
        let mut config = [0u8; 4096];
        let mut length = 0u32;
        // SAFETY: `self.handles[0]` is valid and `config` receives the configuration descriptor.
        unsafe {
            WinUsb_GetDescriptor(
                self.handles[0],
                USB_CONFIGURATION_DESCRIPTOR_TYPE as u8,
                0,
                0,
                Some(&mut config),
                &mut length,
            )
        }
        .map_err(|e| UsbError::api("configuration", e))?;

        let total = (length as usize).min(config.len());
        let mut endpoints = Vec::new();
        let mut lamps = None;
        let mut notes = Vec::new();

        let mut i = 0usize;
        let mut number: u8 = 0;
        let mut hid_len: u16 = 0;
        let mut face_idx: Option<usize> = None;

        while i + 1 < total && config[i] > 0 {
            let dlen = usize::from(config[i]);
            if i + dlen > total {
                break;
            }
            match config[i + 1] {
                4 if dlen >= 6 => {
                    number = config[i + 2];
                    face_idx = if config[i + 5] == 3 {
                        self.interfaces.get(&number).copied()
                    } else {
                        None
                    };
                    hid_len = 0;
                }
                0x21 if face_idx.is_some() && dlen >= 9 => {
                    hid_len = u16::from(config[i + 7]) | (u16::from(config[i + 8]) << 8);
                }
                5 if face_idx.is_some() && dlen >= 6 => {
                    let ep = config[i + 2];
                    let attr = config[i + 3];
                    if (ep & 0x80) != 0 && (attr & 3) == 3 {
                        let idx = face_idx.unwrap_or(0);
                        let _ = self.control_transfer_out(
                            idx,
                            0x21,
                            0x0a,
                            0,
                            u16::from(number),
                            &[],
                        );
                        let _ = self.control_transfer_out(
                            idx,
                            0x21,
                            0x0b,
                            1,
                            u16::from(number),
                            &[],
                        );
                        if let Some(desc) = self.control_transfer_in(
                            idx,
                            0x81,
                            6,
                            0x2200,
                            u16::from(number),
                            usize::from(hid_len),
                        ) {
                            if lamps.is_none() {
                                if let Some(report_id) = Lamps::find(&desc) {
                                    lamps = Some(LampsConfig {
                                        face_idx: idx,
                                        interface_number: number,
                                        report_id,
                                    });
                                }
                            }
                            notes.push(format!(
                                "interface {number} endpoint {} report {}",
                                ep & 15,
                                format_hex(&desc)
                            ));
                            let max_packet_size = ((u16::from(config[i + 4])
                                | (u16::from(config[i + 5]) << 8))
                                & 0x7ff) as usize;
                            endpoints.push(HidEndpoint {
                                face_idx: idx,
                                endpoint: ep,
                                max_packet_size,
                                layout: Layout::parse(&desc),
                            });
                        } else {
                            notes.push(format!("interface {number} gave no report descriptor"));
                        }
                    }
                }
                _ => {}
            }
            i += dlen;
        }

        Ok(Discovery {
            endpoints,
            lamps,
            notes,
        })
    }

    pub fn read_pipe(&self, ep: &HidEndpoint, buf: &mut [u8]) -> Result<usize, u32> {
        let mut transferred = 0u32;
        // SAFETY: `self.handles[ep.face_idx]` is a live WinUSB handle owned by `self`.
        let res = unsafe {
            WinUsb_ReadPipe(
                self.handles[ep.face_idx],
                ep.endpoint,
                Some(buf),
                Some(&mut transferred),
                None,
            )
        };
        match res {
            Ok(()) => Ok(transferred as usize),
            Err(_) => {
                // SAFETY: `GetLastError` reads thread-local Win32 error immediately after failure.
                Err(unsafe { GetLastError().0 })
            }
        }
    }

    pub fn abort_pipe(&self, ep: &HidEndpoint) {
        // SAFETY: `self.handles[ep.face_idx]` is a live WinUSB handle owned by `self`.
        unsafe {
            let _ = WinUsb_AbortPipe(self.handles[ep.face_idx], ep.endpoint);
        }
    }

    pub fn set_leds(&self, lamps: &LampsConfig, flags: u16) -> Result<(), u32> {
        let data = Lamps::encode_leds(lamps.report_id, flags);
        self.control_transfer_out(
            lamps.face_idx,
            0x21,
            0x09,
            0x0200 | u16::from(lamps.report_id),
            u16::from(lamps.interface_number),
            &data,
        )
    }

    fn control_transfer_in(
        &self,
        face_idx: usize,
        request_type: u8,
        request: u8,
        value: u16,
        index: u16,
        length: usize,
    ) -> Option<Vec<u8>> {
        let mut buf = vec![0u8; length];
        let mut transferred = 0u32;
        let setup = WINUSB_SETUP_PACKET {
            RequestType: request_type,
            Request: request,
            Value: value,
            Index: index,
            Length: length as u16,
        };
        let slice = if buf.is_empty() {
            None
        } else {
            Some(buf.as_mut_slice())
        };
        // SAFETY: `self.handles[face_idx]` is live; `slice` is valid for `length` bytes.
        let ok = unsafe {
            WinUsb_ControlTransfer(
                self.handles[face_idx],
                setup,
                slice,
                Some(&mut transferred),
                None,
            )
        }
        .is_ok();
        if ok {
            let n = (transferred as usize).min(buf.len());
            buf.truncate(n);
            Some(buf)
        } else {
            None
        }
    }

    fn control_transfer_out(
        &self,
        face_idx: usize,
        request_type: u8,
        request: u8,
        value: u16,
        index: u16,
        data: &[u8],
    ) -> Result<(), u32> {
        let mut buf = data.to_vec();
        let mut transferred = 0u32;
        let setup = WINUSB_SETUP_PACKET {
            RequestType: request_type,
            Request: request,
            Value: value,
            Index: index,
            Length: buf.len() as u16,
        };
        let slice = if buf.is_empty() {
            None
        } else {
            Some(buf.as_mut_slice())
        };
        // SAFETY: `self.handles[face_idx]` is live; `slice` is valid for `buf.len()` bytes.
        let res = unsafe {
            WinUsb_ControlTransfer(
                self.handles[face_idx],
                setup,
                slice,
                Some(&mut transferred),
                None,
            )
        };
        match res {
            Ok(()) => Ok(()),
            Err(_) => {
                // SAFETY: `GetLastError` reads thread-local Win32 error immediately after failure.
                Err(unsafe { GetLastError().0 })
            }
        }
    }
}

fn format_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        let _ = write!(out, "{b:02X}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_formats_uppercase_no_dashes() {
        assert_eq!(format_hex(&[0x05, 0x01, 0x09, 0x06, 0xab]), "05010906AB");
        assert_eq!(format_hex(&[]), "");
    }
}
