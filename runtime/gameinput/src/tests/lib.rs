use super::*;

#[test]
fn rumble_reaches_only_the_xinput_ports() {
    assert_eq!(rumble_port(0), None, "keyboard");
    assert_eq!(rumble_port(1), None, "mouse");
    for port in 0..PORTS {
        assert_eq!(rumble_port(port + 2), Some(port));
    }
    assert_eq!(rumble_port(VIRTUAL), None, "desktop gamepad");
    assert_eq!(rumble_port(DEVICES), None);
}
