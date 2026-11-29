use super::*;

#[test]
fn rumble_parameters_match_the_sdk_layout() {
    // GameInputRumbleParams: four floats, low and high frequency first.
    assert_eq!(std::mem::size_of::<Rumble>(), 16);
    assert_eq!(std::mem::align_of::<Rumble>(), 4);
    assert_eq!(std::mem::offset_of!(Rumble, high_frequency), 4);
    assert_eq!(std::mem::offset_of!(Rumble, right_trigger), 12);
}

#[test]
fn rumble_drives_the_xinput_motors() {
    let speeds = |low, high| {
        let v = vibration(Some(&Rumble {
            low_frequency: low,
            high_frequency: high,
            left_trigger: 1.0,
            right_trigger: 1.0,
        }));
        (v.wLeftMotorSpeed, v.wRightMotorSpeed)
    };
    assert_eq!(speeds(1.0, 0.0), (65535, 0));
    assert_eq!(speeds(0.0, 1.0), (0, 65535));
    assert_eq!(speeds(0.5, 0.25), (32768, 16384));
    assert_eq!(speeds(2.0, -1.0), (65535, 0), "clamped");
    assert_eq!(speeds(f32::NAN, f32::INFINITY), (0, 0), "not finite");
    let stop = vibration(None);
    assert_eq!((stop.wLeftMotorSpeed, stop.wRightMotorSpeed), (0, 0));
}

#[test]
fn auto_confirm_pulses_after_grace_and_latches_done() {
    let mut ac = AutoConfirm { event: 0, armed_at: None, done: false };
    assert_eq!(ac.step(100, false, 0), (false, false));
    assert_eq!(ac.step(1_000_000, true, 0), (true, false));
    assert_eq!(ac.step(1_499_999, true, 0), (true, false));
    assert_eq!(ac.step(1_500_000, true, 0), (true, true));
    assert_eq!(ac.step(1_599_999, true, 0), (true, true));
    assert_eq!(ac.step(1_600_000, true, 0), (true, false));
    assert_eq!(ac.step(2_000_000, true, 0), (true, true));
    assert_eq!(ac.step(2_050_000, false, 0), (false, false));
    assert_eq!(ac.step(2_100_000, true, 0), (false, false));
}

#[test]
fn auto_confirm_stops_on_real_input_or_timeout() {
    let mut by_input = AutoConfirm { event: 0, armed_at: None, done: false };
    assert_eq!(by_input.step(10, true, 0), (true, false));
    assert_eq!(by_input.step(600_000, true, 1 << 3), (false, false));
    assert_eq!(by_input.step(700_000, true, 0), (false, false));

    let mut by_timeout = AutoConfirm { event: 0, armed_at: None, done: false };
    assert_eq!(by_timeout.step(10, true, 0), (true, false));
    assert_eq!(by_timeout.step(120_000_010, true, 0), (false, false));
    assert_eq!(by_timeout.step(120_000_020, true, 0), (false, false));
}

#[test]
fn script_parser_handles_all_commands_and_rejects_bad_input() {
    assert_eq!(parse_button("a"), Some(BUTTON_A));
    assert_eq!(parse_button("LB+A"), Some((1 << 10) | BUTTON_A));
    assert_eq!(parse_vk("enter"), Some(0x0D));
    assert_eq!(parse_vk("f12"), Some(0x7B));
    assert_eq!(parse_vk("0x20"), Some(0x20));
    assert_eq!(parse_script_line("   # comment"), Ok(None));
    assert_eq!(
        parse_script_line("tap a"),
        Ok(Some(ScriptOp::TapPad { pad: Pad::default().with_a(), hold_us: 100_000 }))
    );
    assert_eq!(
        parse_script_line("hold lb+a 250"),
        Ok(Some(ScriptOp::TapPad {
            pad: Pad { buttons: (1 << 10) | BUTTON_A, ..Pad::default() },
            hold_us: 250_000,
        }))
    );
    assert_eq!(
        parse_script_line("stick left 0.5 -2.0 300"),
        Ok(Some(ScriptOp::TapPad {
            pad: Pad { lx: 0.5, ly: -1.0, ..Pad::default() },
            hold_us: 300_000,
        }))
    );
    assert_eq!(
        parse_script_line("trigger right 1.5 50"),
        Ok(Some(ScriptOp::TapPad {
            pad: Pad { rt: 1.0, ..Pad::default() },
            hold_us: 50_000,
        }))
    );
    assert_eq!(
        parse_script_line("key enter 150"),
        Ok(Some(ScriptOp::TapKey { vk: 0x0D, hold_us: 150_000 }))
    );
    assert_eq!(parse_script_line("wait 500"), Ok(Some(ScriptOp::Wait { dur_us: 500_000 })));
    assert_eq!(parse_script_line("release"), Ok(Some(ScriptOp::Release)));
    assert!(parse_script_line("tap bogus").is_err());
    assert!(parse_script_line("unknown_cmd").is_err());
}

#[test]
fn scripted_input_step_emits_release_gap_between_taps() {
    let mut s = ScriptedInput::with_path(None);
    s.queue.push_back(parse_script_line("tap a 100").unwrap().unwrap());
    s.queue.push_back(parse_script_line("wait 50").unwrap().unwrap());
    s.queue.push_back(parse_script_line("key enter 80").unwrap().unwrap());
    s.queue.push_back(parse_script_line("tap a 100").unwrap().unwrap());

    assert_eq!(s.step(1_000_000).pad, Some(Pad::default().with_a()));
    assert_eq!(s.step(1_099_999).pad, Some(Pad::default().with_a()));
    // 50ms neutral release edge after TapPad completes.
    assert_eq!(s.step(1_100_000), ScriptFrame { pad: Some(Pad::default()), keys: [0; 32], has_keys: false });
    assert_eq!(s.step(1_149_999), ScriptFrame { pad: Some(Pad::default()), keys: [0; 32], has_keys: false });
    // Pops Wait(50ms).
    assert_eq!(s.step(1_150_000), ScriptFrame::default());
    assert_eq!(s.step(1_199_999), ScriptFrame::default());
    // Pops TapKey(enter, 80ms), no extra gap after Wait.
    let kf = s.step(1_200_000);
    assert!(kf.has_keys && (kf.keys[0x0D / 8] & (1 << (0x0D % 8))) != 0);
    // 50ms key release gap after TapKey expires.
    assert_eq!(s.step(1_280_000), ScriptFrame { pad: None, keys: [0; 32], has_keys: true });
    // Second TapA starts after gap ends.
    assert_eq!(s.step(1_330_000).pad, Some(Pad::default().with_a()));
}
