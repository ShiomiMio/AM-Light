//! Draws screens with made-up offline data into PNG files, to look at. Not a check:
//! `cargo test --lib ui_gallery -- --ignored --nocapture --test-threads=1`
//!
//! `AM_LIGHT_GALLERY_DIR` output folder, `_SCENES` names separated by commas (`lyrics*` works, empty
//! means all, `list` prints them), `_SIZE=1280x820`, `_DPI=1.0`, `_THEME=dark|light`,
//! `_COVER=blue` (`lyrics_menu_bright`), `_LANG=zh|tw|en|ja|ko`, `_STYLE=liquid|frosted|solid`, `_PAUSED=1`, `_FRAMES=12` (motion strips),
//! `_TREE=1` also writes what a screen reader gets to know as text.
use super::*;
use super::settings_nav::{SettingsDetailPage, SettingsSectionId};
use crate::bili_sponsorblock::SponsorBlockCategory;
use crate::backends::{HomeSection, HomeSectionLayout, PlatformCard, ShelfMoreTarget};
use crate::comments::{
    CommentPlatform, CommentSortTab, CommentsPageResult, SongCommentItem, COMMENTS_PAGE_SIZE,
};
use crate::lyrics::{LyricLine, LyricSyllable};
use crate::perf_monitor::{PerfMonitorSnapshot, PerfSample};
use crate::perf_window::HeaderButton;
use crate::tray_menu::{self, TrayMenuItemId, TrayMenuState};

mod frame_cost;

const COVERS: usize = 16;
const DT: f32 = 1.0 / 60.0;

type SceneFn = fn(&mut Stage);
type PopupFn = fn(&mut Stage, f32, &std::path::Path);

