//! The settings page's display layer (D160 — features.md C11's surface):
//! the pure formatting/mapping surface the windowed settings page rides.
//! It maps the D160 settings store's reads (the known-keys vocabulary the
//! producer layer owns + the recorded values) onto the document the
//! windowed presentation builds — the per-setting rows (the label + the
//! value input pre-filled with the current value + the SAVE button) over
//! the D138 house band vocabulary and the D138 escape.
//!
//! The layer stays pure (the D86/D88/D138 discipline): entries in,
//! strings out — no store handle, no FS/IO, no windowed types. The
//! known-keys vocabulary rides the producer layer (the D141/D144
//! precedent — the app owns the key grammar); the page renders what it
//! is given. The settings page carries no search form and no clear form
//! (the v0 vocabulary is fixed and small — the D138 search shape is the
//! listing's, and the clear surface rides a recorded refinement).
//!
//! Tests: the unit tests at the bottom drive the pure function (the
//! row-shape + escape vectors); the doctest rides the page shape.

/// The per-row set form's `action` token prefix (the D141/D148 internal-
/// intercept shape): the windowed settings page's per-setting edit form
/// carries `"{SET_FORM_ACTION}:{key}"`, and the app's submission
/// intercept matches the prefix to write the setting and re-render the
/// page instead of navigating (the page is internal — no fetch target).
/// The token never reaches the navigation surface (the intercept
/// precedes action resolution).
pub const SET_FORM_ACTION: &str = "rowser-settings:set";

/// The per-row set form's value field name — the app's intercept reads
/// the submitted pair under this name (one source with the generated
/// document — the D148 visible-input shape: hidden inputs do not submit,
/// the D71 v0 limit).
pub const SET_VALUE_FIELD: &str = "value";

/// One settings page row: the display shape the app builds from the
/// known-keys vocabulary + the D160 store reads (the D143 `DownloadEntry`
/// precedent — the app maps, the display layer renders).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingEntry {
    /// The setting's key (the producer layer's vocabulary — rides
    /// escaped in the row's set token; the app's intercept parses it
    /// back off the token).
    pub key: String,
    /// The row's human label (the producer layer's vocabulary — rides
    /// escaped as the row's label text).
    pub label: String,
    /// The recorded value, when the store recorded one (`None` for an
    /// unset setting — the row's value input rides empty — the D148
    /// titleless-row shape).
    pub value: Option<String>,
}

