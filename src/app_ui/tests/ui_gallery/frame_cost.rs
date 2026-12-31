//! Prints what one frame costs on typical pages with big lists: heap allocations (count, bytes and
//! who made them) and time. Not a check:
//! `AM_LIGHT_GALLERY_SCENES=frame_cost cargo test --lib ui_gallery -- --ignored --nocapture --test-threads=1`
use super::*;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

thread_local! {
    /// 0 = off, 1 = count, 2 = count and note the callers.
    static MODE: Cell<u8> = const { Cell::new(0) };
    static SUM: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
    static CALLERS: RefCell<BTreeMap<String, (u64, u64)>> = const { RefCell::new(BTreeMap::new()) };
}

struct Counting;

#[global_allocator]
static HEAP: Counting = Counting;

fn note(bytes: usize) {
    let mode = MODE.try_with(Cell::get).unwrap_or(0);
    if mode == 0 {
        return;
    }
    SUM.with(|s| s.set((s.get().0 + 1, s.get().1 + bytes as u64)));
    if mode == 2 {
        MODE.with(|m| m.set(0));
        let trace = std::backtrace::Backtrace::force_capture().to_string();
        let ours: Vec<&str> = trace
            .lines()
            .filter_map(|l| l.trim_start().split_once(": ").map(|(_, f)| f))
            .filter(|f| f.contains("am_light") && !f.contains("frame_cost"))
            .map(|f| f.trim_start_matches("am_light::").trim_start_matches("app_ui::"))
            .take(3)
            .collect();
        CALLERS.with(|c| {
            let mut c = c.borrow_mut();
            let e = c.entry(ours.join(" < ")).or_default();
            *e = (e.0 + 1, e.1 + bytes as u64);
        });
        MODE.with(|m| m.set(2));
    }
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        note(l.size());
        unsafe { System.alloc(l) }
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        note(l.size());
        unsafe { System.alloc_zeroed(l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        note(n);
        unsafe { System.realloc(p, l, n) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) }
    }
}

fn counted(mode: u8, f: impl FnOnce()) -> (u64, u64) {
    SUM.with(|s| s.set((0, 0)));
    MODE.with(|m| m.set(mode));
    f();
    MODE.with(|m| m.set(0));
    SUM.with(Cell::get)
}

const PAGES: &[(&str, SceneFn)] = &[
    ("home", |s| s.home()),
    ("songs_5000", |s| {
        s.ui.lib_songs = s.tracks(0..5000);
        s.ui.lib_songs_rev += 1;
        s.route(PageRoute::LibSongs);
    }),
    ("local_5000", |s| {
        s.ui.local_songs = s.tracks(0..5000);
        s.ui.local_lib_rev += 1;
        s.local(LocalMusicSubTab::Songs);
    }),
    ("albums_2000", |s| {
        s.ui.lib_cards.insert("albums".into(), cards("albums", 0, 2000));
        s.ui.lib_cards_rev += 1;
        s.route(PageRoute::LibAlbums);
    }),
    ("playlist_300", |s| {
        s.playlist();
        let tracks = s.tracks(0..300);
        s.ui.detail_data.as_mut().expect("detail").tracks = tracks;
        s.ui.detail_data_rev += 1;
    }),
    ("search", |s| s.search("night")),
    ("queue_300", |s| {
        s.home();
        s.ui.test_base_queue = Some(s.tracks(0..300));
        s.act(UiAction::ToggleQueuePopover);
    }),
    ("lyrics", |s| s.lyrics(word_lyrics())),
    ("lyrics_queue_300", |s| {
        s.ui.test_base_queue = Some(s.tracks(0..300));
        s.lyrics(word_lyrics());
        s.ui.lyrics_view.show_queue = true;
    }),
    ("settings", |s| s.settings(SettingsSectionId::Appearance)),
];

