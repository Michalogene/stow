//! Pure DIP-space layout engine and hit-testing for Stow's floating capsule
//! (scrollable Shelf view, compact inline Settings panel, and docked edge tab).

use stow_core::actions::QuickAction;
use stow_core::config::UiLanguage;
use stow_core::model::{ItemId, ShelfItem};
use stow_core::shake::ShakePreset;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;

/// Logical width of the floating capsule in DIPs.
pub const LOGICAL_WIDTH: f32 = 356.0;
pub const HEADER_HEIGHT: f32 = 42.0;
pub const PADDING: f32 = 12.0;
pub const ITEM_ROW_HEIGHT: f32 = 44.0;
pub const ITEM_ROW_GAP: f32 = 5.0;
pub const ACTION_BAR_HEIGHT: f32 = 30.0;
pub const FOOTER_HEIGHT: f32 = 36.0;
pub const EMPTY_BODY_HEIGHT: f32 = 132.0;
pub const MAX_VISIBLE_ROWS: usize = 6;
pub const CAPSULE_CORNER_RADIUS: f32 = 8.0;

/// Compact dimensions when tucked cleanly against the left or right screen edge.
pub const EDGE_TAB_WIDTH: f32 = 18.0;
pub const EDGE_TAB_HEIGHT: f32 = 104.0;

/// Active view rendered inside the floating capsule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Shelf,
    Settings,
}

/// Optional screen-edge tuck state when the user docks the capsule to an edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TuckEdge {
    None,
    Left,
    Right,
}

/// Interactive hit-test regions inside the floating capsule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitZone {
    None,
    EdgeTab,
    TitleDrag,
    PasteButton,
    PinButton,
    SettingsButton,
    HideButton,
    ClearButton,
    UndoButton,
    CopyButton,
    DragAllPill,
    ActionPill(QuickAction),
    ItemGrip(ItemId),
    ItemRow(ItemId),
    ItemRemove(ItemId),
    ToggleShake,
    ShakePresetButton(ShakePreset),
    ToggleAutoHide,
    ToggleStartup,
    HotkeyRecord,
    HotkeyCycle,
    LanguageButton(UiLanguage),
}

impl HitZone {
    /// Returns `true` if hovering this zone should display the hand pointer cursor.
    pub fn is_clickable(self) -> bool {
        !matches!(self, Self::None | Self::TitleDrag | Self::ItemGrip(_))
    }

    /// Returns `true` if hovering this zone should display a move/reorder cursor.
    pub fn is_move_handle(self) -> bool {
        matches!(self, Self::TitleDrag | Self::ItemGrip(_))
    }
}

/// Floating-point DIP rectangle shared identically by layout, hit-testing, and Direct2D rendering.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RectF {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl RectF {
    pub const fn new(left: f32, top: f32, right: f32, bottom: f32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub fn width(self) -> f32 {
        (self.right - self.left).max(0.0)
    }

    pub fn height(self) -> f32 {
        (self.bottom - self.top).max(0.0)
    }

    pub fn contains(self, x: f32, y: f32) -> bool {
        x >= self.left && x <= self.right && y >= self.top && y <= self.bottom
    }

    pub fn inset(self, dx: f32, dy: f32) -> Self {
        Self {
            left: self.left + dx,
            top: self.top + dy,
            right: self.right - dx,
            bottom: self.bottom - dy,
        }
    }

    pub fn to_d2d(self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.left,
            top: self.top,
            right: self.right,
            bottom: self.bottom,
        }
    }
}

/// Geometry of a single visible item row card in the Shelf view.
#[derive(Debug, Clone, Copy)]
pub struct ItemRowLayout {
    pub item_index: usize,
    pub item_id: ItemId,
    pub card_rect: RectF,
    pub grip_rect: RectF,
    pub thumb_rect: RectF,
    pub title_rect: RectF,
    pub subtitle_rect: RectF,
    pub remove_rect: RectF,
}

/// Geometry of a toggle switch row in the inline Settings view.
#[derive(Debug, Clone, Copy)]
pub struct ToggleRowLayout {
    pub row_rect: RectF,
    pub label_rect: RectF,
    pub sub_rect: RectF,
    pub switch_rect: RectF,
}

