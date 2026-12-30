use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use seat_core::audio_queue::{AudioQueue, INITIAL_SPARE, JUMP_LIMIT, MOST, MS, STEP_SPARE, WAYS};
use seat_core::config::SeatConfig;
use seat_core::edid::{edid_name, edid_size, parse_edid, EdidInfo};
use seat_core::hid::{Lamps, Layout};
use seat_core::keymap::{
    apply_actions, diff_report, is_modifier_usage, key_code, mouse_button_flag, scan_of, turn,
    InputAction, InputSink, DOWN, EXTENDED, MOUSE_MOVE, USAGE_PAN, USAGE_WHEEL, USAGE_X, USAGE_Y,
    WHEEL_HORIZONTAL, WHEEL_VERTICAL,
};
use seat_core::protocol::{Board, DoorCommand, Phase};
use seat_core::state::{Changed, Setting};

fn check(layout: &Layout, pressed: &mut HashSet<u32>, report: &[u8], expected: &[u32]) {
    let mut axes = HashMap::new();
    assert!(
        layout.decode(report, pressed, &mut axes),
        "decode returned false for report {report:02x?}"
    );
    let expected_set: HashSet<u32> = expected.iter().copied().collect();
    assert_eq!(
        *pressed, expected_set,
        "report {report:02x?}: got {pressed:x?}, expected {expected_set:x?}"
    );
}

#[test]
fn alloy_fps() {
    // HyperX Alloy FPS (0951:16B7), report 9. Eight modifiers, 104 key bits and one padding byte.
    let layout = Layout::parse(&[
        0x05, 0x01, 0x09, 0x06, 0xa1, 0x01, 0x85, 0x09, 0x95, 0x70, 0x75, 0x01, 0x15, 0x00, 0x25,
        0x01, 0x05, 0x07, 0x19, 0xe0, 0x29, 0xe7, 0x19, 0x00, 0x29, 0x67, 0x81, 0x02, 0x95, 0x08,
        0x75, 0x01, 0x81, 0x01, 0xc0,
    ]);
    assert!(layout.has_ids());
    let mut pressed = HashSet::new();
    let mut report = [0u8; 16];
    report[0] = 9;

    report[5] = 0x04; // W
    check(&layout, &mut pressed, &report, &[0x7001a]);

    report[1] = 0x03;
    report[2] = 0x90;
    report[4] = 0x40; // Add left Ctrl, left Shift, A, D and S.
    check(
        &layout,
        &mut pressed,
        &report,
        &[0x700e0, 0x700e1, 0x7001a, 0x70004, 0x70007, 0x70016],
    );

    report[1] = 0;
    report[2] = 0;
    report[4] = 0;
    check(&layout, &mut pressed, &report, &[0x7001a]);

    report[5] = 0;
    check(&layout, &mut pressed, &report, &[]);

    for bit in 0..112u32 {
        let index = 1 + (bit as usize) / 8;
        report[index] = 1 << (bit % 8);
        let expected = if bit < 8 {
            0x700e0 + bit
        } else {
            0x70000 + bit - 8
        };
        check(&layout, &mut pressed, &report, &[expected]);
        report[index] = 0;
        check(&layout, &mut pressed, &report, &[]);
    }
}