/// Name and setup. Every scene starts from a new `AppUi` that is playing a song.
const SCENES: &[(&str, SceneFn)] = &[
    ("home", |s| s.home()),
    ("home_scrolled", |s| {
        s.home();
        s.scroll(620.0);
    }),
    ("home_editorial", |s| {
        s.ui.home_shelves = s.shelves();
        s.route(PageRoute::Home);
    }),
    ("home_card_hover", |s| {
        s.home();
        s.frames(4);
        s.hover(|a| matches!(a, UiAction::OpenContainerFromCard { .. }));
    }),
    ("home_loading", |s| s.route(PageRoute::Home)),
    ("home_placeholders", |s| s.placeholders(PageRoute::Home)),
    ("discover_placeholders", |s| s.placeholders(PageRoute::Browse)),
    ("radio_placeholders", |s| s.placeholders(PageRoute::Radio)),
    ("home_charts", |s| {
        s.ui.home_sections = vec![
            section("chart", "热歌榜", HomeSectionLayout::RankedTracks, 0, 24),
            section("quick", "快速开始", HomeSectionLayout::QuickActionGrid, 3, 6),
        ];
        s.route(PageRoute::Home);
    }),
    ("discover", |s| {
        s.ui.browse_shelves = s.shelves();
        s.route(PageRoute::Browse);
    }),
    ("radio", |s| {
        s.ui.radio_shelves = s.radio_shelves();
        s.route(PageRoute::Radio);
    }),
    ("recent", |s| s.recent()),
    ("recent_empty", |s| s.route(PageRoute::LibRecent)),
    ("search_empty", |s| {
        s.ui.search_recent_queries = strings(&["Lumen Orchestra", "晴れた日に", "深夜自习室", "lo-fi"]);
        s.route(PageRoute::Search);
    }),
    ("search_results", |s| s.search("night")),
    ("search_songs", |s| {
        s.search("night");
        s.ui.search_filter = 1;
    }),
    ("search_scrolled", |s| {
        s.search("night");
        s.frames(2);
        s.ui.scroll_y = 260.0;
        s.ui.scroll_target_y = 260.0;
    }),
    ("search_albums", |s| {
        s.search("night");
        s.ui.search_filter = 3;
    }),
    ("search_library", |s| {
        s.search("ni");
        s.ui.search_local_songs = s.tracks(4..12);
        s.ui.search_local_cards = cards("albums", 3, 5);
        s.ui.search_filter = 5;
    }),
    ("search_typing", |s| {
        s.search("night");
        s.ui.search_local_songs = s.tracks(4..12);
        s.ui.search_local_cards = cards("albums", 3, 5);
        s.ui.search_recent_queries = strings(&["Nightcall", "lo-fi"]);
        s.ui.search_focused = true;
        let key = s.ui.search_cache_key_for_page("night", 1);
        let terms = ["night drive", "midnight city", "good night 晚安", "Nightwish"];
        s.ui.on_search_suggestions(key, strings(&terms));
        s.ui.on_focus_key(0x28, false, false, false, false);
        s.ui.on_focus_key(0x28, false, false, false, false);
    }),
    ("search_loading", |s| {
        s.route(PageRoute::Search);
        s.ui.search_query = "night".into();
        s.ui.search_loading = true;
        s.ui.local_anim.search_wait_sec = 1.0;
    }),
    ("search_error", |s| {
        s.route(PageRoute::Search);
        s.ui.search_query = "night".into();
        s.ui.search_error = Some("error sending request for url".into());
    }),
    ("search_none", |s| {
        s.route(PageRoute::Search);
        s.ui.search_query = "qwertyuiop".into();
        s.ui.search_completed_query = "qwertyuiop".into();
        s.ui.last_dispatched_query = "qwertyuiop".into();
    }),
    ("lib_songs", |s| s.route(PageRoute::LibSongs)),
    ("lib_songs_scrolled", |s| {
        s.route(PageRoute::LibSongs);
        s.scroll(260.0);
    }),
    ("lib_songs_hover", |s| {
        s.route(PageRoute::LibSongs);
        s.frames(4);
        s.at(700.0, 430.0);
    }),
    ("lib_songs_sort_menu", |s| {
        s.route(PageRoute::LibSongs);
        s.ui.settings.library_songs_sort.field = DetailSortField::Artist;
        s.frames(3);
        s.click(|a| matches!(a, UiAction::OpenLibrarySortMenu { .. }));
    }),
    ("lib_songs_filter", |s| s.library_filter(PageRoute::LibSongs, "ar")),
    ("lib_songs_no_match", |s| s.library_filter(PageRoute::LibSongs, "qwerty")),
    ("lib_songs_by_length", |s| {
        s.ui.settings.library_songs_sort =
            DetailSortMode { field: DetailSortField::Duration, descending: true };
        s.route(PageRoute::LibSongs);
    }),
    ("lib_albums", |s| s.route(PageRoute::LibAlbums)),
    ("lib_albums_filter", |s| s.library_filter(PageRoute::LibAlbums, "co")),
    ("lib_artists", |s| s.route(PageRoute::LibArtists)),
    ("lib_playlists", |s| s.route(PageRoute::LibPlaylists)),
    ("lib_empty", |s| {
        s.ui.lib_songs.clear();
        s.ui.local_songs.clear();
        s.ui.lib_cards.clear();
        s.route(PageRoute::LibSongs);
    }),
    ("lib_albums_empty", |s| {
        s.ui.lib_cards.clear();
        s.route(PageRoute::LibAlbums);
    }),
    ("cover_flow", |s| {
        s.route(PageRoute::LibAlbums);
        s.ui.albums_cover_flow = true;
        s.ui.cover_flow_target = 5;
        s.ui.cover_flow_index = 5.0;
    }),
    ("album", |s| s.album()),
    ("album_scrolled", |s| {
        s.album();
        s.scroll(360.0);
    }),
    ("album_loading", |s| {
        s.album();
        s.ui.detail_data = None;
        s.ui.detail_loading = true;
    }),
    ("album_error", |s| {
        s.album();
        s.ui.detail_data = None;
        s.ui.detail_error = Some("request timed out".into());
    }),
    ("album_long", |s| s.album_long()),
    ("album_end", |s| {
        s.album();
        s.scroll(720.0);
    }),
    ("album_single", |s| {
        let mut data = s.album_data();
        data.title = "Low Tide – Single".into();
        data.description = String::new();
        data.tracks.truncate(1);
        data.related_albums.clear();
        s.open_detail(data);
    }),
    ("playlist", |s| s.playlist()),
    ("playlist_hover", |s| {
        s.playlist();
        s.frames(4);
        s.hover(|a| matches!(a, UiAction::PlayTrackList { index: 2, .. }));
    }),
    ("playlist_filter", |s| {
        s.playlist();
        s.frames(2);
        s.ui.execute_action(UiAction::FocusDetailFilter);
        "lin".chars().for_each(|c| {
            s.ui.on_char_input(c);
        });
    }),
    ("playlist_filter_none", |s| {
        s.playlist();
        s.frames(2);
        s.ui.execute_action(UiAction::FocusDetailFilter);
        "lin zz".chars().for_each(|c| {
            s.ui.on_char_input(c);
        });
    }),
    ("playlist_empty", |s| {
        s.playlist();
        let data = s.ui.detail_data.as_mut().unwrap();
        data.tracks.clear();
        data.description = String::new();
    }),
    ("playlist_scrolled", |s| {
        s.playlist();
        s.scroll(500.0);
    }),
    ("artist", |s| s.artist()),
    ("artist_scrolled", |s| {
        s.artist();
        s.scroll(560.0);
    }),
    ("local", |s| s.local(LocalMusicSubTab::Songs)),
    ("local_albums", |s| s.local(LocalMusicSubTab::Albums)),
    ("local_artists", |s| s.local(LocalMusicSubTab::Artists)),
    ("local_folders", |s| s.local(LocalMusicSubTab::Folders)),
    ("local_batch", |s| {
        s.local(LocalMusicSubTab::Songs);
        s.act(UiAction::EnterLocalBatchMode);
        s.act(UiAction::LocalBatchToggleTrack("g:3".into()));
        s.act(UiAction::LocalBatchToggleTrack("g:5".into()));
    }),
    ("local_empty", |s| {
        s.ui.local_songs.clear();
        s.ui.lib_songs.clear();
        s.ui.local_lib_rev += 1;
        s.local(LocalMusicSubTab::Songs);
    }),
    ("downloads", |s| {
        s.ui.downloads_info = downloads();
        s.route(PageRoute::LibDownloads);
    }),
    ("downloads_empty", |s| s.route(PageRoute::LibDownloads)),
    ("sidebar_collapsed", |s| {
        s.home();
        s.act(UiAction::ToggleSidebar);
    }),
    ("sidebar_edit", |s| {
        s.home();
        s.act(UiAction::ToggleSidebarEdit);
    }),
    ("sidebar_drag", |s| {
        s.home();
        s.act(UiAction::ToggleSidebarEdit);
        s.frames(30);
        s.ui.on_mouse_down(120.0, 340.0);
        s.at(130.0, 400.0);
    }),
    ("sidebar_wide", |s| {
        s.ui.settings.sidebar_width = 340.0;
        s.home();
    }),
    ("back_history", |s| {
        s.home();
        s.act(UiAction::Navigate(PageRoute::LibAlbums));
        s.album();
        s.act(UiAction::Navigate(PageRoute::LibSongs));
        s.frames(30);
        let back = s.ui.hit_regions.iter().find(|h| matches!(h.action, UiAction::NavigateBack));
        let at = back.expect("Back button").rect;
        s.ui.on_right_click(at.center_x(), at.center_y());
    }),
    ("sidebar_footer", |s| {
        s.home();
        s.frames(3);
        s.act(UiAction::ToggleSidebarFooterPopover);
    }),
    ("sidebar_sections_closed", |s| {
        s.home();
        s.act(UiAction::ToggleSectionLibrary);
        s.act(UiAction::ToggleSectionPlaylists);
    }),
    ("minimal", |s| s.minimal()),
    ("minimal_list", |s| {
        s.minimal();
        s.act(UiAction::MinimalOpenRoute(PageRoute::LibSongs));
    }),
    ("player_idle", |s| {
        s.home();
        s.ui.smtc = SmtcState::default();
        s.ui.current_lyrics = None;
    }),
    ("player_long_title", |s| {
        s.home();
        s.ui.smtc.title = "A Very Long Song Title That Goes On (feat. Somebody Else) [2026 Remastered Edition]".into();
        s.ui.smtc.artist = "The International Philharmonic Lumen Orchestra & Friends".into();
    }),
    ("player_loading", |s| {
        s.home();
        s.ui.playback_loading = true;
        s.ui.playback_loading_started = Some(Instant::now());
    }),
    ("queue", |s| {
        s.home();
        s.queue();
        s.frames(3);
        s.act(UiAction::ToggleQueuePopover);
    }),
    ("queue_empty", |s| {
        s.home();
        s.frames(3);
        s.act(UiAction::ToggleQueuePopover);
    }),
    ("queue_menu", |s| {
        s.home();
        s.queue();
        s.frames(3);
        s.act(UiAction::ToggleQueuePopover);
        s.frames(40);
        let row = s.ui.cached_queue_upcoming_at + 1;
        let (x, y) = (s.ui.queue_popover_rect.x + 90.0, s.ui.queue_row_y(row) + 20.0);
        s.ui.on_right_click(x, y);
    }),
    ("queue_cleared", |s| {
        s.home();
        s.ui.hybrid_queue = s.tracks(0..12);
        s.ui.hybrid_queue_index = 4;
        s.ui.hybrid_queue_active = true;
        s.frames(3);
        s.act(UiAction::ToggleQueuePopover);
        s.frames(3);
        s.act(UiAction::ClearUpcomingQueue);
    }),
    ("queue_removed", |s| {
        s.home();
        s.ui.hybrid_queue = s.tracks(0..12);
        s.ui.hybrid_queue_index = 4;
        s.ui.hybrid_queue_active = true;
        s.frames(3);
        s.act(UiAction::ToggleQueuePopover);
        s.frames(3);
        s.act(UiAction::RemoveQueueIndex(6));
    }),
    ("home_failed", |s| {
        s.home();
        s.ui.home_sections.clear();
        s.ui.home_shelves.clear();
        s.ui.home_playlists.clear();
        s.ui.home_albums.clear();
        s.ui.home_songs.clear();
    }),
    ("player_link", |s| {
        s.home();
        s.act(UiAction::SetSleepTimer(30));
        s.act(UiAction::ToggleShuffleMode);
        s.ui.settings.desktop_lyrics_enabled = true;
        s.frames(6);
        let album = |a: &UiAction| matches!(a, UiAction::GoToAlbumByName { .. });
        let link = s.ui.hit_regions.iter().rev().find(|h| album(&h.action)).map(|h| h.rect);
        let link = link.expect("the player bar links to the album");
        s.at(link.center_x(), link.center_y());
    }),
    ("volume", |s| {
        s.home();
        s.frames(3);
        let icon = s.ui.volume_popover_anchor;
        s.at(icon.center_x(), icon.center_y());
    }),
    ("output_device_menu", |s| {
        s.home();
        s.ui.devices = devices();
        s.frames(3);
        s.act(UiAction::OpenOutputDeviceMenu);
    }),
    ("output_devices", |s| {
        s.settings(SettingsSectionId::Audio);
        s.ui.devices = devices();
        s.settle();
        s.act(UiAction::ToggleOutputDevicePopover);
    }),
    ("more", |s| {
        s.home();
        s.frames(3);
        s.act(UiAction::ToggleMorePopover);
    }),
    ("context_menu", |s| {
        s.route(PageRoute::LibSongs);
        s.frames(3);
        s.context_menu();
    }),
    ("context_menu_playlists", |s| {
        s.route(PageRoute::LibSongs);
        s.frames(3);
        s.context_menu();
        s.act(UiAction::ToggleContextPlaylistSubmenu);
    }),
    ("context_menu_detail_sort", |s| {
        s.playlist();
        s.frames(3);
        s.click(|a| matches!(a, UiAction::OpenDetailContextMenu { .. }));
        s.frames(3);
        s.act(UiAction::ToggleContextSortSubmenu);
    }),
    ("context_menu_album", |s| {
        s.home();
        s.frames(3);
        let anchor = RectF::new(s.w * 0.5, s.h * 0.4, 1.0, 1.0);
        let card = MediaCardItem {
            id: "1".into(),
            kind: "albums".into(),
            title: "Aurora Highway".into(),
            ..Default::default()
        };
        s.act(UiAction::OpenPlaylistCardContextMenu { card, anchor });
    }),
    ("lyrics_menu", |s| s.lyrics_menu(ContextMenuTarget::NowPlaying)),
    ("lyrics_menu_bright", |s| {
        s.lyrics(word_lyrics());
        s.ui.smtc.artwork_url = Some(art(if env("COVER").is_empty() { 6 } else { 2 }));
        s.frames(40);
        let more = s.ui.lyrics_view.hit_zones.iter().find_map(|z| match z.action {
            LyricsHitAction::OpenMoreMenu(button) => Some(button),
            _ => None,
        });
        let button = more.expect("the lyrics page has a menu button");
        s.ui.context_menu = Some(ContextMenuState::new(button, ContextMenuTarget::NowPlaying, true));
    }),
    ("lyrics_menu_display", |s| {
        s.lyrics_menu(ContextMenuTarget::NowPlaying);
        s.act(UiAction::ToggleContextDisplaySubmenu);
    }),
    ("lyrics_menu_translate", |s| s.lyrics_menu(ContextMenuTarget::LyricsTranslate)),
    ("toast", |s| {
        s.home();
        s.toast("已添加到播放列表“Late Night Study”", false);
    }),
    ("toast_error", |s| {
        s.home();
        s.toast("无法连接到服务器：请求超时，请检查网络后重试。如果问题持续存在，请在设置中检查代理。", true);
    }),
    ("modal_close", |s| {
        s.home();
        s.frames(3);
        s.ui.close_prompt_open = true;
    }),
    ("modal_confirm", |s| {
        s.home();
        s.frames(3);
        s.act(UiAction::AskBefore(Box::new(UiAction::ClearPlatformCache("all"))));
    }),
    ("modal_playlist_name", |s| {
        s.local(LocalMusicSubTab::Playlists);
        s.frames(3);
        s.act(UiAction::LocalPlaylist(LocalPlaylistAction::New(Vec::new())));
    }),
    ("modal_playlist_delete", |s| {
        s.local(LocalMusicSubTab::Playlists);
        s.frames(3);
        s.act(UiAction::LocalPlaylist(LocalPlaylistAction::New(Vec::new())));
        for ch in "Late Night Study\r".chars() {
            s.ui.on_char_input(ch);
        }
        let id = AppUi::local_playlist_names().remove(0).0;
        s.act(UiAction::LocalPlaylist(LocalPlaylistAction::Delete(id)));
    }),
    ("modal_folders", |s| {
        s.local(LocalMusicSubTab::Playlists);
        s.frames(3);
        s.act(UiAction::OpenLocalFolderPickerModal);
    }),
    ("modal_transfer", |s| {
        s.playlist();
        s.frames(3);
        s.ui.transfer_modal = Some(transfer(s.tracks(0..14), false));
    }),
    ("modal_transfer_done", |s| {
        s.playlist();
        s.frames(3);
        s.ui.transfer_modal = Some(transfer(s.tracks(0..14), true));
    }),
    ("modal_transfer_running", |s| {
        s.playlist();
        s.frames(3);
        let mut tm = transfer(s.tracks(0..14), false);
        (tm.running, tm.completed, tm.matched) = (true, 6, 5);
        tm.current_track_name = "Glass Elevator — Echo Park".into();
        s.ui.transfer_modal = Some(tm);
    }),
    ("modal_update_download", |s| {
        s.home();
        s.frames(3);
        let mut m = update_modal();
        (m.downloading, m.download_progress, m.downloaded_bytes) = (true, 0.4, 9_600_000);
        s.ui.update_modal = Some(m);
    }),
    ("modal_update", |s| {
        s.home();
        s.frames(3);
        s.ui.update_modal = Some(update_modal());
    }),
    ("modal_whats_new", |s| {
        s.home();
        s.frames(3);
        s.ui.open_whats_new_modal(PostUpdateSummary {
            version: "0.4.1".into(),
            notes: String::new(),
            installed_at: String::new(),
        });
    }),
    ("modal_artists", |s| {
        s.home();
        s.frames(3);
        s.act(UiAction::OpenArtistPicker {
            artists: strings(&["Lumen Orchestra", "Mina Lin", "Haru & The Keys"]),
            source_title: "Aurora Highway".into(),
        });
    }),
    ("modal_listen_together", |s| {
        s.home();
        s.frames(3);
        s.act(UiAction::OpenListenTogetherModal);
    }),
    ("comments", |s| s.comments()),
    ("lyrics", |s| s.lyrics(word_lyrics())),
    ("lyrics_plain", |s| {
        let mut l = word_lyrics();
        for line in &mut l.lines {
            line.syllables.clear();
            line.has_word_sync = false;
            line.translation = None;
        }
        l.is_syllable_synced = false;
        s.lyrics(l);
    }),
    ("lyrics_none", |s| {
        s.lyrics(word_lyrics());
        s.ui.attach_current_lyrics(None);
    }),
    ("lyrics_loading", |s| {
        s.lyrics(word_lyrics());
        s.ui.attach_current_lyrics(None);
        s.ui.lyrics_loading = true;
    }),
    ("lyrics_immersive", |s| {
        s.lyrics(word_lyrics());
        s.act(UiAction::ToggleLyricsImmersiveMode);
    }),
    ("lyrics_hover", |s| {
        s.lyrics(word_lyrics());
        let (x, y) = (s.w * 0.3, s.h * 0.7);
        s.at(x, y);
    }),
    ("lyrics_queue", |s| {
        s.queue();
        s.lyrics(word_lyrics());
        s.frames(3);
        s.ui.handle_lyrics_action(LyricsHitAction::ToggleLyricsQueue);
    }),
    ("lyrics_line_menu", |s| {
        s.lyrics(word_lyrics());
        s.frames(4);
        s.ui.on_right_click(s.w * 0.6, s.h * 0.32);
    }),
    ("lyrics_untimed", |s| {
        let text: Vec<String> = word_lyrics().lines.iter().map(|l| l.text.clone()).collect();
        let l = crate::lyrics::parse_unsynced_plain_lyrics(&text.join("\n"), 248.0, "LRCLIB");
        s.lyrics(l.expect("plain lyrics"));
    }),
    ("lyrics_scrolled", |s| {
        s.lyrics(word_lyrics());
        s.frames(4);
        s.at(s.w * 0.7, s.h * 0.45);
        s.ui.on_wheel(-4.0);
    }),
    ("lyrics_line_hover", |s| {
        s.lyrics(word_lyrics());
        s.frames(4);
        s.at(s.w * 0.7, s.h * 0.62);
    }),
    ("lyrics_interlude", |s| {
        let mut l = word_lyrics();
        for line in l.lines.iter_mut().skip(15) {
            line.start_sec += 24.0;
            line.end_sec += 24.0;
            for w in &mut line.syllables {
                w.start_sec += 24.0;
                w.end_sec += 24.0;
            }
        }
        s.lyrics(l);
        s.play_from(70.0);
    }),
    ("lyrics_end", |s| {
        s.lyrics(word_lyrics());
        s.play_from(143.0);
    }),
    ("lyrics_furigana", |s| {
        let l = japanese_lyrics();
        s.ui.settings.lyrics_show_furigana = true;
        s.ui.lyrics_view.show_furigana = true;
        s.ui.lyrics_view.show_romaji = false;
        crate::furigana::set_readings_for_test(&l, &japanese_readings);
        s.lyrics(l);
    }),
    ("lyrics_all_rows", |s| {
        let l = japanese_lyrics();
        s.ui.settings.lyrics_show_furigana = true;
        s.ui.lyrics_view.show_furigana = true;
        crate::furigana::set_readings_for_test(&l, &japanese_readings);
        s.lyrics(l);
    }),
    ("lyrics_duet", |s| {
        s.lyrics(ttml_lyrics("en", &[
            ("v1", "City |lights |keep |calling |home", "(calling |home)"),
            ("v2", "Hold |me |under |neon |rain", ""),
            ("v1", "Every |heartbeat |paints |the |horizon", "(ooh)"),
            ("v2", "Only |morning |knows |our |names", ""),
        ]));
    }),
    ("lyrics_rtl", |s| {
        s.lyrics(ttml_lyrics("ar", &[
            ("v1", "أضواء |المدينة |تناديني", ""),
            ("v2", "خذني |معك |إلى |البعيد", ""),
            ("v1", "كل |نبضة |ترسم |الأفق |في |عيني", "(في |عيني)"),
        ]));
    }),
    ("lyrics_korean", |s| {
        let mut l = ttml_lyrics("ko", &[
            ("v1", "서울의 |밤은 |길고 |조용해", ""),
            ("v1", "너의 |이름을 |다시 |불러 |본다", ""),
            ("v1", "불빛 |아래 |우리 |둘이", "(우리 |둘이)"),
        ]);
        let rows = [
            ("seourui bameun gilgo joyonghae", "首尔的夜又长又安静"),
            ("neoui ireumeul dasi bulleo bonda", "再一次呼唤你的名字"),
            ("bulbit arae uri duri", "灯光之下，我们两个人"),
        ];
        for (i, line) in l.lines.iter_mut().enumerate() {
            line.romaji = Some(rows[i % 3].0.into());
            line.translation = Some(rows[i % 3].1.into());
        }
        s.lyrics(l);
    }),
    ("lyrics_long", |s| {
        s.lyrics(ttml_lyrics("en", &[
            ("v1", "I |was |standing |at |the |corner |of |the |street |we |used |to |know, |counting |every |window |till |the |lights |went |low", ""),
            ("v1", "And |nobody |ever |told |me |that |the |quiet |would |be |loud", "(and |nobody |ever |told |me |so)"),
            ("v1", "Incomprehensibilities |and |counterrevolutionaries", ""),
        ]));
    }),
    ("lyrics_bright", |s| {
        s.lyrics(word_lyrics());
        s.ui.smtc.artwork_url = Some(art(6));
    }),
    ("lyrics_no_cover", |s| {
        s.lyrics(word_lyrics());
        s.ui.smtc.artwork_url = None;
    }),
    ("lyrics_silk", |s| s.backdrop(LyricsBackdropStyle::Silk, 0)),
    ("lyrics_silk_bright", |s| s.backdrop(LyricsBackdropStyle::Silk, 6)),
    ("lyrics_latent", |s| s.backdrop(LyricsBackdropStyle::Latent, 0)),
    ("lyrics_latent_bright", |s| s.backdrop(LyricsBackdropStyle::Latent, 6)),
    ("lyrics_long_title", |s| {
        s.lyrics(word_lyrics());
        s.ui.smtc.title = "A Very Long Song Title That Goes On (feat. Somebody Else) [2026 Remastered Edition]".into();
        s.ui.smtc.artist = "The International Philharmonic Lumen Orchestra & Friends".into();
    }),
    ("lyrics_buffering", |s| {
        s.lyrics(word_lyrics());
        s.ui.playback_loading = true;
        s.ui.playback_loading_started = Some(Instant::now());
    }),
    ("comments_empty", |s| s.comments_with(|p| {
        p.items.clear();
        (p.hot_total, p.latest_total, p.total_pages, p.has_more) = (Some(0), Some(0), 1, false);
    })),
    ("comments_error", |s| s.comments_with(|p| {
        p.items.clear();
        p.error = Some("timeout".into());
    })),
    ("comments_loading", |s| {
        s.home();
        s.ui.settings.playback_backend = PlaybackBackend::NetEase;
        s.frames(2);
        s.act(UiAction::OpenCommentsModal);
        s.ui.comments_modal.loading = true;
    }),
    ("comments_lyrics", |s| {
        s.lyrics(word_lyrics());
        s.comments_page(|_| ());
    }),
    ("visualizer", |s| s.route(PageRoute::Visualizer)),
    ("settings", |s| s.route(PageRoute::Settings)),
    ("settings_general", |s| s.settings(SettingsSectionId::General)),
    ("settings_sources", |s| s.settings(SettingsSectionId::Sources)),
    ("settings_audio", |s| s.settings(SettingsSectionId::Audio)),
    ("settings_library", |s| s.settings(SettingsSectionId::Library)),
    ("settings_appearance", |s| s.settings(SettingsSectionId::Appearance)),
    ("settings_lyrics", |s| s.settings(SettingsSectionId::Lyrics)),
    ("settings_advanced", |s| s.settings(SettingsSectionId::Advanced)),
    ("settings_about", |s| s.settings(SettingsSectionId::About)),
    ("settings_hotkeys", |s| {
        s.ui.settings.global_hotkeys_enabled = true;
        s.settings_detail(SettingsDetailPage::Hotkeys);
    }),
    ("settings_colors", |s| s.settings_detail(SettingsDetailPage::CustomColors)),
    ("settings_background", |s| s.settings_detail(SettingsDetailPage::AppBackground)),
    ("settings_background_media", |s| {
        s.ui.settings.custom_bg_mode = CustomBgMode::CustomMedia;
        s.ui.settings.custom_bg_path = "C:\\Pictures\\wallpaper.png".to_string();
        s.settings_detail(SettingsDetailPage::AppBackground);
    }),
    ("settings_material", |s| s.settings_detail(SettingsDetailPage::Material)),
    ("settings_typography", |s| s.settings_detail(SettingsDetailPage::Typography)),
    ("settings_motion", |s| s.settings_detail(SettingsDetailPage::Motion)),
    ("settings_desktop_lyrics", |s| s.settings_detail(SettingsDetailPage::DesktopLyrics)),
    ("settings_cache", |s| s.settings_detail(SettingsDetailPage::Cache)),
    ("settings_custom_sources", |s| s.settings_detail(SettingsDetailPage::CustomSources)),
    ("settings_plugins", |s| s.settings_detail(SettingsDetailPage::Plugins)),
    ("plugins_none", |s| s.settings_window(SettingsDetailPage::Plugins)),
    ("plugins_list", |s| s.plugins(None)),
    ("plugins_open", |s| s.plugins(Some("com.example.demo"))),
    ("plugins_open_native", |s| s.plugins(Some("com.example.native-rpc"))),
    ("plugins_loading", |s| {
        s.settings_window(SettingsDetailPage::Plugins);
        s.ui.plugins_ui.scanning = true;
    }),
    ("plugins_failed", |s| {
        s.plugins(None);
        s.ui.plugins_ui.url_input = "https://example.com/plugins/aurora.zip".into();
        s.ui.handle_plugin_imported(Err(
            "unsupported plugin URL file 'aurora.zip': expected .js, .amtheme.json, .amlyrics.json, or .clap".into(),
        ));
    }),
    ("plugins_safe_mode", |s| {
        s.plugins(None);
        s.ui.plugins_ui.safe_mode_override = Some(crate::plugins::SafeModePolicy::active_with(
            crate::plugins::SafeModeReason::BootCrashLoop { unclean_starts: 3, window_sec: 60 },
        ));
        for p in &mut s.ui.plugins_ui.plugins {
            p.status = crate::plugins::PluginRuntimeStatus::BypassedSafeMode;
        }
        s.ui.plugins_ui.bump_rev();
    }),
    ("plugins_remove", |s| {
        s.plugins(None);
        s.act(UiAction::AskBefore(Box::new(UiAction::PluginRemove("com.example.demo".into()))));
    }),
    ("plugins_trust", |s| {
        s.plugins(None);
        s.act(UiAction::AskBefore(Box::new(UiAction::PluginTrust("com.example.native-rpc".into()))));
    }),
    ("sources_none", |s| s.settings_window(SettingsDetailPage::CustomSources)),
    ("sources_list", |s| s.sources()),
    ("sources_failed", |s| {
        s.sources();
        s.ui.custom_source_ui.url_input = "https://example.com/source.js".into();
        s.ui.custom_source_ui.status_msg = Some(("在线音源下载失败：HTTP 404".into(), true));
    }),
    ("sources_home", |s| {
        s.ui.settings.playback_backend = PlaybackBackend::CustomSource;
        s.route(PageRoute::Home);
        s.ui.custom_source_ui.registry = page_custom_sources::tests::demo_registry();
        crate::custom_sources::downloader::set_tasks_for_preview(
            page_custom_sources::tests::demo_tasks(),
        );
    }),
    ("settings_bili", |s| s.settings_detail(SettingsDetailPage::BiliPlayback)),
    ("settings_proxy", |s| s.settings_detail(SettingsDetailPage::Proxy)),
    ("settings_diagnostics", |s| s.settings_detail(SettingsDetailPage::Diagnostics)),
    ("settings_spatial", |s| {
        s.ui.binaural.active = true;
        s.settings_detail(SettingsDetailPage::SpatialAudio);
    }),
    ("settings_quality_badge", |s| {
        s.ui.settings.lyrics_audio_quality_badge.enabled = true;
        s.settings_detail(SettingsDetailPage::QualityBadge);
    }),
    ("settings_refresh_rates", |s| s.settings_detail(SettingsDetailPage::RefreshRates)),
    ("settings_supporters", |s| s.settings_detail(SettingsDetailPage::Supporters)),
    ("settings_background_gradient", |s| {
        s.ui.settings.custom_bg_mode = CustomBgMode::SolidColor;
        s.ui.settings.custom_bg_gradient_enabled = true;
        s.settings_detail(SettingsDetailPage::AppBackground);
    }),
    ("settings_netease", |s| {
        s.ui.settings.playback_backend = PlaybackBackend::NetEase;
        s.settings(SettingsSectionId::Sources);
    }),
    ("settings_search", |s| s.settings_search("歌词")),
    ("settings_search_none", |s| s.settings_search("zzz")),
    ("settings_window", |s| {
        s.home();
        s.frames(3);
        s.ui.open_settings_overlay(None);
    }),
    ("ne_home", |s| s.netease(PageRoute::Home)),
    ("ne_home_scrolled", |s| {
        s.netease(PageRoute::Home);
        s.scroll(700.0);
    }),
    ("ne_home_hover", |s| {
        s.netease(PageRoute::Home);
        s.frames(4);
        s.hover(|a| matches!(a, UiAction::OpenContainerFromCard { kind, .. } if kind == "ne-playlist"));
    }),
    ("ne_home_loading", |s| {
        s.netease(PageRoute::Home);
        s.ui.home_sections.clear();
    }),
    ("ne_home_signed_out", |s| {
        s.netease(PageRoute::Home);
        s.ui.settings.netease_cookie.clear();
        s.ui.netease_account = Default::default();
        s.ui.sidebar_playlists.clear();
    }),
    ("ne_browse", |s| s.netease(PageRoute::Browse)),
    ("ne_browse_scrolled", |s| {
        s.netease(PageRoute::Browse);
        s.scroll(620.0);
    }),
    ("ne_browse_playlists", |s| s.netease_tab(1)),
    ("ne_browse_charts", |s| s.netease_tab(2)),
    ("ne_browse_artists", |s| s.netease_tab(3)),
    ("ne_browse_category", |s| s.netease_tab(5)),
    ("ne_browse_category_loading", |s| {
        s.netease_tab(5);
        s.ui.ne_browse_cat_cards.values_mut().for_each(Vec::clear);
    }),
    ("ne_radio", |s| s.netease(PageRoute::Radio)),
    ("ne_inbox", |s| s.netease_inbox(0)),
    ("ne_inbox_comments", |s| s.netease_inbox(1)),
    ("ne_inbox_empty", |s| s.netease_inbox(2)),
    ("ne_inbox_loading", |s| {
        s.netease_inbox(0);
        s.ui.ne_inbox.conversations.clear();
        s.ui.ne_inbox.loading = true;
    }),
    ("ne_inbox_error", |s| {
        s.netease_inbox(3);
        s.ui.ne_inbox.error = Some("error sending request for url: operation timed out".into());
    }),
    ("ne_inbox_thread", |s| s.netease_thread()),
    ("ne_new_playlist", |s| {
        s.netease(PageRoute::Home);
        s.frames(3);
        s.act(UiAction::OpenNetEaseCreatePlaylist);
        for ch in "深夜自习室 Late Night".chars() {
            s.ui.on_char_input(ch);
        }
    }),
    ("ne_qr", |s| s.netease_qr(801)),
    ("ne_qr_zoom", |s| {
        s.netease_qr(801);
        s.act(UiAction::OpenQrZoomModal);
    }),
    ("ne_qr_zoom_scanned", |s| {
        s.netease_qr(802);
        s.act(UiAction::OpenQrZoomModal);
    }),
    ("ne_qr_zoom_expired", |s| {
        s.netease_qr(800);
        s.act(UiAction::OpenQrZoomModal);
    }),
    ("kugou_qr_zoom", |s| {
        s.netease_qr(801);
        s.ui.settings.playback_backend = PlaybackBackend::KuGou;
        s.ui.kugou_qr_mode = crate::kugou_api::KuGouQrLoginMode::Concept;
        s.ui.kugou_qr = s.ui.netease_qr.take().map(|qr| NetEaseQrState {
            status_code: 1,
            status_text: "等待使用手机「酷狗概念版」扫描二维码…".into(),
            ..qr
        });
        s.act(UiAction::OpenQrZoomModal);
    }),
    ("custom_source_home", |s| {
        s.ui.settings.playback_backend = PlaybackBackend::CustomSource;
        s.route(PageRoute::Home);
    }),
    ("bili_home", |s| s.bili(PageRoute::Home)),
    ("bili_home_card_hover", |s| {
        s.bili(PageRoute::Home);
        s.frames(4);
        s.at(s.w - 140.0, 270.0);
    }),
    ("bili_home_loading", |s| {
        s.bili(PageRoute::Home);
        s.ui.bili_home.feed_items.clear();
        s.ui.bili_home.feed_loading = true;
    }),
    ("bili_home_error", |s| {
        s.bili(PageRoute::Home);
        s.ui.bili_home.feed_items.clear();
        s.ui.bili_home.feed_error = Some("首页推荐请求失败: error sending request for url".into());
    }),
    ("bili_ranking", |s| {
        s.bili(PageRoute::Home);
        s.ui.bili_home.active_tab = page_bili_home::BiliHomeTab::Ranking(0);
    }),
    ("bili_favorites", |s| s.bili_signed_in(PageRoute::BiliFavorites)),
    ("bili_dynamic", |s| {
        s.bili_signed_in(PageRoute::BiliDynamic);
        s.ui.bili_social.dyn_filter = crate::bilibili_api::BiliDynamicFilter::All;
    }),
    ("bili_dynamic_videos", |s| s.bili_signed_in(PageRoute::BiliDynamic)),
    ("bili_messages", |s| s.bili_signed_in(PageRoute::BiliMessages)),
    ("bili_signed_out", |s| s.bili(PageRoute::BiliFavorites)),
    ("bili_watch_later", |s| s.bili_detail("bili-toview", "稍后再看", "24 个视频")),
    ("bili_creator", |s| s.bili_detail("bili-up", "流明管弦乐团", "128万 粉丝")),
    ("bili_video", |s| s.bili_video()),
    ("bili_video_skipped", |s| {
        s.bili_video();
        s.skip_segments();
        s.ui.bili_video_stage.sponsor_undo_toast = Some(page_bili_video::BiliSponsorSkipToast {
            uuid: "s1".into(),
            category: SponsorBlockCategory::Sponsor,
            from_sec: 30.0,
            to_sec: 68.0,
            created_at: Instant::now(),
        });
    }),
    ("bili_video_menu", |s| {
        s.bili_video();
        s.skip_segments();
        s.ui.bili_video_stage.sponsor_prompt_seg =
            s.ui.bili_video_stage.sponsor_segments.get(1).cloned();
        s.frames(3);
        s.act(UiAction::ToggleBiliVideoPopover(BiliVideoPopover::PlayerSettings));
    }),
    ("bili_video_danmaku", |s| {
        s.bili_video();
        s.frames(3);
        s.act(UiAction::ToggleBiliVideoPopover(BiliVideoPopover::DanmakuSettings));
    }),
    ("bili_video_words", |s| {
        s.bili_video();
        s.ui.settings.bili_danmaku_blocklist_enabled = true;
        s.ui.settings.bili_danmaku_blocklist =
            strings(&["前方高能", "/233+/i", "剧透", "第一", "签到打卡", "火钳刘明", "/^[0-9]+$/"]);
        s.ui.bili_video_stage.dm_settings_tab = 1;
        s.frames(3);
        s.act(UiAction::ToggleBiliVideoPopover(BiliVideoPopover::DanmakuSettings));
    }),
    ("bili_video_comments_end", |s| {
        s.bili_video();
        s.ui.bili_video_stage.comments_more_error = Some("timeout".into());
        s.frames(3);
        s.ui.bili_video_stage.left_scroll_target_y = 9000.0;
    }),
    ("bili_video_playing", |s| s.bili_video_playing(1920, 1080)),
    ("bili_video_seek", |s| {
        s.bili_video_playing(1920, 1080);
        s.skip_segments();
        s.frames(3);
        s.hover(|a| matches!(a, UiAction::ScrubMiniPlayerSeek(_)));
    }),
    ("bili_video_pip_half", |s| {
        s.bili_video_playing(1920, 1080);
        s.bili_scroll(0.5);
    }),
    ("bili_video_pip", |s| {
        s.bili_video_playing(1920, 1080);
        s.bili_scroll(1.2);
    }),
    ("bili_video_pip_hover", |s| {
        s.bili_video_playing(1920, 1080);
        s.bili_scroll(1.2);
        s.frames(4);
        let r = s.ui.bili_video_stage.player_rect;
        s.at(r.center_x(), r.center_y());
    }),
    ("bili_video_square", |s| s.bili_video_playing(1440, 1080)),
    ("bili_video_portrait", |s| s.bili_video_playing(1080, 1920)),
    ("bili_video_portrait_volume", |s| {
        s.bili_video_playing(1080, 1920);
        s.frames(3);
        s.act(UiAction::ToggleBiliVideoPopover(BiliVideoPopover::Volume));
    }),
    ("bili_video_quality", |s| {
        s.bili_video_playing(1920, 1080);
        s.ui.bili_video_stage.available_heights = vec![2160, 1080, 720, 480, 360];
        s.frames(3);
        s.act(UiAction::ToggleBiliVideoPopover(BiliVideoPopover::Quality));
    }),
    ("bili_video_speed", |s| {
        s.bili_video_playing(1920, 1080);
        s.frames(3);
        s.act(UiAction::SetBiliVideoSpeed(1.5));
        s.act(UiAction::ToggleBiliVideoPopover(BiliVideoPopover::Speed));
    }),
    ("bili_video_codec", |s| {
        s.bili_video_playing(1920, 1080);
        s.frames(3);
        s.act(UiAction::ToggleBiliVideoPopover(BiliVideoPopover::Codec));
    }),
    ("bili_video_fullscreen", |s| {
        s.bili_video_playing(1920, 1080);
        s.ui.is_window_fullscreen = true;
        s.frames(3);
        s.at(s.w * 0.5, s.h - 30.0);
    }),
    ("bili_video_coin", |s| {
        s.bili_video_playing(1920, 1080);
        s.ui.bili_video_stage.confirm = Some(BiliVideoConfirm::Coin);
    }),
    ("bili_video_loading", |s| {
        s.bili_video();
        s.ui.bili_video_stage.page_info = None;
        s.ui.bili_video_stage.page_info_loading = true;
        s.ui.bili_video_stage.comments.clear();
        s.ui.bili_video_stage.comments_loading = true;
    }),
    ("bili_video_failed", |s| {
        s.bili_video_playing(1920, 1080);
        s.ui.bili_video_engine.stop();
        s.ui.bili_video_engine.mark_unavailable("啥都木有 (-404)".into());
        s.ui.bili_video_stage.comments.clear();
        s.ui.bili_video_stage.comments_error = Some("评论区已关闭".into());
    }),
];