/// Geometry of the compact inline Settings panel.
#[derive(Debug, Clone)]
pub struct SettingsLayout {
    pub shake_toggle: ToggleRowLayout,
    pub sensitivity_card: RectF,
    pub sensitivity_label: RectF,
    pub segment_track: RectF,
    pub preset_rects: [(ShakePreset, RectF); 3],
    pub auto_hide_toggle: ToggleRowLayout,
    pub startup_toggle: ToggleRowLayout,
    pub hotkey_card: RectF,
    pub hotkey_label: RectF,
    pub hotkey_sub: RectF,
    pub hotkey_badge: RectF,
    pub hotkey_cycle_btn: RectF,
    pub language_card: RectF,
    pub language_label: RectF,
    pub language_track: RectF,
    pub language_rects: [(UiLanguage, RectF); 3],
    pub footer_caption: RectF,
}

/// Complete computed DIP layout for the floating capsule (or docked edge tab).
#[derive(Debug, Clone)]
pub struct UiLayout {
    pub width: f32,
    pub height: f32,
    pub view: ViewMode,
    pub tucked: TuckEdge,
    pub scroll_offset: usize,
    pub max_scroll: usize,
    pub header_rect: RectF,
    pub title_rect: RectF,
    pub clear_btn: Option<RectF>,
    pub paste_btn: Option<RectF>,
    pub pin_btn: Option<RectF>,
    pub settings_btn: RectF,
    pub hide_btn: RectF,
    pub drop_zone: Option<RectF>,
    pub undo_btn: Option<RectF>,
    pub item_rows: Vec<ItemRowLayout>,
    pub scrollbar_track: Option<RectF>,
    pub scrollbar_thumb: Option<RectF>,
    pub scroll_caption: Option<RectF>,
    pub action_pills: Vec<(QuickAction, RectF)>,
    pub progress_bar_rect: Option<RectF>,
    pub drag_all_pill: Option<RectF>,
    pub copy_btn: Option<RectF>,
    pub settings: Option<SettingsLayout>,
}

