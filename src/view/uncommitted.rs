use std::path::PathBuf;
use std::rc::Rc;

use ratatui::{crossterm::event::KeyEvent, layout::Rect, Frame};

use crate::{
    app::AppContext,
    event::{AppEvent, DialogKind, Sender, UserEvent, UserEventWithCount},
    git::status::StatusType,
    widget::commit_list::{CommitList, CommitListState},
    widget::uncommitted::{
        UncommittedFile, UncommittedSection, UncommittedState, UncommittedWidget,
    },
};

#[derive(Debug)]
pub struct UncommittedView<'a> {
    commit_list_state: Option<CommitListState<'a>>,
    ctx: Rc<AppContext>,
    tx: Sender,
    pub unstaged: Vec<UncommittedFile>,
    pub staged: Vec<UncommittedFile>,
    pub untracked: Vec<UncommittedFile>,
    state: UncommittedState,
    detail_area: Option<Rect>,
    view_area: Option<Rect>,
    cached_list_height: u16,
    detail_height_override: Option<u16>,
    repo_path: PathBuf,
    preview_key: Option<(String, UncommittedSection)>,
    preview_lines: Vec<crate::git::diff::DiffLine>,
    preview_width_percent: u16,
    resize_preview: bool,
    resize_detail: bool,
}

impl<'a> UncommittedView<'a> {
    pub fn new(
        unstaged: Vec<UncommittedFile>,
        staged: Vec<UncommittedFile>,
        untracked: Vec<UncommittedFile>,
        commit_list_state: Option<CommitListState<'a>>,
        ctx: Rc<AppContext>,
        tx: Sender,
        repo_path: PathBuf,
    ) -> Self {
        let (preview_width_percent, detail_height_override) = ctx.uncommitted_layout.get();
        let mut state = UncommittedState::default();
        // Select the first available file by default (Staged -> Unstaged -> Untracked)
        if !staged.is_empty() {
            state.section = UncommittedSection::Staged;
            state.selected = 0;
        } else if !unstaged.is_empty() {
            state.section = UncommittedSection::Unstaged;
            state.selected = 0;
        } else if !untracked.is_empty() {
            state.section = UncommittedSection::Untracked;
            state.selected = 0;
        }
        Self {
            commit_list_state,
            ctx,
            tx,
            unstaged,
            staged,
            untracked,
            state,
            detail_area: None,
            view_area: None,
            cached_list_height: 0,
            detail_height_override,
            repo_path,
            preview_key: None,
            preview_lines: Vec::new(),
            preview_width_percent: preview_width_percent.clamp(20, 80),
            resize_preview: false,
            resize_detail: false,
        }
    }

