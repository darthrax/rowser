//! The tab model v0 (leg 154, docs/decisions.md D162 — features.md C1's
//! core: new, close, switch + the active/inactive state).
//!
//! A tab owns the **document-state bundle**: the presented page, its
//! script realm, the document's URL/CSP/storage/cookie bindings, the
//! internal-listing markers + the presented query, the scroll offset,
//! and the per-tab session stack (the back/forward history the nav
//! controls ride — features.md C3's per-tab shape). The window holds
//! `tabs: Vec<Tab>` + the active index; switching **freezes** the active
//! tab's live state into its bundle (the `mem::take` move — the realm
//! survives the switch, the page-load scripts never re-run) and
//! **thaws** the target tab's bundle back into the window. The
//! freeze/thaw posture is the D157 re-present shape's sibling: no
//! document restoration is lost (the bundle rides), and the realm
//! restarts per navigation (the D94 posture) but not per tab switch.
//!
//! The session stack never leaves the tab (the pushes/moves ride
//! `tabs[active]` directly); every other bundle field rides the window
//! while its tab is active and the tab while it is not. The label
//! ladder: the parse-time title → the URL → the internal listing name
//! → "New Tab" (the default posture).

use std::time::Instant;

use rowser_net::{CspPolicy, Url};
use rowser_script::JsEngine;

use crate::content::Page;

/// One window tab's state bundle (leg 154, D162).
///
/// The freeze/thaw shape: while the tab is active, its bundle fields
/// ride the window (the bundle stays empty); while it is not, the
/// bundle carries the frozen state. The session stack/index are the
/// exception — they ride the tab at every moment (the nav controls'
/// action site).
pub(crate) struct Tab {
    /// The frozen presented page (`None` mirrors the placeholder
    /// posture — the D24 shape; production tabs carry a built page).
    pub(crate) page: Option<Page>,
    /// The frozen script realm (the realm survives the tab switch —
    /// the page-load scripts never re-run).
    pub(crate) script: Option<JsEngine>,
    /// The frozen realm's wall-clock origin (the realm's virtual clock
    /// continues across the switch; `None` without a realm).
    pub(crate) script_epoch: Option<Instant>,
    /// The frozen realm baseline signature (the D83 posture).
    pub(crate) realm_signature: Option<String>,
    /// The frozen document base URL (`None` for the default/internal
    /// postures).
    pub(crate) base_url: Option<Url>,
    /// The frozen document's enforced CSP policy (D82 — the policy
    /// never outlives the document; the freeze preserves it).
    pub(crate) csp: Option<CspPolicy>,
    /// The frozen document's report-only policy (D82).
    pub(crate) csp_report_only: Option<CspPolicy>,
    /// The frozen realm's storage binding origin (D79).
    pub(crate) storage_origin: Option<String>,
    /// The frozen realm's cookie binding host (D84).
    pub(crate) cookie_host: Option<String>,
    /// The frozen scroll offset (document y at the viewport top —
    /// restored clamped at the thaw against the current canvas).
    pub(crate) scroll_offset: f32,
    /// Whether the frozen page is the internal history listing (D138).
    pub(crate) history_page: bool,
    /// Whether the frozen page is the internal bookmark listing (D140).
    pub(crate) bookmarks_page: bool,
    /// Whether the frozen page is the internal download shelf (D144).
    pub(crate) downloads_page: bool,
    /// Whether the frozen page is the internal settings page (D160).
    pub(crate) settings_page: bool,
    /// The frozen listing's presented query (D145).
    pub(crate) presented_query: Option<String>,
    /// The frozen label source: the parse-time document title (the
    /// D137 visit-title shape — a script-mutated title never rides).
    pub(crate) title: Option<String>,
    /// The tab's session navigation stack (features.md C3's per-tab
    /// shape — the D157 stack rides the tab, never the window).
    pub(crate) session_stack: Vec<Url>,
    /// The session stack's current index (the D157 cursor).
    pub(crate) session_index: usize,
}

