# For AI agents: what this is and how to set it up

second-seat lets a second person work or play at the same Windows 11 PC with their own monitor, keyboard, mouse, sound and
Windows account. [README.md](README.md) explains the design and the limits, [FINDINGS.md](FINDINGS.md) explains why it is built this way.
The steps below work by hand too.

**Nobody keeps the versions in this file up to date.** They are what worked in December 2026, not requirements. For every step
you get a goal, a way to check it, and what usually goes wrong. Look at what the PC already has, get what is missing from its
official source, and if something here no longer matches the world (a new FreeRDP, a renamed package, a moved file), adapt it and
go by the check, not by the letter.

Worked together: Windows 11 Pro 26300.9974 to 26300.10248, Visual Studio 2022 Build Tools, FreeRDP 3.35.0, OpenSSL 3.6.5, zlib 1.3.2.
OpenSSL 4.1.1 builds too; we have not run it.

## 0. Talk to the person first

If `Get-Service Seat` finds a service, the program is already installed, and installing with a new `seat.json` replaces its settings. Ask first.

You are about to install a service that runs as SYSTEM, signs in a second account and takes a keyboard and a mouse away from
Windows while the seat is open. Tell them that, and settle these with them, because you cannot know the answers:

- **Which keyboard and mouse belong to the second seat.** Do not guess from the device list: many mice also show up as keyboards.
  List the devices, ask the person to unplug one, list again.
- **Which monitor and which sound output** belong to it. The monitor should be plugged into the graphics card that will run the
  seat's games: Settings > System > Display > Advanced display names the card of each monitor.
- **Which Windows account** the second person uses. It must be a local account, not the current one, with a non-empty password.
- Do they play games with a kernel anti-cheat? Not tested here, the risk is theirs.

If the wrong keyboard is taken: closing the seat, restarting the `Seat` service or rebooting gives every device back.

**The short way.** If the person just wants it to work, they need no build: `SecondSeatSetup.exe` from github.com/cziberpv/second-seat/releases
asks the same questions in a window and finds the mouse and the keyboard by itself. Then go to step 7. Steps 1 to 6 are for building it yourself.

## 1. Tools

Goal: Rust toolchain (stable, `x86_64-pc-windows-msvc`), LLVM (`libclang.dll` for `freerdp-sys` bindgen), Visual Studio Build Tools (MSVC linker, CMake, Ninja), git.

Check:
- `cargo --version` and `rustc --version` print the installed Rust toolchain (`rust-toolchain.toml` selects `stable`).
- `C:\Program Files\LLVM\bin\libclang.dll` exists (or `LIBCLANG_PATH` points to its folder).
- `vswhere.exe -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`
  (in `%ProgramFiles(x86)%\Microsoft Visual Studio\Installer`) prints a folder.

Missing: install Rust via `rustup`, install LLVM (`winget install LLVM.LLVM` or `choco install llvm`), and install Visual Studio Build Tools
with the "Desktop development with C++" workload (brings the MSVC linker, CMake, and Ninja needed by `build-freerdp.cmd` and Rust MSVC builds).

## 2. FreeRDP

Goal: `freerdp\dist` with `include`, `lib` and `bin`, built from source with our patch.

1. Unpack a FreeRDP 3.x source release (github.com/FreeRDP/FreeRDP/releases) into `freerdp\freerdp-<version>`.
2. Apply `freerdp.patch` inside it (`git apply` or `patch -p1`). If it does not apply to a newer version, first look whether upstream
   already has the change, then redo it by hand:
   - `libfreerdp/core/childsession.c`, **needed**: the pipe is opened overlapped, but the write passes no `OVERLAPPED`, while a read is
     always pending on the same handle. The write gets its own event and waits with `GetOverlappedResult`.
   - `channels/rdpsnd/client/winmm/rdpsnd_winmm.c`, optional: picks the output device by name. Used only with `ear=0`, the old sound path.
3. Put x64 MSVC builds of OpenSSL and zlib into `freerdp\ssl` as `include`, `lib`, `bin`. Any source will do. We took the conda-forge
   packages `openssl`, `zlib` and `libzlib` for win-64 (their `Library` folder has exactly this layout); vcpkg should do too, we have not tried it.