    pub fn handle_event(&mut self, event_with_count: UserEventWithCount, key_event: KeyEvent) {
        let event = event_with_count.event;
        let count = event_with_count.count;

        use ratatui::crossterm::event::{KeyCode, KeyModifiers};
        if key_event.modifiers.contains(KeyModifiers::CONTROL) {
            match key_event.code {
                KeyCode::Char('j') | KeyCode::Char('J') if self.commit_list_state.is_some() => {
                    self.adjust_detail_height(-2);
                    return;
                }
                KeyCode::Char('k') | KeyCode::Char('K') if self.commit_list_state.is_some() => {
                    self.adjust_detail_height(2);
                    return;
                }
                KeyCode::Left | KeyCode::Char('h') | KeyCode::Backspace => {
                    self.preview_width_percent =
                        self.preview_width_percent.saturating_sub(5).max(20);
                    self.save_layout();
                    return;
                }
                KeyCode::Right | KeyCode::Char('l') => {
                    self.preview_width_percent = (self.preview_width_percent + 5).min(80);
                    self.save_layout();
                    return;
                }
                _ => {}
            }
        }

        match event {
            // These scroll bindings target the diff preview in this view.
            // The file list remains navigable with Up/Down (or j/k), while
            // the mouse wheel continues to scroll whichever pane is under it.
            UserEvent::ScrollDown => self.scroll_preview_by(true, count),
            UserEvent::ScrollUp => self.scroll_preview_by(false, count),
            UserEvent::PageDown => {
                let page = self.preview_page_height();
                self.scroll_preview_by(true, page.saturating_mul(count));
            }
            UserEvent::PageUp => {
                let page = self.preview_page_height();
                self.scroll_preview_by(false, page.saturating_mul(count));
            }
            UserEvent::HalfPageDown => {
                let page = self.preview_page_height() / 2;
                self.scroll_preview_by(true, page.max(1).saturating_mul(count));
            }
            UserEvent::HalfPageUp => {
                let page = self.preview_page_height() / 2;
                self.scroll_preview_by(false, page.max(1).saturating_mul(count));
            }
            UserEvent::NavigateDown => {
                for _ in 0..count {
                    self.state.select_next_global(
                        self.staged.len(),
                        self.unstaged.len(),
                        self.untracked.len(),
                    );
                }
            }
            UserEvent::NavigateUp => {
                for _ in 0..count {
                    self.state.select_prev_global(
                        self.staged.len(),
                        self.unstaged.len(),
                        self.untracked.len(),
                    );
                }
            }
            UserEvent::NavigateRight => {
                self.state.switch_section_forward(
                    self.staged.len(),
                    self.unstaged.len(),
                    self.untracked.len(),
                );
            }
            UserEvent::NavigateLeft => {
                self.state.switch_section_backward(
                    self.staged.len(),
                    self.unstaged.len(),
                    self.untracked.len(),
                );
            }
            UserEvent::Stage => {
                if matches!(
                    self.state.section,
                    UncommittedSection::Unstaged | UncommittedSection::Untracked
                ) {
                    if let Some(file) =
                        self.state
                            .selected_file(&self.unstaged, &self.staged, &self.untracked)
                    {
                        self.tx.send(AppEvent::StageFile {
                            file: file.path.clone(),
                        });
                    }
                }
            }
            UserEvent::StageAll if (!self.unstaged.is_empty() || !self.untracked.is_empty()) => {
                self.tx
                    .send(AppEvent::OpenDialog(DialogKind::ConfirmStageAll));
            }
            UserEvent::Unstage if self.state.section == UncommittedSection::Staged => {
                if let Some(file) =
                    self.state
                        .selected_file(&self.unstaged, &self.staged, &self.untracked)
                {
                    self.tx.send(AppEvent::UnstageFile {
                        file: file.path.clone(),
                    });
                }
            }
            UserEvent::UnstageAll | UserEvent::Pull if !self.staged.is_empty() => {
                self.tx
                    .send(AppEvent::OpenDialog(DialogKind::ConfirmUnstageAll));
            }
            UserEvent::Discard => {
                if let Some(file) =
                    self.state
                        .selected_file(&self.unstaged, &self.staged, &self.untracked)
                {
                    self.tx
                        .send(AppEvent::OpenDialog(DialogKind::ConfirmDiscardFile {
                            file: file.path.clone(),
                        }));
                }
            }
            UserEvent::DiscardAll if (!self.unstaged.is_empty() || !self.staged.is_empty()) => {
                self.tx
                    .send(AppEvent::OpenDialog(DialogKind::ConfirmDiscardAll));
            }
            UserEvent::Stash | UserEvent::Reset => {
                self.tx
                    .send(AppEvent::OpenDialog(DialogKind::StashWithMessage));
            }
            UserEvent::Commit => {
                self.tx
                    .send(AppEvent::OpenDialog(DialogKind::CommitWithMessage));
            }
            UserEvent::CleanUntracked => {
                self.tx
                    .send(AppEvent::OpenDialog(DialogKind::CleanUntracked));
            }
            UserEvent::Confirm => {
                if let Some(file) =
                    self.state
                        .selected_file(&self.unstaged, &self.staged, &self.untracked)
                {
                    if file.status == StatusType::Unmerged {
                        // Enter (or click) on a conflicted file opens the
                        // three-way resolve editor directly, no dedicated
                        // key, the default action does the right thing.
                        self.tx.send(AppEvent::OpenConflictEditor {
                            file_path: file.path.clone(),
                        });
                    } else if file.status == StatusType::Deleted {
                        self.tx.send(AppEvent::NotifyWarn(
                            "Cannot view diff for a deleted file.".to_string(),
                        ));
                    } else {
                        let is_staged = self.state.section
                            == crate::widget::uncommitted::UncommittedSection::Staged;
                        self.tx.send(AppEvent::OpenUncommittedDiff {
                            file_path: file.path.clone(),
                            is_staged,
                        });
                    }
                }
            }
            UserEvent::Cancel | UserEvent::Close => {
                self.tx.send(AppEvent::CloseDetail);
            }
            UserEvent::Refresh => {
                self.refresh();
            }
            UserEvent::Blame => {
                // Open blame for the currently-selected file in any of the
                // three lists. Skip deleted files (nothing to blame on disk).
                if let Some(file) =
                    self.state
                        .selected_file(&self.unstaged, &self.staged, &self.untracked)
                {
                    if file.status != StatusType::Deleted {
                        self.tx.send(AppEvent::OpenBlame {
                            file_path: file.path.clone(),
                        });
                    }
                }
            }
            UserEvent::FileHistory => {
                if let Some(file) =
                    self.state
                        .selected_file(&self.unstaged, &self.staged, &self.untracked)
                {
                    self.tx.send(AppEvent::OpenFileHistory {
                        file_path: file.path.clone(),
                    });
                }
            }
            _ => {}
        }
    }