/// Windows of their own, drawn on a made-up desktop: name, and what saves the picture.
const POPUPS: &[(&str, PopupFn)] = &[
    ("tray_menu", |s, dpi, path| s.tray_menu(dpi, path, true, Some(TrayMenuItemId::PlayPause))),
    ("tray_menu_acrylic", |s, dpi, path| {
        s.ui.settings.desktop_lyrics_enabled = true;
        s.tray_menu(dpi, path, false, Some(TrayMenuItemId::ToggleDesktopLyrics));
    }),
    ("tray_menu_idle", |s, dpi, path| {
        s.ui.smtc = SmtcState::default();
        s.tray_menu(dpi, path, true, Some(TrayMenuItemId::OpenApp));
    }),
    ("perf_window", |s, dpi, path| s.perf_window(dpi, path, None)),
    ("perf_window_pin", |s, dpi, path| s.perf_window(dpi, path, Some(HeaderButton::Pin))),
];

/// Name, what is on screen before, and what starts the change.
const STRIPS: &[(&str, SceneFn, SceneFn)] = &[
    ("move_route", |s| s.home(), |s| s.act(UiAction::Navigate(PageRoute::LibSongs))),
    ("move_album_open", |s| s.home(), |s| {
        s.click(|a| matches!(a, UiAction::OpenContainerFromCard { .. }));
        let data = s.album_data();
        s.ui.detail_data = Some(data);
        s.ui.detail_loading = false;
    }),
    ("move_lyrics_open", |s| s.home(), |s| s.act(UiAction::ToggleLyricsOverlay)),
    ("move_lyrics_close", |s| s.lyrics(word_lyrics()), |s| s.act(UiAction::ToggleLyricsOverlay)),
    ("move_lyrics_open_album", |s| s.album(), |s| s.act(UiAction::ToggleLyricsOverlay)),
    ("move_lyrics_lines", |s| s.lyrics(word_lyrics()), |s| s.play_from(63.8)),
    ("move_queue", |s| {
        s.home();
        s.queue();
    }, |s| s.act(UiAction::ToggleQueuePopover)),
    ("move_sidebar_footer", |s| s.home(), |s| s.act(UiAction::ToggleSidebarFooterPopover)),
    ("move_more", |s| s.home(), |s| s.act(UiAction::ToggleMorePopover)),
    ("move_context_menu", |s| s.route(PageRoute::LibSongs), |s| s.context_menu()),
    ("move_more_close", |s| {
        s.home();
        s.act(UiAction::ToggleMorePopover);
    }, |s| s.act(UiAction::ToggleMorePopover)),
    ("move_dialog", |s| s.home(), |s| s.ui.close_prompt_open = true),
    ("move_card_hover", |s| s.home(), |s| {
        s.hover(|a| matches!(a, UiAction::OpenContainerFromCard { .. }));
    }),
    ("move_sidebar", |s| s.home(), |s| s.act(UiAction::ToggleSidebar)),
    ("move_settings_window", |s| s.home(), |s| s.ui.open_settings_overlay(None)),
    ("move_settings_push", |s| s.settings(SettingsSectionId::Lyrics), |s| {
        s.settings_click(|a| matches!(a, UiAction::OpenSettingsDetail(SettingsDetailPage::DesktopLyrics)));
    }),
    ("move_settings_pop", |s| s.settings_detail(SettingsDetailPage::DesktopLyrics), |s| {
        s.settings_click(|a| matches!(a, UiAction::CloseSettingsDetail));
    }),
    // Only in a narrow window, where the list of sections and the page take turns.
    ("move_settings_list", |s| s.settings(SettingsSectionId::Lyrics), |s| {
        s.settings_click(|a| matches!(a, UiAction::CloseSettingsDetail));
    }),
    ("move_toast", |s| s.home(), |s| s.toast("已添加到资料库", false)),
    ("move_shelf", |s| s.home(), |s| {
        let next = |a: &UiAction| matches!(a, UiAction::PageShelf { forward: true, .. });
        s.at(700.0, 250.0);
        s.frames(4);
        s.hover(next);
        let action = s.ui.hit_regions.iter().find(|h| next(&h.action)).map(|h| h.action.clone());
        s.act(action.expect("the first shelf scrolls"));
    }),
    ("move_ne_inbox", |s| {
        s.netease(PageRoute::Home);
        s.netease_messages();
    }, |s| s.act(UiAction::OpenNetEaseInbox)),
    ("move_wheel", |s| s.home(), |s| {
        s.at(700.0, 400.0);
        s.ui.on_wheel(-3.0);
    }),
    ("move_back", |s| {
        s.home();
        s.scroll(500.0);
        s.act(UiAction::Navigate(PageRoute::LibSongs));
    }, |s| s.act(UiAction::NavigateBack)),
    ("move_album_back", |s| {
        s.home();
        s.frames(4);
        s.click(|a| matches!(a, UiAction::OpenContainerFromCard { .. }));
        let data = s.album_data();
        s.ui.detail_data = Some(data);
        s.ui.detail_loading = false;
    }, |s| s.act(UiAction::NavigateBack)),
    ("move_route_twice", |s| s.home(), |s| {
        s.act(UiAction::Navigate(PageRoute::LibSongs));
        s.frames(5);
        s.act(UiAction::Navigate(PageRoute::LibAlbums));
    }),
    ("move_loaded", |s| {
        s.route(PageRoute::Home);
        s.ui.home_in_flight.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }, |s| {
        s.ui.home_in_flight.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        s.home();
    }),
    ("move_cover", |s| {
        s.ui.lib_songs = (0..40)
            .map(|i| {
                let mut t = track(i);
                t.artwork_url = Some(format!("https://example.test/late/{}.jpg", i % 4));
                t
            })
            .collect();
        s.route(PageRoute::LibSongs);
    }, |s| {
        for i in 0..4 {
            let url = format!("https://example.test/late/{i}.jpg");
            s.r.upload_decoded_artwork(url, cover(i), false);
        }
    }),
    ("move_cover_flow", |s| s.route(PageRoute::LibAlbums), |s| s.act(UiAction::ToggleAlbumsCoverFlow)),
    ("move_tab", |s| s.search("night"), |s| s.act(UiAction::SetSearchFilter(1))),
    ("move_local_tab", |s| s.local(LocalMusicSubTab::Songs), |s| {
        s.act(UiAction::SetLocalMusicSubTab(LocalMusicSubTab::Albums));
    }),
    ("move_queue_remove", |s| {
        s.home();
        s.queue();
        s.frames(3);
        s.act(UiAction::ToggleQueuePopover);
    }, |s| s.act(UiAction::RemoveQueueIndex(1))),
    ("move_queue_close", |s| {
        s.home();
        s.queue();
        s.frames(3);
        s.act(UiAction::ToggleQueuePopover);
    }, |s| s.act(UiAction::ToggleQueuePopover)),
    ("move_context_menu_close", |s| {
        s.route(PageRoute::LibSongs);
        s.frames(3);
        s.context_menu();
    }, |s| s.ui.context_menu = None),
    ("move_dialog_close", |s| {
        s.home();
        s.ui.close_prompt_open = true;
    }, |s| s.act(UiAction::ClosePromptCancel)),
    ("move_toast_close", |s| {
        s.home();
        s.toast("已添加到资料库", false);
    }, |s| s.ui.banner_text = None),
    ("move_theme", |s| s.home(), |s| {
        let other = if Theme::is_light() { AppThemeMode::Dark } else { AppThemeMode::Light };
        s.ui.apply_theme_mode(other);
    }),
    ("move_source", |s| s.home(), |s| s.act(UiAction::SetPlaybackBackend(PlaybackBackend::NetEase))),
    ("move_section", |s| s.home(), |s| s.act(UiAction::ToggleSectionLibrary)),
    ("move_settings_detail", |s| s.settings(SettingsSectionId::Appearance), |s| {
        s.act(UiAction::OpenSettingsDetail(SettingsDetailPage::Material));
    }),
    ("move_settings_window_close", |s| {
        s.home();
        s.frames(3);
        s.ui.open_settings_overlay(None);
    }, |s| s.ui.close_settings_overlay()),
    ("move_inbox", |s| {
        s.home();
        s.ui.settings.playback_backend = PlaybackBackend::NetEase;
    }, |s| s.ui.ne_inbox.open = true),
    ("move_new_playlist", |s| {
        s.home();
        s.ui.settings.playback_backend = PlaybackBackend::NetEase;
    }, |s| s.act(UiAction::OpenNetEaseCreatePlaylist)),
];

