//! Lists worked out from a big library are kept as long as they are right.
use super::*;

fn song(i: usize) -> AgentTrackInput {
    AgentTrackInput {
        id: format!("local:C:\\Music\\{}\\{i}.flac", i % 5),
        name: format!("Song {}", (i * 7) % 40),
        artist_name: format!("Artist {}", i % 4),
        album_name: format!("Album {}", i % 6),
        artwork_url: (i % 2 == 0).then(|| "https://example.invalid/old.jpg".to_string()),
        ..Default::default()
    }
}

fn library() -> AppUi {
    let mut ui = AppUi::new(0);
    ui.local_songs = (0..40).map(song).collect();
    ui.local_lib_rev += 1;
    ui
}

fn matched(ids: &[usize]) -> HashMap<String, String> {
    ids.iter().map(|&i| (song(i).id, format!("https://example.invalid/{i}.jpg"))).collect()
}

#[test]
fn found_covers_reach_every_kept_list_without_working_it_out_again() {
    let _data = crate::paths::ScopedTestDataDir::temp_unique("kept-lists");
    for tab in [LocalMusicSubTab::Songs, LocalMusicSubTab::Artists, LocalMusicSubTab::Albums] {
        for mode in [LocalMusicSortMode::Default, LocalMusicSortMode::TitleAsc] {
            for query in ["", "song 1"] {
                for replace in [false, true] {
                    let what = format!("{tab:?} {mode:?} {query:?} {replace}");
                    let mut ui = library();
                    ui.local_music_subtab = tab;
                    ui.local_sort_mode = mode;
                    ui.local_filter_query = query.into();
                    let before = ui.current_local_visible_tracks_arc().as_ptr();
                    ui.apply_local_covers_matched_ex(&matched(&[1, 2, 3, 13, 30, 39]), replace);
                    let kept = ui.current_local_visible_tracks_arc();
                    let groups = ui.local_groups_for_tab_arc(ui.local_music_tab());
                    assert_eq!(kept.as_ptr(), before, "{what}: worked out again");
                    ui.cached_local_search = Default::default();
                    let fresh = ui.current_local_visible_tracks_arc();
                    assert_eq!(kept, fresh, "{what}");
                    assert_eq!(groups, ui.local_groups_for_tab_arc(ui.local_music_tab()), "{what}");
                }
            }
        }
    }
}

#[test]
fn a_list_in_use_elsewhere_still_gets_its_covers() {
    let _data = crate::paths::ScopedTestDataDir::temp_unique("held-list");
    let mut ui = library();
    ui.local_sort_mode = LocalMusicSortMode::TitleAsc;
    let held = ui.current_local_visible_tracks_arc();
    ui.apply_local_covers_matched(&matched(&[1, 3]));
    let new = ui.current_local_visible_tracks_arc();
    let covers = |list: &[AgentTrackInput]| list.iter().filter(|t| t.artwork_url.is_some()).count();
    assert_eq!((covers(&held), covers(&new)), (20, 22));
}

#[test]
fn typing_in_the_filter_keeps_the_sorted_library() {
    let _data = crate::paths::ScopedTestDataDir::temp_unique("filter-sort");
    let mut ui = library();
    ui.local_sort_mode = LocalMusicSortMode::TitleAsc;
    let all = ui.current_local_visible_tracks_arc();
    for (ch, everything) in [('s', true), ('\u{08}', true), ('1', false)] {
        assert!(ui.text_field_char(TextFieldId::LocalFilter, ch));
        assert_eq!(ui.current_local_visible_tracks_arc().len() == all.len(), everything);
    }
    ui.execute_action(UiAction::ClearLocalFilter);
    assert_eq!(ui.current_local_visible_tracks_arc().as_ptr(), all.as_ptr());
}