4. Run `.\build-freerdp.cmd`. It ends with `BUILT` after a few minutes. `'vswhere.exe' is not recognized` on the way comes from Visual Studio's
   own script and is harmless.

Goes wrong: CMake cannot find OpenSSL or zlib (look at the layout of `ssl`), or an option was renamed in a newer FreeRDP (the options in
`build-freerdp.cmd` only switch off what we do not need; drop the one it complains about).

## 3. Build

Run `.\build.cmd`. It ends with `BUILT`. Goal: `dist` with `Seat.exe`, `seatview.exe`, `seateye.exe`, `Setup.exe`, `THIRD-PARTY.txt`,
and the FreeRDP/OpenSSL/zlib libraries (`Seat.exe` links FreeRDP 3.x directly via Rust FFI without `seatlink.dll`), and
`SecondSeatSetup.exe`, which carries all of `dist` inside.

Check that `freerdp3.dll` (and `freerdp-client3.dll`, `winpr3.dll`) finds everything it needs. `0` means a DLL is missing in `dist`, usually zlib or OpenSSL under another name:

```powershell
Add-Type -Name N -Namespace W -MemberDefinition '[DllImport("kernel32", CharSet = CharSet.Unicode)] public static extern IntPtr LoadLibraryEx(string path, IntPtr file, uint flags);'
[W.N]::LoadLibraryEx("$PWD\dist\freerdp3.dll", [IntPtr]::Zero, 8)
```

## 4. The second account

The setup creates it if there is no account with this name. In our test VM the seat opened with a brand-new account right away. If Windows
shows its first-run screens instead, the person signs in to it once the normal way and **signs out**, not just switches back.

## 5. seat.json

The person can run `SecondSeatSetup.exe` and choose everything in its window. To do it without the window, copy `seat.example.json` to `seat.json`.

| Key | Meaning | Where to find it |
|---|---|---|
| `user`, `password` | The second account. The setup encrypts the password (DPAPI, readable by administrators) and deletes this file. Let the person type it in themselves | |
| `monitor` | A unique part of the monitor's device path, such as `AOC2790` | `Get-PnpDevice -Class Monitor -PresentOnly`, second part of `InstanceId`. For two identical monitors take the `UID…` at its end |
| `size`, `scale` | The seat's resolution and desktop scale in percent | The recommended values in Settings > Display with that monitor selected, or ask |
| `devices` | `vid:pid` of the seat's keyboard and mouse, USB only. Each must match exactly one connected device, so two identical mice will not do | `Get-PnpDevice -Class Mouse,Keyboard -PresentOnly`, `VID_` and `PID_` in `InstanceId` |
| `sound` | A unique part of the output's name. Empty: the default output of the PC | `Get-PnpDevice -Class AudioEndpoint -PresentOnly`. If two outputs have the same name, rename one in Settings > Sound |
| `tune` | Leave `gfx=1 ack=1`. Other values crashed things, see FINDINGS | |
| `hold`, `games` | Optional: while one of `games` runs in the seat, the file `hold` exists. For pausing background GPU jobs | |

## 6. Install

In the first person's own session, one UAC prompt:

```powershell
(Start-Process "$PWD\SecondSeatSetup.exe" "/quiet `"$PWD\seat.json`"" -Wait -PassThru).ExitCode; Get-Content "$env:TEMP\second-seat-setup.log"
```

It ends with `0` and `installed`, and a tray icon appears. `/quiet` without a file updates the program and keeps the settings; close the seat first.

## 7. Open it and check

The tray icon opens and closes the seat. You can do the same, from the first person's session:

```powershell
function Send-Seat([string]$Command) {
    $pipe = New-Object IO.Pipes.NamedPipeClientStream '.', 'seat', 'InOut'; $pipe.Connect(3000)
    $in = New-Object IO.StreamReader $pipe; $out = New-Object IO.StreamWriter $pipe; $out.AutoFlush = $true
    $in.ReadLine()
    if ($Command) { $out.WriteLine($Command); do { $line = $in.ReadLine(); $line } until ($line -match '^(Open|Closed|Failed)\|') }
    $pipe.Dispose()
}
Send-Seat          # current state: Closed|
Send-Seat open     # ends with Open| after about 10 seconds. Only when closed
Send-Seat close    # signs the second person out, warn them
```

It works when `C:\ProgramData\Seat\service.log` says `open in session N on <monitor>`, `log\show.log` keeps counting `shown` while something
moves in the seat, and the person confirms the rest: their mouse and keyboard act only on the second monitor, sound comes out of the
second headphones. Only a human can check that. Ask.

After `Send-Seat close` the log must say `restored` and `closed`, and the keyboard and mouse must work in the first session again.

## 8. When it does not open

Read `service.log` first, then `log\link.log` and `log\freerdp.log`.

| In the log | Meaning | Do |
|---|---|---|
| `Looking for the monitor`, `Signing in as …`, `Waiting for the desktop`, `Taking the mouse and keyboard`, `Starting input and picture` | The steps, in this order | The last one shows where it stopped |
| `Monitor … not found` | | It is off, or `monitor` is wrong |
| `Windows did not let … in, code …` | Windows refused the sign-in | Check the password by signing in normally. If it is right, look at event 226 in *Microsoft-Windows-RemoteDesktopServices-RdpCoreTS/Operational*: `0x80070005` means this Windows build does not allow another user in a child session. Update Windows |
| `… code 0002000c` | Remote Desktop Services do not listen yet | Wait a little after a reboot, try again |
| `The desktop did not appear` | | See step 4 |
| `found N devices, need exactly one` | `devices` matches none or several | Fix the `vid:pid`, or use another device |
| `did not return`, `Windows did not take back` | A device was not given back | Replug it, restart the `Seat` service. By hand: remove the device in Device Manager, scan for hardware changes |
| `The service is not responding` (tray) | It is not running | `Get-Service Seat`, start it. If `Seat.exe` is gone, Defender took it, see README. Whether to allow it is the person's decision |

`C:\ProgramData\Seat\seat.json` holds the settings after the install and can be edited there while the seat is closed.

Uninstall: Settings > Apps, or `SecondSeatSetup.exe /remove /quiet`. It leaves the account in *Remote Desktop Users* and leaves the account itself.

Stuck, or fixed something others will hit too? Open an issue or a pull request at github.com/cziberpv/second-seat with the Windows build, the end of
`service.log` and what you changed. Remove account names from the logs first, and ask the person before posting.

## Working on the code

| Path | What it does |
|---|---|
| `crates/seat-core/src/*` | `SeatConfig`, atomic `changed.json`, pipe `Board`/`Phase`, logger, HID descriptor parser & keymap, audio `Queue`, EDID parser |
| `crates/seat-win/src/*` | Win32 RAII handles, named pipes & SDDL/ACLs, child sessions, `CreateProcessAsUserW`, registry, DPAPI, ACLs, SCM |
| `crates/seat-usb/src/*` | Mouse and keyboard: switching to WinUSB and back, WinUSB HID reader, key repeat, LEDs, presence/wake |
| `crates/freerdp-sys/*`, `crates/seat-rdp/src/*` | Direct FreeRDP 3.x / WinPR 3 Rust FFI (`bindgen`) and child-session RDP client worker (`Seat.exe link`) |
| `crates/seat/src/*` | `Seat.exe`: service (`service.rs`), pipe door (`door.rs`), tray icon (`tray.rs`), `hold` file watcher (`pause.rs`) |
| `crates/seatview/src/*` | `seatview.exe`: `send` and `show` (D3D11/DXGI picture), `apart` and `back` (monitor layout), `hear` and `speak` (WASAPI sound) |
| `crates/seateye/src/main.rs` | `seateye.exe`: test helper that records what arrives inside the seat |
| `crates/seat-setup/src/*` | `Setup.exe` / `SecondSeatSetup.exe`: Win32 GUI, hardware discovery, account setup, install, `/quiet`, `/remove` |
| `assets/seat.ico`, `assets/setup.manifest` | Application icon and UAC / Per-Monitor DPI v2 / Common Controls v6 manifest |
| `tests/input.cmd`, `crates/seat-core/tests/input_tests.rs` | Checks how HID reports become keys and buttons. Needs neither the service nor a keyboard |

Whatever the program changes in Windows goes into `changed.json` **before** it is changed. That is what makes it safe to crash. Keep it that way.