struct Stage {
    ui: AppUi,
    r: D2DRenderer,
    w: f32,
    h: f32,
}

impl Stage {
    fn perf_window(&mut self, dpi: f32, path: &std::path::Path, hover: Option<HeaderButton>) {
        let mut snap = PerfMonitorSnapshot { len: 100, ..Default::default() };
        for i in 0..100 {
            let wave = (i as f32 * 0.31).sin().abs();
            let late = i % 37 == 30;
            snap.samples[i] = PerfSample {
                fps: 144.0,
                frame_ms_peak: if late { 14.8 } else { 3.4 + wave * 1.2 },
                frame_ms_avg: 3.4,
                frame_budget_ms: 6.94,
                cpu_pct: 6.0 + wave * 9.0,
                gpu_pct: 14.0 + wave * 12.0,
                gpu_from_pdh: hover.is_none(),
                ram_mb: 1264.0,
                ram_private_mb: 1198.0,
                vram_mb: 320.0,
                disk_read_bps: wave * 1.8e6,
                disk_write_bps: 96.0e3,
                net_rx_bps: (1.0 - wave) * 9.0e5,
                net_tx_bps: 12.0e3,
            };
        }
        snap.latest = snap.samples[99];
        (snap.peak_frame_ms, snap.peak_cpu_gpu_pct, snap.peak_io_bps) = (14.8, 26.0, 1.9e6);
        snap.vram_budget_mb = 7168.0;
        let (w, h, px) =
            crate::perf_window::render_perf_window_to_bgra(&snap, true, hover, dpi).expect("draw");
        self.r.write_bgra_to_png(w, h, &px, path).expect("save png");
    }

    /// `solid`: a menu without acrylic on Windows 10. Otherwise a plain wallpaper shows through.
    fn tray_menu(&mut self, dpi: f32, path: &std::path::Path, solid: bool, lit: Option<TrayMenuItemId>) {
        let ui = &self.ui;
        let state = TrayMenuState {
            title: ui.smtc.title.clone(),
            artist: ui.smtc.artist.clone(),
            artwork_key: ui.smtc.artwork_url.clone(),
            has_cover: true,
            is_playing: ui.smtc.status == "Playing",
            is_liked: !ui.smtc.title.is_empty(),
            can_like: !ui.smtc.title.is_empty(),
            desktop_lyrics_enabled: ui.settings.desktop_lyrics_enabled,
            desktop_lyrics_locked: true,
            minimal_mode: false,
            is_light: Theme::is_light(),
            solid,
            accent: Theme::accent(),
        };
        let layout = tray_menu::compute_tray_menu_layout(&state);
        let look = crate::win_compat::DwmPopupLook { rounded: !solid, acrylic: !solid };
        let size = (layout.width, layout.height);
        let draw = |r: &mut D2DRenderer| {
            r.fill_rect(RectF::new(0.0, 0.0, size.0, size.1), Color::rgb(96, 132, 168));
            tray_menu::render_tray_menu(r, &state, &layout, lit, false, look);
        };
        self.r.save_popup_to_png(size, dpi, path, draw).expect("save png");
    }

    fn act(&mut self, a: UiAction) {
        self.ui.execute_action(a);
    }