#[test]
fn alloy_fps_6kro_and_nkro() {
    // Combined multi-report keyboard: Report ID 1 = 6KRO, Report ID 4 = NKRO.
    let layout = Layout::parse(&[
        // Report ID 1: 8 modifiers + 1 reserved byte + 6-key array
        0x05, 0x01, 0x09, 0x06, 0xa1, 0x01, 0x85, 0x01, 0x05, 0x07, 0x19, 0xe0, 0x29, 0xe7, 0x15,
        0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x08, 0x81, 0x02, 0x75, 0x08, 0x95, 0x01, 0x81, 0x01,
        0x19, 0x00, 0x29, 0x67, 0x15, 0x00, 0x25, 0x67, 0x75, 0x08, 0x95, 0x06, 0x81, 0x00, 0xc0,
        // Report ID 4: 8 modifiers + 104 NKRO key bits
        0x05, 0x01, 0x09, 0x06, 0xa1, 0x01, 0x85, 0x04, 0x05, 0x07, 0x15, 0x00, 0x25, 0x01, 0x75,
        0x01, 0x95, 0x08, 0x19, 0xe0, 0x29, 0xe7, 0x81, 0x02, 0x95, 0x68, 0x75, 0x01, 0x19, 0x00,
        0x29, 0x67, 0x81, 0x02, 0xc0,
    ]);
    assert!(layout.has_ids());
    let mut pressed = HashSet::new();

    // 6KRO: LCtrl + LAlt + A (0x04) + 1 (0x1e)
    check(
        &layout,
        &mut pressed,
        &[0x01, 0x05, 0x00, 0x04, 0x1e, 0x00, 0x00, 0x00, 0x00],
        &[0x700e0, 0x700e2, 0x70004, 0x7001e],
    );

    // NKRO: LCtrl (0xe0) + A (0x04) + S (0x16) + Tab (0x2b)
    let mut nkro = [0u8; 15];
    nkro[0] = 0x04;
    nkro[1] = 0x01; // 0x700e0
    nkro[2] = 0x10; // 0x70004
    nkro[4] = 0x40; // 0x70016
    nkro[7] = 0x08; // 0x7002b
    check(
        &layout,
        &mut pressed,
        &nkro,
        &[0x700e0, 0x70004, 0x70016, 0x7002b],
    );

    // Unknown report ID returns false without mutating pressed/axes.
    let mut axes = HashMap::new();
    assert!(!layout.decode(&[0x02, 0xff], &mut pressed, &mut axes));
    assert_eq!(pressed, HashSet::from([0x700e0, 0x70004, 0x70016, 0x7002b]));
    assert!(axes.is_empty());
}

#[test]
fn other_layouts_mixed_six_side_mouse() {
    let mut pressed = HashSet::new();

    // An explicit usage, a range, then another explicit usage in one input.
    let mixed = Layout::parse(&[
        5, 7, 9, 0xe1, 0x19, 4, 0x29, 5, 9, 0x2c, 0x75, 1, 0x95, 4, 0x81, 2,
    ]);
    check(&mixed, &mut pressed, &[0x05], &[0x700e1, 0x70005]);
    check(&mixed, &mut pressed, &[0x0a], &[0x70004, 0x7002c]);
    check(&mixed, &mut pressed, &[0], &[]);

    // A conventional modifier bitmap, reserved byte and six-key array.
    let six = Layout::parse(&[
        5, 7, 0x19, 0xe0, 0x29, 0xe7, 0x75, 1, 0x95, 8, 0x81, 2, 0x75, 8, 0x95, 1, 0x81, 1, 0x19,
        0, 0x29, 0x67, 0x95, 6, 0x81, 0,
    ]);
    check(
        &six,
        &mut pressed,
        &[2, 0, 0x1a, 4, 0, 0, 0, 0],
        &[0x700e1, 0x7001a, 0x70004],
    );
    check(&six, &mut pressed, &[0; 8], &[]);

    // Mouse interface of HyperX Alloy Core RGB (03F0:0391): three buttons declared, five sent.
    let side = Layout::parse(&[
        5, 9, 0x19, 1, 0x29, 3, 0x15, 0, 0x25, 1, 0x95, 5, 0x75, 1, 0x81, 2,
    ]);
    check(&side, &mut pressed, &[0x1c], &[0x90003, 0x90004, 0x90005]);
    check(&side, &mut pressed, &[0], &[]);

    // Mouse button usages must not carry over to the next input (relative X and Y).
    let mouse = Layout::parse(&[
        5, 9, 0x19, 1, 0x29, 8, 0x75, 1, 0x95, 8, 0x81, 2, 5, 1, 9, 0x30, 9, 0x31, 0x15, 0x81,
        0x75, 8, 0x95, 2, 0x81, 6,
    ]);
    let mut axes = HashMap::new();
    assert!(mouse.decode(&[5, 12, 0xfe], &mut pressed, &mut axes));
    assert_eq!(pressed, HashSet::from([0x90001, 0x90003]));
    assert_eq!(axes.get(&USAGE_X), Some(&12));
    assert_eq!(axes.get(&USAGE_Y), Some(&-2));

    // Mouse with Report ID, 5 buttons, X/Y, vertical wheel (0x10038), and horizontal pan (0xC0238).
    let wheel_mouse = Layout::parse(&[
        0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x85, 0x02, 0x05, 0x09, 0x19, 0x01, 0x29, 0x05, 0x15,
        0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x05, 0x81, 0x02, 0x75, 0x03, 0x95, 0x01, 0x81, 0x01,
        0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x09, 0x38, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95,
        0x03, 0x81, 0x06, 0x05, 0x0c, 0x0a, 0x38, 0x02, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95,
        0x01, 0x81, 0x06, 0xc0,
    ]);
    let mut wheel_pressed = HashSet::new();
    let mut wheel_axes = HashMap::new();
    assert!(wheel_mouse.decode(
        &[0x02, 0x15, 0x0a, 0xfb, 0xff, 0x02],
        &mut wheel_pressed,
        &mut wheel_axes
    ));
    assert_eq!(wheel_pressed, HashSet::from([0x90001, 0x90003, 0x90005]));
    assert_eq!(wheel_axes.get(&USAGE_X), Some(&10));
    assert_eq!(wheel_axes.get(&USAGE_Y), Some(&-5));
    assert_eq!(wheel_axes.get(&USAGE_WHEEL), Some(&-1));
    assert_eq!(wheel_axes.get(&USAGE_PAN), Some(&2));
}