    fn preview_page_height(&self) -> usize {
        self.detail_area
            .map(|area| area.height.saturating_sub(4).max(1) as usize)
            .unwrap_or(1)
    }

    fn scroll_preview_by(&mut self, down: bool, lines: usize) {
        if down {
            self.state.preview_offset = self.state.preview_offset.saturating_add(lines);
        } else {
            self.state.preview_offset = self.state.preview_offset.saturating_sub(lines);
        }
    }

    pub fn render(&mut self, f: &mut Frame, area: Rect) {
        let selected = self
            .state
            .selected_file(&self.unstaged, &self.staged, &self.untracked);
        let key = selected.map(|file| (file.path.clone(), self.state.section));
        if key != self.preview_key {
            self.state.preview_offset = 0;
            self.preview_lines.clear();
            if let Some((path, section)) = &key {
                let entry = if *section == UncommittedSection::Untracked {
                    crate::git::diff::DiffEntry::load_untracked_file(&self.repo_path, path).ok()
                } else {
                    crate::git::diff::DiffEntry::load_combined_uncommitted_for_file(
                        &self.repo_path,
                        path,
                        3,
                    )
                    .ok()
                    .flatten()
                };
                if let Some(entry) = entry {
                    self.preview_lines = entry.hunks.into_iter().flat_map(|h| h.lines).collect();
                }
            }
            self.preview_key = key;
        }
        let detail_height = if self.commit_list_state.is_some() {
            let default = crate::view::adaptive_detail_height(
                area.height,
                self.ctx.ui_config.detail.height,
                5,
            );
            self.detail_height_override.unwrap_or(default).clamp(
                5.min(area.height),
                area.height.saturating_sub(5).max(5.min(area.height)),
            )
        } else {
            area.height
        };
        let [list_area, detail_area] = ratatui::layout::Layout::vertical([
            ratatui::layout::Constraint::Min(0),
            ratatui::layout::Constraint::Length(detail_height),
        ])
        .areas(area);

        if let Some(ref mut list_state) = self.commit_list_state {
            let commit_list = CommitList::new(self.ctx.clone());
            f.render_stateful_widget(commit_list, list_area, list_state);
        }

        let widget = UncommittedWidget::new(
            &self.unstaged,
            &self.staged,
            &self.untracked,
            self.ctx.clone(),
            selected.map(|f| f.path.as_str()).unwrap_or(""),
            &self.preview_lines,
            self.preview_width_percent,
        );
        f.render_stateful_widget(widget, detail_area, &mut self.state);
        self.detail_area = Some(detail_area);
        self.view_area = Some(area);
    }