    fn at(&mut self, x: f32, y: f32) {
        self.ui.on_mouse_move(x, y);
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.ui.step_and_render_ex(&mut self.r, DT, true);
        }
    }

    /// Draws until movement started by the scene has ended.
    fn settle(&mut self) {
        // Fades of new covers use the clock, not the frame time.
        std::thread::sleep(std::time::Duration::from_millis(200));
        for _ in 0..34 {
            // Hold the song in place, so two runs give the same picture.
            self.ui.playhead_anchor_inst = Instant::now();
            self.ui.step_and_render_ex(&mut self.r, 0.08, true);
        }
    }

    fn find(&self, want: fn(&UiAction) -> bool) -> RectF {
        let hit = self.ui.hit_regions.iter().find(|h| want(&h.action) && h.rect.x >= 0.0);
        hit.expect("the control is not on screen").rect
    }

    fn hover(&mut self, want: fn(&UiAction) -> bool) {
        let c = self.find(want);
        self.at(c.center_x(), c.center_y());
    }

    fn click(&mut self, want: fn(&UiAction) -> bool) {
        let c = self.find(want);
        self.at(c.center_x(), c.center_y());
        self.ui.on_mouse_down(c.center_x(), c.center_y());
        self.ui.on_mouse_up(c.center_x(), c.center_y());
    }

    fn scroll(&mut self, y: f32) {
        self.frames(2);
        self.ui.scroll_y = y.min(self.ui.max_scroll_y);
        self.ui.scroll_target_y = self.ui.scroll_y;
    }

    fn route(&mut self, route: PageRoute) {
        self.ui.route = route;
        self.ui.route_trans = 1.0;
    }

    fn tracks(&self, range: std::ops::Range<usize>) -> Vec<AgentTrackInput> {
        range.map(track).collect()
    }

    /// An online page before anything has arrived.
    fn placeholders(&mut self, route: PageRoute) {
        for counter in [&self.ui.home_in_flight, &self.ui.browse_in_flight, &self.ui.radio_in_flight] {
            counter.store(1, std::sync::atomic::Ordering::Release);
        }
        self.route(route);
    }

    fn home(&mut self) {
        self.ui.home_sections = vec![
            section("top", "为你精选", HomeSectionLayout::HomeTopPicks, 0, 6),
            section("recent", "最近播放", HomeSectionLayout::SquareShelf, 4, 10),
            section("songs", "新歌推荐", HomeSectionLayout::TrackGrid, 2, 12),
            section("artists", "常听艺人", HomeSectionLayout::CircularArtists, 6, 8),
            section("stations", "电台", HomeSectionLayout::RadioStationRow, 9, 6),
        ];
        self.route(PageRoute::Home);
    }

    fn shelves(&self) -> Vec<am_api::EditorialShelf> {
        use am_api::EditorialShelfKind as K;
        vec![
            shelf("最新推荐", K::HeroFlowcase, 0, 6),
            shelf("新歌精选", K::TrackGrid, 3, 12),
            shelf("热门播放列表", K::SquareShelf, 6, 10),
            shelf("每周热门 100 首", K::SquareShelf, 1, 8),
        ]
    }

    fn radio_shelves(&self) -> Vec<am_api::EditorialShelf> {
        use am_api::EditorialShelfKind as K;
        vec![
            shelf("正在直播", K::HeroFlowcase, 5, 4),
            shelf("按风格浏览电台", K::RadioStationRow, 2, 9),
            shelf("精选电台", K::SquareShelf, 8, 8),
        ]
    }

    fn recent(&mut self) {
        let mut e: Vec<PlayHistoryEntry> = Vec::new();
        for (i, track) in self.tracks(0..24).into_iter().enumerate() {
            e.push(PlayHistoryEntry {
                track,
                played_at_unix: Some(1_798_000_000 - i as u64 * 5400),
                play_count: Some(30 - i as u64),
                ..Default::default()
            });
        }
        self.ui.recent_history_bundle.recent_tracks = e;
        self.ui.recent_history_bundle.recent_containers =
            (0..8).map(|i| platform_card(i, "albums")).collect();
        self.ui.recent_history_rev += 1;
        self.route(PageRoute::LibRecent);
    }

    fn search(&mut self, q: &str) {
        self.ui.search_query = q.to_string();
        self.ui.search_cursor = q.len();
        self.ui.search_completed_query = q.to_string();
        self.ui.last_dispatched_query = q.to_string();
        self.ui.search_songs = self.tracks(0..20);
        self.ui.search_albums = cards("albums", 0, 10);
        self.ui.search_artists = cards("artists", 4, 8);
        self.ui.search_playlists = cards("playlists", 8, 8);
        self.ui.search_results_rev += 1;
        self.route(PageRoute::Search);
    }

    fn open_detail(&mut self, data: ContainerDetailData) {
        self.ui.pending_detail_id = data.id.clone();
        self.ui.pending_detail_title = data.title.clone();
        self.ui.pending_detail_artwork = data.artwork_url.clone();
        self.route(PageRoute::ContainerDetail {
            kind: data.kind.clone(),
            id: data.id.clone(),
            title_hint: data.title.clone(),
        });
        self.ui.detail_data = Some(data);
        self.ui.detail_loading = false;
        self.ui.detail_data_rev += 1;
    }

    fn album_data(&self) -> ContainerDetailData {
        ContainerDetailData {
            id: "g-0".into(),
            kind: "albums".into(),
            title: "Aurora Highway".into(),
            subtitle: "Lumen Orchestra · 2026".into(),
            description: "一张写给深夜公路的唱片：合成器铺出远处的极光，弦乐从车窗外缓缓经过。Recorded over two winters, it follows one long drive from dusk to first light.".into(),
            artwork_url: Some(art(0)),
            motion_video_url: None,
            tracks: self
                .tracks(0..14)
                .into_iter()
                .map(|mut t| {
                    t.album_name = "Aurora Highway".into();
                    t.artwork_url = Some(art(0));
                    t
                })
                .collect(),
            related_albums: cards("albums", 3, 8),
            release_sections: Vec::new(),
        }
    }

    /// Two discs, guests, long names and a long text.
    fn album_long(&mut self) {
        let mut data = self.album_data();
        data.title = "Paper Planes Over Taipei: The Complete Night Sessions (20th Anniversary Deluxe Edition)".into();
        data.subtitle = "The International Philharmonic Lumen Orchestra & Mina Lin · 2026-03-14".into();
        data.description = data.description.repeat(5);
        for (i, t) in data.tracks.iter_mut().enumerate() {
            t.artist_name = "The International Philharmonic Lumen Orchestra & Mina Lin".into();
            if i % 5 == 3 {
                t.artist_name += ", Sora Takahashi & Haru & The Keys featuring Kaito Ensemble";
                t.name += " (Live at the Harbour Hall, Second Night, With an Introduction by the Conductor)";
            }
            if i % 3 == 0 {
                t.audio_traits.push(TRAIT_EXPLICIT.into());
            }
            let (disc, number) = if i < 6 { (1, i + 1) } else { (2, i - 5) };
            t.audio_traits.extend(album_position_traits(Some(disc), Some(number as u64)));
        }
        self.open_detail(data);
        self.ui.detail_ui.about = DetailAbout {
            genre: Some("独立流行".into()),
            release_date: Some("2026-03-14".into()),
            copyright: Some("℗ 2026 Lumen Records".into()),
        };
    }

    fn album(&mut self) {
        let data = self.album_data();
        self.open_detail(data);
    }

    fn playlist(&mut self) {
        self.open_detail(ContainerDetailData {
            id: "pl-4".into(),
            kind: "library-playlists".into(),
            title: "Late Night Study · 深夜自习室".into(),
            subtitle: "我的播放列表".into(),
            description: "专注时听的歌。".into(),
            artwork_url: Some(art(4)),
            motion_video_url: None,
            tracks: self.tracks(0..40),
            related_albums: Vec::new(),
            release_sections: Vec::new(),
        });
    }

    fn artist(&mut self) {
        let part = |key: &str, title: &str, from| ArtistReleaseSection {
            key: key.into(),
            title: title.into(),
            items: cards("albums", from, 8),
        };
        self.open_detail(ContainerDetailData {
            id: "ar-6".into(),
            kind: "artists".into(),
            title: "Mina Lin".into(),
            subtitle: "独立流行".into(),
            description: "Singer-songwriter from Taipei.".into(),
            artwork_url: Some(art(6)),
            motion_video_url: None,
            tracks: self.tracks(0..12),
            related_albums: cards("albums", 0, 10),
            release_sections: vec![part("albums", "专辑", 0), part("singles", "单曲与 EP", 5)],
        });
    }

    fn library_filter(&mut self, route: PageRoute, text: &str) {
        self.route(route);
        self.frames(3);
        self.act(UiAction::FocusLocalFilter);
        for ch in text.chars() {
            self.ui.on_char_input(ch);
        }
    }

    fn local(&mut self, tab: LocalMusicSubTab) {
        self.ui.settings.playback_backend = PlaybackBackend::Local;
        self.route(PageRoute::LocalMusic);
        self.act(UiAction::SetLocalMusicSubTab(tab));
    }

    fn minimal(&mut self) {
        self.home();
        self.ui.set_minimal_mode(true);
    }

    fn queue(&mut self) {
        self.ui.test_base_queue = Some(self.tracks(0..18));
        self.ui.play_next_queue = self.tracks(20..22).into();
        self.ui.play_next_queue_ver += 1;
    }

    fn lyrics_menu(&mut self, target: ContextMenuTarget) {
        self.lyrics(word_lyrics());
        self.frames(30);
        self.ui.settings.local_bitperfect_enabled = true;
        let button = RectF::new(self.w - 60.0, 24.0, 32.0, 32.0);
        self.ui.context_menu = Some(ContextMenuState::new(button, target, true));
        self.frames(3);
    }

    fn context_menu(&mut self) {
        let anchor = RectF::new(self.w * 0.55, self.h * 0.35, 1.0, 1.0);
        self.act(UiAction::OpenTrackContextMenu { track: track(2), anchor });
    }

    fn toast(&mut self, text: &str, error: bool) {
        self.ui.banner_text = Some((text.to_string(), error, Instant::now()));
        self.ui.banner_duration_ms = 60_000;
    }

    fn comments(&mut self) {
        self.comments_with(|_| ());
    }

    fn comments_with(&mut self, change: fn(&mut CommentsPageResult)) {
        self.home();
        self.comments_page(change);
    }

    fn comments_page(&mut self, change: fn(&mut CommentsPageResult)) {
        self.ui.settings.playback_backend = PlaybackBackend::NetEase;
        self.frames(2);
        self.act(UiAction::OpenCommentsModal);
        let (epoch, key) = (self.ui.comments_modal.epoch, self.ui.comments_modal.track_key.clone());
        let mut page = CommentsPageResult {
            platform: CommentPlatform::Ncm,
            tab: CommentSortTab::Hot,
            resolved_song_id: "1".into(),
            hot_total: Some(262),
            latest_total: Some(10_523),
            page: 1,
            page_size: COMMENTS_PAGE_SIZE,
            total_pages: 14,
            items: comments(),
            error: None,
            bili_next_offset: None,
            has_more: true,
        };
        change(&mut page);
        self.ui.comments_modal.ingest(epoch, &key, page);
    }

    fn lyrics(&mut self, l: ParsedLyrics) {
        self.home();
        self.ui.attach_current_lyrics(Some(l));
        self.ui.show_lyrics_overlay = true;
        self.ui.lyrics_open_spring.snap(1.0);
        self.play_from(61.4);
    }

    fn backdrop(&mut self, style: LyricsBackdropStyle, cover: usize) {
        self.lyrics(word_lyrics());
        self.ui.settings.lyrics_backdrop_style = style;
        self.ui.smtc.artwork_url = Some(art(cover));
    }

    fn play_from(&mut self, sec: f64) {
        self.ui.smtc.position_sec = sec;
        self.ui.playhead_anchor_sec = sec;
        self.ui.playhead_anchor_inst = Instant::now();
    }

    /// The settings as they open over the main window.
    fn settings(&mut self, id: SettingsSectionId) {
        self.home();
        self.ui.open_settings_overlay(Some(id));
    }

    fn settings_detail(&mut self, page: SettingsDetailPage) {
        self.ui.pending_settings_detail = Some(page);
        self.settings(page.parent());
    }

    fn settings_click(&mut self, want: fn(&UiAction) -> bool) {
        let panel = self.ui.settings_overlay_rect;
        let surface = self.ui.settings_overlay_surface.as_ref().expect("the settings are open");
        let hit = surface.hits.iter().find(|h| want(&h.action)).expect("the control is not on screen");
        let (x, y) = (panel.x + hit.rect.center_x(), panel.y + hit.rect.center_y());
        self.ui.settings_overlay_mouse_down(x, y);
        self.ui.settings_overlay_mouse_up(x, y);
    }

    fn settings_search(&mut self, text: &str) {
        self.settings(SettingsSectionId::General);
        self.ui.settings_overlay_focus_search();
        self.ui.settings_overlay_paste(text);
    }

    /// A second-level page in the settings over the main window.
    fn settings_window(&mut self, page: SettingsDetailPage) {
        self.home();
        self.frames(2);
        self.ui.plugins_ui.test_only = true;
        self.ui.pending_settings_detail = Some(page);
        self.ui.open_settings_overlay(Some(page.parent()));
    }

    fn plugins(&mut self, open: Option<&str>) {
        self.settings_window(SettingsDetailPage::Plugins);
        let secret = ("com.example.demo".to_string(), "api_token".to_string());
        let mut list = page_plugins::tests::demo_plugins_fixture();
        let mut plain = list[2].clone();
        plain.id = "com.example.theme".into();
        plain.name = "Midnight Paper – a theme with a very long name that has to end somewhere".into();
        plain.description = "深蓝纸张质感的主题包。".into();
        plain.kind = crate::plugins::PluginKind::Theme;
        plain.capabilities = vec![crate::plugins::PluginCapability::Theme];
        plain.enabled = false;
        plain.status = crate::plugins::PluginRuntimeStatus::Disabled;
        let mut broken = plain.clone();
        broken.id = "com.example.unreadable".into();
        broken.name = broken.id.clone();
        broken.version.clear();
        broken.author.clear();
        broken.description.clear();
        broken.capabilities.clear();
        broken.manifest = None;
        broken.status = crate::plugins::PluginRuntimeStatus::InvalidManifest {
            error: "invalid plugin.json: expected `,` or `}` at line 7 column 3".into(),
        };
        list.extend([plain, broken]);
        self.ui.plugins_ui.apply_snapshot(list, Default::default(), [(secret, true)].into());
        if let Some(id) = open {
            self.act(UiAction::PluginToggleExpand(id.into()));
        }
    }

    fn sources(&mut self) {
        self.settings_window(SettingsDetailPage::CustomSources);
        let mut registry = page_custom_sources::tests::demo_registry();
        let mut off = registry.sources[1].clone();
        off.id = "src_off".into();
        off.meta.name = "A source whose name is far too long for one line of the list".into();
        off.meta.author = "SomebodyWithALongName".into();
        off.meta.format = crate::custom_sources::CustomSourceFormat::SimpleJs;
        off.enabled = false;
        registry.sources.push(off);
        self.ui.custom_source_ui.registry = registry;
    }

    fn bili(&mut self, route: PageRoute) {
        self.ui.settings.playback_backend = PlaybackBackend::Bilibili;
        self.ui.settings.bili_ui_mode = BiliUiMode::Video;
        self.ui.bili_home.feed_items = (0..24).map(bili_item).collect();
        self.ui.bili_social.fav_folders = (0..8)
            .map(|i| crate::bilibili_api::BiliCard {
                id: format!("{i}"),
                kind: "bili-fav".into(),
                title: ALBUMS[i].0.into(),
                subtitle: format!("{} 个视频", 12 + i * 7),
                artwork_url: Some(art(i)),
                ..Default::default()
            })
            .collect();
        self.ui.bili_social.fav_selected_id = "0".into();
        self.ui.bili_social.fav_tracks = self.tracks(0..18);
        self.route(route);
    }

    /// NetEase pages with the sections `netease_api` builds for a signed-in account.
    fn netease(&mut self, route: PageRoute) {
        self.ui.settings.playback_backend = PlaybackBackend::NetEase;
        self.ui.settings.netease_cookie = "MUSIC_U=gallery;".into();
        self.ui.settings.netease_uid = 42;
        self.ui.netease_account.logged_in = true;
        self.ui.netease_account.uid = 42;
        self.ui.netease_account.nickname = "晚风知我意".into();
        self.ui.ne_inbox.unread.private_msg = 3;
        self.ui.ne_inbox.unread.comment = 1;
        for (i, card) in self.ui.sidebar_playlists.iter_mut().enumerate() {
            card.kind = "ne-playlist".into();
            card.badge = Some(["我喜欢", "自建歌单", "自建歌单", "收藏歌单"][i.min(3)].into());
        }
        use HomeSectionLayout as L;
        let playlists = |id: &str, title: &str, from| HomeSection {
            id: id.into(),
            title: title.into(),
            subtitle: String::new(),
            layout: L::SquareShelf,
            items: (from..from + 12).map(ne_playlist).collect(),
            tracks: Vec::new(),
            more: ShelfMoreTarget::ExpandInline,
        };
        let named = |id: &str, mut sec: HomeSection| {
            sec.id = id.into();
            sec
        };
        let feature = |i: usize, id: &str, kind: &str, title: &str, sub: &str, badge: &str| PlatformCard {
            id: id.into(),
            kind: kind.into(),
            title: title.into(),
            subtitle: sub.into(),
            artwork_url: Some(art(i)),
            badge: Some(badge.into()),
            ..Default::default()
        };
        let mut features = playlists("ne-feature-cards", "", 0);
        features.layout = L::HomeTopPicks;
        features.items = vec![
            feature(6, "daily", "ne-daily", "每日推荐", "每日推荐 | 从「Aurora Highway」听起", "daily"),
            feature(1, "3136952023", "ne-playlist", "私人雷达", "今天从《晚风里的站台》听起", "radar"),
            feature(4, "heartbeat", "ne-station", "心动模式", "你的红心歌曲和更多相似推荐", "heartbeat"),
            feature(14, "fm", "ne-station", "私人漫游", "从「Night Swimming in the Neon Rain, Pt. II (Extended Version)」开始", "fm"),
            feature(3, "simi", "ne-station", "相似歌曲", "从你喜欢的歌听起", "simi"),
        ];
        let charts = |id: &str, title: &str, n: usize| HomeSection {
            items: (0..n).map(ne_chart).collect(),
            ..playlists(id, title, 0)
        };
        self.ui.home_sections = vec![
            features,
            playlists("ne-personalized-playlists", "推荐歌单", 2),
            HomeSection {
                subtitle: "同步自网易云各端最近播放".into(),
                ..named("ne-recent-songs", section("", "最近听过", L::TrackGrid, 5, 12))
            },
            HomeSection {
                subtitle: "近 7 天你单曲循环最多的歌".into(),
                ..named("ne-week-ranking", section("", "本周听歌排行", L::RankedTracks, 8, 8))
            },
            charts("ne-official-charts", "榜单精选", 12),
            named("ne-popular-artists", section("", "热门歌手", L::CircularArtists, 6, 12)),
        ];
        let mut official = playlists("ne-browse-official-playlists", "官方歌单", 6);
        official.layout = L::HomeTopPicks;
        let mut programs = playlists("ne-browse-djprograms", "精选播客节目", 3);
        programs.items = (3..13).map(|i| platform_card(i, "songs")).collect();
        self.ui.browse_sections = vec![
            official,
            named("ne-browse-new-songs", section("", "最新音乐", L::TrackGrid, 0, 12)),
            playlists("ne-browse-hq-playlists", "精品歌单", 9),
            playlists("ne-browse-podcasts", "热门播客", 4),
            programs,
            playlists("ne-browse-hot-playlists", "网友精选碟 · 歌单广场", 1),
            charts("ne-browse-all-charts", "全部排行榜", 32),
            named("ne-browse-artists", section("", "热门歌手榜", L::CircularArtists, 2, 12)),
        ];
        let stations = [
            ("私人 FM", "实时随机推送符合口味的单曲流"),
            ("云音乐飙升电台", "全网实时飙升热曲连播"),
            ("热歌连播电台", "网易云热门单曲不间断"),
            ("独立原创电台", "发掘宝藏独立音乐人作品"),
            ("新歌速递电台", "第一时间听见华语与全球新声"),
        ];
        let station = |i: usize, kind: &str, title: &str, sub: &str| am_api::EditorialItem {
            id: format!("st-{i}"),
            kind: kind.into(),
            play_kind: kind.into(),
            title: title.into(),
            subtitle: sub.into(),
            badge: "电台".into(),
            artwork_url: art(i + 7),
            storefront: "ne".into(),
            ..Default::default()
        };
        self.ui.radio_shelves = vec![
            am_api::EditorialShelf {
                title: "私人 FM 与主题电台".into(),
                subtitle: "点击立即播放连续电台曲目流".into(),
                kind: am_api::EditorialShelfKind::RadioStationRow,
                items: (0..5).map(|i| station(i, "ne-station", stations[i].0, stations[i].1)).collect(),
            },
            am_api::EditorialShelf {
                title: "推荐播客节目".into(),
                subtitle: "网易云精选声音电台".into(),
                kind: am_api::EditorialShelfKind::SquareShelf,
                items: (0..6)
                    .map(|i| station(i + 5, "ne-song", NE_PROGRAMS[i], "深夜电台・小林说故事"))
                    .collect(),
            },
        ];
        self.route(route);
    }

    fn netease_tab(&mut self, tab: u8) {
        self.netease(PageRoute::Browse);
        self.ui.ne_browse_cat_cards.insert("欧美".into(), (3..27).map(ne_playlist).collect());
        self.act(UiAction::SetBrowseCategoryFilter(tab));
    }

    fn netease_messages(&mut self) {
        let ago = |sec: i64| (current_unix_sec() as i64 - sec) * 1000;
        let rows = [
            ("云音乐VIP", "您发给好友的黑胶会员已被领取，点击查看", 240, 1, true),
            ("maggie_c", "我的耳机分你一半，和我一起听歌吧", 5_400, 2, false),
            ("静かな機械", "この曲、すごくいいですね！よかったらプレイリストを教えてください、最近ずっと夜に聴いています。", 90_000, 0, false),
            ("The International Philharmonic Lumen Orchestra", "Thanks for following!", 700_000, 0, true),
            ("大老虎呦呦呦", "[图片]", 2_000_000, 0, false),
        ];
        self.ui.ne_inbox.conversations = (0..10)
            .map(|i| {
                let (name, text, sec, new, verified) = rows[i % rows.len()];
                crate::netease_api::NePrivateConversation {
                    user_id: 1000 + i as u64,
                    nickname: name.into(),
                    avatar_url: (i % 3 != 2).then(|| art(i + 3)),
                    is_verified: verified,
                    is_vip: false,
                    last_msg_preview: text.into(),
                    last_msg_time_ms: ago(sec + i as i64 * 86_400),
                    new_msg_count: if i < 2 { new } else { 0 },
                    invite_room_id: None,
                }
            })
            .collect();
        self.ui.ne_inbox.comments = (0..7)
            .map(|i| crate::netease_api::NeNoticeItem {
                id: i as u64,
                kind: 1,
                user_name: rows[(i + 1) % rows.len()].0.into(),
                avatar_url: (i % 3 != 1).then(|| art(i + 6)),
                is_verified: false,
                content: rows[(i + 2) % rows.len()].1.into(),
                context: if i % 2 == 0 { format!("来自《{}》", SONGS[i]) } else { String::new() },
                time_ms: ago(600 + i as i64 * 50_000),
            })
            .collect();
    }

    fn netease_inbox(&mut self, tab: u8) {
        self.netease(PageRoute::Home);
        self.netease_messages();
        self.frames(3);
        self.act(UiAction::OpenNetEaseInbox);
        self.act(UiAction::NetEaseInboxSetTab(tab));
        self.ui.ne_inbox.loading = false;
        self.ui.ne_inbox.error = None;
    }

    fn netease_thread(&mut self) {
        self.netease_inbox(0);
        self.act(UiAction::NetEaseInboxOpenThread {
            peer_uid: 1001,
            nickname: "maggie_c".into(),
            avatar_url: Some(art(4)),
        });
        let lines = [
            (false, "在听什么呀？", None),
            (true, "Aurora Highway，第二段的弦乐太绝了，每次开夜车都会放这张。希望下一张也能保持这个水准。", None),
            (false, "The strings in the second verse are unreal.", None),
            (true, "对！", None),
            (false, "我的耳机分你一半，和我一起听歌吧 https://163cn.tv/abc", Some("ROOM123")),
            (true, "来啦！", None),
        ];
        let base = (current_unix_sec() as i64 - 5_400) * 1000;
        self.ui.ne_inbox.thread_loading = false;
        self.ui.ne_inbox.thread_messages = (0..12)
            .map(|i| {
                let (is_self, text, room) = lines[i % lines.len()];
                crate::netease_api::NePrivateMessageItem {
                    id: i as u64,
                    from_uid: if is_self { 42 } else { 1001 },
                    to_uid: if is_self { 1001 } else { 42 },
                    text: text.into(),
                    time_ms: base + i as i64 * 40_000 + if i > 5 { 3_600_000 } else { 0 },
                    is_self,
                    invite_room_id: room.map(str::to_string),
                }
            })
            .collect();
        self.ui.ne_inbox.stick_to_end = true;
        for ch in "等我一下".chars() {
            self.ui.on_char_input(ch);
        }
    }

    /// The sign-in code of a source in Settings, in the state the server reports.
    fn netease_qr(&mut self, status_code: i64) {
        self.netease(PageRoute::Home);
        self.ui.netease_account = Default::default();
        self.ui.settings.netease_cookie.clear();
        self.settings(SettingsSectionId::Sources);
        let code = qrcode::QrCode::new(b"https://music.163.com/login?codekey=00000000-0000-4000-8000-000000000000")
            .expect("encode");
        self.ui.netease_qr = Some(NetEaseQrState {
            qr_width: code.width(),
            qr_modules: code.to_colors().into_iter().map(|c| c == qrcode::Color::Dark).collect(),
            status_code,
            status_text: match status_code {
                800 => "二维码不存在或已过期",
                802 => "授权中",
                _ => "等待扫码",
            }
            .into(),
            ..Default::default()
        });
    }

    /// The pages that need an account, with its messages and posts.
    fn bili_signed_in(&mut self, route: PageRoute) {
        use crate::bilibili_api::{
            BiliDynamicItem, BiliDynamicUp, BiliMessageItem, BiliMessageTab, BiliMessageUnread,
        };
        self.bili(route);
        self.ui.bili_account.logged_in = true;
        self.ui.bili_account.nickname = "深夜听众".into();
        let social = &mut self.ui.bili_social;
        social.unread = BiliMessageUnread { reply: 3, at: 0, like: 128, sys_msg: 1, whisper: 0 };
        let texts = [
            "这段弦乐编配太舒服了，请问鼓是用什么采样的？",
            "同问！副歌进来的那一下我直接把耳机摘下来看了一眼是不是外放，声场宽得离谱，已经循环了一下午，完全停不下来，期待下一期。",
            "",
            "谢谢分享",
        ];
        social.msg_items = (0..8)
            .map(|i| BiliMessageItem {
                id: format!("m{i}"),
                tab: BiliMessageTab::Reply,
                sender_name: ALBUMS[i].1.into(),
                sender_avatar: (i % 3 != 1).then(|| art(i)),
                summary: texts[i % texts.len()].into(),
                source_title: if i % 3 == 2 { String::new() } else { format!("【4K】{} 现场完整版", ALBUMS[i].0) },
                source_bvid: (i % 3 != 2).then(|| "BV1xx411c7mD".to_string()),
                timestamp: 1_797_000_000 - i as i64 * 40_000,
                unread: i < 3,
                count: if i == 1 { 12 } else { 1 },
            })
            .collect();
        social.dyn_ups = (0..16)
            .map(|i| BiliDynamicUp {
                mid: i as u64 + 1,
                name: ALBUMS[i].1.into(),
                avatar_url: Some(art(i)),
                has_update: i % 4 == 1,
            })
            .collect();
        let post = |i: usize| BiliDynamicItem {
            id: format!("d{i}"),
            dynamic_type: "DYNAMIC_TYPE_AV".into(),
            author_name: ALBUMS[i].1.into(),
            author_mid: i as u64 + 1,
            author_avatar: Some(art(i)),
            pub_label: format!("{} 小时前", i + 2),
            pub_ts: 1_797_000_000,
            like_count: 12_040 + i as u64 * 77,
            comment_count: 318,
            ..Default::default()
        };
        social.dyn_items = vec![
            BiliDynamicItem {
                text: "录音棚的下午。\n新歌的弦乐今天全部录完了，下周混音。先放几张照片，感谢大家一直以来的支持！".into(),
                images: (3..8).map(art).collect(),
                ..post(4)
            },
            BiliDynamicItem { text: "新视频来了".into(), video: Some(bili_item(2)), ..post(2) },
            BiliDynamicItem {
                text: "这首我听了一整年。".into(),
                forward_author: Some("Kaito Ensemble".into()),
                forward_text: Some("巡演最后一站的完整录音终于整理好了，一共两小时十七分钟，建议戴耳机。".into()),
                ..post(6)
            },
            BiliDynamicItem { text: "写了一点关于这张唱片的事。".repeat(24), ..post(9) },
        ];
        social.dyn_items.extend((3..12).map(|i| BiliDynamicItem { video: Some(bili_item(i)), ..post(i) }));
        social.dyn_has_more = true;
    }

    fn bili_detail(&mut self, kind: &str, title: &str, subtitle: &str) {
        self.bili_signed_in(PageRoute::Home);
        let tracks = (0..24).map(|i| bili_item(i).track_input).collect();
        self.open_detail(ContainerDetailData {
            id: "1".into(),
            kind: kind.into(),
            title: title.into(),
            subtitle: subtitle.into(),
            description: String::new(),
            artwork_url: Some(art(1)),
            motion_video_url: None,
            tracks,
            related_albums: Vec::new(),
            release_sections: Vec::new(),
        });
    }

    /// The video page with a picture, danmaku and comments with links and emotes.
    fn bili_video_playing(&mut self, w: u32, h: u32) {
        use page_bili_tests as made_up;
        self.bili_video();
        for (url, pink) in [(made_up::TEST_EMOTE_DOGE_URL, false), (made_up::TEST_EMOTE_ZAN_URL, true)] {
            self.r.insert_artwork_bytes(url.to_string(), &made_up::synthetic_emote_bmp(pink), false);
        }
        let (fw, fh) = (w / 3, h / 3);
        let picture = made_up::synthetic_video_frame_bgra(fw, fh, 0);
        self.ui.bili_video_engine.inject_test_frame(fw, fh, picture);
        let mut info = made_up::sample_rich_page_info(w, h);
        for (i, v) in info.related_videos.iter_mut().enumerate() {
            v.cover_url = Some(art(i + 3));
        }
        info.related_videos.extend((6..16).map(bili_item));
        let stage = &mut self.ui.bili_video_stage;
        stage.video_aspect_override_for_test = Some((w, h));
        stage.page_info = Some(info);
        stage.followed_up = true;
        stage.liked = true;
        stage.is_favored = true;
        stage.danmaku_items = made_up::sample_dense_danmaku_48(61.4);
        stage.danmaku_rev += 1;
        let mut talk = made_up::sample_rich_bili_comments();
        talk.extend(comments());
        stage.comments = talk;
    }

    /// Scrolls the video page by a part of the way at which the player is small.
    fn bili_scroll(&mut self, part: f32) {
        self.frames(3);
        let stage = &mut self.ui.bili_video_stage;
        let way = page_bili_video::bili_pip_transition_distance(
            stage.player_rect.h,
            stage.left_meta_block_h,
            stage.left_max_scroll_y,
        );
        stage.left_scroll_y = (way * part).min(stage.left_max_scroll_y);
        stage.left_scroll_target_y = stage.left_scroll_y;
    }

    fn skip_segments(&mut self) {
        let duration = self.ui.smtc.duration_sec;
        self.ui.bili_video_stage.sponsor_segments = [
            (SponsorBlockCategory::Intro, 0.0, 0.06),
            (SponsorBlockCategory::Sponsor, 0.3, 0.42),
            (SponsorBlockCategory::Outro, 0.93, 1.0),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (category, from, to))| crate::bili_sponsorblock::SponsorSegment {
            uuid: format!("s{i}"),
            cid: None,
            category,
            start_sec: duration * from,
            end_sec: duration * to,
            action_type: "skip".into(),
        })
        .collect();
    }

    fn bili_video(&mut self) {
        self.bili(PageRoute::Home);
        self.ui.playing_backend = Some(PlaybackBackend::Bilibili);
        self.ui.smtc.adam_id = Some("bili:BV1xx411c7mD:1000".into());
        self.ui.smtc.backend_mode = "bilibili".into();
        self.act(UiAction::OpenBiliVideoStage);
        let episode = |i: usize| crate::bilibili_api::BiliVideoEpisode {
            bvid: format!("BVtest{i:06}"),
            cid: 1000 + i as u64,
            title: format!("第 {} 集 {}", i + 1, SONGS[i % SONGS.len()]),
            duration_sec: 180.0 + i as f64 * 7.0,
            cover_url: Some(art(i)),
            track_input: track(i),
        };
        self.ui.bili_video_stage.page_info = Some(crate::bilibili_api::BiliVideoPageInfo {
            bvid: "BV1xx411c7mD".into(),
            aid: 170001,
            cid: 1000,
            title: "【4K】一小时极光公路：深夜驾驶合成器音乐".into(),
            owner_mid: 1,
            owner_name: "流明管弦乐团".into(),
            collection_title: Some("深夜公路系列".into()),
            collection_episodes: (0..24).map(episode).collect(),
            ..Default::default()
        });
        self.ui.bili_video_stage.page_info_loading = false;
        self.ui.bili_video_stage.comments = comments();
        self.ui.bili_video_stage.comments_total = Some(5230);
        self.ui.bili_video_stage.comments_loading = false;
    }
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn art(i: usize) -> String {
    format!("local-art://gallery-{}", i % COVERS)
}