#[test]
fn keymap_scans_turns_and_diff_order() {
    // Scancode lookup across letters, rest, upper (incl. extended & Pause=0), and modifiers.
    assert_eq!(scan_of(0x70004), 0x1e); // A
    assert_eq!(scan_of(0x7001d), 0x2c); // Z
    assert_eq!(scan_of(0x7001e), 0x02); // 1
    assert_eq!(scan_of(0x7002c), 0x39); // Space
    assert_eq!(scan_of(0x70039), 0x3a); // CapsLock
    assert_eq!(scan_of(0x7003a), 0x3b); // F1
    assert_eq!(scan_of(0x70046), 0xe037); // PrintScreen
    assert_eq!(scan_of(0x70048), 0); // Pause (ignored)
    assert_eq!(scan_of(0x70049), 0xe052); // Insert
    assert_eq!(scan_of(0x70058), 0xe01c); // Keypad Enter
    assert_eq!(scan_of(0x70065), 0xe05d); // Application
    assert_eq!(scan_of(0x70066), 0); // Out of upper table
    assert_eq!(scan_of(0x700e0), 0x1d); // LCtrl
    assert_eq!(scan_of(0x700e3), 0xe05b); // LWin
    assert_eq!(scan_of(0x700e7), 0xe05c); // RWin
    assert_eq!(scan_of(0x90001), 0); // Wrong usage page

    assert_eq!(key_code(0x1e), 0x1e);
    assert_eq!(key_code(0xe05b), EXTENDED | 0x5b);
    assert_eq!(key_code(0xe01d), EXTENDED | 0x1d);

    for (idx, flag) in [0x1000u16, 0x2000, 0x4000, 0x0001, 0x0002]
        .into_iter()
        .enumerate()
    {
        assert_eq!(mouse_button_flag(0x90001 + idx as u32), Some(flag));
    }
    assert_eq!(mouse_button_flag(0x90000), None);
    assert_eq!(mouse_button_flag(0x90006), None);
    assert_eq!(mouse_button_flag(0x70004), None);

    assert!(is_modifier_usage(0x700e0));
    assert!(is_modifier_usage(0x700e7));
    assert!(!is_modifier_usage(0x70004));
    assert!(!is_modifier_usage(0x700e8));
    assert!(!is_modifier_usage(0x900e0));

    // Wheel turn encoding & clamping to [-255..255].
    assert_eq!(turn(0), 0);
    assert_eq!(turn(1), 120);
    assert_eq!(turn(2), 240);
    assert_eq!(turn(3), 255);
    assert_eq!(turn(i32::MAX), 255);
    assert_eq!(turn(-1), 0x100 | 0x88);
    assert_eq!(turn(-2), 0x100 | 0x10);
    assert_eq!(turn(-3), 0x100 | 0x01);
    assert_eq!(turn(i32::MIN), 0x100 | 0x01);

    // diff_report exact order: MouseMove -> releases -> modifier-first presses -> wheel -> pan.
    let prev = HashSet::from([0x70007, 0x90002]);
    let now = HashSet::from([0x70016, 0x700e1, 0x700e0, 0x70048, 0x90001]);
    let axes = HashMap::from([
        (USAGE_X, -3),
        (USAGE_Y, 7),
        (USAGE_WHEEL, 1),
        (USAGE_PAN, -1),
    ]);

    let actions = diff_report(&prev, &now, &axes);
    assert_eq!(
        actions,
        [
            InputAction::MouseMove { x: -3, y: 7 },
            InputAction::Key {
                code: 0x20,
                down: false,
            },
            InputAction::MouseButton { flags: 0x2000 },
            InputAction::Key {
                code: 0x1d,
                down: true,
            },
            InputAction::Key {
                code: 0x2a,
                down: true,
            },
            InputAction::Key {
                code: 0x1f,
                down: true,
            },
            InputAction::MouseButton {
                flags: 0x1000 | DOWN,
            },
            InputAction::Wheel {
                flags: WHEEL_VERTICAL | 120,
            },
            InputAction::Wheel {
                flags: WHEEL_HORIZONTAL | 0x188,
            },
        ]
    );
}

