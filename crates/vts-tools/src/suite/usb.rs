//! USB: keyboards, a mouse and a network adapter.

use std::fs;

use super::{COUNTED, IN_TIME, KEYBOARD, Test, keys, must};
use crate::Result;
use crate::lan::{LINK_LOCAL, Lan, NAME, PREFIX};
use crate::pattern::{check, escape};
use crate::qemu::Boot;
use crate::temp::TempDir;

/// A keyboard behind a hub: typing (with Shift and autorepeat), Caps Lock and its light, pulled
/// out, and plugged into another port, where the light comes on again. QEMU's hub is a
/// full-speed one, so split transactions are not part of this.
pub(super) fn keyboard(t: &mut Test<'_>) -> Result<()> {
    let boot = Boot::new("vts.keylog=on vts.run=demo vts.mode=hello", "key: 0x06 up")
        .seconds(30)
        .with(&[
            "-device",
            "usb-hub,port=1",
            "-device",
            "usb-kbd,id=first,port=1.2",
        ])
        .on("speed: keyboard", keys("shift-a"))
        .on("key: 0xe1 up", keys("caps_lock"))
        .on("lights 0x02", "device_del first")
        .on("is gone", "device_add usb-kbd,id=second,port=1.5")
        .on("lights 0x02", keys("c"));
    let text = t.boot(&boot)?;
    check(
        &text,
        &[
            r"usb: DWC2 0x4f54[0-9a-f]{4}, \d+ channels",
            r"usb: root port device 1, .* full speed: hub with \d ports",
            "usb: hub 1 port 2 device 2, .*: keyboard",
            "key: 0xe1 down, modifiers 0x02",
            "key: 0x04 down, modifiers 0x02",
            "key: 0x04 up",
            "key: 0xe1 up, modifiers 0x00",
            r"usb: hub 1 port 2 device 2: lights 0x02\n",
            "usb: hub 1 port 2 device 2 is gone",
            "usb: hub 1 port 5 device 2, .*: keyboard",
            r"usb: hub 1 port 5 device 2: lights 0x02\n",
            "key: 0x06 down, modifiers 0x00",
            "key: 0x06 up",
        ],
    )?;
    must(!text.contains(" failed: "), "no USB failure")
}

/// A mouse next to a keyboard: movement, a button and the wheel, and pulled out with the button
/// held.
pub(super) fn mouse(t: &mut Test<'_>) -> Result<()> {
    let boot = Boot::new("vts.keylog=on vts.run=demo vts.mode=hello", "0 mice")
        .seconds(30)
        .with(&["-device", "usb-hub,port=1", "-device", "usb-kbd,port=1.1"])
        .with(&["-device", "usb-mouse,id=mouse,port=1.2"])
        .on("speed: mouse", "mouse_move 20 -7")
        .on("mouse: ", "mouse_move 0 0 1")
        .on("wheel 1", "mouse_button 1")
        .on("buttons 0x01", keys("a"))
        .on("key: 0x04 up", "")
        .on(" 1 mice", "device_del mouse")
        .wait("is gone");
    let text = t.boot(&boot)?;
    check(
        &text,
        &[
            r"usb: hub 1 port 2 device \d, .*: mouse\n",
            r"mouse: buttons 0x00, by 20 -7, wheel 0\n",
            r"mouse: buttons 0x00, by 0 0, wheel 1\n",
            r"mouse: buttons 0x01, by 0 0, wheel 0\n",
            "key: 0x04 down",
            r"1 keyboard\(s\), 1 mice",
            r"usb: hub 1 port 2 device \d is gone",
            r"1 keyboard\(s\), 0 mice",
        ],
    )?;
    check(
        &text,
        &[r"1 mice", r"mouse: buttons 0x00, by 0 0, wheel 0\n"],
    )?;
    must(!text.contains(" failed: "), "no USB failure")
}

/// A high-speed keyboard without a hub, and a layout switch; the main loop keeps its times. They
/// are counted in instructions: otherwise the first key press runs over its budget while QEMU
/// translates the code for it.
pub(super) fn keyboard_on_root(t: &mut Test<'_>) -> Result<()> {
    let boot = Boot::new(
        "vts.keylog=on vts.layouts=pl,ua vts.run=demo vts.mode=hello",
        "0 log drops",
    )
    .seconds(30)
    .with(&KEYBOARD)
    .with(&COUNTED)
    .on("speed: keyboard", keys("a"))
    .on("key: 0x04 up", keys("meta_l-spc"));
    let text = t.boot(&boot)?;
    check(
        &text,
        &[
            "usb: root port device 1, .* high speed: keyboard",
            "key: 0x04 down",
            "key: 0x04 up",
            "keyboard: layout ua",
            &format!(r"{IN_TIME}.*usb and keys .*\(0 overruns\), 1 keyboard\(s\)"),
        ],
    )
}

