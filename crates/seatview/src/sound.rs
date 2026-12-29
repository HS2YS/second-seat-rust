use std::mem::size_of;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use seat_core::audio_queue::Queue;
use seat_win::from_wide_ptr;
use seat_win::handle::{OwnedHandle, SecDescGuard};
use windows::core::{w, Error, PCWSTR};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{
    GetLastError, ERROR_PIPE_CONNECTED, E_FAIL, FALSE, GENERIC_WRITE, HANDLE, WAIT_TIMEOUT,
};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioCaptureClient, IAudioClient, IAudioRenderClient, IMMDevice,
    IMMDeviceEnumerator, MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT,
    AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, DEVICE_STATE_ACTIVE, ENDPOINT_HARDWARE_SUPPORT_VOLUME,
    WAVEFORMATEX,
};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_FIRST_PIPE_INSTANCE,
    FILE_SHARE_MODE, OPEN_EXISTING, PIPE_ACCESS_INBOUND, SECURITY_ANONYMOUS, SECURITY_SQOS_PRESENT,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED, STGM_READ,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_REJECT_REMOTE_CLIENTS,
    PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW,
    WaitForSingleObject,
};

use crate::win_app::{contains_ignore_case, note};

const PIPE_NAME: PCWSTR = w!(r"\\.\pipe\SeatSound");
const SOUND_PIPE_SDDL: PCWSTR = w!("D:(D;;GA;;;NU)(A;;GA;;;SY)(A;;GA;;;OW)(A;;GRGW;;;IU)");
const RATE: u32 = 48_000;
const WAYS: u32 = 2;
const BLOCK: u32 = WAYS * size_of::<f32>() as u32;
const MS: u32 = RATE / 1000;
const QUIET: u64 = 40;
const CONVERT: u32 = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;

const WAVE_FORMAT_IEEE_FLOAT_TAG: u16 = 3;

const SHAPE: WAVEFORMATEX = WAVEFORMATEX {
    wFormatTag: WAVE_FORMAT_IEEE_FLOAT_TAG,
    nChannels: WAYS as u16,
    nSamplesPerSec: RATE,
    nAvgBytesPerSec: RATE * BLOCK,
    nBlockAlign: BLOCK as u16,
    wBitsPerSample: 32,
    cbSize: 0,
};

#[allow(clippy::unnecessary_cast)]
const fn audclnt_silent_flag() -> u32 {
    AUDCLNT_BUFFERFLAGS_SILENT.0 as u32
}

struct Urgent {
    task: Option<HANDLE>,
    com_inited: bool,
}

impl Urgent {
    fn enter() -> Self {
        // SAFETY: initializes COM MTA for the current thread.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let com_inited = hr.is_ok();
        let mut index = 0u32;
        // SAFETY: registers thread with MMCSS "Pro Audio".
        let task = unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut index) }.ok();
        Self { task, com_inited }
    }
}

impl Drop for Urgent {
    fn drop(&mut self) {
        if let Some(task) = self.task {
            if !task.is_invalid() {
                // SAFETY: `task` was returned by `AvSetMmThreadCharacteristicsW`.
                unsafe {
                    let _ = AvRevertMmThreadCharacteristics(task);
                }
            }
        }
        if self.com_inited {
            // SAFETY: balances successful `CoInitializeEx` on this thread.
            unsafe { CoUninitialize() };
        }
    }
}

struct Line {
    device: IMMDevice,
    client: IAudioClient,
    beat: OwnedHandle,
    id: String,
    size: u32,
}

fn id_of(device: &IMMDevice) -> windows::core::Result<String> {
    // SAFETY: `GetId` returns a `CoTaskMem`-allocated UTF-16 string.
    let raw = unsafe { device.GetId()? };
    // SAFETY: `raw` is NUL-terminated UTF-16.
    let id = unsafe { from_wide_ptr(PCWSTR(raw.0)) };
    // SAFETY: frees `raw` allocated by `IMMDevice::GetId`.
    unsafe { CoTaskMemFree(Some(raw.0.cast())) };
    Ok(id)
}