impl Tab {
    /// The empty tab posture: no frozen document state, an empty
    /// session stack (the nav buttons stay disabled), the zero scroll.
    #[must_use]
    pub(crate) fn empty() -> Self {
        Self {
            page: None,
            script: None,
            script_epoch: None,
            realm_signature: None,
            base_url: None,
            csp: None,
            csp_report_only: None,
            storage_origin: None,
            cookie_host: None,
            scroll_offset: 0.0,
            history_page: false,
            bookmarks_page: false,
            downloads_page: false,
            settings_page: false,
            presented_query: None,
            title: None,
            session_stack: Vec::new(),
            session_index: 0,
        }
    }

    /// The tab's label (the frozen-state ladder): the title → the URL
    /// → the internal listing name → "New Tab". The window's active
    /// tab rides the **live** ladder (the bundle stays empty while the
    /// tab presents — the stale bundle never labels it).
    #[must_use]
    pub(crate) fn label(&self) -> String {
        if let Some(title) = self.title.as_ref() {
            return title.clone();
        }
        if let Some(url) = self.base_url.as_ref() {
            return url.to_string();
        }
        if self.history_page {
            return "History".to_owned();
        }
        if self.bookmarks_page {
            return "Bookmarks".to_owned();
        }
        if self.downloads_page {
            return "Downloads".to_owned();
        }
        if self.settings_page {
            return "Settings".to_owned();
        }
        "New Tab".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_carry_the_empty_tab_posture() {
        let tab = Tab::empty();
        assert!(tab.page.is_none(), "the empty tab carries no page");
        assert!(tab.script.is_none(), "the empty tab carries no realm");
        assert!(tab.script_epoch.is_none(), "the empty tab carries no epoch");
        assert!(tab.base_url.is_none(), "the empty tab carries no URL");
        assert_eq!(tab.scroll_offset, 0.0, "the empty tab rides zero scroll");
        assert!(
            !tab.history_page && !tab.bookmarks_page && !tab.downloads_page && !tab.settings_page,
            "the empty tab carries no listing marker"
        );
        assert!(
            tab.session_stack.is_empty(),
            "the empty tab carries no session"
        );
        assert_eq!(tab.session_index, 0, "the empty tab's cursor rides zero");
    }

    #[test]
    fn should_label_the_tab_by_the_title_first() {
        let mut tab = Tab::empty();
        tab.title = Some("Example Domain".to_owned());
        tab.base_url = Some(Url::parse("http://a.test/").expect("a valid URL"));
        assert_eq!(tab.label(), "Example Domain", "the title rides first");
    }

    #[test]
    fn should_label_the_tab_by_the_url_when_titleless() {
        let mut tab = Tab::empty();
        tab.base_url = Some(Url::parse("http://a.test/x").expect("a valid URL"));
        assert_eq!(
            tab.label(),
            "http://a.test/x",
            "the URL rides without a title"
        );
    }

    #[test]
    fn should_label_an_internal_tab_by_its_listing_name() {
        let mut history = Tab::empty();
        history.history_page = true;
        assert_eq!(history.label(), "History", "the history listing's name");
        let mut bookmarks = Tab::empty();
        bookmarks.bookmarks_page = true;
        assert_eq!(
            bookmarks.label(),
            "Bookmarks",
            "the bookmark listing's name"
        );
        let mut downloads = Tab::empty();
        downloads.downloads_page = true;
        assert_eq!(downloads.label(), "Downloads", "the download shelf's name");
        let mut settings = Tab::empty();
        settings.settings_page = true;
        assert_eq!(settings.label(), "Settings", "the settings page's name");
    }

    #[test]
    fn should_label_the_default_tab_as_new_tab() {
        let tab = Tab::empty();
        assert_eq!(tab.label(), "New Tab", "the default posture's label");
    }
}