pub(super) fn run(s: &mut Stage, name: &str, top: usize) {
    use std::io::Write;
    const N: u32 = 24;
    let out = std::io::stderr();
    for (kind, wheel, hint) in [("rest", false, None), ("tick", false, Some(true)), ("scroll", true, None)] {
        let frame = |s: &mut Stage, i: u32| {
            if wheel && i % 4 == 0 {
                s.at(700.0, 400.0);
                s.ui.on_wheel(if name.contains("queue") && i % 8 == 0 { 1.0 } else { -1.0 });
            }
            s.ui.live.hint = hint;
            s.frames(1);
        };
        for i in 0..8 {
            frame(s, i);
        }
        let t = Instant::now();
        let (n, bytes) = counted(1, || (0..N).for_each(|i| frame(s, i)));
        let us = t.elapsed().as_micros() as u64 / N as u64;
        let _ = writeln!(
            out.lock(),
            "[cost] {name:<16} {kind:<6} {:>6} allocs {:>9} bytes {us:>7} us   y={:.0}",
            n / N as u64,
            bytes / N as u64,
            s.ui.scroll_y,
        );
        if kind == "tick" {
            continue;
        }
        counted(2, || frame(s, 1));
        let mut callers: Vec<_> = CALLERS.with(|c| std::mem::take(&mut *c.borrow_mut())).into_iter().collect();
        callers.sort_by_key(|c| std::cmp::Reverse(c.1));
        for (who, (n, bytes)) in callers.into_iter().take(top) {
            let _ = writeln!(out.lock(), "[who] {n:>5} {bytes:>8}  {who}");
        }
    }
    let ui = &mut s.ui;
    let per_call = |label: &str, f: &mut dyn FnMut()| {
        let t = Instant::now();
        let (n, _) = counted(1, || (0..200).for_each(|_| f()));
        let us = t.elapsed().as_secs_f64() * 5000.0;
        let _ = writeln!(out.lock(), "[call] {name:<16} {label:<30} {us:>8.1} us {:>5} allocs", n / 200);
    };
    per_call("needs_continuous_animation", &mut || {
        std::hint::black_box(ui.needs_continuous_animation());
    });
    per_call("effective_frame_pacing", &mut || {
        std::hint::black_box(ui.effective_frame_pacing());
    });
    per_call("next_idle_wake_ms", &mut || {
        std::hint::black_box(ui.next_idle_wake_ms());
    });
    let r = &s.r;
    per_call("compute_backdrop_dirty_mask", &mut || {
        std::hint::black_box(ui.compute_backdrop_dirty_mask(r, 260.0, 0.0, false, 0.0, false));
    });
    per_call("compute_home_settled_scene_fp", &mut || {
        std::hint::black_box(ui.compute_home_settled_scene_fp(r, 260.0));
    });
}

/// What still asks for frames on a page at rest while nothing plays.
pub(super) fn what_keeps_moving(ui: &AppUi) -> Option<String> {
    let mouse_left = ui.last_mouse_move_at.elapsed().as_secs_f32();
    let found: Vec<&str> = [
        ("glass", ui.has_active_glass_motion),
        ("hover", ui.has_settling_hover),
        ("switch", ui.has_settling_toggle),
        ("menu", ui.has_active_overlay_motion()),
        ("turning icon", ui.menu_turns.is_blending()),
        ("player bar", ui.player_ui_moves()),
        ("title", ui.lyrics_view.has_active_marquee() || ui.has_active_mini_player_marquee()),
        ("lyrics", ui.lyrics_view.has_active_animation(ui.lyrics_loading, false)),
        ("lyric lines", ui.lyrics_view.animator.is_moving()),
        ("cover", ui.art_fading_until.is_some() || !ui.pending_art_uploads.is_empty()),
        ("loading", ui.playback_loading || ui.is_showing_loading_skeleton()),
        ("page", ui.library_page_anim_active() || ui.detail_ui.is_animating()),
        ("pointer moved lately", mouse_left < 3.0),
    ]
    .into_iter()
    .filter_map(|(what, moves)| moves.then_some(what))
    .collect();
    ui.needs_continuous_animation().then(|| format!("{found:?}"))
}

/// Why the page is drawn again as a whole while only the music plays on.
pub(super) fn why_ticks_draw_everything(s: &mut Stage) -> Option<&'static str> {
    let mut full = 0;
    for _ in 0..4 {
        s.ui.live.hint = Some(true);
        full = s.r.frame_stats().present_full_frames;
        s.frames(1);
    }
    if s.r.frame_stats().present_full_frames == full {
        None
    } else if s.ui.moves_besides_playback() {
        Some("something else moves")
    } else if !s.ui.fits_live_tick() {
        Some("the page has moving parts of its own")
    } else if s.ui.has_visible_overlay_besides_queue() {
        Some("something lies above it")
    } else {
        Some("a moving part is covered or cut off")
    }
}

