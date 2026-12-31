//! Dedicated UI module for Custom Audio Sources (`自定义音源`) & Track Download Manager (`支持下载`).
//!
//! Exposes [`AppUi::draw_custom_sources_section`] so both the `PlaybackBackend::CustomSource` Home page
//! and the Settings -> Sources sub-page can mount the exact same Apple-HIG inset-grouped management UI
//! with minimal edits to shared files.

use super::settings_widgets::{
    RowKind, SettingsToggleId, SETTINGS_DEPENDENT_ROW_H, SETTINGS_NOTE_ROW_H,
};
use super::*;
use crate::custom_sources::downloader::{self, DownloadTaskSnapshot, DownloadTaskStatus};
use crate::custom_sources::{CustomSourceQuality, CustomSourceRegistry};

/// Self-contained UI state for the Custom Audio Sources & Track Download Manager panel.
#[derive(Clone, Debug, Default)]
pub struct CustomSourceUiState {
    pub registry: CustomSourceRegistry,
    pub url_input: String,
    pub url_focused: bool,
    pub url_box_rect: RectF,
    pub importing: bool,
    pub refreshing_id: Option<String>,
    pub status_msg: Option<(String, bool)>,
    pub last_download_rev: u64,
    pub download_tasks: Vec<DownloadTaskSnapshot>,
}

/// Opens a native Win32 Open File Dialog filtered strictly to `.js` Custom Source scripts.
pub(in crate::app_ui) fn pick_custom_source_js_file_dialog() -> Option<PathBuf> {
    unsafe {
        use windows::core::{PCWSTR, PWSTR};
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::Controls::Dialogs::{
            GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
        };

        let mut file_buf = [0u16; 1024];
        let filter: Vec<u16> = crate::i18n::dialog_text_utf16("JavaScript 音源 (*.js)\0*.js\0All Files (*.*)\0*.*\0\0");

        let mut ofn = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            hwndOwner: HWND::default(),
            lpstrFilter: PCWSTR(filter.as_ptr()),
            lpstrFile: PWSTR(file_buf.as_mut_ptr()),
            nMaxFile: file_buf.len() as u32,
            Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
            ..Default::default()
        };

        if GetOpenFileNameW(&mut ofn).as_bool() {
            let end = file_buf.iter().position(|&c| c == 0).unwrap_or(0);
            if end > 0 {
                return Some(PathBuf::from(String::from_utf16_lossy(&file_buf[..end])));
            }
        }
        None
    }
}