    pub fn update_layout(&mut self, area: Rect) {
        if self.commit_list_state.is_some() {
            let default = crate::view::adaptive_detail_height(
                area.height,
                self.ctx.ui_config.detail.height,
                5,
            );
            let detail_height = self.detail_height_override.unwrap_or(default).clamp(
                5.min(area.height),
                area.height.saturating_sub(5).max(5.min(area.height)),
            );
            let [list_area, _] = ratatui::layout::Layout::vertical([
                ratatui::layout::Constraint::Min(0),
                ratatui::layout::Constraint::Length(detail_height),
            ])
            .areas(area);
            // Image placements can outlive the list cells when the divider
            // moves. Delete their IDs as well as the old rows so this also
            // clears Kitty Unicode placements; prepare_graph_uploads will
            // upload only the rows visible in the new list area.
            if self.cached_list_height > list_area.height {
                let graph_ids = self.graph_image_ids_sorted();
                let _ = self.ctx.image_protocol.delete_images(&graph_ids);
                for y in area.y + list_area.height..area.y + self.cached_list_height {
                    let _ = self.ctx.image_protocol.delete_row(y);
                }
                self.clear_graph_images();
            }
            self.cached_list_height = list_area.height;
            if let Some(ref mut list_state) = self.commit_list_state {
                list_state.update_height(list_area.height as usize);
            }
        }
    }

    pub fn handle_click(&mut self, col: u16, row: u16) {
        if let Some(detail_area) = self.detail_area {
            if self.commit_list_state.is_some() && row == detail_area.y {
                self.resize_detail = true;
                return;
            }
            let divider_x = detail_area.x
                + (detail_area.width as u32 * self.preview_width_percent as u32 / 100) as u16;
            if row >= detail_area.y
                && row < detail_area.y.saturating_add(detail_area.height)
                && col.abs_diff(divider_x) <= 1
            {
                self.resize_preview = true;
                return;
            }
            if col
                >= detail_area.x
                    + (detail_area.width as u32 * self.preview_width_percent as u32 / 100) as u16
                && row >= detail_area.y
            {
                return;
            }

            let files_area_x_end = detail_area.x
                + (detail_area.width as u32 * self.preview_width_percent as u32 / 100) as u16;
            let mut clicked_on_file = false;
            if col >= detail_area.x && col < files_area_x_end && row >= detail_area.y {
                // Widget layout: separator(0) + title(1) + underline(2) + spacer(3) + [banner?] + content
                let banner_offset = crate::widget::uncommitted::banner_rows(
                    detail_area.width,
                    self.conflict_count(),
                ) as u16;
                let visible_row = row.saturating_sub(detail_area.y + 4 + banner_offset) as usize;

                // Content layout: each section takes N lines (N=1 if empty, N=len if files)
                // Separators between sections add 1 line each
                let staged_rows = if self.staged.is_empty() {
                    1
                } else {
                    self.staged.len()
                };
                let unstaged_rows = if self.unstaged.is_empty() {
                    1
                } else {
                    self.unstaged.len()
                };
                let untracked_rows = if self.untracked.is_empty() {
                    1
                } else {
                    self.untracked.len()
                };
                let total_lines = staged_rows + 1 + unstaged_rows + 1 + untracked_rows;

                // Ignore clicks outside the visible content area or beyond total data
                if visible_row < self.state.height {
                    let local_row = visible_row + self.state.offset;
                    if local_row < total_lines {
                        let unstaged_start = staged_rows + 1; // +1 separator
                        let untracked_start = unstaged_start + unstaged_rows + 1; // +1 separator

                        // Files start at section start (title row = first file row)
                        if local_row < staged_rows && !self.staged.is_empty() {
                            self.state.section = UncommittedSection::Staged;
                            self.state.selected = local_row;
                            clicked_on_file = true;
                        } else if local_row >= unstaged_start
                            && local_row < unstaged_start + unstaged_rows
                            && !self.unstaged.is_empty()
                        {
                            self.state.section = UncommittedSection::Unstaged;
                            self.state.selected = local_row - unstaged_start;
                            clicked_on_file = true;
                        } else if local_row >= untracked_start
                            && local_row < untracked_start + untracked_rows
                            && !self.untracked.is_empty()
                        {
                            self.state.section = UncommittedSection::Untracked;
                            self.state.selected = local_row - untracked_start;
                            clicked_on_file = true;
                        }
                    }
                }
            }

            // Open diff only when clicking directly on a file
            if clicked_on_file {
                if let Some(file) =
                    self.state
                        .selected_file(&self.unstaged, &self.staged, &self.untracked)
                {
                    if file.status == StatusType::Unmerged {
                        // Click on a conflicted file opens the resolve editor
                        // same default action as Enter, no extra hotkey needed.
                        self.tx.send(AppEvent::OpenConflictEditor {
                            file_path: file.path.clone(),
                        });
                    } else if file.status == StatusType::Deleted {
                        self.tx.send(AppEvent::NotifyWarn(
                            "Cannot view diff for a deleted file.".to_string(),
                        ));
                    } else {
                        let is_staged = self.state.section
                            == crate::widget::uncommitted::UncommittedSection::Staged;
                        self.tx.send(AppEvent::OpenUncommittedDiff {
                            file_path: file.path.clone(),
                            is_staged,
                        });
                    }
                }
            }
        }
    }

