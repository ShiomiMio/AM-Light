//! Whatever becomes of a cover's first request, a cover that stays on screen appears.
use super::*;

struct Covers {
    dir: std::path::PathBuf,
    urls: Vec<String>,
}

impl Covers {
    fn new(n: usize) -> Self {
        static RUN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let run = RUN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("amlight-covers-{}-{run}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("cover folder");
        let bmp = make_solid_gradient_bmp_bytes(32, 32);
        let urls = (0..n)
            .map(|i| {
                let path = dir.join(format!("{i}.bmp"));
                std::fs::write(&path, &bmp).expect("cover file");
                url::Url::from_file_path(&path).expect("file url").to_string()
            })
            .collect();
        Self { dir, urls }
    }
}

impl Drop for Covers {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Draws frames with `shown` on screen until all of it has loaded.
fn show_until_loaded(ui: &mut AppUi, r: &mut D2DRenderer, shown: &[String]) {
    let started = Instant::now();
    while !shown.iter().all(|u| r.has_artwork(u, false)) {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(30),
            "{} covers are still blank, {} on their way",
            shown.iter().filter(|u| !r.has_artwork(u, false)).count(),
            ui.pending_art.len(),
        );
        ui.art_ranks.next_frame();
        ui.drain_messages(r);
        for url in shown {
            ui.request_artwork(r, url, false);
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

#[test]
fn covers_on_screen_load_after_scrolling_changing_pages_and_a_full_queue() {
    let (hwnd, com_init, mut r) =
        create_offscreen_test_renderer(windows::core::w!("AMLightCoverRequests"));
    let _data = crate::paths::ScopedTestDataDir::temp_unique("covers");
    let mut ui = AppUi::new(0);
    let covers = Covers::new(260);
    // A fast scroll fills the queue; what ends up on screen takes the places of the rest.
    for row in covers.urls[..220].chunks(20) {
        ui.art_ranks.next_frame();
        for url in row {
            ui.request_artwork(&r, url, false);
        }
    }
    assert!(ui.pending_art.len() >= 140);
    show_until_loaded(&mut ui, &mut r, &covers.urls[200..220]);
    // The next page shows covers the page before had asked for.
    ui.art_ranks.next_frame();
    for url in &covers.urls[220..260] {
        ui.request_artwork(&r, url, false);
    }
    ui.navigate_to(PageRoute::LibAlbums);
    show_until_loaded(&mut ui, &mut r, &covers.urls[230..260]);
    drop(r);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn a_cover_that_waits_for_its_upload_is_not_loaded_twice() {
    let (hwnd, com_init, r) =
        create_offscreen_test_renderer(windows::core::w!("AMLightCoverUploads"));
    let _data = crate::paths::ScopedTestDataDir::temp_unique("covers");
    let mut ui = AppUi::new(0);
    let covers = Covers::new(1);
    let url = &covers.urls[0];
    ui.request_artwork(&r, url, false);
    let key = ui.pending_art.keys().next().expect("a request").clone();
    let bytes = make_solid_gradient_bmp_bytes(32, 32);
    let decoded = D2DRenderer::decode_artwork_pixels_cpu(&bytes, 128).expect("decoded");
    ui.pending_art.clear();
    ui.pending_art_uploads.push_back((key, url.clone(), false, 1, decoded));
    ui.request_artwork(&r, url, false);
    assert!(ui.pending_art.is_empty());
    // Thrown away with the page: asked for again.
    ui.pending_art_uploads.clear();
    ui.request_artwork(&r, url, false);
    assert_eq!(ui.pending_art.len(), 1);
    drop(r);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn going_back_gives_failed_covers_another_chance() {
    let _data = crate::paths::ScopedTestDataDir::temp_unique("covers");
    let mut ui = AppUi::new(0);
    ui.navigate_to(PageRoute::LibAlbums);
    ui.failed_art.insert("false:384:https://example.invalid/a.jpg".into(), FailedArt::default());
    ui.handle_action_navigate_back();
    assert!(ui.failed_art.is_empty());
}

#[test]
fn an_offline_page_asks_for_its_covers_ever_more_rarely_and_then_rests() {
    let pauses: Vec<u64> = (1..=8).map(|n| FailedArt::pause(n).as_secs()).collect();
    assert_eq!(pauses, [10, 20, 40, 60, 60, 60, 60, 60]);

    let (hwnd, com_init, r) =
        create_offscreen_test_renderer(windows::core::w!("AMLightCoverRest"));
    let mut ui = AppUi::new(0);
    ui.settings.aggressive_memory_release = false;
    let url = "https://example.invalid/a.jpg";
    let key = format!("false:384:{}", am_api::artwork_canonical_stem_ref(url));
    let again = Some(Instant::now() + std::time::Duration::from_secs(30));
    for (times, wakes) in [(FailedArt::WAKES, true), (FailedArt::WAKES + 1, false)] {
        ui.art_retry_at = None;
        ui.failed_art.insert(key.clone(), FailedArt { again, times });
        ui.request_artwork(&r, url, false);
        assert_eq!(ui.next_idle_wake_ms().is_some(), wakes, "{times}");
    }
    drop(r);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn a_cover_the_network_did_not_deliver_is_asked_for_again_on_the_same_page() {
    let (hwnd, com_init, mut r) =
        create_offscreen_test_renderer(windows::core::w!("AMLightCoverRetry"));
    let _data = crate::paths::ScopedTestDataDir::temp_unique("covers");
    let mut ui = AppUi::new(0);
    ui.settings.aggressive_memory_release = false;
    let covers = Covers::new(2);
    for (url, for_now) in covers.urls.iter().zip([true, false]) {
        let key = format!("false:384:{}", am_api::artwork_canonical_stem_ref(url));
        let _ = ui.tx.send(AsyncMsg::ArtworkFailed { req_key: key.clone(), for_now });
        while !ui.failed_art.contains_key(&key) {
            ui.drain_messages(&mut r);
        }
        ui.request_artwork(&r, url, false);
        assert!(ui.pending_art.is_empty(), "asked again at once");
        assert_eq!(ui.next_idle_wake_ms().is_some_and(|ms| ms <= 10_001), for_now);
        ui.art_retry_at = None;
        if let Some(at) = ui.failed_art.get_mut(&key).and_then(|f| f.again.as_mut()) {
            *at = Instant::now();
        }
        ui.request_artwork(&r, url, false);
        assert_eq!(ui.pending_art.len(), usize::from(for_now));
        assert!(ui.artwork_failed(url), "the page keeps its placeholder until the cover is there");
        ui.pending_art.clear();
    }
    drop(r);
    destroy_offscreen_test_window(hwnd, com_init);
}