/// What a click, a letter or a found cover costs in a library of 50,000 songs, one frame included.
pub(super) fn large_library(s: &mut Stage) {
    use std::io::Write;
    let songs: Vec<AgentTrackInput> = (0..50_000)
        .map(|i| AgentTrackInput {
            id: format!("local:D:\\Music\\{}\\{i}.flac", i % 5000),
            name: format!("{} {i}", SONGS[i % SONGS.len()]),
            artist_name: format!("Artist {}", i % 3000),
            album_name: format!("Album {}", i % 5000),
            artwork_url: (i % 10 != 0).then(|| art(i % COVERS)),
            ..track(i)
        })
        .collect();
    s.ui.local_songs = songs.clone();
    s.ui.local_lib_rev += 1;
    let work = |s: &mut Stage, what: &str, f: &mut dyn FnMut(&mut Stage)| {
        s.frames(2);
        let t = Instant::now();
        let (n, bytes) = counted(1, || {
            f(s);
            s.frames(1);
        });
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        let _ = writeln!(std::io::stderr().lock(), "[work] {what:<34} {ms:>8.1} ms {n:>8} allocs {bytes:>10} bytes");
    };
    s.local(LocalMusicSubTab::Songs);
    work(s, "local: first sort by title", &mut |s| {
        s.act(UiAction::SetLocalSortMode(LocalMusicSortMode::TitleAsc))
    });
    s.act(UiAction::FocusLocalFilter);
    for ch in ['a', 'r', '4'] {
        work(s, &format!("local: type '{ch}'"), &mut |s| {
            s.ui.text_field_char(TextFieldId::LocalFilter, ch);
        });
    }
    work(s, "local: clear the filter", &mut |s| s.act(UiAction::ClearLocalFilter));
    let found = |from: usize| -> HashMap<String, String> {
        (0..4).map(|k| (songs[(from + k) * 10].id.clone(), art(k))).collect()
    };
    work(s, "local: 4 covers found, sorted", &mut |s| {
        s.ui.apply_local_covers_matched(&found(0));
    });
    s.ui.local_sort_mode = LocalMusicSortMode::Default;
    work(s, "local: 4 covers found", &mut |s| {
        s.ui.apply_local_covers_matched(&found(4));
    });
    work(s, "local: open artists", &mut |s| s.local(LocalMusicSubTab::Artists));
    work(s, "local: 4 covers found, artists", &mut |s| {
        s.ui.apply_local_covers_matched(&found(8));
    });
    s.ui.settings.playback_backend = PlaybackBackend::Local;
    s.ui.settings.local_sources = vec![Default::default()];
    let bundle = crate::local_media::LocalHomeBundle { songs: songs.clone(), ..Default::default() };
    let _ = s.ui.tx.send(AsyncMsg::LocalHomeLoaded(bundle));
    work(s, "local: a scan finished", &mut |s| {
        s.ui.drain_messages(&mut s.r);
    });
    s.ui.settings.playback_backend = PlaybackBackend::AppleMusicNative;
    work(s, "library: open songs", &mut |s| {
        s.ui.lib_songs = songs.clone();
        s.ui.lib_songs_rev += 1;
        s.route(PageRoute::LibSongs);
    });
    work(s, "library: 4 covers found", &mut |s| {
        s.ui.apply_local_covers_matched(&found(12));
    });
    for (backend, ch) in [(PlaybackBackend::AppleMusicNative, 'a'), (PlaybackBackend::Local, 'b')] {
        s.ui.settings.playback_backend = backend;
        s.route(PageRoute::Search);
        s.ui.search_query.clear();
        s.ui.search_focused = true;
        work(s, &format!("search {backend:?}: type a letter"), &mut |s| { s.ui.on_char_input(ch); });
        work(s, &format!("search {backend:?}: second letter"), &mut |s| { s.ui.on_char_input('r'); });
    }
}

pub(super) fn pages() -> &'static [(&'static str, SceneFn)] {
    PAGES
}
