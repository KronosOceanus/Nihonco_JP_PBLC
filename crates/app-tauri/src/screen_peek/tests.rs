use super::*;

#[test]
fn privacy_guard_matches_parts_of_titles_case_insensitively() {
    let keywords = ["  bitWARDen", "密码", "Nihonco", "", "  "].map(String::from);
    assert_eq!(
        blocked_title("Vault — BITWARDEN", &keywords).as_deref(),
        Some("bitWARDen")
    );
    assert_eq!(
        blocked_title("更新密码 - Chrome", &keywords).as_deref(),
        Some("密码")
    );
    assert_eq!(
        blocked_title("NIHONCO Settings", &keywords).as_deref(),
        Some("Nihonco")
    );
    assert!(blocked_title("Daily notes", &keywords).is_none());
    assert!(blocked_title("", &keywords).is_none());
    let msg = Skip::Privacy {
        keyword: "微信".into(),
    }
    .error()
    .to_string();
    assert!(msg.contains("「微信」"), "{msg}");
}

fn sample_frame(width: usize, height: usize, color: impl Fn(usize, usize) -> u8) -> Frame {
    let mut bgra = Vec::with_capacity(width * height * 4);
    for y in 0..height {
        for x in 0..width {
            let value = color(x, y);
            bgra.extend([value, value, value, 0]);
        }
    }
    Frame {
        width,
        height,
        bgra,
    }
}

#[test]
fn fingerprint_ignores_noise_but_detects_changed_content() {
    let original = sample_frame(90, 80, |x, _| (230 - x * 2) as u8).fingerprint();
    let cursor_noise = sample_frame(90, 80, |x, y| {
        if x == 22 && y == 40 {
            0
        } else {
            (230 - x * 2) as u8
        }
    })
    .fingerprint();
    let changed = sample_frame(90, 80, |x, _| (52 + x * 2) as u8).fingerprint();
    assert!(original.near(cursor_noise));
    assert!(!original.near(changed));
    let dark = sample_frame(1, 1, |_, _| 0).fingerprint();
    let white = sample_frame(1, 1, |_, _| 255).fingerprint();
    assert!(!dark.near(white));
}

#[cfg(windows)]
#[test]
fn capture_jpeg_scales_in_memory_and_never_creates_a_file() {
    const CHILD: &str = "NIHONCO_TEST_JPEG_IN_MEMORY";
    if std::env::var_os(CHILD).is_none() {
        let dir = std::env::temp_dir().join(format!("nihonco-jpeg-test-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "screen_peek::tests::capture_jpeg_scales_in_memory_and_never_creates_a_file",
            ])
            .env(CHILD, "1")
            .env("TMP", &dir)
            .env("TEMP", &dir)
            .current_dir(&dir)
            .output()
            .unwrap();
        let empty = std::fs::read_dir(&dir).unwrap().next().is_none();
        std::fs::remove_dir(&dir).unwrap();
        assert!(empty);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stdout)
        );
        return;
    }
    for (width, height, max_width, expected) in [
        (1600, 900, 1024, (1024, 576)),
        (1600, 900, 768, (768, 432)),
        (120, 90, 1024, (120, 90)),
    ] {
        let jpeg = sample_frame(width, height, |x, y| ((x + y) % 256) as u8)
            .jpeg(max_width)
            .unwrap();
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        let encoded = crate::commands::audio::encode_base64(&jpeg);
        assert_eq!(STANDARD.decode(encoded).unwrap(), jpeg);
        assert_eq!(jpeg_dimensions(&jpeg), expected);
    }
}

#[cfg(windows)]
fn jpeg_dimensions(jpeg: &[u8]) -> (u16, u16) {
    assert!(jpeg.starts_with(&[0xff, 0xd8]) && jpeg.ends_with(&[0xff, 0xd9]));
    let mut marker = 2;
    let read_u16 = |i| u16::from_be_bytes([jpeg[i], jpeg[i + 1]]);
    while marker < jpeg.len() {
        assert_eq!(jpeg[marker], 0xff);
        if matches!(jpeg[marker + 1], 0xc0..=0xc2) {
            return (read_u16(marker + 7), read_u16(marker + 5));
        }
        marker += 2 + read_u16(marker + 2) as usize;
    }
    panic!("missing JPEG frame header");
}