#[derive(Default)]
struct MockSink {
    events: Mutex<Vec<String>>,
    fail_wheel: bool,
}

impl InputSink for MockSink {
    fn send_mouse(&self, flags: u16, x: i16, y: i16) -> i32 {
        self.events
            .lock()
            .unwrap()
            .push(format!("mouse:{flags:#06x}:{x}:{y}"));
        1
    }

    fn send_wheel(&self, flags: u16) -> i32 {
        self.events
            .lock()
            .unwrap()
            .push(format!("wheel:{flags:#06x}"));
        i32::from(!self.fail_wheel)
    }

    fn send_key(&self, scan: u32, down: bool, repeat: bool) -> i32 {
        self.events
            .lock()
            .unwrap()
            .push(format!("key:{scan:#x}:{down}:{repeat}"));
        1
    }

    fn set_lights_callback(&self, cb: Box<dyn Fn(u16) + Send + Sync>) {
        cb(0x05);
    }
}

#[test]
fn apply_actions_invokes_sink_and_counts_successes() {
    let sink = MockSink {
        events: Mutex::new(Vec::new()),
        fail_wheel: true,
    };
    let down_left = 0x1000 | DOWN;
    let wheel_up = WHEEL_VERTICAL | 120;
    let actions = [
        InputAction::MouseMove { x: 4, y: -2 },
        InputAction::MouseButton { flags: down_left },
        InputAction::Key {
            code: 0x11d,
            down: true,
        },
        InputAction::Wheel { flags: wheel_up },
    ];
    let sent = apply_actions(&sink, &actions);
    assert_eq!(sent, 3);
    assert_eq!(
        sink.events.lock().unwrap().as_slice(),
        [
            format!("mouse:{MOUSE_MOVE:#06x}:4:-2"),
            format!("mouse:{down_left:#06x}:0:0"),
            "key:0x11d:true:false".to_string(),
            format!("wheel:{wheel_up:#06x}"),
        ]
    );

    let received_lights = Arc::new(Mutex::new(None));
    let slot = Arc::clone(&received_lights);
    sink.set_lights_callback(Box::new(move |flags| {
        *slot.lock().unwrap() = Some(flags);
    }));
    assert_eq!(*received_lights.lock().unwrap(), Some(0x05));
}