fn output(wanted: &str) -> windows::core::Result<Option<IMMDevice>> {
    // SAFETY: creates the Core Audio `MMDeviceEnumerator`.
    let all: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)? };
    if wanted.is_empty() {
        // SAFETY: queries default console render endpoint.
        return Ok(unsafe { all.GetDefaultAudioEndpoint(eRender, eConsole) }.ok());
    }
    // SAFETY: enumerates active render endpoints.
    let some = unsafe { all.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)? };
    // SAFETY: queries collection count.
    let count = unsafe { some.GetCount()? };
    for i in 0..count {
        // SAFETY: retrieves item `i` within `0..count`.
        let dev = unsafe { some.Item(i)? };
        // SAFETY: opens device property store read-only.
        if let Ok(about) = unsafe { dev.OpenPropertyStore(STGM_READ) } {
            // SAFETY: retrieves friendly name property; `PROPVARIANT` drops cleanly.
            if let Ok(prop) = unsafe { about.GetValue(&PKEY_Device_FriendlyName) } {
                let name = prop.to_string();
                if !name.is_empty() && contains_ignore_case(&name, wanted) {
                    return Ok(Some(dev));
                }
            }
        }
    }
    Ok(None)
}

fn tune(wanted: &str, flags: u32, length: i64) -> windows::core::Result<Option<Line>> {
    let Some(device) = output(wanted)? else {
        return Ok(None);
    };
    let id = id_of(&device)?;
    // SAFETY: activates `IAudioClient` on the audio endpoint.
    let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None)? };
    // SAFETY: initializes shared-mode event-driven audio stream with `SHAPE`.
    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            flags | CONVERT | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            length,
            0,
            &SHAPE,
            None,
        )?;
    }
    // SAFETY: creates unnamed auto-reset event for WASAPI buffer readiness.
    let beat_raw = unsafe { CreateEventW(None, false, false, PCWSTR::null())? };
    // SAFETY: `beat_raw` is an owned event handle.
    let beat = unsafe { OwnedHandle::from_raw(beat_raw) }
        .ok_or_else(|| windows::core::Error::from(E_FAIL))?;
    // SAFETY: attaches event handle to audio client.
    unsafe { client.SetEventHandle(beat.as_raw())? };
    // SAFETY: queries buffer size in frames.
    let size = unsafe { client.GetBufferSize()? };
    Ok(Some(Line {
        device,
        client,
        beat,
        id,
        size,
    }))
}

struct Knob {
    volume: Option<IAudioEndpointVolume>,
    outside: bool,
    now: f32,
}

impl Knob {
    fn new(device: &IMMDevice) -> Self {
        // SAFETY: activates `IAudioEndpointVolume` if supported by endpoint.
        let Ok(vol) = (unsafe { device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) }) else {
            return Self {
                volume: None,
                outside: false,
                now: 1.0,
            };
        };
        // SAFETY: queries endpoint hardware volume support flags.
        let can = unsafe { vol.QueryHardwareSupport() }.unwrap_or(0);
        let outside = (can & ENDPOINT_HARDWARE_SUPPORT_VOLUME) != 0;
        note(&format!(
            "volume {}",
            if outside {
                "applied here"
            } else {
                "already in the sound"
            }
        ));
        Self {
            volume: Some(vol),
            outside,
            now: 1.0,
        }
    }

    fn turn(&mut self) -> f32 {
        if !self.outside {
            return 1.0;
        }
        if let Some(vol) = &self.volume {
            // SAFETY: queries mute and master dB level from `IAudioEndpointVolume`.
            let mute = unsafe { vol.GetMute() }.unwrap_or(FALSE).as_bool();
            // SAFETY: queries master volume level in dB.
            let db = unsafe { vol.GetMasterVolumeLevel() }.unwrap_or(0.0);
            self.now = if mute { 0.0 } else { 10.0_f32.powf(db / 20.0) };
        }
        self.now
    }
}

fn write_all_sync(pipe: &OwnedHandle, mut buf: &[u8]) -> bool {
    while !buf.is_empty() {
        let mut done = 0u32;
        // SAFETY: `pipe` is a valid synchronous pipe handle and `buf` is valid.
        if unsafe { WriteFile(pipe.as_raw(), Some(buf), Some(&mut done), None) }.is_err()
            || done == 0
        {
            return false;
        }
        buf = &buf[done as usize..];
    }
    true
}

fn read_exact_sync(pipe: &OwnedHandle, mut buf: &mut [u8]) -> bool {
    while !buf.is_empty() {
        let mut done = 0u32;
        // SAFETY: `pipe` is a valid synchronous pipe handle and `buf` is valid.
        if unsafe { ReadFile(pipe.as_raw(), Some(buf), Some(&mut done), None) }.is_err()
            || done == 0
        {
            return false;
        }
        buf = &mut buf[done as usize..];
    }
    true
}