    pub fn handle_mouse_drag(&mut self, col: u16, _row: u16) -> bool {
        if self.resize_detail {
            if let Some(area) = self.view_area {
                let desired = area.y.saturating_add(area.height).saturating_sub(_row);
                let min = 5.min(area.height);
                let max = area.height.saturating_sub(5).max(min);
                self.detail_height_override = Some(desired.clamp(min, max));
                self.save_layout();
            }
            return true;
        }
        if !self.resize_preview {
            return false;
        }
        if let Some(area) = self.detail_area {
            if area.width > 0 {
                let relative = col.saturating_sub(area.x) as u32;
                self.preview_width_percent =
                    ((relative * 100 / area.width as u32) as u16).clamp(20, 80);
                self.save_layout();
            }
        }
        true
    }

    pub fn handle_mouse_release(&mut self) -> bool {
        let was_resizing = self.resize_preview || self.resize_detail;
        self.resize_preview = false;
        self.resize_detail = false;
        was_resizing
    }

    pub fn handle_mouse_scroll(&mut self, col: u16, row: u16, down: bool, count: usize) -> bool {
        let Some(view_area) = self.view_area else {
            return false;
        };
        if row < view_area.y || row >= view_area.y.saturating_add(view_area.height) {
            return false;
        }
        let Some(detail_area) = self.detail_area else {
            return false;
        };

        if self.commit_list_state.is_some() && row < detail_area.y {
            if let Some(list_state) = self.commit_list_state.as_mut() {
                for _ in 0..count {
                    if down {
                        list_state.scroll_down();
                    } else {
                        list_state.scroll_up();
                    }
                }
            }
        } else {
            let diff_x = detail_area.x
                + (detail_area.width as u32 * self.preview_width_percent as u32 / 100) as u16;
            if col >= diff_x {
                if down {
                    self.state.preview_offset = self.state.preview_offset.saturating_add(count);
                } else {
                    self.state.preview_offset = self.state.preview_offset.saturating_sub(count);
                }
            } else {
                for _ in 0..count {
                    if down {
                        self.state.scroll_down();
                    } else {
                        self.state.scroll_up();
                    }
                }
            }
        }
        true
    }

    fn adjust_detail_height(&mut self, delta: i16) {
        let Some(area) = self.view_area else { return };
        let default =
            crate::view::adaptive_detail_height(area.height, self.ctx.ui_config.detail.height, 5);
        let current = self.detail_height_override.unwrap_or(default) as i32;
        let min = 5.min(area.height) as i32;
        let max = area.height.saturating_sub(5).max(5.min(area.height)) as i32;
        self.detail_height_override = Some((current + delta as i32).clamp(min, max) as u16);
        self.save_layout();
    }