#[test]
fn lamps_find_and_encode_leds() {
    // No report ID -> report_id = 0, single-byte LED report.
    let no_id = [0x05, 0x08, 0x95, 0x03, 0x75, 0x01, 0x91, 0x02];
    assert_eq!(Lamps::find(&no_id), Some(0));
    assert_eq!(Lamps::encode_leds(0, 0), [0x00]);
    assert_eq!(Lamps::encode_leds(0, 1), [0x04]);
    assert_eq!(Lamps::encode_leds(0, 2), [0x01]);
    assert_eq!(Lamps::encode_leds(0, 4), [0x02]);
    assert_eq!(Lamps::encode_leds(0, 7), [0x07]);

    // Explicit report ID = 9 -> 2-byte LED report [9, hid].
    let with_id = [
        0x05, 0x01, 0x09, 0x06, 0xa1, 0x01, 0x85, 0x09, 0x05, 0x08, 0x91, 0x02, 0xc0,
    ];
    assert_eq!(Lamps::find(&with_id), Some(9));
    assert_eq!(Lamps::encode_leds(9, 5), [9, 0x06]);

    // Skipping long item before LED output still works.
    let with_long_item = [0xfe, 0x02, 0x00, 0xaa, 0xbb, 0x05, 0x08, 0x91, 0x02];
    assert_eq!(Lamps::find(&with_long_item), Some(0));

    // Output on non-LED page or Input on LED page returns None.
    assert_eq!(Lamps::find(&[0x05, 0x07, 0x91, 0x02]), None);
    assert_eq!(Lamps::find(&[0x05, 0x08, 0x81, 0x02]), None);
}

#[test]
fn malformed_and_truncated_hid_descriptors_do_not_panic() {
    // Empty and truncated descriptors.
    for desc in [
        &[][..],
        &[0xfe],
        &[0xfe, 0xff, 0x01, 0x05, 0x07],
        &[0x05],
        &[0x18, 0x00],
        &[0x27, 0x01, 0x00],
        &[0xb4, 0xb4], // Unmatched Pop
    ] {
        let layout = Layout::parse(desc);
        let mut pressed = HashSet::new();
        let mut axes = HashMap::new();
        assert!(!layout.decode(&[], &mut pressed, &mut axes));
        let _ = layout.decode(&[0x00, 0x01], &mut pressed, &mut axes);
        let _ = Lamps::find(desc);
    }

    // Push/Pop restores saved page, min, size, id, and count.
    let push_pop = Layout::parse(&[
        0x05, 0x07, 0x75, 0x01, 0x95, 0x02, 0xa4, // Push (page=7, size=1, count=2)
        0x05, 0x09, 0x75, 0x08, 0x95, 0x04, 0xb4, // Pop back to page=7, size=1, count=2
        0x19, 0x04, 0x29, 0x05, 0x81, 0x02,
    ]);
    let mut pressed = HashSet::new();
    check(&push_pop, &mut pressed, &[0x03], &[0x70004, 0x70005]);

    // Huge ReportCount must not OOM or panic.
    let huge = Layout::parse(&[
        0x05, 0x07, 0x19, 0x00, 0x29, 0x67, 0x75, 0x01, 0x97, 0xff, 0xff, 0xff, 0x7f, 0x81, 0x02,
    ]);
    assert_eq!(huge.fields().len(), 1);
    let mut axes = HashMap::new();
    assert!(huge.decode(&[0x10], &mut pressed, &mut axes));
    assert!(pressed.contains(&0x70004));
}