impl UiLayout {
    /// Computes the exact DIP layout for the current view, shelf items, scroll
    /// offset, undo availability, and edge-tuck state.
    pub fn compute(
        view: ViewMode,
        items: &[ShelfItem],
        contextual_actions: &[QuickAction],
        scroll_offset: usize,
        can_undo: bool,
        tucked: TuckEdge,
    ) -> Self {
        if tucked != TuckEdge::None {
            let zero = RectF::new(0.0, 0.0, 0.0, 0.0);
            return Self {
                width: EDGE_TAB_WIDTH,
                height: EDGE_TAB_HEIGHT,
                view,
                tucked,
                scroll_offset: 0,
                max_scroll: 0,
                header_rect: zero,
                title_rect: zero,
                clear_btn: None,
                paste_btn: None,
                pin_btn: None,
                settings_btn: zero,
                hide_btn: zero,
                drop_zone: None,
                undo_btn: None,
                item_rows: Vec::new(),
                scrollbar_track: None,
                scrollbar_thumb: None,
                scroll_caption: None,
                action_pills: Vec::new(),
                progress_bar_rect: None,
                drag_all_pill: None,
                copy_btn: None,
                settings: None,
            };
        }

        let w = LOGICAL_WIDTH;
        let pad = PADDING;

        let header_rect = RectF::new(0.0, 0.0, w, HEADER_HEIGHT);
        let btn_size = 24.0;
        let btn_gap = 3.0;
        let btn_y = (HEADER_HEIGHT - btn_size) * 0.5;

        let hide_btn = RectF::new(w - pad - btn_size, btn_y, w - pad, btn_y + btn_size);
        let settings_btn = RectF::new(
            hide_btn.left - btn_gap - btn_size,
            btn_y,
            hide_btn.left - btn_gap,
            btn_y + btn_size,
        );

        let (pin_btn, paste_btn, header_undo_btn, clear_btn, title_right) =
            if view == ViewMode::Shelf {
                let pin = RectF::new(
                    settings_btn.left - btn_gap - btn_size,
                    btn_y,
                    settings_btn.left - btn_gap,
                    btn_y + btn_size,
                );
                let paste = RectF::new(
                    pin.left - btn_gap - btn_size,
                    btn_y,
                    pin.left - btn_gap,
                    btn_y + btn_size,
                );
                if !items.is_empty() && can_undo {
                    let undo_w = 56.0;
                    let undo = RectF::new(
                        paste.left - 5.0 - undo_w,
                        btn_y,
                        paste.left - 5.0,
                        btn_y + btn_size,
                    );
                    (Some(pin), Some(paste), Some(undo), None, undo.left - 4.0)
                } else if !items.is_empty() {
                    let clear_w = 42.0;
                    let clear = RectF::new(
                        paste.left - 5.0 - clear_w,
                        btn_y,
                        paste.left - 5.0,
                        btn_y + btn_size,
                    );
                    (Some(pin), Some(paste), None, Some(clear), clear.left - 4.0)
                } else {
                    (Some(pin), Some(paste), None, None, paste.left - 6.0)
                }
            } else {
                (None, None, None, None, settings_btn.left - 6.0)
            };

        let title_rect = RectF::new(pad + 22.0, 0.0, title_right, HEADER_HEIGHT);

        if view == ViewMode::Settings {
            let settings = compute_settings_layout(w, pad);
            let height = settings.footer_caption.bottom + 9.0;
            return Self {
                width: w,
                height,
                view,
                tucked,
                scroll_offset: 0,
                max_scroll: 0,
                header_rect,
                title_rect,
                clear_btn: None,
                paste_btn: None,
                pin_btn: None,
                settings_btn,
                hide_btn,
                drop_zone: None,
                undo_btn: None,
                item_rows: Vec::new(),
                scrollbar_track: None,
                scrollbar_thumb: None,
                scroll_caption: None,
                action_pills: Vec::new(),
                progress_bar_rect: None,
                drag_all_pill: None,
                copy_btn: None,
                settings: Some(settings),
            };
        }

        if items.is_empty() {
            let drop_zone = RectF::new(
                pad,
                HEADER_HEIGHT + 4.0,
                w - pad,
                HEADER_HEIGHT + 4.0 + EMPTY_BODY_HEIGHT,
            );
            let undo_btn = if can_undo {
                let uw = 96.0;
                let cx = (drop_zone.left + drop_zone.right) * 0.5;
                Some(RectF::new(
                    cx - uw * 0.5,
                    drop_zone.bottom - 34.0,
                    cx + uw * 0.5,
                    drop_zone.bottom - 10.0,
                ))
            } else {
                None
            };
            let height = drop_zone.bottom + pad;
            return Self {
                width: w,
                height,
                view,
                tucked,
                scroll_offset: 0,
                max_scroll: 0,
                header_rect,
                title_rect,
                clear_btn,
                paste_btn,
                pin_btn,
                settings_btn,
                hide_btn,
                drop_zone: Some(drop_zone),
                undo_btn,
                item_rows: Vec::new(),
                scrollbar_track: None,
                scrollbar_thumb: None,
                scroll_caption: None,
                action_pills: Vec::new(),
                progress_bar_rect: None,
                drag_all_pill: None,
                copy_btn: None,
                settings: None,
            };
        }

        // Scrollable item cards
        let max_scroll = items.len().saturating_sub(MAX_VISIBLE_ROWS);
        let clamped_scroll = scroll_offset.min(max_scroll);
        let scrollable = max_scroll > 0;
        let card_right = if scrollable { w - pad - 8.0 } else { w - pad };

        let list_top = HEADER_HEIGHT + 6.0;
        let visible_slice =
            &items[clamped_scroll..(clamped_scroll + MAX_VISIBLE_ROWS).min(items.len())];
        let visible_count = visible_slice.len();
        let mut item_rows = Vec::with_capacity(visible_count);

        for (slot, item) in visible_slice.iter().enumerate() {
            let top = list_top + (slot as f32) * (ITEM_ROW_HEIGHT + ITEM_ROW_GAP);
            let bottom = top + ITEM_ROW_HEIGHT;
            let card_rect = RectF::new(pad, top, card_right, bottom);

            // Dedicated left drag-to-reorder grip zone (16 DIP wide)
            let grip_rect = RectF::new(card_rect.left, top, card_rect.left + 16.0, bottom);

            let thumb_size = 28.0;
            let thumb_y = top + (ITEM_ROW_HEIGHT - thumb_size) * 0.5;
            let thumb_rect = RectF::new(
                grip_rect.right,
                thumb_y,
                grip_rect.right + thumb_size,
                thumb_y + thumb_size,
            );

            let rm_size = 22.0;
            let rm_y = top + (ITEM_ROW_HEIGHT - rm_size) * 0.5;
            let remove_rect = RectF::new(
                card_rect.right - 6.0 - rm_size,
                rm_y,
                card_rect.right - 6.0,
                rm_y + rm_size,
            );

            let text_left = thumb_rect.right + 9.0;
            let text_right = remove_rect.left - 6.0;
            let title_rect_row = RectF::new(text_left, top + 6.0, text_right, top + 23.0);
            let subtitle_rect = RectF::new(text_left, top + 22.0, text_right, bottom - 4.0);

            item_rows.push(ItemRowLayout {
                item_index: clamped_scroll + slot,
                item_id: item.id,
                card_rect,
                grip_rect,
                thumb_rect,
                title_rect: title_rect_row,
                subtitle_rect,
                remove_rect,
            });
        }

        let list_bottom = list_top
            + (visible_count as f32) * ITEM_ROW_HEIGHT
            + (visible_count.saturating_sub(1) as f32) * ITEM_ROW_GAP;
        let mut cursor_y = list_bottom;

        let (scrollbar_track, scrollbar_thumb, scroll_caption) = if scrollable {
            let track = RectF::new(w - pad - 3.5, list_top + 2.0, w - pad, list_bottom - 2.0);
            let frac = (visible_count as f32 / items.len() as f32).clamp(0.18, 1.0);
            let thumb_h = (track.height() * frac).max(20.0);
            let travel = (track.height() - thumb_h).max(0.0);
            let pos = clamped_scroll as f32 / max_scroll as f32;
            let thumb_top = track.top + travel * pos;
            let thumb = RectF::new(track.left, thumb_top, track.right, thumb_top + thumb_h);
            let cap = RectF::new(pad, cursor_y + 4.0, w - pad, cursor_y + 19.0);
            cursor_y = cap.bottom;
            (Some(track), Some(thumb), Some(cap))
        } else {
            (None, None, None)
        };

        // Contextual Quick Actions bar (wraps cleanly into 2 balanced rows when > 3 pills)
        let mut action_pills = Vec::new();
        let mut progress_bar_rect = None;
        if !contextual_actions.is_empty() {
            let start_top = cursor_y + 8.0;
            let gap = 6.0;
            let row_gap = 6.0;
            let count = contextual_actions.len();
            let max_per_row = if count == 4 { 2 } else { 3 };
            let mut last_bottom = start_top;

            for (row_idx, chunk) in contextual_actions.chunks(max_per_row).enumerate() {
                let top = start_top + (row_idx as f32) * (ACTION_BAR_HEIGHT + row_gap);
                let bottom = top + ACTION_BAR_HEIGHT;
                let cols = chunk.len();
                let avail_w = (w - 2.0 * pad - gap * (cols.saturating_sub(1) as f32)).max(1.0);
                let pill_w = avail_w / cols as f32;

                for (col_idx, &action) in chunk.iter().enumerate() {
                    let left = pad + (col_idx as f32) * (pill_w + gap);
                    let right = if col_idx + 1 == cols {
                        w - pad
                    } else {
                        left + pill_w
                    };
                    action_pills.push((action, RectF::new(left, top, right, bottom)));
                }
                last_bottom = bottom;
            }

            progress_bar_rect = Some(RectF::new(
                pad + 2.0,
                last_bottom + 3.0,
                w - pad - 2.0,
                last_bottom + 6.0,
            ));
            cursor_y = last_bottom + 2.0;
        }

        // Footer: Drag stack pill + Copy button
        let footer_top = cursor_y + 8.0;
        let footer_bottom = footer_top + FOOTER_HEIGHT;
        let copy_w = 78.0;
        let drag_all_pill = RectF::new(pad, footer_top, w - pad - copy_w - 8.0, footer_bottom);
        let copy_btn = RectF::new(w - pad - copy_w, footer_top, w - pad, footer_bottom);

        let height = footer_bottom + pad;

        Self {
            width: w,
            height,
            view,
            tucked,
            scroll_offset: clamped_scroll,
            max_scroll,
            header_rect,
            title_rect,
            clear_btn,
            paste_btn,
            pin_btn,
            settings_btn,
            hide_btn,
            drop_zone: None,
            undo_btn: header_undo_btn,
            item_rows,
            scrollbar_track,
            scrollbar_thumb,
            scroll_caption,
            action_pills,
            progress_bar_rect,
            drag_all_pill: Some(drag_all_pill),
            copy_btn: Some(copy_btn),
            settings: None,
        }
    }