const ALBUMS: [(&str, &str); COVERS] = [
    ("Aurora Highway", "Lumen Orchestra"),
    ("Neon Mirage", "Kuroi Wave"),
    ("Midnight Harbor", "Sora Takahashi"),
    ("琥珀磁带", "Noriaki Saito"),
    ("Velvet Echoes", "Mina Lin"),
    ("Coral Transit", "Haru & The Keys"),
    ("翡翠大道", "Kaito Ensemble"),
    ("Solaris Garden", "Yuki Mori"),
    ("Cobalt Drift", "Echo Park"),
    ("Crimson Arcade", "Vesper Club"),
    ("Moss & Glass", "Aoi Watanabe"),
    ("Indigo Pulse", "Ren Sato"),
    ("夜の図書館で会いましょう", "Hana Mori"),
    ("Paper Planes Over Taipei (Deluxe Edition)", "The International Philharmonic Lumen Orchestra"),
    ("서울의 밤", "Min Seo"),
    ("Quiet Machines", "Field Unit"),
];

const SONGS: [&str; 20] = [
    "Aurora Highway", "晚风里的站台", "Neon Mirage", "星屑のメモリー", "Paper Lanterns",
    "Slow Dive (feat. Mina Lin)", "琥珀色的下午", "밤편지처럼", "Glass Elevator", "Second Sunrise",
    "海边的录音机", "Night Swimming in the Neon Rain, Pt. II (Extended Version)", "Harbor Lights",
    "静かな機械", "Velvet Room", "Signal Lost", "雨停之前", "Crimson Arcade", "Low Tide", "Outro",
];

