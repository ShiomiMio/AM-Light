//! Work that goes on in the background only asks for frames where it is seen.
use super::*;

fn at_rest(route: PageRoute) -> AppUi {
    let mut ui = AppUi::new(0);
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    ui.sidebar_open_spring.snap(1.0);
    ui.route = route;
    ui.route_trans = 1.0;
    ui.win_max_trans = 1.0;
    assert!(!ui.needs_continuous_animation(), "{:?} is not at rest", ui.route);
    ui
}

fn album() -> PageRoute {
    PageRoute::ContainerDetail { kind: "albums".into(), id: "1".into(), title_hint: String::new() }
}

#[test]
fn a_library_sync_only_animates_the_pages_with_its_button() {
    let _data = crate::paths::ScopedTestDataDir::temp_unique("sync-frames");
    for (route, shown) in [
        (PageRoute::LibSongs, true),
        (PageRoute::LibDownloads, true),
        (album(), true),
        (PageRoute::Home, false),
        (PageRoute::LibAlbums, false),
        (PageRoute::Settings, false),
    ] {
        let mut ui = at_rest(route);
        ui.am_sync_running = true;
        assert_eq!(ui.needs_continuous_animation(), shown, "{:?}", ui.route);
        ui.show_lyrics_overlay = true;
        ui.lyrics_open_spring.snap(1.0);
        assert!(!ui.background_job_moves());
    }
}

#[test]
fn a_playlist_transfer_animates_until_its_ring_shows_progress() {
    let _data = crate::paths::ScopedTestDataDir::temp_unique("transfer-frames");
    let mut ui = at_rest(PageRoute::Home);
    let mut job = ui_gallery::transfer((0..100).map(ui_gallery::track).collect(), false);
    job.running = true;
    ui.bg_playlist_transfer = Some(job);
    assert!(ui.needs_continuous_animation());
    ui.sidebar_open_spring.snap(0.0);
    assert!(!ui.background_job_moves(), "the ring sits in the hidden sidebar");
    ui.sidebar_open_spring.snap(1.0);
    ui.bg_playlist_transfer.as_mut().unwrap().completed = 7;
    assert!(!ui.needs_continuous_animation());
}

#[test]
fn a_bilibili_page_that_loads_only_animates_itself() {
    let _data = crate::paths::ScopedTestDataDir::temp_unique("bili-frames");
    let mut ui = at_rest(PageRoute::Settings);
    ui.settings.playback_backend = PlaybackBackend::Bilibili;
    ui.bili_social.dyn_loading = true;
    ui.bili_home.feed_loading = true;
    assert!(!ui.needs_continuous_animation() && !ui.has_active_ui_motion());
    ui.route = PageRoute::BiliDynamic;
    assert!(ui.needs_continuous_animation() && ui.has_active_ui_motion());
}