fn tell(pipe: &OwnedHandle, sound: &[f32], frames: u32) -> bool {
    if !write_all_sync(pipe, &frames.to_le_bytes()) {
        return false;
    }
    if frames == 0 {
        return true;
    }
    let byte_len = frames as usize * BLOCK as usize;
    if sound.len() * size_of::<f32>() < byte_len {
        return false;
    }
    // SAFETY: `sound` is a valid slice of `f32` with at least `byte_len` bytes.
    let bytes = unsafe { std::slice::from_raw_parts(sound.as_ptr().cast::<u8>(), byte_len) };
    write_all_sync(pipe, bytes)
}

fn decode_pcm_f32(raw: &[u8], out: &mut Vec<f32>) {
    out.clear();
    out.reserve(raw.len() / 4);
    for chunk in raw.chunks_exact(4) {
        out.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
}

fn hear_once(
    end: u64,
    from: &str,
    pipe: &OwnedHandle,
    turn: &mut usize,
) -> windows::core::Result<()> {
    let Some(line) = tune(from, AUDCLNT_STREAMFLAGS_LOOPBACK, 0)? else {
        thread::sleep(Duration::from_millis(200));
        return Ok(());
    };
    // SAFETY: gets `IAudioCaptureClient` service from initialized `IAudioClient`.
    let ear: IAudioCaptureClient = unsafe { line.client.GetService()? };
    let mut knob = Knob::new(&line.device);
    // SAFETY: starts WASAPI loopback capture.
    unsafe { line.client.Start()? };
    note(&format!("hearing {}", line.id));

    let mut loud = Vec::<f32>::new();
    let mut sounding = false;
    let mut last = 0u64;
    // SAFETY: `GetTickCount64` has no preconditions.
    let mut looked = unsafe { GetTickCount64() };
    let mut gain = knob.turn();
    let mut peak = 0.0f32;
    let mut packets = 0u32;
    let mut longest = 0u32;
    let mut frames = 0u32;
    let mut heard = true;

    // SAFETY: `GetTickCount64` has no preconditions.
    while heard && unsafe { GetTickCount64() } < end {
        // SAFETY: waits up to 10ms for capture event.
        unsafe {
            let _ = WaitForSingleObject(line.beat.as_raw(), 10);
        }
        loop {
            // SAFETY: queries next available capture packet size.
            let n = unsafe { ear.GetNextPacketSize()? };
            if n == 0 {
                break;
            }
            let mut data: *mut u8 = std::ptr::null_mut();
            let mut got_frames = 0u32;
            let mut flags = 0u32;
            // SAFETY: acquires capture buffer pointer and frame count.
            unsafe { ear.GetBuffer(&mut data, &mut got_frames, &mut flags, None, None)? };
            // SAFETY: `GetTickCount64` has no preconditions.
            let t = unsafe { GetTickCount64() };
            if sounding {
                longest = longest.max(t.saturating_sub(last) as u32);
            }
            last = t;
            let sample_count = got_frames as usize * WAYS as usize;
            if (i64::from(flags) & i64::from(AUDCLNT_BUFFERFLAGS_SILENT.0)) != 0 || data.is_null() {
                loud.clear();
                loud.resize(sample_count, 0.0);
            } else {
                // SAFETY: `GetBuffer` returned `got_frames` stereo `f32` frames at `data`.
                let src = unsafe { std::slice::from_raw_parts(data.cast::<f32>(), sample_count) };
                loud.clear();
                loud.extend_from_slice(src);
            }
            // SAFETY: releases the capture buffer acquired above.
            unsafe { ear.ReleaseBuffer(got_frames)? };

            for s in &mut loud {
                *s *= gain;
                peak = peak.max(s.abs());
            }
            heard = tell(pipe, &loud, got_frames);
            sounding = true;
            packets += 1;
            frames += got_frames;
        }

        // SAFETY: `GetTickCount64` has no preconditions.
        let t = unsafe { GetTickCount64() };
        if sounding && t.saturating_sub(last) > QUIET {
            sounding = false;
            heard = tell(pipe, &[], 0);
        }
        if t.saturating_sub(looked) < 1000 {
            continue;
        }
        gain = knob.turn();
        *turn += 1;
        if *turn % 10 == 0 && packets > 0 {
            let ms = frames / MS;
            note(&format!(
                "heard {ms} ms in {packets} pieces, longest wait {longest} ms, peak {peak:.3}, \
                 volume {gain:.2}",
            ));
            packets = 0;
            longest = 0;
            frames = 0;
            peak = 0.0;
        }
        looked = t;
        if let Ok(Some(usual)) = output(from) {
            if let Ok(usual_id) = id_of(&usual) {
                if usual_id != line.id {
                    break;
                }
            }
        }
    }

    note("stopped hearing");
    Ok(())
}

pub(crate) fn hear(end: u64, from: &str) {
    let _urgent = Urgent::enter();
    let mut turn = 0usize;
    let flags = FILE_FLAGS_AND_ATTRIBUTES(SECURITY_SQOS_PRESENT.0 | SECURITY_ANONYMOUS.0);

    // SAFETY: `GetTickCount64` has no preconditions.
    while unsafe { GetTickCount64() } < end {
        // SAFETY: opens client connection to `\\.\pipe\SeatSound`.
        let Ok(raw_pipe) = (unsafe {
            CreateFileW(
                PIPE_NAME,
                GENERIC_WRITE.0,
                FILE_SHARE_MODE(0),
                None,
                OPEN_EXISTING,
                flags,
                None,
            )
        }) else {
            thread::sleep(Duration::from_millis(200));
            continue;
        };
        // SAFETY: `raw_pipe` is an owned handle returned by `CreateFileW`.
        let Some(pipe) = (unsafe { OwnedHandle::from_raw(raw_pipe) }) else {
            thread::sleep(Duration::from_millis(200));
            continue;
        };

        if let Err(err) = hear_once(end, from, &pipe, &mut turn) {
            note(&format!("ear lost {:08x}, starting over", err.code().0));
            thread::sleep(Duration::from_millis(200));
        }
    }
}

fn listen(queue: Arc<Mutex<Queue>>, end: u64) {
    let _urgent = Urgent::enter();
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: `SOUND_PIPE_SDDL` is a static NUL-terminated UTF-16 string.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            SOUND_PIPE_SDDL,
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
    }
    .is_err()
    {
        // SAFETY: reads Win32 last error immediately after failure.
        note(&format!("no pipe: {}", unsafe { GetLastError().0 }));
        std::process::exit(1);
    }
    // SAFETY: `sd` was allocated by `ConvertStringSecurityDescriptorToSecurityDescriptorW`.
    let Some(sd_guard) = (unsafe { SecDescGuard::from_raw(sd) }) else {
        std::process::exit(1);
    };
    let sa = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd_guard.as_raw().0,
        bInheritHandle: FALSE,
    };

    // SAFETY: creates single-instance inbound named pipe `\\.\pipe\SeatSound`.
    let raw_pipe = unsafe {
        CreateNamedPipeW(
            PIPE_NAME,
            PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            0,
            1 << 16,
            0,
            Some(&sa),
        )
    };
    // SAFETY: `raw_pipe` is an owned pipe handle or `INVALID_HANDLE_VALUE`.
    let Some(pipe) = (unsafe { OwnedHandle::from_raw(raw_pipe) }) else {
        // SAFETY: reads Win32 last error after `CreateNamedPipeW`.
        note(&format!("no pipe: {}", unsafe { GetLastError().0 }));
        std::process::exit(1);
    };

    let mut raw_bytes = Vec::<u8>::new();
    let mut piece = Vec::<f32>::new();

    // SAFETY: `GetTickCount64` has no preconditions.
    while unsafe { GetTickCount64() } < end {
        // SAFETY: waits synchronously for a client connection on `pipe`.
        match unsafe { ConnectNamedPipe(pipe.as_raw(), None) } {
            Ok(()) => {}
            Err(err) if err.code() == ERROR_PIPE_CONNECTED.to_hresult() => {}
            Err(_) => {
                thread::sleep(Duration::from_millis(100));
                continue;
            }
        }
        note("connected");
        let mut hdr = [0u8; 4];
        while read_exact_sync(&pipe, &mut hdr) {
            let frames = u32::from_le_bytes(hdr);
            if frames > RATE {
                break;
            }
            if frames == 0 {
                queue.lock().unwrap_or_else(|e| e.into_inner()).rest();
                continue;
            }
            let byte_len = frames as usize * BLOCK as usize;
            raw_bytes.resize(byte_len, 0);
            if !read_exact_sync(&pipe, &mut raw_bytes) {
                break;
            }
            decode_pcm_f32(&raw_bytes, &mut piece);
            queue.lock().unwrap_or_else(|e| e.into_inner()).put(&piece);
        }
        queue.lock().unwrap_or_else(|e| e.into_inner()).rest();
        // SAFETY: resets pipe server state before next client connection.
        unsafe {
            let _ = DisconnectNamedPipe(pipe.as_raw());
        }
        note("disconnected");
    }
}