pub(super) fn track(i: usize) -> AgentTrackInput {
    let (album, artist) = ALBUMS[i % COVERS];
    let traits: &[&str] = [&["lossless"][..], &["hi-res-lossless", "atmos"], &[], &["lossless", "atmos"]][i % 4];
    AgentTrackInput {
        id: format!("g:{i}"),
        catalog_id: Some(format!("{}", 1_600_000_000 + i)),
        kind: Some("songs".into()),
        name: SONGS[i % SONGS.len()].into(),
        artist_name: artist.into(),
        album_name: album.into(),
        duration_sec: 152.0 + (i * 37 % 190) as f64,
        artwork_url: Some(art(i)),
        audio_traits: strings(traits),
    }
}

fn cards(kind: &str, from: usize, n: usize) -> Vec<MediaCardItem> {
    let card = |i: usize| {
        let (album, artist) = ALBUMS[i % COVERS];
        let (title, subtitle) = match kind {
            "artists" => (artist, ""),
            "albums" => (album, artist),
            _ => (["Late Night Study", "通勤路上", "Sunday Slow", "跑步 170 BPM", "雨の日"][i % 5], "24 首歌曲"),
        };
        MediaCardItem {
            id: format!("{kind}-{i}"),
            kind: kind.into(),
            title: title.into(),
            subtitle: subtitle.into(),
            artwork_url: Some(art(i)),
            ..Default::default()
        }
    };
    (from..from + n).map(card).collect()
}

fn platform_card(i: usize, kind: &str) -> PlatformCard {
    let (album, artist) = ALBUMS[i % COVERS];
    let artist_card = kind == "artists";
    PlatformCard {
        id: format!("{kind}-{i}"),
        kind: kind.into(),
        title: if artist_card { artist } else { album }.into(),
        subtitle: if artist_card { "" } else { artist }.into(),
        description: "合成器、弦乐与一条没有尽头的公路。".into(),
        artwork_url: Some(art(i)),
        badge: None,
        track_input: (kind == "songs").then(|| track(i)),
        play_count: Some(12_000 + i as u64 * 913),
        item_count: Some(12),
        motion_video_url: None,
        motion_tall_video_url: None,
    }
}

const NE_PROGRAMS: [&str; 6] = [
    "Vol.128 城市里的最后一班地铁：我们为什么总在深夜想起旧事",
    "睡前故事｜海边的录音机",
    "Jazz for a Rainy Night",
    "被误解的 80 年代：合成器简史",
    "一个人吃饭的时候听",
    "第 41 期",
];

fn ne_playlist(i: usize) -> PlatformCard {
    const TITLES: [&str; 8] = [
        "Synthwave 合成器浪潮：深夜公路与霓虹灯下的旧时光",
        "[华语R&B] 慵懒的周末从一杯咖啡开始",
        "Pure Piano",
        "跑步 170 BPM｜一口气跑完五公里",
        "雨の日に聴きたい曲",
        "学习专注：没有歌词，不会走神",
        "灰夜颤音 | Phonk & Funk",
        "80s City Pop - Tokyo Drive (Deluxe Night Edition)",
    ];
    PlatformCard {
        id: format!("pl-{i}"),
        kind: "ne-playlist".into(),
        title: TITLES[i % TITLES.len()].into(),
        subtitle: "根据你收藏的单曲推荐".into(),
        artwork_url: Some(art(i)),
        badge: Some("推荐歌单".into()),
        play_count: Some([558_000, 33_153, 8_600, 1_204_467, 217_120_000, 940][i % 6]),
        item_count: Some(60),
        ..Default::default()
    }
}

fn ne_chart(i: usize) -> PlatformCard {
    const NAMES: [&str; 8] = ["飙升榜", "新歌榜", "热歌榜", "原创榜", "黑胶VIP热歌榜", "云音乐日语榜", "UK排行榜周榜", "Beatport全球电子舞曲榜"];
    let line = |n: usize| {
        let k = i * 3 + n;
        format!("{}. {} - {}", n + 1, SONGS[k % SONGS.len()], ALBUMS[k % COVERS].1)
    };
    let freq = ["刚刚更新", "更新14首", "每天更新", "每周四更新"][i % 4];
    PlatformCard {
        id: format!("top-{i}"),
        kind: "ne-playlist".into(),
        title: NAMES[i % NAMES.len()].into(),
        subtitle: format!("{freq} · {}", line(0)),
        description: format!("{} · {} · {}", line(0), line(1), line(2)),
        artwork_url: Some(art(i + 1)),
        badge: Some("官方榜单".into()),
        play_count: Some(5_620_000_000 / (i as u64 + 1)),
        ..Default::default()
    }
}

fn section(id: &str, title: &str, layout: HomeSectionLayout, from: usize, n: usize) -> HomeSection {
    let songs = matches!(layout, HomeSectionLayout::TrackGrid | HomeSectionLayout::RankedTracks);
    let kind = match layout {
        HomeSectionLayout::CircularArtists => "artists",
        HomeSectionLayout::TrackGrid | HomeSectionLayout::RankedTracks => "songs",
        HomeSectionLayout::RadioStationRow => "stations",
        _ => "albums",
    };
    HomeSection {
        id: id.into(),
        title: title.into(),
        subtitle: String::new(),
        layout,
        items: (from..from + n).map(|i| platform_card(i, kind)).collect(),
        tracks: if songs { (from..from + n).map(track).collect() } else { Vec::new() },
        more: ShelfMoreTarget::ExpandInline,
    }
}

fn shelf(title: &str, kind: am_api::EditorialShelfKind, from: usize, n: usize) -> am_api::EditorialShelf {
    let songs = matches!(kind, am_api::EditorialShelfKind::TrackGrid);
    let item = |i: usize| {
        let (album, artist) = ALBUMS[i % COVERS];
        am_api::EditorialItem {
            id: format!("e-{i}"),
            kind: if songs { "song" } else { "album" }.into(),
            play_kind: if songs { "songs" } else { "albums" }.into(),
            title: if songs { SONGS[i % SONGS.len()] } else { album }.into(),
            subtitle: artist.into(),
            badge: if i % 3 == 0 { "新专辑".into() } else { String::new() },
            artwork_url: art(i),
            storefront: "cn".into(),
            ..Default::default()
        }
    };
    am_api::EditorialShelf {
        title: title.into(),
        subtitle: String::new(),
        kind,
        items: (from..from + n).map(item).collect(),
    }
}

fn word_lyrics() -> ParsedLyrics {
    let text = [
        ("Headlights paint the ", "road in ", "silver ", "thread", "车灯把公路画成银线"),
        ("And the ", "radio ", "hums what ", "we never said", "电台哼着我们没说出口的话"),
        ("Hold ", "me ", "closer ", "under neon light", "在霓虹灯下抱紧我"),
        ("Every ", "mile ", "is a ", "slow goodnight", "每一里都是缓慢的晚安"),
        ("Oh, ", "aurora ", "over the ", "northern line, burning brighter than we ever did", "北方线上的极光，比我们任何时候都更明亮"),
        ("Stay ", "a ", "little ", "longer", "再多留一会儿"),
    ];
    let lines = (0..36).map(|i| {
        let start = i as f64 * 4.0;
        let (a, b, c, d, tr) = text[i % text.len()];
        let mut at = 0u32;
        let mut syllables = Vec::new();
        for (w, t) in [a, b, c, d].iter().enumerate() {
            let len = t.encode_utf16().count() as u32;
            syllables.push(LyricSyllable {
                text: t.to_string(),
                start_sec: start + w as f64 * 0.85,
                end_sec: start + (w + 1) as f64 * 0.85,
                utf16_start: at,
                utf16_len: len,
                ..Default::default()
            });
            at += len;
        }
        LyricLine {
            start_sec: start,
            end_sec: start + 4.0,
            text: [a, b, c, d].concat(),
            syllables,
            has_word_sync: true,
            translation: Some(tr.into()),
            ..Default::default()
        }
    });
    ParsedLyrics {
        source_name: "AMLL".into(),
        is_syllable_synced: true,
        lines: lines.collect(),
        songwriters: strings(&["Mina Lin", "Sora Takahashi"]),
        source_lang: Some("en".into()),
    }
}

/// 36 timed lines, four seconds each, from rows of voice, words and background words.
fn ttml_lyrics(lang: &str, rows: &[(&str, &str, &str)]) -> ParsedLyrics {
    let spans = |words: &str, from: f64, to: f64| {
        let words: Vec<&str> = words.split('|').collect();
        let step = (to - from) / words.len() as f64;
        let span = |(i, w): (usize, &&str)| {
            let at = from + i as f64 * step;
            format!("<span begin=\"{at:.3}\" end=\"{:.3}\">{w}</span>", at + step)
        };
        words.iter().enumerate().map(span).collect::<String>()
    };
    let line = |i: usize| {
        let (voice, words, bg) = rows[i % rows.len()];
        let at = i as f64 * 4.0;
        let main = spans(words, at, at + 3.2);
        let bg = if bg.is_empty() {
            String::new()
        } else {
            format!("<span ttm:role=\"x-bg\">{}</span>", spans(bg, at + 2.4, at + 3.8))
        };
        format!("<p begin=\"{at:.1}\" end=\"{:.1}\" ttm:agent=\"{voice}\">{main}{bg}</p>", at + 4.0)
    };
    let ttml = format!(
        "<tt xmlns=\"http://www.w3.org/ns/ttml\" xmlns:ttm=\"http://www.w3.org/ns/ttml#metadata\" \
         xmlns:itunes=\"http://music.apple.com/lyric-ttml-internal\" itunes:timing=\"Word\" xml:lang=\"{lang}\">\
         <head><metadata><ttm:agent type=\"person\" xml:id=\"v1\"/><ttm:agent type=\"person\" xml:id=\"v2\"/>\
         </metadata></head><body><div>{}</div></body></tt>",
        (0..36).map(line).collect::<String>()
    );
    crate::lyrics::parse_ttml_lyrics(&ttml, "AMLL").expect("ttml")
}

fn japanese_lyrics() -> ParsedLyrics {
    let mut l = ttml_lyrics("ja", &[
        ("v1", "夜|の|図書館|で|会|い|ま|しょう", ""),
        ("v1", "志|を|承|る|侍", ""),
        ("v1", "今日|も|誰|かの|小さな|物語|が|静かに|始まる|予感", ""),
        ("v1", "ひらがな|だけ|の|うた", ""),
    ]);
    let rows = [
        ("yoru no toshokan de aimashou", "在夜晚的图书馆见面吧"),
        ("kokorozashi o uketamawaru samurai", "承接志向的武士"),
        ("kyou mo dareka no chiisana monogatari ga shizuka ni hajimaru yokan", "今天也有谁的小小故事，静静开始的预感"),
        ("hiragana dake no uta", "只有平假名的歌"),
    ];
    for (i, line) in l.lines.iter_mut().enumerate() {
        line.romaji = Some(rows[i % 4].0.into());
        line.translation = Some(rows[i % 4].1.into());
    }
    l
}

/// Wine has no Japanese analyser, so the readings of these lines are given.
fn japanese_readings(text: &str) -> Vec<(&'static str, &'static str)> {
    let all = [
        ("夜", "よる"), ("図書館", "としょかん"), ("会", "あ"), ("志", "こころざし"), ("承", "うけたまわ"),
        ("侍", "さむらい"), ("今日", "きょう"), ("誰", "だれ"), ("小", "ちい"), ("物語", "ものがたり"),
        ("静", "しず"), ("始", "はじ"), ("予感", "よかん"),
    ];
    all.into_iter().filter(|(k, _)| text.contains(k)).collect()
}

fn comments() -> Vec<SongCommentItem> {
    let rows = [
        ("晚风知我意", "循环了一整个晚上，还是会在同一句停下来发呆。", 3421),
        ("maggie_c", "The strings in the second verse are unreal. 第二段的弦乐太绝了，每次开夜车都会放这张。希望下一张也能保持这个水准，编曲、混音、人声的位置都刚刚好。", 2388),
        ("Jossy-Y", "副歌一出来瞬间起鸡皮疙瘩。", 1383),
        ("静かな機械", "この曲を聴きながら帰る夜道が好き。", 912),
        ("大老虎呦呦呦", "第一次听是在去机场的路上。", 77),
        ("한강", "가사가 너무 좋아요.", 12),
    ];
    let item = |(i, (user, text, likes)): (usize, (&str, &str, u64))| SongCommentItem {
        id: i.to_string(),
        user_name: user.into(),
        avatar_url: if i % 3 == 2 { String::new() } else { art(i + 3) },
        content: text.into(),
        time_text: "2026/11/28".into(),
        ip_location: "来自浙江".into(),
        liked_count: likes,
        liked: i == 1,
        ..Default::default()
    };
    rows.into_iter().enumerate().map(item).collect()
}

fn downloads() -> crate::downloads::DownloadsOverview {
    let item = |i: usize| crate::downloads::DownloadedTrackItem {
        path: format!("D:\\Music\\AM Light\\{i}.m4a"),
        title: SONGS[i].into(),
        track_number: Some(i as u32 + 1),
        artist: ALBUMS[i % COVERS].1.into(),
        album: ALBUMS[i % COVERS].0.into(),
        format: "ALAC".into(),
        resolution: Some("24-bit/96 kHz".into()),
        bitrate_kbps: Some(2300),
        size_bytes: 48_000_000 + i as u64 * 3_100_000,
        complete: i != 2,
        modified_unix: 1_798_000_000,
    };
    crate::downloads::DownloadsOverview {
        media_folder: "D:\\Music\\AM Light".into(),
        folder_exists: true,
        total_bytes: 912_000_000,
        complete_count: 13,
        partial_count: 1,
        items: (0..14).map(item).collect(),
    }
}

fn devices() -> Vec<AudioOutputDevice> {
    let dev = |i: usize, name: &str| AudioOutputDevice {
        id: i.to_string(),
        name: name.into(),
        is_default: i == 0,
        sample_rate: 48_000,
        bit_depth: 24,
        channels: 2,
        format_tag: "PCM".into(),
        spatial_audio_active: false,
    };
    vec![dev(0, "扬声器 (Realtek(R) Audio)"), dev(1, "耳机 (WH-1000XM5)"), dev(2, "DELL U2723QE (NVIDIA High Definition Audio)")]
}