    fn save_layout(&self) {
        self.ctx
            .uncommitted_layout
            .set((self.preview_width_percent, self.detail_height_override));
    }

    pub fn handle_mouse_move(&mut self, col: u16, row: u16) {
        // Block hover on commit list when in uncommitted detail view
        // Only process hover inside the detail area
        if let Some(detail_area) = self.detail_area {
            if row < detail_area.y {
                // Mouse is in commit list area - do nothing (block hover)
                return;
            }
        } else {
            return;
        }

        if let Some(detail_area) = self.detail_area {
            // Action bar hover (right side)
            if col
                >= detail_area.x
                    + (detail_area.width as u32 * self.preview_width_percent as u32 / 100) as u16
                && row >= detail_area.y
            {
                self.state.hovered_action = None;
                return;
            }

            // Files area hover (left side)
            let files_area_x_end = detail_area.x
                + (detail_area.width as u32 * self.preview_width_percent as u32 / 100) as u16;
            if col >= detail_area.x && col < files_area_x_end && row >= detail_area.y {
                // Widget layout: separator(0) + title(1) + underline(2) + spacer(3) + [banner?] + content
                let banner_offset = crate::widget::uncommitted::banner_rows(
                    detail_area.width,
                    self.conflict_count(),
                ) as u16;
                let scroll_start = detail_area.y + 4 + banner_offset;
                let visible_row = row.saturating_sub(scroll_start) as usize;

                // Content layout: each section takes N lines (N=1 if empty, N=len if files)
                // Separators between sections add 1 line each
                let staged_rows = if self.staged.is_empty() {
                    1
                } else {
                    self.staged.len()
                };
                let unstaged_rows = if self.unstaged.is_empty() {
                    1
                } else {
                    self.unstaged.len()
                };
                let untracked_rows = if self.untracked.is_empty() {
                    1
                } else {
                    self.untracked.len()
                };
                let total_lines = staged_rows + 1 + unstaged_rows + 1 + untracked_rows;

                // Only update selection if mouse is inside visible content and within data bounds
                if visible_row < self.state.height {
                    let local_row = visible_row + self.state.offset;
                    if local_row < total_lines {
                        let unstaged_start = staged_rows + 1; // +1 separator
                        let untracked_start = unstaged_start + unstaged_rows + 1; // +1 separator

                        // Files start at section start (title row = first file row)
                        if local_row < staged_rows && !self.staged.is_empty() {
                            self.state.section = UncommittedSection::Staged;
                            self.state.selected = local_row;
                        } else if local_row >= unstaged_start
                            && local_row < unstaged_start + unstaged_rows
                            && !self.unstaged.is_empty()
                        {
                            self.state.section = UncommittedSection::Unstaged;
                            self.state.selected = local_row - unstaged_start;
                        } else if local_row >= untracked_start
                            && local_row < untracked_start + untracked_rows
                            && !self.untracked.is_empty()
                        {
                            self.state.section = UncommittedSection::Untracked;
                            self.state.selected = local_row - untracked_start;
                        }
                    }
                }
            } else {
                self.state.hovered_action = None;
            }
        }
    }

