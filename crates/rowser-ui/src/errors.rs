//! The error page's display layer (leg 143 — features.md C13:
//! the network errors, the invalid URL, the actionable messages).
//!
//! [`error_page_html`] builds the windowed error page's document — the
//! failed URL, the failure reason, and the RETRY anchor — in the D138
//! house band shape with the D138 escaping. The windowed presentation
//! (the three navigation-failure arms) rides it; the page binds no URL
//! (the D50 default-page shape) and records no visit.
//!
//! [`crashed_tab_page_html`] (leg 157, D165 — the crash-isolation item's
//! v0 shape) builds the crashed-tab page — the C13 "crashed tab with
//! reload" vocabulary: the generic recovery reason + the RELOAD anchor.
//! The panic detail never rides the page (the D151 two-report posture —
//! the host-side log carries it; the N15 "no PII" shape).

use crate::history::escape_html;

/// Builds the error page document for a failed navigation (leg 143,
/// features.md C13): the house band shape (the D138 listing convention)
/// with the failed URL + the reason as escaped data slots and the RETRY
/// anchor whose href is the absolute failed URL — the D68 absolute-only
/// branch resolves it without a base URL.
///
/// Both data slots ride the D138 escape (`&`, `<`, `>`, `"` — the
/// character-reference shape the tokenizer decodes back); the single
/// quote stays verbatim (no single-quoted attribute rides the document).
///
/// # Examples
///
/// ```
/// let html =
///     rowser_ui::errors::error_page_html("http://nav.test/b.html", "the net stack failed");
/// assert!(html.contains(r#"<a href="http://nav.test/b.html">RETRY</a>"#));
/// ```
pub fn error_page_html(failed_url: &str, reason: &str) -> String {
    format!(
        r#"<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8">
<title>rowser error</title>
<style>
  body {{ margin: 0 }}
  .site-header {{ background: #b71c1c; color: #ffffff; padding: 16px 20px }}
  .site-header h1 {{ font-size: 28px; margin: 0 }}
  .site-header p {{ font-size: 14px; margin: 4px 0 0 }}
  .content {{ padding: 20px }}
  .panel {{ background: #ffebee; border: 1px solid #ef9a9a; padding: 12px 16px; margin-bottom: 16px }}
  .panel h2 {{ font-size: 20px; margin: 0 0 8px }}
  .panel p {{ font-size: 14px; margin: 4px 0 0 }}
  .retry a {{ font-size: 16px; color: #b71c1c }}
</style>
</head>
<body>
<header class="site-header">
  <h1>ERROR</h1>
  <p>PAGE COULD NOT LOAD</p>
</header>
<main class="content">
  <section class="panel">
    <h2>THE FAILED URL</h2>
    <p class="url">{url}</p>
    <h2>WHY</h2>
    <p class="reason">{reason}</p>
  </section>
  <div class="retry">
    <a href="{url}">RETRY</a>
  </div>
</main>
</body>
</html>
"#,
        url = escape_html(failed_url),
        reason = escape_html(reason),
    )
}

/// Builds the crashed-tab page document (leg 157, D165 — features.md
/// C13's "crashed tab with reload" + the N15 crash-detection/reload-UI
/// shape): the house band shape with the crashed URL + the generic
/// recovery reason + the RELOAD anchor whose href is the absolute
/// crashed URL — the D68 absolute-only branch resolves it without a
/// base URL (the D151 RETRY shape's sibling — the recovery re-navigates).
///
/// The reason stays generic: the panic detail rides the host-side log
/// only (the D151 two-report posture — the N15 "crash reports opt-in,
/// no PII" shape keeps the detail off the page).
///
/// The URL slot rides the D138 escape (the `error_page_html` shape).
///
/// # Examples
///
/// ```
/// let html = rowser_ui::errors::crashed_tab_page_html("http://nav.test/b.html");
/// assert!(html.contains(r#"<a href="http://nav.test/b.html">RELOAD</a>"#));
/// ```
pub fn crashed_tab_page_html(crashed_url: &str) -> String {
    format!(
        r#"<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8">
<title>rowser error</title>
<style>
  body {{ margin: 0 }}
  .site-header {{ background: #b71c1c; color: #ffffff; padding: 16px 20px }}
  .site-header h1 {{ font-size: 28px; margin: 0 }}
  .site-header p {{ font-size: 14px; margin: 4px 0 0 }}
  .content {{ padding: 20px }}
  .panel {{ background: #ffebee; border: 1px solid #ef9a9a; padding: 12px 16px; margin-bottom: 16px }}
  .panel h2 {{ font-size: 20px; margin: 0 0 8px }}
  .panel p {{ font-size: 14px; margin: 4px 0 0 }}
  .retry a {{ font-size: 16px; color: #b71c1c }}
</style>
</head>
<body>
<header class="site-header">
  <h1>TAB CRASHED</h1>
  <p>THE TAB'S PAGE WORK FAILED</p>
</header>
<main class="content">
  <section class="panel">
    <h2>THE CRASHED URL</h2>
    <p class="url">{url}</p>
    <h2>WHY</h2>
    <p class="reason">THE BROWSER SURVIVED THE CRASH — RELOAD TO RECOVER THE PAGE</p>
  </section>
  <div class="retry">
    <a href="{url}">RELOAD</a>
  </div>
</main>
</body>
</html>
"#,
        url = escape_html(crashed_url),
    )
}

#[cfg(test)]
mod tests {
    use super::{crashed_tab_page_html, error_page_html};

    #[test]
    fn should_render_the_crashed_tab_page_with_the_reload_anchor() {
        // The C13 "crashed tab with reload" shape (the D165 posture): the
        // crashed band + the crashed URL + the RELOAD anchor riding the
        // absolute URL (the D151 RETRY shape's sibling — the D68
        // absolute-only branch resolves it without a base).
        let html = crashed_tab_page_html("http://nav.test/b.html");
        assert!(
            html.contains("TAB CRASHED"),
            "the crashed band rides: {html}"
        );
        assert!(
            html.contains("http://nav.test/b.html"),
            "the crashed URL rides: {html}"
        );
        assert!(
            html.contains(r#"<a href="http://nav.test/b.html">RELOAD</a>"#),
            "the exact reload markup rides: {html}"
        );
    }

    #[test]
    fn should_escape_the_crashed_url_slot() {
        // The D138 escape shape rides the URL slot (the error-page
        // sibling — the character references decode back in the
        // tokenizer; the raw shapes never ride the document).
        let html = crashed_tab_page_html("http://nav.test/a?x=<script>\"&");
        assert!(
            html.contains("http://nav.test/a?x=&lt;script&gt;&quot;&amp;"),
            "the escaped url rides the document: {html}"
        );
        assert!(
            html.contains(r#"href="http://nav.test/a?x=&lt;script&gt;&quot;&amp;""#),
            "the escaped url rides the reload href: {html}"
        );
        assert!(
            !html.contains("<script>"),
            "the raw script shape never rides: {html}"
        );
    }

    #[test]
    fn should_escape_the_failed_url_and_the_reason() {
        // The D138 escape shape rides both data slots (the url paragraph
        // + the retry href + the reason paragraph): the character
        // references decode back in the tokenizer, and the raw shapes
        // never ride the document.
        let html = error_page_html("http://nav.test/a?x=<script>\"&", "bad & <\" > value");
        assert!(
            html.contains("http://nav.test/a?x=&lt;script&gt;&quot;&amp;"),
            "the escaped url rides the document: {html}"
        );
        assert!(
            html.contains(r#"href="http://nav.test/a?x=&lt;script&gt;&quot;&amp;""#),
            "the escaped url rides the retry href: {html}"
        );
        assert!(
            html.contains("bad &amp; &lt;&quot; &gt; value"),
            "the escaped reason rides the document: {html}"
        );
        assert!(
            !html.contains("<script>"),
            "the raw script shape never rides: {html}"
        );
    }

    #[test]
    fn should_render_the_retry_anchor_with_the_absolute_failed_url() {
        // The retry affordance (the D151 shape): the anchor's href is
        // the absolute failed URL — the D68 absolute-only branch
        // resolves it without a base URL.
        let html = error_page_html("http://nav.test/b.html", "the net stack failed");
        assert!(
            html.contains(r#"<a href="http://nav.test/b.html">RETRY</a>"#),
            "the exact retry markup rides: {html}"
        );
    }

    #[test]
    fn should_render_the_error_bands_and_the_data_slots() {
        // The house band shape (the D138 listing convention): the
        // header band + the failed url + the reason all ride.
        let html = error_page_html("http://nav.test/b.html", "the net stack failed");
        assert!(html.contains("ERROR"), "the header band rides: {html}");
        assert!(
            html.contains("PAGE COULD NOT LOAD"),
            "the header subline rides: {html}"
        );
        assert!(
            html.contains("http://nav.test/b.html"),
            "the failed url rides: {html}"
        );
        assert!(
            html.contains("the net stack failed"),
            "the reason rides: {html}"
        );
    }
}
