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
        ui.show_lyrics_overlay = false;
        ui.minimal_mode = true;
        assert!(!ui.background_job_moves());
    }
}

#[test]
fn a_scan_or_cover_search_does_not_animate_the_small_window() {
    let _data = crate::paths::ScopedTestDataDir::temp_unique("scan-frames");
    let mut ui = at_rest(PageRoute::LocalMusic);
    ui.local_songs = vec![ui_gallery::track(1)];
    ui.minimal_mode = true;
    assert!(!ui.needs_continuous_animation());
    for scan in [true, false] {
        ui.local_scanning = scan;
        ui.local_cover_match_running = !scan;
        ui.minimal_mode = false;
        assert!(ui.needs_continuous_animation(), "the page shows a spinner");
        ui.minimal_mode = true;
        assert!(!ui.needs_continuous_animation());
    }
    ui.local_songs.clear();
    ui.local_scanning = true;
    assert!(ui.needs_continuous_animation(), "an empty list shows that songs are on their way");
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

#[test]
fn the_icon_in_the_queue_and_a_sync_never_stutter() {
    let _data = crate::paths::ScopedTestDataDir::temp_unique("queue-cadence");
    let mut ui = at_rest(PageRoute::LibSongs);
    ui.is_window_focused = true;
    ui.smtc.status = "Playing".into();
    ui.last_sidebar_eq_rect = None;
    ui.last_visible_playing_row_rect = None;
    assert!(ui.effective_frame_pacing().1 < 12, "nothing on this page moves");
    ui.am_sync_running = true;
    assert!(ui.effective_frame_pacing().1 >= 24);
    ui.am_sync_running = false;
    for route in [PageRoute::LibSongs, PageRoute::Home] {
        ui.route = route;
        ui.show_queue_popover = true;
        ui.queue_popover_anim_t = 1.0;
        ui.queue_popover_open_spring.snap(1.0);
        assert!(ui.effective_frame_pacing().1 >= 15, "{:?}", ui.route);
    }
}

#[test]
fn the_small_window_does_not_keep_the_rate_of_the_page_before() {
    let (hwnd, com_init, mut r) =
        create_offscreen_test_renderer(windows::core::w!("AMLightSmallWindowRate"));
    let _data = crate::paths::ScopedTestDataDir::temp_unique("small-window-rate");
    let mut ui = at_rest(PageRoute::LibSongs);
    ui.is_window_focused = true;
    ui.smtc.status = "Playing".into();
    ui.last_visible_playing_row_rect = Some(RectF::new(300.0, 300.0, 400.0, 48.0));
    ui.minimal_mode = true;
    ui.step_and_render_ex(&mut r, 0.05, true);
    assert_eq!(ui.last_visible_playing_row_rect, None);
    drop(r);
    destroy_offscreen_test_window(hwnd, com_init);
}

#[test]
fn a_menu_row_on_the_lyrics_page_lights_up_and_comes_to_rest() {
    let (hwnd, com_init, mut r) =
        create_offscreen_test_renderer(windows::core::w!("AMLightLyricsMenuHover"));
    let _data = crate::paths::ScopedTestDataDir::temp_unique("lyrics-menu-hover");
    let mut ui = at_rest(PageRoute::Home);
    ui.show_lyrics_overlay = true;
    ui.lyrics_open_spring.snap(1.0);
    ui.hover_alphas.insert(1, 1.0);
    let button = RectF::new(900.0, 24.0, 32.0, 32.0);
    ui.context_menu = Some(ContextMenuState::new(button, ContextMenuTarget::NowPlaying, true));
    ui.context_menu.as_mut().unwrap().set_floating_submenu(3);
    for _ in 0..40 {
        ui.step_and_render_ex(&mut r, 0.05, true);
    }
    assert!(ui.context_menu.as_ref().unwrap().show_display_submenu);
    assert!(!ui.has_settling_hover, "the row of the open submenu fades in for ever");
    let lit: Vec<f32> = ui.hover_alphas.values().copied().collect();
    assert_eq!(lit, [1.0], "only that row is lit, and fully");
    ui.context_menu = None;
    for _ in 0..40 {
        ui.step_and_render_ex(&mut r, 0.05, true);
    }
    assert!(ui.hover_alphas.is_empty() && !ui.has_settling_hover);
    drop(r);
    destroy_offscreen_test_window(hwnd, com_init);
}