    pub fn take_list_state(&mut self) -> Option<CommitListState<'a>> {
        self.commit_list_state.take()
    }

    pub fn selected_path(&self) -> Option<&str> {
        self.state
            .selected_file(&self.unstaged, &self.staged, &self.untracked)
            .map(|f| f.path.as_str())
    }

    /// Returns true when an unmerged file is present, must mirror the
    /// banner-rendering condition in `widget/uncommitted.rs` so click/hover
    /// row maths stay aligned with what the user sees.
    fn conflict_count(&self) -> usize {
        self.unstaged
            .iter()
            .filter(|f| f.status == StatusType::Unmerged)
            .count()
    }

    pub fn section(&self) -> UncommittedSection {
        self.state.section
    }

    pub fn reselect(&mut self, path: &str) {
        if let Some(idx) = self.staged.iter().position(|f| f.path == path) {
            self.state.section = UncommittedSection::Staged;
            self.state.selected = idx;
        } else if let Some(idx) = self.unstaged.iter().position(|f| f.path == path) {
            self.state.section = UncommittedSection::Unstaged;
            self.state.selected = idx;
        } else if let Some(idx) = self.untracked.iter().position(|f| f.path == path) {
            self.state.section = UncommittedSection::Untracked;
            self.state.selected = idx;
        } else {
            let files: &[UncommittedFile] = match self.state.section {
                UncommittedSection::Staged => &self.staged,
                UncommittedSection::Unstaged => &self.unstaged,
                UncommittedSection::Untracked => &self.untracked,
            };
            self.state.selected = self.state.selected.min(files.len().saturating_sub(1));
        }
    }

    pub fn update_color_theme(&mut self, theme: crate::color::ColorTheme) {
        std::rc::Rc::make_mut(&mut self.ctx).color_theme = theme;
    }

    pub fn refresh(&self) {
        self.tx.send(AppEvent::RefreshUncommitted);
    }

    pub fn prepare_graph_uploads(&mut self) {
        if let Some(ref mut list_state) = self.commit_list_state {
            list_state.ensure_visible_graph_uploaded();
            list_state.ensure_visible_avatars_uploaded(
                &mut self.ctx.avatar_manager.lock().unwrap(),
                self.ctx.color_theme.bg,
                self.ctx.color_theme.list_selected_bg,
            );
        }
    }

    pub fn clear_graph_images(&mut self) {
        if let Some(ref mut list_state) = self.commit_list_state {
            list_state.clear_graph_images();
        }
    }

    pub fn drain_pending_graph_uploads(&mut self) -> Vec<String> {
        if let Some(ref mut list_state) = self.commit_list_state {
            list_state.drain_pending_graph_uploads()
        } else {
            Vec::new()
        }
    }

    pub fn graph_image_ids_sorted(&self) -> Vec<u32> {
        if let Some(ref list_state) = self.commit_list_state {
            list_state.graph_image_ids_sorted()
        } else {
            Vec::new()
        }
    }

    pub fn footer_hint(&self) -> String {
        let has_conflicts = self
            .unstaged
            .iter()
            .any(|f| f.status == StatusType::Unmerged);
        let has_unstaged = !self.unstaged.is_empty() || !self.untracked.is_empty();
        let has_staged = !self.staged.is_empty();
        let can_unstage = has_staged;
        let can_discard = has_unstaged || has_staged;
        let kb = &self.ctx.keybind;
        let global = |event: crate::event::UserEvent, label: &str| -> String {
            let k = kb.primary_global_key(event);
            if k.is_empty() {
                label.to_string()
            } else {
                format!("{k}:{label}")
            }
        };
        let mut parts = Vec::new();
        if has_conflicts {
            parts.push(global(crate::event::UserEvent::Stage, "resolve"));
        } else if has_unstaged {
            parts.push(global(crate::event::UserEvent::Stage, "stage"));
            parts.push(global(crate::event::UserEvent::StageAll, "stage-all"));
        }
        if can_unstage {
            parts.push(global(crate::event::UserEvent::Unstage, "unstage"));
            if has_staged {
                // `unstage_all` shares the `U` key with `pull` via the
                // view's event-merge, surface the canonical Pull key
                // so footer + behaviour stay consistent.
                parts.push(global(crate::event::UserEvent::Pull, "unstage-all"));
            }
        }
        if can_discard {
            parts.push(global(crate::event::UserEvent::Discard, "discard"));
            if has_unstaged || has_staged {
                parts.push(global(crate::event::UserEvent::DiscardAll, "discard-all"));
            }
        }
        // Commit, stash, clean-untracked, and blame remain available through
        // their keybindings. The right-hand panel is reserved for the diff
        // preview.
        if !self.unstaged.is_empty() || !self.staged.is_empty() || !self.untracked.is_empty() {
            parts.push(global(crate::event::UserEvent::FileHistory, "history"));
        }
        parts.push(global(crate::event::UserEvent::Refresh, "fetch"));
        format!("⌘ {}", parts.join("▕▏"))
    }
}