    pub fn logical_width_i32(&self) -> i32 {
        self.width.ceil() as i32
    }

    pub fn logical_height_i32(&self) -> i32 {
        self.height.ceil() as i32
    }

    /// Resolves which interactive region contains the DIP point `(x, y)`.
    pub fn hit_test(&self, x: f32, y: f32) -> HitZone {
        if self.tucked != TuckEdge::None {
            return if x >= 0.0 && x <= self.width && y >= 0.0 && y <= self.height {
                HitZone::EdgeTab
            } else {
                HitZone::None
            };
        }

        if self.hide_btn.contains(x, y) {
            return HitZone::HideButton;
        }
        if self.settings_btn.contains(x, y) {
            return HitZone::SettingsButton;
        }
        if let Some(pin) = self.pin_btn {
            if pin.contains(x, y) {
                return HitZone::PinButton;
            }
        }
        if let Some(paste) = self.paste_btn {
            if paste.contains(x, y) {
                return HitZone::PasteButton;
            }
        }
        if let Some(clear) = self.clear_btn {
            if clear.contains(x, y) {
                return HitZone::ClearButton;
            }
        }
        if let Some(undo) = self.undo_btn {
            if undo.contains(x, y) {
                return HitZone::UndoButton;
            }
        }
        if self.header_rect.contains(x, y) {
            return HitZone::TitleDrag;
        }

        if let Some(settings) = &self.settings {
            if settings.shake_toggle.row_rect.contains(x, y) {
                return HitZone::ToggleShake;
            }
            for (preset, rect) in settings.preset_rects {
                if rect.contains(x, y) {
                    return HitZone::ShakePresetButton(preset);
                }
            }
            if settings.auto_hide_toggle.row_rect.contains(x, y) {
                return HitZone::ToggleAutoHide;
            }
            if settings.startup_toggle.row_rect.contains(x, y) {
                return HitZone::ToggleStartup;
            }
            if settings.hotkey_cycle_btn.contains(x, y) {
                return HitZone::HotkeyCycle;
            }
            if settings.hotkey_badge.contains(x, y) || settings.hotkey_card.contains(x, y) {
                return HitZone::HotkeyRecord;
            }
            for (lang, rect) in settings.language_rects {
                if rect.contains(x, y) {
                    return HitZone::LanguageButton(lang);
                }
            }
            return HitZone::None;
        }

        if let Some(undo) = self.undo_btn {
            if undo.contains(x, y) {
                return HitZone::UndoButton;
            }
        }

        for row in &self.item_rows {
            if row.remove_rect.contains(x, y) {
                return HitZone::ItemRemove(row.item_id);
            }
            if row.grip_rect.contains(x, y) {
                return HitZone::ItemGrip(row.item_id);
            }
            if row.card_rect.contains(x, y) {
                return HitZone::ItemRow(row.item_id);
            }
        }

        for &(action, rect) in &self.action_pills {
            if rect.contains(x, y) {
                return HitZone::ActionPill(action);
            }
        }

        if let Some(copy) = self.copy_btn {
            if copy.contains(x, y) {
                return HitZone::CopyButton;
            }
        }
        if let Some(drag_all) = self.drag_all_pill {
            if drag_all.contains(x, y) {
                return HitZone::DragAllPill;
            }
        }

        HitZone::None
    }