fn speak_once(
    end: u64,
    to: &str,
    queue: &Arc<Mutex<Queue>>,
    complained: &mut bool,
) -> windows::core::Result<()> {
    let Some(line) = tune(to, 0, 0)? else {
        if !*complained {
            note(&format!("no output like {to}"));
            *complained = true;
        }
        thread::sleep(Duration::from_millis(500));
        return Ok(());
    };
    *complained = false;

    // SAFETY: acquires `IAudioRenderClient` service from initialized `IAudioClient`.
    let voice: IAudioRenderClient = unsafe { line.client.GetService()? };
    let mut period = 0i64;
    // SAFETY: `period` is a valid out-pointer.
    unsafe { line.client.GetDevicePeriod(Some(&mut period), None)? };
    // SAFETY: queries stream latency in 100ns units.
    let delay = unsafe { line.client.GetStreamLatency()? };

    let beat = ((period * i64::from(RATE)) / 10_000_000) as u32;
    let keep = line.size.min(beat * 2);
    // SAFETY: `GetTickCount64` has no preconditions.
    let mut told = unsafe { GetTickCount64() };

    // SAFETY: pre-fills `keep` silent frames before starting playback.
    unsafe {
        let _ = voice.GetBuffer(keep)?;
        voice.ReleaseBuffer(keep, audclnt_silent_flag())?;
        line.client.Start()?;
    }
    note(&format!(
        "speaking to {}, beat {beat}, buffer {}, stream delay {} us",
        line.id,
        line.size,
        delay / 10
    ));

    // SAFETY: `GetTickCount64` has no preconditions.
    while unsafe { GetTickCount64() } < end {
        // SAFETY: waits for WASAPI buffer event up to 1000ms.
        if unsafe { WaitForSingleObject(line.beat.as_raw(), 1000) } == WAIT_TIMEOUT {
            return Err(Error::from(AUDCLNT_E_DEVICE_INVALIDATED));
        }
        // SAFETY: queries queued padding frames.
        let waiting = unsafe { line.client.GetCurrentPadding()? };
        if waiting < keep {
            let n = keep - waiting;
            // SAFETY: requests `n` frames from WASAPI render buffer and releases them after
            // writing `n * WAYS` floats.
            unsafe {
                let ptr = voice.GetBuffer(n)?;
                let out =
                    std::slice::from_raw_parts_mut(ptr.cast::<f32>(), n as usize * WAYS as usize);
                queue
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .take(out, n as usize);
                voice.ReleaseBuffer(n, 0)?;
            }
        }
        // SAFETY: `GetTickCount64` has no preconditions.
        let now = unsafe { GetTickCount64() };
        if now.saturating_sub(told) < 10_000 {
            continue;
        }
        told = now;
        let (gaps, jumps, trims, spare_ms) = {
            let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
            let (g, j, t) = q.take_stats();
            (g, j, t, q.cushion_ms())
        };
        if gaps != 0 || jumps != 0 || trims != 0 {
            note(&format!(
                "gaps {gaps}, jumps {jumps}, trims {trims}, spare {spare_ms} ms"
            ));
        }
    }
    Ok(())
}

