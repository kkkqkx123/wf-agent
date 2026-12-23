//! Navigation helpers: goto/go_back, screen scrolling, detail view cycling.

use crate::screens::ScreenKind;

use super::TuiApp;

impl TuiApp {
    pub(crate) fn scroll_settings(&mut self, delta: isize) {
        if delta >= 0 {
            self.app.screen.settings_scroll = self
                .app
                .screen
                .settings_scroll
                .saturating_add(delta as usize);
        } else {
            self.app.screen.settings_scroll = self
                .app
                .screen
                .settings_scroll
                .saturating_sub(delta.unsigned_abs());
        }
        self.pending_scope.request(crate::redraw::RedrawScope::Full);
    }

    /// Scroll the executions/workflow/catalog detail pane. Reports whether
    /// the current screen owns a detail pane so callers can fall through.
    pub(crate) fn scroll_detail(&mut self, delta: isize) -> bool {
        if !matches!(
            self.app.screen.navigation.current_kind(),
            ScreenKind::Executions | ScreenKind::Workflow | ScreenKind::Catalog
        ) {
            return false;
        }
        if delta >= 0 {
            self.app.screen.detail_scroll =
                self.app.screen.detail_scroll.saturating_add(delta as usize);
        } else {
            self.app.screen.detail_scroll = self
                .app
                .screen
                .detail_scroll
                .saturating_sub(delta.unsigned_abs());
        }
        self.pending_scope.request(crate::redraw::RedrawScope::Full);
        true
    }

    /// Cycle the executions/workflow subview and fetch its detail lines.
    /// On the catalog screen the same keys cycle the kind tab instead.
    pub(crate) fn cycle_detail_view(&mut self, forward: bool) {
        match self.app.screen.navigation.current_kind() {
            ScreenKind::Executions => {
                let view = self.app.screen.exec_view;
                self.app.screen.exec_view = if forward { view.next() } else { view.prev() };
                self.request_detail_for_current();
                self.pending_scope.request(crate::redraw::RedrawScope::Full);
            }
            ScreenKind::Workflow => {
                let view = self.app.screen.workflow_view;
                self.app.screen.workflow_view = if forward { view.next() } else { view.prev() };
                self.request_detail_for_current();
                self.pending_scope.request(crate::redraw::RedrawScope::Full);
            }
            ScreenKind::Catalog => {
                self.cycle_catalog_tab(forward);
            }
            _ => {}
        }
    }

    /// Cycle the catalog kind tab, wrapping around the five groups.
    pub(crate) fn cycle_catalog_tab(&mut self, forward: bool) {
        use tui_core::screen_data::catalog_tab_from_index;
        let total = tui_core::screen_data::CatalogKind::ALL.len() + 1;
        let current = tui_core::screen_data::catalog_tab_index(self.app.screen.catalog_tab);
        let next = if forward {
            (current + 1) % total
        } else {
            (current + total - 1) % total
        };
        self.app
            .screen
            .switch_catalog_tab(catalog_tab_from_index(next));
        self.pending_scope.request(crate::redraw::RedrawScope::Full);
    }

    /// Number of selectable rows on the current screen.
    pub(crate) fn nav_len(&self) -> usize {
        match self.app.screen.navigation.current_kind() {
            kind if kind.has_data() => self.display_data().row_count().max(1),
            _ => 1,
        }
    }

    /// Scroll the detail pane by delta lines without a kind gate: the
    /// wheel caller has already verified the cursor hovers the detail
    /// rect published by the current screen's draw, so the rect itself
    /// is the authority. Keyboard paging keeps the kind gate in
    /// [`Self::scroll_detail`] because keys have no hovered region.
    pub(crate) fn scroll_detail_by(&mut self, delta: isize) -> bool {
        if delta >= 0 {
            self.app.screen.detail_scroll =
                self.app.screen.detail_scroll.saturating_add(delta as usize);
        } else {
            self.app.screen.detail_scroll = self
                .app
                .screen
                .detail_scroll
                .saturating_sub(delta.unsigned_abs());
        }
        self.pending_scope.request(crate::redraw::RedrawScope::Full);
        true
    }

    pub(crate) fn goto(&mut self, kind: ScreenKind) {
        self.last_detail_area = None;
        self.app.screen.navigation.navigate_to(kind);
        self.app.screen.settings_scroll = 0;
        self.app.screen.detail_scroll = 0;
        self.app.screen.list_filter.clear();
        if kind == ScreenKind::Catalog {
            self.app.screen.reset_catalog();
        }
        self.request_data(kind);
        self.request_detail_for_current();
    }

    pub(crate) fn go_back(&mut self) -> bool {
        if self.app.screen.navigation.go_back() {
            self.last_detail_area = None;
            let kind = self.app.screen.navigation.current_kind();
            self.app.screen.settings_scroll = 0;
            self.app.screen.detail_scroll = 0;
            self.app.screen.list_filter.clear();
            self.request_data(kind);
            self.request_detail_for_current();
            true
        } else {
            false
        }
    }
}