#[test]
fn audio_queue_and_edid_smoke() {
    // AudioQueue: buffer, play, starve/fade, grow spare on gap, and jump on backlog.
    let mut q = AudioQueue::new();
    let need = 10 * MS;
    q.put(&vec![0.5_f32; (need + INITIAL_SPARE) * WAYS]);
    let mut out = vec![0.0_f32; need * WAYS];
    q.take(&mut out, need);
    assert!(q.is_playing());
    assert!(out.iter().all(|&s| (s - 0.5).abs() < 1e-6));

    // Odd trailing sample is ignored safely; consuming remaining 12ms -> 2ms -> starves.
    q.put(&[0.25]);
    assert_eq!(q.buffered_frames(), INITIAL_SPARE);
    q.take(&mut out, need);
    q.take(&mut out, need);
    assert!(!q.is_playing());
    assert!(q.is_starved());
    assert_eq!(out[(2 * MS - 1) * WAYS], 0.0);

    q.put(&vec![0.5_f32; MS * WAYS]);
    assert_eq!(q.gaps(), 1);
    assert_eq!(q.spare_frames(), INITIAL_SPARE + STEP_SPARE);
    assert!(q.spare_frames() <= MOST);

    // Resume playback, then jump when backlog exceeds JUMP_LIMIT.
    q.put(&vec![0.5_f32; (need + q.spare_frames() - MS) * WAYS]);
    q.take(&mut out, need);
    assert!(q.is_playing());
    q.put(&vec![0.5_f32; (need + JUMP_LIMIT + 2 * MS) * WAYS]);
    q.take(&mut out, need);
    assert_eq!(q.jumps(), 1);

    // EDID: truncated, valid with name, valid without name.
    assert_eq!(parse_edid(&[0u8; 64]), EdidInfo::default());

    let mut edid = [0u8; 128];
    edid[54] = 0x02;
    edid[55] = 0x3a;
    edid[56] = 0x80; // 1920 = 0x780
    edid[58] = 0x70;
    edid[59] = 0x38; // 1080 = 0x438
    edid[61] = 0x40;
    assert_eq!(edid_size(&edid), Some((1920, 1080)));
    assert_eq!(edid_name(&edid), None);

    edid[72] = 0;
    edid[73] = 0;
    edid[75] = 0xfc;
    edid[77..90].copy_from_slice(b"Dell U2723QE\n");
    let info = parse_edid(&edid);
    assert_eq!(info.name.as_deref(), Some("Dell U2723QE"));
    assert_eq!(info.width, Some(1920));
    assert_eq!(info.height, Some(1080));
}

#[test]
fn config_state_and_protocol_smoke() {
    let raw = concat!(
        r#"{"user":"Player2","monitor":"AOC","size":"2560x1440","#,
        r#""scale":null,"tune":"gfx=1 ear=0"}"#
    );
    let cfg = SeatConfig::from_json_str(raw).unwrap();
    assert_eq!(cfg.scale, 100);
    assert!(!cfg.own_sound());
    assert_eq!(cfg.knob("gfx", 0), 1);
    assert_eq!(cfg.parse_size().unwrap(), (2560, 1440));

    let board = Board::new();
    board.show(Phase::Opening, "Signing in\nnext");
    assert_eq!(
        board.wait_since(1, Duration::ZERO),
        Some((2, "Opening|Signing in next".to_string()))
    );
    assert_eq!(
        DoorCommand::parse("test load 42"),
        Some(DoorCommand::Test { load: Some(42) })
    );

    let tmp_dir = std::env::temp_dir().join(format!("seat-core-it-{}", std::process::id()));
    let state_path = tmp_dir.join("changed.json");
    let changed = Changed {
        devices: vec!["0951:16B7".to_string()],
        settings: vec![Setting {
            path: "SOFTWARE\\Test".to_string(),
            name: "Flag".to_string(),
            value: None,
        }],
        children: false,
        boot: 5,
        session: 2,
        owner: 1,
    };
    changed.write_atomic(&state_path).unwrap();
    assert_eq!(Changed::read(&state_path).unwrap(), Some(changed));
    Changed::forget(&state_path).unwrap();
    let _ = std::fs::remove_dir_all(&tmp_dir);
}