pub(crate) fn speak(end: u64, to: &str) {
    let _urgent = Urgent::enter();
    let queue = Arc::new(Mutex::new(Queue::new()));
    let listener_queue = Arc::clone(&queue);
    thread::spawn(move || listen(listener_queue, end));

    let mut complained = false;
    // SAFETY: `GetTickCount64` has no preconditions.
    while unsafe { GetTickCount64() } < end {
        if let Err(err) = speak_once(end, to, &queue, &mut complained) {
            note(&format!("voice lost {:08x}, starting over", err.code().0));
            thread::sleep(Duration::from_millis(300));
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn sound_pipe_sddl_and_pcm_decoding_match_spec() {
        let sddl = unsafe { SOUND_PIPE_SDDL.to_string() }.unwrap();
        assert_eq!(sddl, "D:(D;;GA;;;NU)(A;;GA;;;SY)(A;;GA;;;OW)(A;;GRGW;;;IU)");
        let format_tag = SHAPE.wFormatTag;
        let channels = SHAPE.nChannels;
        let samples_per_sec = SHAPE.nSamplesPerSec;
        let block_align = SHAPE.nBlockAlign;
        let bits_per_sample = SHAPE.wBitsPerSample;
        assert_eq!(format_tag, 3);
        assert_eq!(channels, 2);
        assert_eq!(samples_per_sec, 48_000);
        assert_eq!(block_align, 8);
        assert_eq!(bits_per_sample, 32);

        let mut raw = Vec::new();
        raw.extend_from_slice(&0.5_f32.to_le_bytes());
        raw.extend_from_slice(&(-0.25_f32).to_le_bytes());
        let mut out = Vec::new();
        decode_pcm_f32(&raw, &mut out);
        assert_eq!(out, vec![0.5_f32, -0.25_f32]);
    }
}