/// Builds the windowed settings page's document from the entries — the
/// v0 engine vocabulary the fixture suite pinned (the D44/D50/D138
/// shape: the house band header + the row panels, no UA margins). The
/// document carries:
///
/// - the header band (the fixed title + subtitle);
/// - one row per entry — the label + the per-row set form (the
///   [`SET_FORM_ACTION`] token + `:` + the escaped key + the value
///   input pre-filled with the recorded value — escaped; the unset
///   shape rides empty — the D148 edit-form sibling) + the SAVE button.
///
/// The settings page carries no search form and no clear form (the v0
/// vocabulary is fixed and small — the D138 search shape is the
/// listing's; the clear surface rides a recorded refinement).
///
/// The key, the label, and the value ride escaped (the D138
/// `&`/`<`/`>`/`"` character references — the tokenizer decodes them
/// back at parse time, so the parsed token/text carry the source
/// characters).
///
/// # Examples
///
/// ```
/// let entries = vec![rowser_ui::settings::SettingEntry {
///     key: "search_engine".to_owned(),
///     label: "Search engine".to_owned(),
///     value: Some("https://search.test/?q=".to_owned()),
/// }];
/// let html = rowser_ui::settings::settings_page_html(&entries);
/// assert!(html.contains("action=\"rowser-settings:set:search_engine\""));
/// assert!(html.contains("value=\"https://search.test/?q=\""));
/// ```
#[must_use]
pub fn settings_page_html(entries: &[SettingEntry]) -> String {
    let mut rows = String::new();
    for entry in entries {
        rows.push_str("  <div class=\"setting\">\n");
        rows.push_str(&format!(
            "    <p class=\"label\">{}</p>\n",
            crate::history::escape_html(&entry.label)
        ));
        rows.push_str(&format!(
            "    <form class=\"set\" method=\"get\" action=\"{SET_FORM_ACTION}:{}\">\n",
            crate::history::escape_html(&entry.key)
        ));
        rows.push_str(&format!(
            "      <input type=\"text\" name=\"{SET_VALUE_FIELD}\" value=\"{}\">\n",
            crate::history::escape_html(entry.value.as_deref().unwrap_or(""))
        ));
        rows.push_str("      <button type=\"submit\">SAVE</button>\n");
        rows.push_str("    </form>\n");
        rows.push_str("  </div>\n");
    }
    format!(
        r#"<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8">
<title>rowser settings</title>
<style>
  body {{ margin: 0 }}
  .site-header {{ background: #1a237e; color: #ffffff; padding: 16px 20px }}
  .site-header h1 {{ font-size: 28px; margin: 0 }}
  .site-header p {{ font-size: 14px; margin: 4px 0 0 }}
  .content {{ padding: 20px }}
  .setting {{ background: #e8eaf6; border: 1px solid #9fa8da; padding: 12px 16px; margin-bottom: 16px }}
  .setting p.label {{ font-size: 14px; margin: 0 0 8px }}
  .set {{ margin: 0 }}
</style>
</head>
<body>
<header class="site-header">
  <h1>SETTINGS</h1>
  <p>BROWSER PREFERENCES</p>
</header>
<main class="content">
{rows}</main>
</body>
</html>
"#
    )
}

#[cfg(test)]
mod tests {
    use super::{SET_FORM_ACTION, SET_VALUE_FIELD, SettingEntry, settings_page_html};

    fn entry(key: &str, label: &str, value: Option<&str>) -> SettingEntry {
        SettingEntry {
            key: key.to_owned(),
            label: label.to_owned(),
            value: value.map(str::to_owned),
        }
    }

    #[test]
    fn should_render_the_setting_rows_with_their_values() {
        let entries = vec![
            entry(
                "search_engine",
                "Search engine",
                Some("https://search.test/?q="),
            ),
            entry("theme", "Theme", None),
        ];
        let html = settings_page_html(&entries);
        assert!(html.contains("<h1>SETTINGS</h1>"), "the header rides");
        assert!(
            html.contains("Search engine") && html.contains("Theme"),
            "the row labels ride: {html}"
        );
        assert!(
            html.contains(&format!("action=\"{SET_FORM_ACTION}:search_engine\"")),
            "the per-row set token carries the key: {html}"
        );
        assert!(
            html.contains(&format!("name=\"{SET_VALUE_FIELD}\"")),
            "the value input rides the field name: {html}"
        );
        assert!(
            html.contains("value=\"https://search.test/?q=\""),
            "the recorded value pre-fills the input: {html}"
        );
        assert!(html.contains(">SAVE</button>"), "the SAVE button rides");
    }

    #[test]
    fn should_render_unset_settings_with_empty_value_inputs() {
        // The unset shape (the D148 titleless-row sibling): the value
        // input rides empty for a setting the store never recorded.
        let entries = vec![entry("theme", "Theme", None)];
        let html = settings_page_html(&entries);
        assert!(
            html.contains(&format!("name=\"{SET_VALUE_FIELD}\" value=\"\"")),
            "the unset setting's input rides empty: {html}"
        );
    }

    #[test]
    fn should_escape_the_key_label_and_value() {
        // The D138 escape rides the key (the token), the label, and the
        // value (the input) — the `&`/`<`/`>`/`"` character references
        // (the tokenizer decodes them back at parse time).
        let entries = vec![entry("a&b", "L<abel>", Some("v\"alue"))];
        let html = settings_page_html(&entries);
        assert!(
            html.contains(&format!("action=\"{SET_FORM_ACTION}:a&amp;b\"")),
            "the escaped key rides the token: {html}"
        );
        assert!(html.contains("L&lt;abel&gt;"), "the escaped label rides");
        assert!(
            html.contains("value=\"v&quot;alue\""),
            "the escaped value rides: {html}"
        );
    }
}
