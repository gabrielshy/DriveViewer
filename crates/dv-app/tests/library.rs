use dv_app::{State, fixture, view};
use rune::{Env, Runtime};

fn runtime() -> Runtime<State> {
    let mut s = State::default();
    fixture(&mut s);
    let mut rt = Runtime::new(s, view, (1440.0, 900.0), Env::new(true, 1.0));
    rt.frame(0.0);
    rt
}

fn text_present(rt: &Runtime<State>, needle: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| e.text.as_deref() == Some(needle))
}

#[test]
fn the_shell_has_a_title_band_a_rail_and_content() {
    let rt = runtime();
    assert!(rt.find("titlebar").is_some());
    assert!(rt.find("rail").is_some());
    assert!(rt.find("content").is_some());
    let (rail, _) = rt.presented("rail").unwrap();
    assert!(
        (rail[2] - 240.0).abs() < 1.0,
        "rail is 240 wide, got {}",
        rail[2]
    );
}

#[test]
fn the_rail_names_the_drive_and_its_capacity() {
    let rt = runtime();
    assert!(rt.find("drive-F00DCAFE").is_some());
    assert!(text_present(&rt, "Studio SSD"));
    assert!(text_present(&rt, "1.27 TB used"));
    assert!(text_present(&rt, "2.43 TB free"));
    assert!(rt.find("nav-library").is_some());
}

#[test]
fn every_bucket_is_a_shelf_and_every_project_is_a_card() {
    let rt = runtime();
    assert!(rt.find("shelf-F00DCAFE-Client Work").is_some());
    assert!(rt.find("shelf-F00DCAFE-Gym").is_some());
    assert!(
        rt.find("card-F00DCAFE-Client Work-2026.10.24 Dance Night")
            .is_some()
    );
    assert!(rt.find("card-F00DCAFE-Gym-Gym Edit Footage").is_some());
}

#[test]
fn cards_show_a_clean_name_date_counts_and_size() {
    let rt = runtime();
    assert!(
        text_present(&rt, "Dance Night"),
        "date prefix stripped from the card name"
    );
    assert!(text_present(&rt, "Oct 24, 2026"));
    assert!(text_present(&rt, "3,364 ARW"));
    assert!(text_present(&rt, "71 JPG"));
    assert!(text_present(&rt, "25 MP4"));
    assert!(text_present(&rt, "190 GB"));
    assert!(text_present(&rt, "Gym Edit Footage"));
    assert!(text_present(&rt, "No date"));
}

#[test]
fn shelf_headers_summarize_their_bucket() {
    let rt = runtime();
    assert!(text_present(&rt, "6 projects · 317 GB"));
    assert!(text_present(&rt, "3 projects · 49 GB"));
}

#[test]
fn an_empty_state_says_so_instead_of_drawing_nothing() {
    let mut rt = Runtime::new(State::default(), view, (1440.0, 900.0), Env::new(true, 1.0));
    rt.frame(0.0);
    assert!(text_present(&rt, "Waiting for a drive"));
}

#[test]
fn a_drive_with_no_project_folders_says_so() {
    use dv_app::{DriveView, ScanStatus};
    use dv_drives::Drive;
    use dv_scan::{Progress, Stats, Tree};
    let mut s = State::default();
    s.drives.push(DriveView {
        drive: Drive {
            letter: 'E',
            label: "Empty".into(),
            serial: 1,
            filesystem: "exFAT".into(),
            total_bytes: 10,
            free_bytes: 5,
            removable: false,
        },
        tree: Some(Tree {
            root: std::path::PathBuf::from("E:\\"),
            buckets: vec![],
            loose: Stats::default(),
            loose_files: Vec::new(),
            empty_dirs: Vec::new(),
        }),
        progress: Progress::default(),
        status: ScanStatus::Done,
        scan_gen: 0,
    });
    let mut rt = Runtime::new(s, view, (1440.0, 900.0), Env::new(true, 1.0));
    rt.frame(0.0);
    assert!(text_present(&rt, "No project folders on E:"));
}

#[test]
fn cards_have_six_tile_slots_keyed_per_project() {
    let rt = runtime();
    for i in 0..6 {
        assert!(
            rt.find(&format!("tile-F00DCAFE-2026.10.24 Dance Night-{i}"))
                .is_some(),
            "tile {i}"
        );
    }
}

#[test]
fn each_drive_has_a_header_and_a_set_key() {
    let rt = runtime();
    assert!(rt.find("drive-head-F00DCAFE").is_some());
    assert!(rt.find("drive-set-F00DCAFE").is_some());
}

#[test]
fn a_disconnected_drive_is_greyed_and_labelled() {
    use dv_app::ScanStatus;
    let mut s = State::default();
    fixture(&mut s);
    s.drives[0].status = ScanStatus::Disconnected;
    let mut rt = Runtime::new(s, view, (1440.0, 900.0), Env::new(true, 1.0));
    rt.frame(0.0);
    assert!(text_present(&rt, "Disconnected"));
    let (_, opacity) = rt.presented("drive-set-F00DCAFE").unwrap();
    assert!(opacity < 0.6, "disconnected set is greyed, got {opacity}");
}

#[test]
fn no_drives_means_waiting_not_empty() {
    let mut rt = Runtime::new(State::default(), view, (1440.0, 900.0), Env::new(true, 1.0));
    rt.frame(0.0);
    assert!(text_present(&rt, "Waiting for a drive"));
}
