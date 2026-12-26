// HyperTK, no upstream counterpart: the player's notices
// (src/player/notice.rs) against mpvbackground's (MIT,
// crates/daemon/src/notice.rs and its tests): titles, detail lines, log
// lines, the walk of positions, the dim colours, the sizes on its 720-line
// canvas, and the shortened paths. The "no video" detail names the
// shell's settings instead of mpvbackground.

use std::path::{Path, PathBuf};

use hypertk_video::player::notice::{
    self, DETAIL_COLOR, DETAIL_SIZE, MAX_PATH_CHARS, POSITIONS, SHIFT_INTERVAL, TITLE_COLOR,
    TITLE_SIZE,
};
use hypertk_video::player::{Notice, Role};

#[test]
fn titles_and_details() {
    let none = Notice::NoVideo(Role::Screensaver);
    assert_eq!(none.title(), "No video selected");
    assert_eq!(
        none.details(),
        ["Choose a video in the screensaver settings."]
    );
    assert_eq!(none.describe(), "No video selected");
    assert_eq!(
        Notice::NoVideo(Role::Wallpaper).details(),
        ["Choose a video in the wallpaper settings."]
    );
    let missing = Notice::NotFound("/videos/a.mp4".into());
    assert_eq!(missing.title(), "Video file not found");
    assert_eq!(missing.details(), ["/videos/a.mp4"]);
    assert_eq!(missing.describe(), "Video file not found (/videos/a.mp4)");
    let unsupported = Notice::Unsupported {
        path: "/videos/a.mkv".into(),
        reason: "the graphics hardware cannot decode AV1 Main at 10 bits".into(),
    };
    assert_eq!(unsupported.title(), "Video format not supported");
    assert_eq!(
        unsupported.details(),
        [
            "/videos/a.mkv",
            "the graphics hardware cannot decode AV1 Main at 10 bits"
        ]
    );
    assert_eq!(
        unsupported.describe(),
        "Video format not supported (/videos/a.mkv: the graphics hardware cannot decode AV1 Main at 10 bits)"
    );
    assert_eq!(Role::Wallpaper.label(), "wallpaper");
    assert_eq!(Role::Screensaver.label(), "screensaver");
}

#[test]
fn the_notice_walks_and_stays_near_the_middle() {
    assert_eq!(SHIFT_INTERVAL.as_secs(), 60);
    // On mpvbackground's 1280 × 720 canvas: no place repeats within a round
    // and every place stays within 480..=800 × 240..=480.
    let places: Vec<(u32, u32)> = (0..POSITIONS.len() as u32)
        .map(|step| {
            let (x, y) = notice::position(step);
            ((x * 1280.0).round() as u32, (y * 720.0).round() as u32)
        })
        .collect();
    for (index, place) in places.iter().enumerate() {
        assert!(
            !places[index + 1..].contains(place),
            "position {index} repeats within one round"
        );
        assert!(
            (480..=800).contains(&place.0) && (240..=480).contains(&place.1),
            "{place:?}"
        );
    }
    assert_eq!(places[0], (640, 360));
    assert_eq!(notice::position(POSITIONS.len() as u32), POSITIONS[0]);
    assert_eq!(
        notice::position(u32::MAX),
        POSITIONS[u32::MAX as usize % POSITIONS.len()]
    );
}

#[test]
fn colours_and_sizes_follow_mpvbackground() {
    // ASS &HB0B0B0& and &H787878& (grey: the byte order does not matter).
    assert_eq!(TITLE_COLOR, (0xB0, 0xB0, 0xB0));
    assert_eq!(DETAIL_COLOR, (0x78, 0x78, 0x78));
    // \fs34 and \fs22 on a canvas 720 lines high.
    assert!((TITLE_SIZE * 720.0 - 34.0).abs() < 1e-9);
    assert!((DETAIL_SIZE * 720.0 - 22.0).abs() < 1e-9);
}

#[test]
fn long_paths_keep_start_and_file_name() {
    let long = PathBuf::from(format!(
        "/media/user/{}/the-video-file-name.mkv",
        "deeply/nested/".repeat(8)
    ));
    let short = notice::short_path(&long);
    assert_eq!(MAX_PATH_CHARS, 64);
    assert_eq!(short.chars().count(), MAX_PATH_CHARS);
    assert!(short.starts_with("/media/user/"), "{short}");
    assert!(short.ends_with("/the-video-file-name.mkv"), "{short}");
    assert!(short.contains('…'), "{short}");
    // The head keeps 64 − 42 − 1 = 21 characters, the tail 42.
    let (head, tail) = short.split_once('…').expect("ellipsis");
    assert_eq!(head.chars().count(), 21);
    assert_eq!(tail.chars().count(), 42);
    assert_eq!(notice::short_path(Path::new("/v/a.mp4")), "/v/a.mp4");
    let exactly = "/".to_owned() + &"x".repeat(63);
    assert_eq!(notice::short_path(Path::new(&exactly)), exactly);
    // Characters, not bytes.
    let wide = PathBuf::from(format!("/{}.mp4", "ż".repeat(80)));
    assert_eq!(notice::short_path(&wide).chars().count(), MAX_PATH_CHARS);
    let missing = Notice::NotFound(long.clone());
    assert_eq!(missing.details(), [short]);
}
