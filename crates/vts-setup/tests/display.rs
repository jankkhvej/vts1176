//! The display mode in `config.txt`.

#![expect(clippy::unwrap_used, reason = "a test may stop at any mistake")]

use vts_setup::display::Mode;

const CONFIG: &str = include_str!("../../../boot/config.txt");

fn put(mode: Mode, file: &str) -> String {
    let new = mode.put(file.as_bytes());
    assert_eq!(Mode::of(&new), Some(mode));
    // Once more changes nothing.
    assert_eq!(mode.put(&new), new);
    String::from_utf8(new).unwrap()
}

#[test]
fn our_own_file() {
    assert_eq!(Mode::of(CONFIG.as_bytes()), Some(Mode::Auto));
    assert_eq!(put(Mode::Auto, CONFIG), CONFIG);
    let rest = "hdmi_group=2\nhdmi_mode=87\n";
    let native =
        format!("hdmi_timings=1536 0 48 32 80 2048 0 126 4 70 0 0 0 30 0 114378240 1\n{rest}");
    let half = format!("hdmi_cvt=768 1024 60 1 0 0 1\n{rest}");
    for (mode, block) in [(Mode::Native, native), (Mode::Half, half)] {
        let file = put(mode, CONFIG);
        assert_eq!(file, format!("{CONFIG}{block}"));
        // The file shows the same lines as a comment.
        let comment = format!("#{}\n", block.trim_end().replace('\n', "\n#"));
        assert!(CONFIG.contains(&comment), "{comment}");
        // There and back.
        assert_eq!(put(Mode::Auto, &file), CONFIG);
    }
    // In the same place.
    let file = format!("{}a=1\n", put(Mode::Native, CONFIG));
    assert_eq!(put(Mode::Native, &put(Mode::Half, &file)), file);
}

#[test]
fn from_automatic() {
    let half = "hdmi_cvt=768 1024 60 1 0 0 1\nhdmi_group=2\nhdmi_mode=87\n";
    assert_eq!(put(Mode::Half, ""), half);
    assert_eq!(put(Mode::Half, "a=1"), format!("a=1\n{half}"));
    assert_eq!(
        put(Mode::Half, "a=1\n[pi4]\nb=2\n"),
        format!("a=1\n{half}[pi4]\nb=2\n")
    );
    let windows = half.replace('\n', "\r\n");
    assert_eq!(
        put(Mode::Half, "a=1\r\nb=2"),
        format!("a=1\r\nb=2\r\n{windows}")
    );
}

#[test]
fn only_lines_that_count_for_all_boards() {
    let file = "[pi4]\nhdmi_mode=4\n[all]\nhdmi_mode=5\n#hdmi_group=1\n[pi1]\nhdmi_group=1\n";
    assert_eq!(Mode::of(file.as_bytes()), None);
    assert_eq!(put(Mode::Auto, file), file.replace("hdmi_mode=5\n", ""));
}

#[test]
fn the_last_line_counts() {
    let file = "hdmi_mode=4\n hdmi_cvt = 768  1024 60 1 0 0 1 \nhdmi_group=2\nhdmi_mode=87\n";
    assert_eq!(Mode::of(file.as_bytes()), Some(Mode::Half));
    assert_eq!(Mode::of(b"hdmi_group=2\nhdmi_mode=87\n"), None);
    assert_eq!(put(Mode::Auto, file), "");
}

#[test]
fn what_is_no_text_stays() {
    let file = b"# \xff\xfe\nhdmi_group=1\nx=\xff\n";
    assert_eq!(Mode::Auto.put(file), b"# \xff\xfe\nx=\xff\n");
}