/// Ctrl+G rings the bell when there is no host. Three in a row are one flash. After it the page
/// on the screen is dark again, and the other one still has the bright picture. (QEMU's own
/// pictures of the screen come too late to show the flash.)
pub(super) fn visual_bell(t: &mut Test<'_>) -> Result<()> {
    let dir = TempDir::new()?;
    let dump = dir.join("pages");
    let size = 640 * 2560 * 2;
    let boot = Boot::new("vts.keylog=on vts.run=demo vts.mode=hello", "nothing")
        .seconds(30)
        .with(&KEYBOARD)
        .on("speed: keyboard", "sendkey ctrl-g 1\n".repeat(3))
        .wait("key: 0x0a down")
        .wait("key: 0x0a down")
        .wait("key: 0x0a down")
        .on(
            " flashes",
            format!("pmemsave 0x1c100000 {size} \"{}\"\nquit", dump.display()),
        );
    let text = t.boot(&boot)?;
    check(
        &text,
        &[
            "got 640x2560 at 0x1c100000, window 640x480",
            "key: 0x0a down",
            "main loop: .* 1 flashes",
        ],
    )?;
    let pixels = fs::read(dump)?;
    // The pages lie one below the other.
    let (upper, lower) = pixels.split_at(pixels.len() / 2);
    let percent =
        |page: &[u8]| 100 * page.iter().filter(|b| **b == 0xff).count() / page.len().max(1);
    let bright = [percent(upper), percent(lower)];
    let good = bright.iter().any(|b| *b < 10) && bright.iter().any(|b| *b >= 30);
    must(
        good,
        &format!("a dark and a bright page, got {bright:?} % bright"),
    )
}

/// A network adapter (CDC-ECM) behind a hub, with a keyboard next to it, on a network of our
/// own (`lan.rs`): addresses from DHCP and an IPv6 router, names from DNS, answers to pings of
/// all sizes, and typing meanwhile. The adapter is not pulled out here: QEMU 11.2 stops with an
/// assertion when the kernel asks a device that is gone (the tests of vts-usb cover that).
pub(super) fn network(t: &mut Test<'_>) -> Result<()> {
    let mut lan = Lan::new()?;
    let boot = Boot::new(
        format!("vts.dns={NAME} vts.keylog=on vts.run=demo vts.mode=hello"),
        "key: 0x05 up",
    )
    .seconds(40)
    .with(&["-netdev", &lan.netdev, "-device", "usb-hub,port=1"])
    .with(&[
        "-device",
        "usb-net,netdev=lan,port=1.1",
        "-device",
        "usb-kbd,port=1.2",
    ])
    .wait(&format!("{NAME} is at 192"))
    .wait(&format!("{NAME} is at 2001"))
    // The keyboard is there too by the time of the counters.
    .on("; address 192.0.2.15/24", keys("a"))
    .wait("key: 0x04 up")
    .on("; address 192.0.2.15/24", keys("b"));
    let text = t.boot(&boot)?;
    let on_network = lan.finish();
    check(
        &text,
        &[
            "usb: hub 1 port 1 device 2, .*: network adapter",
            "key: 0x04 down",
            "key: 0x04 up",
            r"network: link .* 0 bad; .* 0 usb errors; address 192\.0\.2\.15/24",
            "key: 0x05 down",
            "key: 0x05 up",
        ],
    )?;
    // DHCP and IPv6 run side by side and next to USB, in no fixed order.
    let name = escape(NAME);
    check(
        &text,
        &[
            r"network: address 192\.0\.2\.15/24 from DHCP, router 192\.0\.2\.1\n",
            &format!(r"network: {name} is at 192\.0\.2\.77\n"),
        ],
    )?;
    for prefix in [LINK_LOCAL, PREFIX] {
        check(
            &text,
            &[&format!(r"network: address {}/64\n", lan.address6(prefix))],
        )?;
    }
    check(&text, &[r"network: DNS 192\.0\.2\.1 2001:db8::1\n"])?;
    check(&text, &[&format!(r"network: {name} is at 2001:db8::77\n")])?;
    check(&text, &[r"random: hardware checked at \d+ ms\n"])?;
    on_network
}