pub(super) fn transfer(tracks: Vec<AgentTrackInput>, done: bool) -> PlaylistTransferState {
    let n = tracks.len();
    PlaylistTransferState {
        source_title: "Late Night Study · 深夜自习室".into(),
        source_kind: "am-playlist".into(),
        target_backend: if done { PlaybackBackend::AppleMusicNative } else { PlaybackBackend::NetEase },
        fallback_download_to_am_library: false,
        fallback_download_to_netease_cloud: false,
        running: false,
        done,
        completed: if done { n } else { 0 },
        matched: if done { 5 } else { 0 },
        fallback_imported: 0,
        fallback_failed: 0,
        fallback_cloud_uploaded: 0,
        used_fallback_sync: false,
        total: n,
        phase_label: String::new(),
        current_track_name: String::new(),
        result_msg: done.then(|| format!("5/{n}")),
        error_msg: None,
        created_playlist_id: None,
        matched_tracks: if done { tracks[..5].to_vec() } else { Vec::new() },
        unmatched_tracks: if done { tracks[5..].to_vec() } else { Vec::new() },
        source_tracks: tracks,
        unmatched_scroll_y: 0.0,
        unmatched_max_scroll_y: 0.0,
    }
}

fn update_modal() -> UpdateAvailableModalState {
    let notes = "- 首页卡片滚动更顺滑\n- 修复歌词页在窄窗口下的重叠\n- 新增 B 站网页快捷键\n- 支持自定义音源";
    UpdateAvailableModalState {
        info: ReleaseUpdateInfo {
            version: "0.5.0".into(),
            tag: "v0.5.0".into(),
            name: "AM Light 0.5.0".into(),
            notes: notes.into(),
            installer_url: String::new(),
            installer_name: "AM-Light-Setup.exe".into(),
            expected_sha256: None,
            release_url: None,
        },
        notes_lines: format_release_notes_preview(notes, 8),
        downloading: false,
        download_progress: 0.0,
        downloaded_bytes: 0,
        total_bytes: Some(24_000_000),
        staged_installer_path: None,
        error_msg: None,
        status_text: None,
    }
}

fn bili_item(i: usize) -> crate::bilibili_api::BiliFeedVideoItem {
    crate::bilibili_api::BiliFeedVideoItem {
        bvid: format!("BVfeed{i:06}"),
        cid: Some(i as u64),
        title: format!("【现场】{} 完整版 · 深夜公路合成器音乐 4K", SONGS[i % SONGS.len()]),
        author: ALBUMS[i % COVERS].1.into(),
        author_mid: i as u64,
        author_face: None,
        cover_url: Some(art(i)),
        duration_sec: 200.0 + i as f64 * 41.0,
        play_count: 12_345 * (i as u64 + 1),
        danmaku_count: 321 * (i as u64 + 1),
        pubdate: 1_797_000_000 - i as i64 * 86_400,
        reason: (i % 4 == 0).then(|| "1万点赞".to_string()),
        typename: "音乐现场".into(),
        track_input: track(i),
    }
}

/// A cover with a gradient and one simple shape, so neighbours are easy to tell apart.
fn cover(i: usize) -> d2d_renderer::DecodedArtworkCpu {
    const C: [[[u8; 3]; 3]; 8] = [
        [[18, 24, 74], [122, 62, 190], [92, 240, 200]],
        [[236, 56, 132], [255, 136, 76], [255, 236, 170]],
        [[12, 44, 92], [60, 150, 230], [255, 196, 68]],
        [[150, 58, 26], [250, 170, 80], [255, 240, 214]],
        [[82, 20, 60], [226, 84, 130], [255, 214, 226]],
        [[14, 92, 84], [110, 220, 170], [250, 250, 220]],
        [[236, 232, 224], [196, 186, 172], [40, 40, 46]],
        [[22, 22, 26], [70, 74, 84], [230, 60, 60]],
    ];
    let [a, b, c] = C[i % C.len()];
    let n = 480usize;
    let mut pixels = Vec::with_capacity(n * n * 4);
    for y in 0..n {
        for x in 0..n {
            let (fx, fy) = (x as f32 / n as f32, y as f32 / n as f32);
            let t = (fx * 0.35 + fy * 0.65).clamp(0.0, 1.0);
            let d = (fx - 0.5).hypot(fy - 0.46);
            let inside = match i % 5 {
                0 => ((0.25 - d) * 90.0).clamp(0.0, 1.0),
                1 => ((0.012 - ((d * 11.0).fract() - 0.5).abs() * 0.09 + 0.02) * 60.0).clamp(0.0, 1.0),
                2 => ((fy - 0.62 - (fx * 9.0).sin() * 0.05) * 90.0).clamp(0.0, 1.0),
                3 => if (fx * 6.0) as i32 % 2 == 0 && (0.2..0.8).contains(&fy) { 0.75 } else { 0.0 },
                _ => ((0.08 - (fx - fy).abs()) * 60.0).clamp(0.0, 1.0),
            };
            for k in [2, 1, 0] {
                let base = a[k] as f32 + (b[k] as f32 - a[k] as f32) * t;
                pixels.push((base + (c[k] as f32 - base) * inside * 0.9) as u8);
            }
            pixels.push(255);
        }
    }
    let rgb = |c: [u8; 3]| Color::rgb(c[0], c[1], c[2]);
    d2d_renderer::DecodedArtworkCpu {
        pixels,
        width: n as u32,
        height: n as u32,
        palette: [rgb(a), rgb(b), rgb(c), rgb(a).lerp(rgb(b), 0.5)],
    }
}

fn new_ui(lang: AppLanguage, light: bool, style: UiSurfaceStyle, paused: bool) -> AppUi {
    let mut ui = AppUi::new(0);
    ui.settings.language = lang;
    i18n::set_active_language(lang);
    ui.settings.theme_mode = if light { AppThemeMode::Light } else { AppThemeMode::Dark };
    ui.settings.set_surface_style(style);
    ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    ui.settings.user_token = "gallery".into();
    ui.settings.lyrics_free_blur = false;
    // Software drawing is slow; without this the glass falls back to a plain tint.
    ui.settings.perf_policy.mode = PerfPolicyMode::MaxVisuals;
    ui.lyrics_view.music_free_blur = false;
    ui.playing_backend = Some(PlaybackBackend::AppleMusicNative);
    ui.is_window_focused = true;
    ui.current_monitor_hz = 60;
    ui.sidebar_open_spring.snap(1.0);
    ui.mouse_pos = (-1000.0, -1000.0);
    let songs: Vec<_> = (0..60).map(track).collect();
    ui.local_songs = songs.clone();
    ui.local_lib_rev += 1;
    ui.lib_songs = songs;
    ui.lib_songs_rev += 1;
    ui.lib_cards.insert("albums".into(), cards("albums", 0, 16));
    ui.lib_cards.insert("artists".into(), cards("artists", 0, 16));
    ui.lib_cards.insert("playlists".into(), cards("library-playlists", 0, 10));
    ui.lib_cards_rev += 1;
    ui.local_albums = cards("albums", 0, 16);
    ui.local_artists = cards("artists", 0, 16);
    ui.local_folders = cards("folders", 0, 5);
    ui.sidebar_playlists = cards("library-playlists", 3, 9);
    ui.sidebar_epoch += 1;
    ui.smtc = SmtcState {
        active: true,
        title: "Aurora Highway".into(),
        artist: "Lumen Orchestra".into(),
        album: "Aurora Highway".into(),
        status: if paused { "Paused" } else { "Playing" }.into(),
        position_sec: 61.4,
        duration_sec: 248.0,
        artwork_url: Some(art(0)),
        backend_mode: "agent".into(),
        audio_quality: Some("Lossless".into()),
        volume: Some(0.62),
        adam_id: Some("1600000000".into()),
        position_is_calibrated: true,
        ..Default::default()
    };
    ui.playhead_anchor_sec = 61.4;
    ui.playhead_anchor_inst = Instant::now();
    ui.smtc_anchor_calibrated = true;
    ui.current_lyrics = Some(word_lyrics());
    ui
}

fn env(name: &str) -> String {
    std::env::var(format!("AM_LIGHT_GALLERY_{name}")).unwrap_or_default()
}

fn wanted(list: &str, name: &str) -> bool {
    let all = list.is_empty() && !name.starts_with("move_");
    all || list.split(',').any(|p| match p.trim().strip_suffix('*') {
        Some(head) => name.starts_with(head),
        None => p.trim() == name,
    })
}

/// Puts equally sized BGRA frames side by side at half size.
fn contact_sheet(frames: &[Vec<u8>], w: usize, h: usize, cols: usize) -> (u32, u32, Vec<u8>) {
    let (tw, th, gap) = (w / 2, h / 2, 6);
    let rows = frames.len().div_ceil(cols);
    let (sw, sh) = (cols * (tw + gap), rows * (th + gap));
    let mut out = vec![128u8; sw * sh * 4];
    for (i, f) in frames.iter().enumerate() {
        let (ox, oy) = ((i % cols) * (tw + gap), (i / cols) * (th + gap));
        for y in 0..th {
            for x in 0..tw {
                for k in 0..4 {
                    let px = |dx: usize, dy: usize| f[((y * 2 + dy) * w + x * 2 + dx) * 4 + k] as u32;
                    let v = (px(0, 0) + px(1, 0) + px(0, 1) + px(1, 1)) / 4;
                    out[((oy + y) * sw + ox + x) * 4 + k] = v as u8;
                }
            }
        }
    }
    (sw as u32, sh as u32, out)
}

#[test]
#[ignore = "draws pictures to look at, not a check"]
fn ui_gallery() {
    let list = env("SCENES");
    if list == "list" {
        for (n, _) in SCENES {
            println!("{n}");
        }
        for (n, _, _) in STRIPS {
            println!("{n}");
        }
        for (n, _) in POPUPS {
            println!("{n}");
        }
        return;
    }
    let dir = env("DIR");
    let dir = PathBuf::from(if dir.is_empty() { "target/ui-gallery".into() } else { dir });
    fs::create_dir_all(&dir).expect("create the output folder");
    let num = |s: &str, or: f32| s.trim().parse::<f32>().unwrap_or(or);
    let size = env("SIZE");
    let (sw, sh) = size.split_once('x').unwrap_or(("1280", "820"));
    let (w, h, dpi) = (num(sw, 1280.0), num(sh, 820.0), num(&env("DPI"), 1.0));
    let light = env("THEME") == "light";
    let lang = match env("LANG").as_str() {
        "en" => AppLanguage::En,
        "tw" => AppLanguage::ZhTw,
        "ja" => AppLanguage::Ja,
        "ko" => AppLanguage::Ko,
        _ => AppLanguage::ZhCn,
    };
    let style = match env("STYLE").as_str() {
        "frosted" => UiSurfaceStyle::FrostedGlass,
        "solid" => UiSurfaceStyle::Solid,
        _ => UiSurfaceStyle::LiquidGlass,
    };
    let paused = env("PAUSED") == "1";
    let steps = num(&env("FRAMES"), 12.0) as usize;
    let tree = env("TREE") == "1";

    let _data = crate::paths::ScopedTestDataDir::temp_unique("ui_gallery");
    let (prev_light, prev_lang) = (Theme::is_light(), i18n::active_language());
    let (hwnd, com_init, r) = create_offscreen_test_renderer(windows::core::w!("AMLightGallery"));
    let mut slot = Some(r);
    let mut run = |name: &str, setup: SceneFn, start: Option<SceneFn>| {
        let mut r = slot.take().expect("renderer");
        r.resize((w * dpi) as u32, (h * dpi) as u32, dpi);
        for i in 0..COVERS {
            r.upload_decoded_artwork(art(i), cover(i), true);
            r.upload_decoded_artwork(art(i), cover(i), false);
        }
        let mut s = Stage { ui: new_ui(lang, light, style, paused), r, w, h };
        s.frames(1);
        setup(&mut s);
        s.settle();
        let path = dir.join(format!("{name}.png"));
        if let Some(start) = start {
            let mut shots = Vec::new();
            let mut grab = |s: &Stage| shots.push(s.r.readback_backbuffer_bgra().expect("readback").2);
            grab(&s);
            start(&mut s);
            for _ in 1..steps {
                // Two frames apart, so twelve pictures cover about 0.37 s.
                std::thread::sleep(std::time::Duration::from_millis(8));
                s.frames(2);
                grab(&s);
            }
            let (pw, ph) = (s.r.width_px as usize, s.r.height_px as usize);
            let (sw, sh, px) = contact_sheet(&shots, pw, ph, 3);
            s.r.write_bgra_to_png(sw, sh, &px, &path).expect("save png");
        } else {
            s.r.save_backbuffer_to_png(&path).expect("save png");
        }
        if env("TIPS") == "1" {
            for line in s.ui.buttons_without_tip() {
                println!("[tips] {name} {line}");
            }
        }
        if tree {
            s.r.text_log.arm();
            s.frames(1);
            let text = s.ui.describe_for_test(&s.r).dump();
            fs::write(path.with_extension("txt"), text).expect("save tree");
        }
        let moving = if paused {
            frame_cost::what_keeps_moving(&s.ui)
                .map(|what| format!("  still asks for frames: {what}"))
        } else {
            frame_cost::why_ticks_draw_everything(&mut s)
                .map(|why| format!("  drawn in full on every tick: {why}"))
        };
        println!("[gallery] {name}{}", moving.unwrap_or_default());
        slot = Some(s.r);
    };
    for (name, setup) in SCENES {
        if wanted(&list, name) {
            run(name, *setup, None);
        }
    }
    for (name, setup, start) in STRIPS {
        if wanted(&list, name) {
            run(name, *setup, Some(*start));
        }
    }
    if list.split(',').any(|n| n.trim() == "frame_cost") {
        for (name, setup) in frame_cost::pages() {
            let mut r = slot.take().expect("renderer");
            r.resize((w * dpi) as u32, (h * dpi) as u32, dpi);
            for i in 0..COVERS {
                r.upload_decoded_artwork(art(i), cover(i), true);
                r.upload_decoded_artwork(art(i), cover(i), false);
            }
            let mut s = Stage { ui: new_ui(lang, light, style, paused), r, w, h };
            s.frames(1);
            setup(&mut s);
            s.settle();
            frame_cost::run(&mut s, name, 45);
            slot = Some(s.r);
        }
        let r = slot.take().expect("renderer");
        let mut s = Stage { ui: new_ui(lang, light, style, true), r, w, h };
        frame_cost::large_library(&mut s);
        slot = Some(s.r);
    }
    let mut r = slot.take().expect("renderer");
    for (name, save) in POPUPS {
        if wanted(&list, name) {
            r.upload_decoded_artwork(art(0), cover(0), false);
            let mut s = Stage { ui: new_ui(lang, light, style, paused), r, w, h };
            Theme::set_light_mode(light);
            save(&mut s, dpi, &dir.join(format!("{name}.png")));
            println!("[gallery] {name}");
            r = s.r;
        }
    }
    drop(r);
    Theme::set_light_mode(prev_light);
    i18n::set_active_language(prev_lang);
    destroy_offscreen_test_window(hwnd, com_init);
}