fn format_bytes_human(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

impl AppUi {
    /// Syncs live track download task snapshots whenever the global downloader revision increments.
    pub(in crate::app_ui) fn sync_custom_download_tasks(&mut self) -> bool {
        let rev = downloader::download_state_rev();
        if rev != self.custom_source_ui.last_download_rev {
            let prev = &self.custom_source_ui.download_tasks;
            let next = downloader::list_download_tasks();
            let newly_failed = next.iter().rev().find_map(|task| {
                if let DownloadTaskStatus::Failed { ref error } = task.status {
                    let was_failed = prev.iter().any(|old| {
                        old.task_id == task.task_id
                            && matches!(old.status, DownloadTaskStatus::Failed { .. })
                    });
                    if !was_failed && !self.custom_source_ui.download_tasks.is_empty() {
                        let prev_saw_task = prev.iter().any(|old| old.task_id == task.task_id);
                        if prev_saw_task {
                            return Some((task.track.name.clone(), error.clone()));
                        }
                    }
                }
                None
            });
            self.custom_source_ui.last_download_rev = rev;
            self.custom_source_ui.download_tasks = next;
            if let Some((name, err)) = newly_failed {
                self.set_banner(format!("下载「{name}」失败：{err}"), true);
            }
            return true;
        }
        false
    }

    /// Reloads persisted custom source registry from disk (safe in both normal and sandbox modes).
    pub(in crate::app_ui) fn reload_custom_source_registry(&mut self) {
        self.custom_source_ui.registry = crate::custom_sources::load_registry();
    }

    /// Returns `true` if `track` can be downloaded via AM-Light's Track Download Manager.
    pub(in crate::app_ui) fn is_track_downloadable(&self, tr: &AgentTrackInput) -> bool {
        let id = tr.id.trim();
        if id.starts_with("local:")
            || id.starts_with("webdav:")
            || id.starts_with("subsonic:")
            || id.starts_with(am_import::AM_PENDING_ID_PREFIX)
        {
            return false;
        }
        id.starts_with(crate::custom_sources::CUSTOM_TRACK_ID_PREFIX)
            || id.starts_with("ne:")
            || id.starts_with("qq:")
            || id.starts_with("kg:")
            || id.starts_with("bili:")
            || id.starts_with("http://")
            || id.starts_with("https://")
            || matches!(
                self.settings.playback_backend,
                PlaybackBackend::CustomSource
                    | PlaybackBackend::NetEase
                    | PlaybackBackend::QQMusic
                    | PlaybackBackend::KuGou
                    | PlaybackBackend::Bilibili
            )
            || self.custom_source_ui.registry.active_source().is_some()
    }

    /// Enqueues a background track download for `track` and notifies the UI thread on chunk progress.
    pub(in crate::app_ui) fn enqueue_track_download(&mut self, track: AgentTrackInput) {
        if (track.id.starts_with("ne:") || track.kind.as_deref() == Some("ne-song"))
            && self.custom_source_ui.registry.active_source().is_none()
        {
            let ne_acc = netease_api::inspect_ne_track_access(&track);
            if ne_acc.no_copyright && ne_acc.play == netease_api::NePlayAccess::Unavailable {
                self.set_banner(
                    format!("「{}」在网易云暂无版权，无法下载", track.name),
                    true,
                );
                return;
            }
            if !ne_acc.no_copyright
                && (ne_acc.is_paid_album
                    || (ne_acc.requires_vip && !self.netease_account.is_vip))
            {
                if let Some(reason) = ne_acc.download_blocked_reason(&track.name) {
                    self.set_banner(reason, true);
                    return;
                }
            }
        }
        let target_dir = downloader::resolve_download_dir(&self.settings.download_dir);
        let quality = self.settings.custom_source_quality.api_str().to_string();
        let (ne_ck, ne_q) = runtime_ctx::netease_stream_creds();
        let (qq_ck, qq_q) = runtime_ctx::qq_stream_creds();
        let (kg_ck, kg_q) = runtime_ctx::kugou_stream_creds();
        let (bili_ck, bili_q, bili_cdn, bili_dolby) = runtime_ctx::bili_stream_creds();
        let spec = downloader::DownloadStreamSpec::ResolveByTrack {
            quality: quality.clone(),
            netease_cookie: ne_ck,
            netease_quality: ne_q,
            qq_cookie: qq_ck,
            qq_quality: qq_q,
            kugou_cookie: kg_ck,
            kugou_quality: kg_q,
            bili_cookie: bili_ck,
            bili_quality: bili_q,
            bili_cdn_pref: bili_cdn,
            bili_prefer_dolby: bili_dolby,
        };
        let tag_cfg = self.current_download_tag_config();
        let hwnd = self.wake_hwnd;
        let snap = downloader::enqueue_download_task_with_tags(
            self.rt.handle(),
            track.clone(),
            target_dir,
            quality,
            spec,
            Some(tag_cfg),
            move || {
                Self::post_ui_wake(hwnd);
            },
        );
        self.sync_custom_download_tasks();
        self.set_banner(format!("已加入下载队列：{}", snap.track.name), false);
    }

    /// Builds the current post-download embedded tag / cover / lyrics configuration from settings.
    pub(in crate::app_ui) fn current_download_tag_config(
        &self,
    ) -> crate::audio_tags::DownloadTagConfig {
        crate::audio_tags::DownloadTagConfig {
            embed_tags: self.settings.download_embed_tags,
            embed_lyrics: self.settings.download_embed_tags && self.settings.download_embed_lyrics,
            export_lrc: self.settings.download_export_lrc,
            lyrics_pref: self.lyrics_view.source_pref,
            storefront: self.settings.storefront.clone(),
            user_token: non_empty_opt(&self.settings.user_token),
        }
    }

    /// Renders the dedicated Home page when `PlaybackBackend::CustomSource` is active.
    pub(in crate::app_ui) fn draw_custom_sources_home_page(
        &mut self,
        r: &mut D2DRenderer,
        x0: f32,
        mut y: f32,
        w: f32,
    ) -> f32 {
        let view_h = r.logical_height();
        let cw = w.min(760.0);
        let cx = x0 + ((w - cw) * 0.5).max(0.0);
        let accent = PlaybackBackend::CustomSource.accent_color();
        let is_light = Theme::is_light();

        // Page Header
        self.note_page_title("自定义音源", y);
        r.draw_text(
            "自定义音源",
            RectF::new(cx, y, (cw - 190.0).max(160.0), 38.0),
            28.0,
            700,
            Theme::text_primary(),
            TextAlign::Left,
            true,
            false,
        );

        // Active source status pill on top right
        let active_opt = self.custom_source_ui.registry.active_source().cloned();
        let (pill_lbl, pill_bg, pill_fg) = if let Some(ref act) = active_opt {
            (
                format!("当前：{}", act.meta.name),
                if is_light {
                    accent.with_alpha(0.13)
                } else {
                    accent.with_alpha(0.22)
                },
                if is_light {
                    Color::rgb(109, 40, 217)
                } else {
                    Color::rgb(216, 180, 254)
                },
            )
        } else {
            (
                "未启用音源".to_string(),
                Theme::ink(0.08),
                Theme::text_secondary(),
            )
        };
        let status_pill = RectF::new(cx + cw - 182.0, y + 6.0, 182.0, 28.0);
        r.fill_rounded_rect(status_pill, 14.0, pill_bg);
        r.stroke_rounded_rect(status_pill, 14.0, pill_fg.with_alpha(0.28), 0.85);
        r.draw_text(
            &pill_lbl,
            status_pill.inset(10.0, 0.0),
            11.8,
            600,
            pill_fg,
            TextAlign::Center,
            true,
            false,
        );

        y += 38.0;
        y += 12.0;

        y = self.draw_custom_sources_section(r, cx, y, cw, view_h);
        y = self.draw_downloads_section(r, cx, y, cw, view_h);
        self.draw_download_tag_options_card(r, cx, y, cw, view_h)
    }

    /// The link field keeps its place after its page is left, so ask before using that place.
    pub(in crate::app_ui) fn custom_source_url_box_shown(&self) -> bool {
        match self.route {
            PageRoute::Settings => {
                self.settings_nav.active_detail == Some(settings_nav::SettingsDetailPage::CustomSources)
            }
            PageRoute::Home | PageRoute::Browse => {
                self.settings.playback_backend == PlaybackBackend::CustomSource
            }
            _ => false,
        }
    }

    /// Import and list of custom sources, on their home page and in the settings.
    pub(in crate::app_ui) fn draw_custom_sources_section(
        &mut self,
        r: &mut D2DRenderer,
        cx: f32,
        mut y: f32,
        cw: f32,
        view_h: f32,
    ) -> f32 {
        let accent = PlaybackBackend::CustomSource.accent_color();
        self.custom_source_ui.url_box_rect = RectF::default();

        // --------------------------------------------------------------------
        // 1. Import Card: Online URL + Local .js Picker + Quality Selector
        // --------------------------------------------------------------------
        {
            let status = self.custom_source_ui.status_msg.clone();
            let status_h =
                status.as_ref().map_or(0.0, |(text, _)| Self::settings_status_height(r, text, cw));
            let card_h = 108.0 + status_h;
            let footer = "支持洛雪音源 (LX) 和 MusicFree。脚本无法访问本地文件和系统命令。";
            let foot_h = Self::settings_footer_height(r, footer, cw);
            let sec_h = 25.0 + card_h + 6.0 + foot_h + 10.0;
            if settings_widgets::near_view(y, sec_h, view_h) {
                let cy = Self::draw_ipad_section_header(r, cx, y, cw, "导入音源");
                let card = RectF::new(cx, cy, cw, card_h);
                Self::draw_ipad_card_box(r, card, false);

                // Row 1: URL input box + Online Import + Local Import .js
                let local_btn_w = Self::settings_button_width(r, "导入文件");
                let import_lbl = if self.custom_source_ui.importing {
                    "正在导入…"
                } else {
                    "导入链接"
                };
                let online_btn_w = Self::settings_button_width(r, import_lbl);
                let gap = 8.0f32;
                let input_w = (cw - 36.0 - local_btn_w - online_btn_w - gap * 2.0).max(150.0);
                let input_r = RectF::new(cx + 18.0, cy + 12.0, input_w, 34.0);
                self.custom_source_ui.url_box_rect = input_r;

                self.draw_settings_field_box(r, input_r, self.custom_source_ui.url_focused);

                if self.custom_source_ui.url_focused {
                    self.draw_focused_text_field(
                        r,
                        TextFieldId::CustomSourceUrl,
                        input_r.inset(11.0, 0.0),
                        FieldTextStyle {
                            size: 12.4,
                            weight: 400,
                            color: Theme::text_primary(),
                            accent,
                            mono: false,
                        },
                    );
                } else {
                    let empty = self.custom_source_ui.url_input.is_empty();
                    r.draw_text(
                        if empty {
                            "粘贴 .js 链接"
                        } else {
                            &self.custom_source_ui.url_input
                        },
                        input_r.inset(11.0, 0.0),
                        12.4,
                        400,
                        if empty { Theme::text_muted() } else { Theme::text_primary() },
                        TextAlign::Left,
                        true,
                        false,
                    );
                }
                self.hit_regions.push(HitRegion {
                    rect: input_r,
                    action: UiAction::FocusCustomSourceUrlInput,
                });

                let online_r = RectF::new(input_r.right() + gap, cy + 13.0, online_btn_w, 32.0);
                let can_online = !self.custom_source_ui.importing;
                self.draw_ipad_pill_btn(
                    r,
                    online_r,
                    import_lbl,
                    Some(accent),
                    false,
                    can_online.then_some(UiAction::CustomSourceImportUrl),
                );

                let local_r = RectF::new(online_r.right() + gap, cy + 13.0, local_btn_w, 32.0);
                self.draw_ipad_pill_btn(
                    r,
                    local_r,
                    "导入文件",
                    None,
                    false,
                    can_online.then_some(UiAction::CustomSourceImportLocalFile),
                );

                Self::draw_ipad_divider(r, cx, cw, cy + 58.0);

                // Row 2: Preferred Quality selector
                r.draw_text(
                    &i18n::ui_label("音质"),
                    RectF::new(cx + 18.0, cy + 62.0, 96.0, 44.0),
                    13.8,
                    500,
                    Theme::text_primary(),
                    TextAlign::Left,
                    true,
                    false,
                );
                let cur_q = self.settings.custom_source_quality;
                let q_items: [(&str, bool, UiAction); 4] = std::array::from_fn(|i| {
                    let q = CustomSourceQuality::ALL[i];
                    (q.label(), cur_q == q, UiAction::SetCustomSourceQuality(q))
                });
                self.draw_ipad_segmented(
                    r,
                    RectF::new(cx + 124.0, cy + 68.0, (cw - 142.0).max(240.0), 32.0),
                    q_items,
                    11.8,
                    false,
                );

                if let Some((text, failed)) = &status {
                    let row = RectF::new(cx, cy + 108.0, cw, status_h);
                    Self::draw_settings_status_row(r, row, text, *failed);
                }

                Self::draw_ipad_section_footer(
                    r,
                    cx,
                    cy + card_h,
                    cw,
                    footer,
                    foot_h,
                );
            }
            y += sec_h;
        }

        // --------------------------------------------------------------------
        // 2. Imported Sources List Card
        // --------------------------------------------------------------------
        {
            let sources_len = self.custom_source_ui.registry.sources.len();
            let row_h = SETTINGS_NOTE_ROW_H;
            let card_h = if sources_len == 0 {
                104.0f32
            } else {
                (sources_len as f32) * row_h
            };
            let sec_h = 25.0 + card_h + 12.0;
            if settings_widgets::near_view(y, sec_h, view_h) {
                let active_id = self
                    .custom_source_ui
                    .registry
                    .active_source()
                    .map(|s| s.id.clone());
                let sources = std::mem::take(&mut self.custom_source_ui.registry.sources);
                let hdr_title = format!("音源（{}）", sources.len());
                let cy = Self::draw_ipad_section_header(r, cx, y, cw, &hdr_title);
                let card = RectF::new(cx, cy, cw, card_h);
                if sources.is_empty() {
                    Self::draw_settings_empty_card(
                        r,
                        card,
                        SfIcon::MusicNote,
                        "暂无音源",
                        "导入文件或粘贴链接后，音源会显示在这里。",
                    );
                } else {
                    Self::draw_ipad_card_box(r, card, false);
                    for (idx, src) in sources.iter().enumerate() {
                        let ry = cy + (idx as f32) * row_h;
                        if !settings_widgets::near_view(ry, row_h, view_h) {
                            continue;
                        }
                        if idx > 0 {
                            Self::draw_ipad_divider(r, cx + 22.0, cw - 22.0, ry);
                        }

                        let is_active = active_id.as_deref() == Some(src.id.as_str());
                        if is_active {
                            let mark = RectF::new(cx + 15.0, ry + row_h * 0.5 - 7.0, 14.0, 14.0);
                            r.draw_icon(SfIcon::Check, mark, accent);
                        }

                        // From the right: the switch, then the buttons.
                        let sw = RectF::new(cx + cw - 74.0, ry, 74.0, row_h);
                        let over = self.settings_pointer(sw).0;
                        let id = Self::switch_id("custom_source", &src.id);
                        let hover = self.eval_hover_alpha(self.settings_place_key("source", "", sw), over);
                        self.draw_keyed_switch(r, sw, id, src.enabled, hover);
                        self.hit_regions.push(HitRegion {
                            rect: sw,
                            action: UiAction::CustomSourceToggleEnabled(src.id.clone(), !src.enabled),
                        });
                        let mut right = sw.x - 2.0;
                        let refreshing = self.custom_source_ui.refreshing_id.as_deref();
                        let idle = refreshing.is_none();
                        let update = if refreshing == Some(src.id.as_str()) { "正在更新…" } else { "更新" };
                        let remove = UiAction::AskBefore(Box::new(UiAction::CustomSourceDelete(src.id.clone())));
                        let buttons = [
                            (true, "删除", true, Some(remove)),
                            (
                                src.source_url.is_some(),
                                update,
                                false,
                                idle.then(|| UiAction::CustomSourceRefreshOnline(src.id.clone())),
                            ),
                            (
                                !is_active,
                                "使用",
                                false,
                                Some(UiAction::CustomSourceSetActive(src.id.clone())),
                            ),
                        ];
                        for (shown, label, destructive, action) in buttons {
                            if shown {
                                let w = Self::settings_button_width(r, label);
                                let rect = RectF::new(right - w, ry + (row_h - 28.0) * 0.5, w, 28.0);
                                self.draw_ipad_pill_btn(r, rect, label, None, destructive, action);
                                right = rect.x - 6.0;
                            }
                        }

                        let mut about = Vec::with_capacity(6);
                        if is_active {
                            about.push(i18n::ui_label("使用中").into_owned());
                        }
                        about.push(src.meta.format.badge_label().to_string());
                        if !src.meta.version.is_empty() {
                            about.push(format!("v{}", src.meta.version));
                        }
                        if !src.meta.author.is_empty() {
                            about.push(src.meta.author.clone());
                        }
                        let origin = if src.source_url.is_some() { "链接" } else { "文件" };
                        about.push(i18n::ui_label(origin).into_owned());
                        if !src.meta.supported_qualities.is_empty() {
                            let list = format!("音质：{}", src.meta.supported_qualities.join("/"));
                            about.push(i18n::ui_label(&list).into_owned());
                        }
                        if !src.meta.supported_platforms.is_empty() {
                            let list = format!("平台：{}", src.meta.supported_platforms.join("/"));
                            about.push(i18n::ui_label(&list).into_owned());
                        }
                        // Low enough that the details keep to one line.
                        let text_r = RectF::new(cx + 22.0, ry + 4.0, cw - 22.0, row_h - 8.0);
                        Self::draw_settings_row_labels(
                            r,
                            text_r,
                            false,
                            &src.meta.name,
                            &about.join(" · "),
                            right - 8.0,
                        );
                    }
                }
                self.custom_source_ui.registry.sources = sources;
            }
            y += sec_h;
        }

        y
    }

    /// Download folder and running downloads, on the custom source home page and in the settings.
    pub(in crate::app_ui) fn draw_downloads_section(
        &mut self,
        r: &mut D2DRenderer,
        cx: f32,
        mut y: f32,
        cw: f32,
        view_h: f32,
    ) -> f32 {
        let is_light = Theme::is_light();
        let accent = PlaybackBackend::CustomSource.accent_color();
        self.sync_custom_download_tasks();
        {
            let task_len = self.custom_source_ui.download_tasks.len();
            let dir_row_h = SETTINGS_NOTE_ROW_H;
            let task_row_h = 60.0f32;
            let body_h = (task_len as f32) * task_row_h;
            let card_h = dir_row_h + body_h;
            let sec_h = 27.0 + card_h + 24.0;

            if settings_widgets::near_view(y, sec_h, view_h) {
                let tasks = std::mem::take(&mut self.custom_source_ui.download_tasks);
                let active_cnt = tasks.iter().filter(|t| t.status.is_active()).count();
                let done_cnt = tasks.len().saturating_sub(active_cnt);
                let hdr_title = if active_cnt > 0 {
                    format!("下载 · {active_cnt}")
                } else {
                    "下载".to_string()
                };
                let cy = Self::draw_ipad_section_header(r, cx, y, cw, &hdr_title);
                let card = RectF::new(cx, cy, cw, card_h);
                Self::draw_ipad_card_box(r, card, false);

                // Directory header row
                let dir_path = downloader::resolve_download_dir(&self.settings.download_dir);
                // One line that keeps both ends: the note under a row has no room for more.
                let labels = ["清空已完成", "更改位置", "打开文件夹"];
                let buttons = &labels[usize::from(done_cnt == 0)..];
                let taken: f32 =
                    buttons.iter().map(|b| Self::settings_button_width(r, b) + 8.0).sum();
                let note_w = (cw - 36.0 - taken - 6.0).max(60.0);
                let dir_path = dir_path.to_string_lossy();
                let mut room = (note_w / 5.6) as usize;
                let mut dir_str = page_plugins::truncate_path_middle(&dir_path, room);
                while room > 12 && r.measure_single_line_text_width(&dir_str, 11.6, 400) > note_w {
                    room -= 2;
                    dir_str = page_plugins::truncate_path_middle(&dir_path, room);
                }
                let row = RectF::new(cx, cy, cw, dir_row_h);
                let pick = ("更改位置", Some(UiAction::PickDownloadDir));
                let open = ("打开文件夹", Some(UiAction::OpenTrackDownloadDir));
                if done_cnt > 0 {
                    let clear = ("清空已完成", Some(UiAction::ClearFinishedDownloads));
                    self.draw_settings_button_row(
                        r,
                        row,
                        RowKind::First,
                        "下载目录",
                        &dir_str,
                        [clear, pick, open],
                    );
                } else {
                    self.draw_settings_button_row(
                        r,
                        row,
                        RowKind::First,
                        "下载目录",
                        &dir_str,
                        [pick, open],
                    );
                }

                for (idx, task) in tasks.iter().enumerate() {
                    let ty = cy + dir_row_h + (idx as f32) * task_row_h;
                    if !settings_widgets::near_view(ty, task_row_h, view_h) {
                        continue;
                    }
                    Self::draw_ipad_divider(r, cx, cw, ty);

                    // Action pill on right
                    let act_w = Self::settings_button_width(
                        r,
                        match &task.status {
                            DownloadTaskStatus::Queued
                            | DownloadTaskStatus::Downloading { .. } => "取消",
                            DownloadTaskStatus::Completed { .. } => "在文件资源管理器中显示",
                            _ => "重试",
                        },
                    );
                    let act_r = RectF::new(cx + cw - 18.0 - act_w, ty + 16.0, act_w, 28.0);
                    match &task.status {
                        DownloadTaskStatus::Queued
                        | DownloadTaskStatus::Downloading { .. }
                        | DownloadTaskStatus::Tagging => {
                            self.draw_ipad_pill_btn(
                                r,
                                act_r,
                                "取消",
                                None,
                                false,
                                Some(UiAction::CancelDownloadTask(task.task_id)),
                            );
                        }
                        DownloadTaskStatus::Completed { path } => {
                            self.draw_ipad_pill_btn(
                                r,
                                act_r,
                                "在文件资源管理器中显示",
                                None,
                                false,
                                Some(UiAction::RevealDownloadedFile(path.clone())),
                            );
                        }
                        DownloadTaskStatus::Failed { .. } | DownloadTaskStatus::Cancelled => {
                            self.draw_ipad_pill_btn(
                                r,
                                act_r,
                                "重试",
                                Some(accent),
                                false,
                                Some(UiAction::RetryDownloadTask(task.task_id)),
                            );
                        }
                    }

                    let info_w = (act_r.x - 14.0 - (cx + 18.0)).max(140.0);
                    let title_str = if task.track.artist_name.trim().is_empty() {
                        task.track.name.clone()
                    } else {
                        format!("{} — {}", task.track.name, task.track.artist_name)
                    };
                    // A task that is over has no bar, so its two lines sit in the middle of the row.
                    let active = task.status.is_active();
                    let text_y = if active { ty } else { ty + 4.0 };
                    r.draw_text(
                        &title_str,
                        RectF::new(cx + 18.0, text_y + 8.0, info_w, 20.0),
                        13.8,
                        500,
                        Theme::text_primary(),
                        TextAlign::Left,
                        true,
                        false,
                    );

                    let (status_lbl, status_col) = match &task.status {
                        DownloadTaskStatus::Queued => {
                            ("等待下载".to_string(), Theme::text_secondary())
                        }
                        DownloadTaskStatus::Downloading {
                            received_bytes,
                            total_bytes: Some(total),
                        } if *total > 0 => {
                            let pct = ((*received_bytes as f64 / *total as f64) * 100.0)
                                .clamp(0.0, 100.0);
                            (
                                format!(
                                    "{} / {}（{:.0}%）· {}",
                                    format_bytes_human(*received_bytes),
                                    format_bytes_human(*total),
                                    pct,
                                    task.quality
                                ),
                                accent,
                            )
                        }
                        DownloadTaskStatus::Downloading { received_bytes, .. } => (
                            format!(
                                "已下载 {} · {}",
                                format_bytes_human(*received_bytes),
                                task.quality
                            ),
                            accent,
                        ),
                        DownloadTaskStatus::Tagging => (
                            "正在写入标签与封面…".to_string(),
                            accent,
                        ),
                        DownloadTaskStatus::Completed { .. } => {
                            let label = if let Some(ref note) = task.tag_note {
                                let lang = i18n::active_resolved_language();
                                let note = crate::audio_tags::tag_badge_text(note, lang);
                                format!("已完成 · {} · {note}", task.file_name)
                            } else {
                                format!("已完成 · {}", task.file_name)
                            };
                            (label, Theme::text_secondary())
                        }
                        DownloadTaskStatus::Failed { error } => (
                            format!("失败 · {error}"),
                            if is_light {
                                Color::rgb(205, 32, 44)
                            } else {
                                Color::rgb(255, 105, 97)
                            },
                        ),
                        DownloadTaskStatus::Cancelled => {
                            ("已取消".to_string(), Theme::text_muted())
                        }
                    };

                    r.draw_text(
                        &status_lbl,
                        RectF::new(cx + 18.0, text_y + 28.0, info_w, 17.0),
                        11.6,
                        500,
                        status_col,
                        TextAlign::Left,
                        true,
                        false,
                    );

                    if active {
                        let bar_r = RectF::new(cx + 18.0, ty + 48.0, info_w, 4.0);
                        let frac = task.status.progress_fraction();
                        r.fill_rounded_rect(bar_r, 2.0, Theme::ink(0.10));
                        if frac > 0.005 {
                            r.fill_rounded_rect(
                                RectF::new(bar_r.x, bar_r.y, (bar_r.w * frac).max(6.0), bar_r.h),
                                2.0,
                                accent,
                            );
                        }
                    }
                }
                self.custom_source_ui.download_tasks = tasks;
            }
            y += sec_h;
        }

        y
    }

    /// Post-download audio tagging & `.lrc` sidecar toggles (shown in Settings > Library and Custom Source Home).
    pub(in crate::app_ui) fn draw_download_tag_options_card(
        &mut self,
        r: &mut D2DRenderer,
        cx: f32,
        y: f32,
        cw: f32,
        view_h: f32,
    ) -> f32 {
        let embed_tags = self.settings.download_embed_tags;
        let embed_lyrics = self.settings.download_embed_lyrics;
        let export_lrc = self.settings.download_export_lrc;
        let h = SETTINGS_NOTE_ROW_H
            + if embed_tags {
                SETTINGS_DEPENDENT_ROW_H
            } else {
                0.0
            }
            + SETTINGS_NOTE_ROW_H;
        let total = 27.0 + h + 24.0;
        if settings_widgets::near_view(y, total, view_h) {
            let cy = Self::draw_settings_card(r, cx, y, cw, "音频标签", h);
            let mut ry = cy;
            let row1 = RectF::new(cx, ry, cw, SETTINGS_NOTE_ROW_H);
            self.draw_settings_toggle_row(
                r,
                row1,
                RowKind::First,
                SettingsToggleId::LibraryDownloadEmbedTags,
                "下载时自动内嵌标签与封面",
                "自动写入歌名、艺人、专辑与高清封面至音频文件",
                embed_tags,
                UiAction::ToggleDownloadEmbedTags,
            );
            ry += SETTINGS_NOTE_ROW_H;
            if embed_tags {
                let row2 = RectF::new(cx, ry, cw, SETTINGS_DEPENDENT_ROW_H);
                self.draw_settings_toggle_row(
                    r,
                    row2,
                    RowKind::Dependent,
                    SettingsToggleId::LibraryDownloadEmbedLyrics,
                    "同时内嵌同步歌词",
                    "",
                    embed_lyrics,
                    UiAction::ToggleDownloadEmbedLyrics,
                );
                ry += SETTINGS_DEPENDENT_ROW_H;
            }
            let row3 = RectF::new(cx, ry, cw, SETTINGS_NOTE_ROW_H);
            self.draw_settings_toggle_row(
                r,
                row3,
                RowKind::Next,
                SettingsToggleId::LibraryDownloadExportLrc,
                "同步保存 .lrc 歌词文件",
                "在音频同目录导出同名 .lrc 歌词文件",
                export_lrc,
                UiAction::ToggleDownloadExportLrc,
            );
        }
        y + total
    }
}

#[cfg(test)]
pub(in crate::app_ui) mod tests {
    use super::*;
    use crate::custom_sources::{CustomSourceFormat, CustomSourceMeta, CustomSourceRecord};

    pub(in crate::app_ui) fn demo_registry() -> CustomSourceRegistry {
        CustomSourceRegistry {
        active_source_id: Some("src_lx_demo".to_string()),
        sources: vec![
            CustomSourceRecord {
                id: "src_lx_demo".to_string(),
                meta: CustomSourceMeta {
                    name: "洛雪无损聚合源".to_string(),
                    description: "多平台无损解析".to_string(),
                    version: "2.4.1".to_string(),
                    author: "CommunityLX".to_string(),
                    homepage: "https://example.com/lx".to_string(),
                    format: CustomSourceFormat::LxMusic,
                    supported_platforms: vec![
                        "wy".to_string(),
                        "tx".to_string(),
                        "kw".to_string(),
                    ],
                    supported_qualities: vec![
                        "128k".to_string(),
                        "320k".to_string(),
                        "flac".to_string(),
                        "flac24bit".to_string(),
                    ],
                    has_search: false,
                    has_media_source: true,
                    has_lyric: false,
                },
                enabled: true,
                source_url: Some("https://cdn.example.com/lx-hi-res-source-v2.js".to_string()),
                local_origin_name: None,
                script_file: "src_lx_demo.js".to_string(),
                imported_at_unix: 1_700_000_000,
                updated_at_unix: 1_700_000_100,
            },
            CustomSourceRecord {
                id: "src_mf_demo".to_string(),
                meta: CustomSourceMeta {
                    name: "MusicFree 全网搜索插件".to_string(),
                    description: "支持搜索、播放与歌词".to_string(),
                    version: "1.8.0".to_string(),
                    author: "MFAuthor".to_string(),
                    homepage: String::new(),
                    format: CustomSourceFormat::MusicFree,
                    supported_platforms: vec!["musicfree".to_string()],
                    supported_qualities: vec![
                        "128k".to_string(),
                        "320k".to_string(),
                        "flac".to_string(),
                    ],
                    has_search: true,
                    has_media_source: true,
                    has_lyric: true,
                },
                enabled: true,
                source_url: None,
                local_origin_name: Some("musicfree_plugin.js".to_string()),
                script_file: "src_mf_demo.js".to_string(),
                imported_at_unix: 1_700_000_200,
                updated_at_unix: 1_700_000_200,
            },
        ],
    }
    }

    pub(in crate::app_ui) fn demo_tasks() -> Vec<DownloadTaskSnapshot> {
        vec![
        DownloadTaskSnapshot {
            task_id: 101,
            track: AgentTrackInput {
                id: "cs:src_lx_demo:wy:186016".to_string(),
                name: "晴天".to_string(),
                artist_name: "周杰伦".to_string(),
                album_name: "叶惠美".to_string(),
                duration_sec: 269.0,
                ..Default::default()
            },
            quality: "flac".to_string(),
            target_dir: r"C:\Users\Demo\Music\AM-Light Downloads".to_string(),
            file_name: "周杰伦 - 晴天.flac".to_string(),
            status: DownloadTaskStatus::Completed {
                path: r"C:\Users\Demo\Music\AM-Light Downloads\周杰伦 - 晴天.flac".to_string(),
            },
            tag_note: Some("已内嵌标签·封面·歌词".to_string()),
            created_at_unix: 1_700_000_300,
        },
        DownloadTaskSnapshot {
            task_id: 102,
            track: AgentTrackInput {
                id: "cs:src_mf_demo:musicfree:mf_202".to_string(),
                name: "夜曲 (Hi-Res Master)".to_string(),
                artist_name: "周杰伦".to_string(),
                album_name: "十一月的萧邦".to_string(),
                duration_sec: 226.0,
                ..Default::default()
            },
            quality: "flac24bit".to_string(),
            target_dir: r"C:\Users\Demo\Music\AM-Light Downloads".to_string(),
            file_name: "周杰伦 - 夜曲 (Hi-Res Master).flac".to_string(),
            status: DownloadTaskStatus::Downloading {
                received_bytes: 28_400_000,
                total_bytes: Some(42_600_000),
            },
            tag_note: None,
            created_at_unix: 1_700_000_310,
        },
    ]
    }

    #[test]
    fn custom_sources_panel_renders_dark_and_light_offscreen_d2d_proofs_with_zero_errors() {
        let _sandbox = crate::paths::ScopedTestDataDir::temp_unique("cs_ui_proof");
        let mut ui = AppUi::new(0);
        ui.settings.playback_backend = PlaybackBackend::CustomSource;
        ui.settings.custom_source_quality = CustomSourceQuality::Flac;
        ui.settings.download_dir = r"C:\Users\Demo\Music\AM-Light Downloads".to_string();
        ui.route = PageRoute::Home;
        ui.custom_source_ui.url_input =
            "https://cdn.example.com/lx-hi-res-source-v2.js".to_string();
        ui.custom_source_ui.status_msg = Some((
            "已导入 2 个音源，当前活跃：洛雪无损聚合源 (LX)".to_string(),
            false,
        ));
        ui.custom_source_ui.registry = demo_registry();
        downloader::set_tasks_for_preview(demo_tasks());
        ui.sync_custom_download_tasks();

        let (hwnd, com_init) = unsafe {
            use windows::core::w;
            use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
            use windows::Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, WS_EX_TOOLWINDOW, WS_POPUP,
            };
            let com_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!("AMLightCustomSourceProof"),
                WS_POPUP,
                -32000,
                -32000,
                1280,
                820,
                None,
                None,
                None,
                None,
            )
            .expect("CreateWindowExW");
            (hwnd, com_init)
        };
        let mut renderer = D2DRenderer::new(hwnd, 1280, 820, 1.0).expect("D2DRenderer::new");
        renderer.resize(1280, 820, 1.0);
        ui.settings.reduce_motion = true;
        ui.settings.sidebar_collapsed = false;
        ui.sidebar_open_spring.snap(1.0);
        ui.smtc.active = true;
        ui.smtc.status = "Playing".to_string();
        ui.smtc.title = "晴天".to_string();
        ui.smtc.artist = "周杰伦".to_string();
        ui.smtc.album = "叶惠美".to_string();
        ui.smtc.audio_quality = Some("洛雪无损聚合源 · flac".to_string());
        ui.smtc.duration_sec = 269.0;
        ui.smtc.position_sec = 94.0;
        let proof_dir = std::env::var("AM_LIGHT_CUSTOM_SOURCE_PROOF_DIR").ok();

        // Dark mode render
        ui.settings.theme_mode = AppThemeMode::Dark;
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
        assert!(
            ui.hit_regions
                .iter()
                .any(|h| matches!(h.action, UiAction::CustomSourceImportUrl)),
            "Online import button hit region must be registered"
        );
        assert!(
            ui.hit_regions
                .iter()
                .any(|h| matches!(h.action, UiAction::CustomSourceImportLocalFile)),
            "Local .js import button hit region must be registered"
        );
        assert!(
            ui.hit_regions
                .iter()
                .any(|h| matches!(h.action, UiAction::CancelDownloadTask(102))),
            "Active download task cancel button must be registered"
        );
        if let Some(ref dir) = proof_dir {
            let dir_path = std::path::PathBuf::from(dir);
            let _ = std::fs::create_dir_all(&dir_path);
            let out = dir_path.join("01_custom_sources_panel_dark_1280x820.png");
            renderer
                .save_backbuffer_to_png(&out)
                .expect("save dark proof PNG");
        }

        // Light mode render
        ui.settings.theme_mode = AppThemeMode::Light;
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        assert_eq!(renderer.total_d2d_end_draw_errors(), 0);
        if let Some(ref dir) = proof_dir {
            let dir_path = std::path::PathBuf::from(dir);
            let out = dir_path.join("02_custom_sources_panel_light_1280x820.png");
            renderer
                .save_backbuffer_to_png(&out)
                .expect("save light proof PNG");
        }

        // Verify track context menu exposes `下载歌曲` (`UiAction::DownloadTrack`) for CustomSource track
        let demo_track = AgentTrackInput {
            id: "cs:src_lx_demo:wy:186016".to_string(),
            name: "晴天".to_string(),
            artist_name: "周杰伦".to_string(),
            ..Default::default()
        };
        ui.execute_action(UiAction::OpenTrackContextMenu {
            track: demo_track,
            anchor: RectF::new(600.0, 300.0, 28.0, 28.0),
        });
        ui.step_and_render_ex(&mut renderer, 0.016, false);
        assert!(
            ui.hit_regions
                .iter()
                .any(|h| matches!(h.action, UiAction::DownloadTrack(_))),
            "Track context menu must expose UiAction::DownloadTrack"
        );

        // Clean up global preview tasks & offscreen HWND so other tests stay spotless
        downloader::set_tasks_for_preview(Vec::new());
        drop(renderer);
        unsafe {
            use windows::Win32::System::Com::CoUninitialize;
            use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;
            let _ = DestroyWindow(hwnd);
            if com_init {
                CoUninitialize();
            }
        }
    }
}