    /// Resolves the target shelf item index when reordering vertically at DIP `y`.
    pub fn reorder_target_index(&self, y_dip: f32) -> Option<usize> {
        let first = self.item_rows.first()?;
        let last = self.item_rows.last()?;
        if y_dip <= first.card_rect.top {
            return Some(first.item_index);
        }
        for row in &self.item_rows {
            let mid = (row.card_rect.top + row.card_rect.bottom) * 0.5;
            if y_dip < mid {
                return Some(row.item_index);
            }
        }
        Some(last.item_index)
    }
}

fn compute_settings_layout(w: f32, pad: f32) -> SettingsLayout {
    let mut y = HEADER_HEIGHT + 6.0;
    let gap = 6.0;

    let make_toggle = |top: f32, has_sub: bool| -> ToggleRowLayout {
        let h = if has_sub { 44.0 } else { 34.0 };
        let row_rect = RectF::new(pad, top, w - pad, top + h);
        let sw_w = 34.0;
        let sw_h = 18.0;
        let sw_y = top + (h - sw_h) * 0.5;
        let switch_rect = RectF::new(
            row_rect.right - 10.0 - sw_w,
            sw_y,
            row_rect.right - 10.0,
            sw_y + sw_h,
        );
        let text_left = row_rect.left + 10.0;
        let text_right = switch_rect.left - 10.0;
        let (label_rect, sub_rect) = if has_sub {
            (
                RectF::new(text_left, top + 5.0, text_right, top + 22.0),
                RectF::new(text_left, top + 22.0, text_right, top + h - 4.0),
            )
        } else {
            (
                RectF::new(text_left, top, text_right, top + h),
                RectF::new(text_left, top, text_left, top),
            )
        };
        ToggleRowLayout {
            row_rect,
            label_rect,
            sub_rect,
            switch_rect,
        }
    };

    let shake_toggle = make_toggle(y, true);
    y = shake_toggle.row_rect.bottom + gap;

    // Sensitivity segmented control card
    let sens_h = 56.0;
    let sensitivity_card = RectF::new(pad, y, w - pad, y + sens_h);
    let sensitivity_label = RectF::new(
        sensitivity_card.left + 10.0,
        y + 4.0,
        sensitivity_card.right - 10.0,
        y + 21.0,
    );
    let segment_track = RectF::new(
        sensitivity_card.left + 8.0,
        y + 24.0,
        sensitivity_card.right - 8.0,
        y + sens_h - 6.0,
    );
    let inner = segment_track.inset(3.0, 3.0);
    let seg_gap = 3.0;
    let seg_w = (inner.width() - seg_gap * 2.0) / 3.0;
    let preset_rects = [
        (
            ShakePreset::Gentle,
            RectF::new(inner.left, inner.top, inner.left + seg_w, inner.bottom),
        ),
        (
            ShakePreset::Balanced,
            RectF::new(
                inner.left + seg_w + seg_gap,
                inner.top,
                inner.left + 2.0 * seg_w + seg_gap,
                inner.bottom,
            ),
        ),
        (
            ShakePreset::Strict,
            RectF::new(
                inner.left + 2.0 * (seg_w + seg_gap),
                inner.top,
                inner.right,
                inner.bottom,
            ),
        ),
    ];
    y = sensitivity_card.bottom + gap;

    let auto_hide_toggle = make_toggle(y, false);
    y = auto_hide_toggle.row_rect.bottom + gap;

    let startup_toggle = make_toggle(y, false);
    y = startup_toggle.row_rect.bottom + gap;

    // Interactive Global shortcut recorder + preset cycler row
    let hk_h = 44.0;
    let hotkey_card = RectF::new(pad, y, w - pad, y + hk_h);
    let cycle_w = 24.0;
    let hotkey_cycle_btn = RectF::new(
        hotkey_card.right - 8.0 - cycle_w,
        y + 10.0,
        hotkey_card.right - 8.0,
        y + hk_h - 10.0,
    );
    let badge_w = 104.0;
    let hotkey_badge = RectF::new(
        hotkey_cycle_btn.left - 4.0 - badge_w,
        y + 10.0,
        hotkey_cycle_btn.left - 4.0,
        y + hk_h - 10.0,
    );
    let hotkey_label = RectF::new(
        hotkey_card.left + 10.0,
        y + 5.0,
        hotkey_badge.left - 6.0,
        y + 22.0,
    );
    let hotkey_sub = RectF::new(
        hotkey_card.left + 10.0,
        y + 22.0,
        hotkey_badge.left - 6.0,
        y + hk_h - 4.0,
    );
    y = hotkey_card.bottom + gap;

    // Compact Language selector row (Auto / EN / FR)
    let lang_h = 34.0;
    let language_card = RectF::new(pad, y, w - pad, y + lang_h);
    let track_w = 132.0;
    let language_track = RectF::new(
        language_card.right - 8.0 - track_w,
        y + 5.0,
        language_card.right - 8.0,
        y + lang_h - 5.0,
    );
    let language_label = RectF::new(
        language_card.left + 10.0,
        y,
        language_track.left - 8.0,
        y + lang_h,
    );
    let l_inner = language_track.inset(2.0, 2.0);
    let l_gap = 2.0;
    let l_w = (l_inner.width() - l_gap * 2.0) / 3.0;
    let language_rects = [
        (
            UiLanguage::Auto,
            RectF::new(
                l_inner.left,
                l_inner.top,
                l_inner.left + l_w,
                l_inner.bottom,
            ),
        ),
        (
            UiLanguage::English,
            RectF::new(
                l_inner.left + l_w + l_gap,
                l_inner.top,
                l_inner.left + 2.0 * l_w + l_gap,
                l_inner.bottom,
            ),
        ),
        (
            UiLanguage::French,
            RectF::new(
                l_inner.left + 2.0 * (l_w + l_gap),
                l_inner.top,
                l_inner.right,
                l_inner.bottom,
            ),
        ),
    ];
    y = language_card.bottom + 7.0;

    let footer_caption = RectF::new(pad, y, w - pad, y + 18.0);

    SettingsLayout {
        shake_toggle,
        sensitivity_card,
        sensitivity_label,
        segment_track,
        preset_rects,
        auto_hide_toggle,
        startup_toggle,
        hotkey_card,
        hotkey_label,
        hotkey_sub,
        hotkey_badge,
        hotkey_cycle_btn,
        language_card,
        language_label,
        language_track,
        language_rects,
        footer_caption,
    }
}

/// Formats a byte count cleanly for item subtitles (`420 B`, `14.2 KB`, `2.8 MB`).
pub fn format_byte_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;

    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use stow_core::model::ShelfState;

    #[test]
    fn shelf_layout_hit_tests_header_grip_items_actions_and_footer() {
        let mut shelf = ShelfState::new();
        let id1 = shelf.add_path(PathBuf::from("photo.png"), false);
        let id2 = shelf.add_path(PathBuf::from("notes.txt"), false);
        let actions = [QuickAction::CompressZip, QuickAction::ConvertToWebp];

        let layout = UiLayout::compute(
            ViewMode::Shelf,
            shelf.items(),
            &actions,
            0,
            false,
            TuckEdge::None,
        );

        let pb = layout.paste_btn.expect("paste button");
        assert_eq!(
            layout.hit_test((pb.left + pb.right) * 0.5, (pb.top + pb.bottom) * 0.5),
            HitZone::PasteButton
        );
        let pin = layout.pin_btn.expect("pin button");
        assert_eq!(
            layout.hit_test((pin.left + pin.right) * 0.5, (pin.top + pin.bottom) * 0.5),
            HitZone::PinButton
        );

        let row0 = layout.item_rows[0];
        assert_eq!(row0.item_id, id1);
        assert_eq!(
            layout.hit_test(
                (row0.grip_rect.left + row0.grip_rect.right) * 0.5,
                (row0.grip_rect.top + row0.grip_rect.bottom) * 0.5
            ),
            HitZone::ItemGrip(id1)
        );
        assert_eq!(
            layout.hit_test(row0.title_rect.left + 4.0, row0.title_rect.top + 4.0),
            HitZone::ItemRow(id1)
        );
        assert_eq!(layout.item_rows[1].item_id, id2);
    }

    #[test]
    fn empty_state_with_undo_and_edge_tuck_hit_test_cleanly() {
        let layout = UiLayout::compute(ViewMode::Shelf, &[], &[], 0, true, TuckEdge::None);
        let undo = layout.undo_btn.expect("undo button");
        assert_eq!(
            layout.hit_test(
                (undo.left + undo.right) * 0.5,
                (undo.top + undo.bottom) * 0.5
            ),
            HitZone::UndoButton
        );

        let tucked = UiLayout::compute(ViewMode::Shelf, &[], &[], 0, false, TuckEdge::Right);
        assert_eq!(tucked.logical_width_i32(), EDGE_TAB_WIDTH as i32);
        assert_eq!(tucked.hit_test(8.0, 40.0), HitZone::EdgeTab);
    }

    #[test]
    fn settings_layout_hit_tests_hotkey_record_cycle_and_language() {
        let layout = UiLayout::compute(ViewMode::Settings, &[], &[], 0, false, TuckEdge::None);
        let settings = layout.settings.as_ref().expect("settings");

        let badge = settings.hotkey_badge;
        assert_eq!(
            layout.hit_test(
                (badge.left + badge.right) * 0.5,
                (badge.top + badge.bottom) * 0.5
            ),
            HitZone::HotkeyRecord
        );
        let cyc = settings.hotkey_cycle_btn;
        assert_eq!(
            layout.hit_test((cyc.left + cyc.right) * 0.5, (cyc.top + cyc.bottom) * 0.5),
            HitZone::HotkeyCycle
        );
        for (lang, rc) in settings.language_rects {
            assert_eq!(
                layout.hit_test((rc.left + rc.right) * 0.5, (rc.top + rc.bottom) * 0.5),
                HitZone::LanguageButton(lang)
            );
        }
    }
}
