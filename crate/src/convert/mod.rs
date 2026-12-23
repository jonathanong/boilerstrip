//! HTML-to-Markdown conversion with configurable content extraction.
//!
//! [`convert`] processes raw HTML through a two-phase pipeline:
//!
//! 1. **Strip phase** (streaming, via `lol_html`): remove `<script>`/`<style>`
//!    and boilerplate CSS selectors in one pass.  Then text-based snippet
//!    removal (regex, O(n)).
//! 2. **DOM phase** (single scraper parse): extract metadata, filter links
//!    in-place, locate the content root, emit Markdown via a custom tree walker.
//!
//! ## Quick start
//!
//! ```rust
//! use boilerstrip::{convert, ConvertOptions};
//!
//! let html = "<html><head><title>My Page</title></head><body><h1>Hello</h1></body></html>";
//! let result = convert(html, &ConvertOptions::default());
//! assert_eq!(result.title, Some("My Page".to_string()));
//! assert!(result.content.contains("Hello"));
//! ```

mod escape;
pub mod filter;
pub mod markdown;
pub mod parser;
pub mod selector;
pub mod strip;
pub mod types;

pub use types::{ConvertOptions, ConvertResult};

use crate::learn::apply::apply_html_snippet_removals;

fn apply_stripping_phase(html: &str, options: &ConvertOptions) -> String {
    // Phase 1a — lol_html streaming pass: remove script/style + CSS selectors.
    let stripped_bytes = strip::strip_elements_with_iter(
        html,
        options
            .removals
            .iter()
            .flat_map(|r| r.css_selectors_to_remove.iter())
            .chain(options.css_selectors_to_remove.iter()),
    );
    // lol_html only removes whole elements and their content, never splits a
    // multi-byte sequence, so the output is still valid UTF-8 when the input is.
    let mut working_html = String::from_utf8(stripped_bytes)
        .expect("BUG: lol_html produced invalid UTF-8 from valid UTF-8 input");

    // Phase 1b — text-based snippet removal (regex, O(n)).
    if let Some(removals) = &options.removals {
        if !removals.html_to_remove.is_empty() {
            working_html = apply_html_snippet_removals(&working_html, &removals.html_to_remove);
        }
    }

    working_html
}

fn determine_content_root<'a>(
    document: &'a scraper::Html,
    options: &ConvertOptions,
) -> Option<scraper::ElementRef<'a>> {
    if options.use_text_density_filter {
        filter::apply_text_density_filter(document)
    } else {
        let content_selectors_opt =
            (!options.content_selectors.is_empty()).then_some(options.content_selectors.as_slice());
        selector::select_content_root(document, content_selectors_opt)
    }
}

struct ExtractedMetadata {
    title: Option<String>,
    meta: serde_json::Map<String, serde_json::Value>,
    link: serde_json::Map<String, serde_json::Value>,
    canonical_url: Option<String>,
    lang: Option<String>,
}

fn extract_metadata(document: &scraper::Html, options: &ConvertOptions) -> ExtractedMetadata {
    let title = parser::extract_title(document);
    let meta = parser::extract_meta_tags(document);
    let link_rel_filter = if options.link_rel_tokens_to_remove.is_empty() {
        None
    } else {
        Some(options.link_rel_tokens_to_remove.as_slice())
    };
    let link = parser::extract_link_tags(document, link_rel_filter);
    let canonical_url = parser::extract_canonical_url(document);
    let lang = parser::extract_lang(document);

    ExtractedMetadata {
        title,
        meta,
        link,
        canonical_url,
        lang,
    }
}

/// Convert raw HTML into Markdown with extracted metadata.
pub fn convert(html: &str, options: &ConvertOptions) -> ConvertResult {
    let working_html = apply_stripping_phase(html, options);

    // Phase 2 — single scraper DOM parse.
    let mut document = scraper::Html::parse_document(&working_html);

    // Extract metadata from this already-stripped DOM (title/meta/link still present).
    let extracted_metadata = extract_metadata(&document, options);

    // Filter links in-place (no re-parse).
    filter::filter_links_inplace(
        &mut document,
        &options.link_text_content_to_remove,
        &options.link_hrefs_to_remove,
    );

    let content_root = determine_content_root(&document, options);

    // Emit Markdown via custom tree walker (no additional parse).
    let content = content_root
        .map(if options.escape_text {
            markdown::element_to_escaped_markdown
        } else {
            markdown::element_to_markdown
        })
        .unwrap_or_default();

    ConvertResult {
        title: extracted_metadata.title,
        meta: extracted_metadata.meta,
        link: extracted_metadata.link,
        content,
        canonical_url: extracted_metadata.canonical_url,
        lang: extracted_metadata.lang,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn convert_returns_title_and_content() {
        let html = "<html><head><title>My Page</title></head><body><h1>Hello</h1></body></html>";
        let result = convert(html, &ConvertOptions::default());
        assert_eq!(result.title, Some("My Page".to_string()));
        assert!(result.content.contains("Hello"));
    }

    #[test]
    fn convert_escapes_text_only_when_asked() {
        for (escape_text, expected) in [(false, "5 * 3 * 2"), (true, r"5 \* 3 \* 2")] {
            let options = ConvertOptions {
                escape_text,
                ..Default::default()
            };
            assert_eq!(
                convert("<p>5 * 3 * 2</p>", &options).content.trim(),
                expected
            );
        }
    }

    #[test]
    fn a_heading_keeps_its_trailing_hashes() {
        let options = ConvertOptions {
            escape_text: true,
            ..Default::default()
        };
        for (text, expected) in [
            ("#", r"## \#"),
            ("##", r"## #\#"),
            ("C #", r"## C \#"),
            ("C#", "## C#"),
        ] {
            let html = format!("<h2>{text}</h2>");
            assert_eq!(convert(&html, &options).content.trim(), expected, "{text}");
        }
    }

    #[test]
    fn code_blocks_keep_their_whitespace() {
        let pre = "<pre>a  \n\n\nb</pre>";
        for (html, expected) in [
            (pre.to_string(), "```\na  \n\n\nb\n```"),
            (
                format!("<ul><li>{pre}</li></ul>"),
                "* ```\n  a  \n  \n  \n  b\n  ```",
            ),
            (
                format!("<blockquote>{pre}</blockquote>"),
                "> ```\n> a  \n> \n> \n> b\n> ```",
            ),
        ] {
            assert_eq!(
                convert(&html, &ConvertOptions::default()).content,
                expected,
                "{html}"
            );
        }
    }

    #[test]
    fn a_noncharacter_cannot_hide_markdown() {
        let options = ConvertOptions {
            escape_text: true,
            ..ConvertOptions::default()
        };
        let result = convert("<p>1\u{FDD0}. x</p><pre>a\u{FDD0}b\u{FDD0}</pre>", &options);
        assert_eq!(result.content, "1\\. x\n\n```\na\u{FDD0}b\u{FDD0}\n```");
    }

    #[test]
    fn a_language_cannot_break_its_fence() {
        let html = "<pre><code class=\"language-a`b\"># code</code></pre>";
        let result = convert(html, &ConvertOptions::default());
        assert_eq!(result.content, "```\n# code\n```");
    }

    #[test]
    fn alt_text_keeps_its_brackets_and_backslashes() {
        let result = convert(r#"<img src="/x" alt="\[">"#, &ConvertOptions::default());
        assert_eq!(result.content, r"![\\\[](/x)");
    }

    #[test]
    fn one_wide_row_does_not_pad_a_long_table() {
        let html = format!(
            "<table>{}<tr>{}</tr></table>",
            "<tr><td>a</td></tr>".repeat(2000),
            "<td>b</td>".repeat(2000)
        );
        let result = convert(&html, &ConvertOptions::default());
        assert!(result.content.len() < html.len());
        assert!(result.content.starts_with("a\n\na"));
        assert!(result.content.ends_with("b\n\nb"));
    }

    #[test]
    fn convert_strips_scripts() {
        let html = "<html><body><script>evil();</script><p>Content</p></body></html>";
        let result = convert(html, &ConvertOptions::default());
        assert!(!result.content.contains("evil"));
    }

    #[test]
    fn convert_applies_learned_removals() {
        use crate::learn::types::Removals;
        let html = "<html><body><nav class=\"site-nav\">Menu</nav><main><p>Content</p></main></body></html>";
        let options = ConvertOptions {
            removals: Some(Removals {
                css_selectors_to_remove: vec![".site-nav".to_string()],
                html_to_remove: vec![],
            }),
            ..Default::default()
        };
        let result = convert(html, &options);
        assert!(!result.content.contains("Menu"));
        assert!(result.content.contains("Content"));
    }

    #[test]
    fn convert_uses_text_density_filter() {
        let html = "<html><body><nav><a href=\"/x\">Link</a></nav><article>Long prose article text that should win.</article></body></html>";
        let options = ConvertOptions {
            use_text_density_filter: true,
            ..Default::default()
        };
        let result = convert(html, &options);
        assert!(result.content.contains("prose"));
    }

    #[test]
    fn convert_extracts_canonical_url_and_lang() {
        let html = r#"<html lang="en"><head><link rel="canonical" href="https://example.com"></head><body><p>hi</p></body></html>"#;
        let result = convert(html, &ConvertOptions::default());
        assert_eq!(
            result.canonical_url,
            Some("https://example.com".to_string())
        );
        assert_eq!(result.lang, Some("en".to_string()));
    }

    #[test]
    fn convert_strips_via_css_selectors_option() {
        let html = "<html><body><nav class=\"nav\">Menu</nav><p>Content</p></body></html>";
        let options = ConvertOptions {
            css_selectors_to_remove: vec![".nav".to_string()],
            ..Default::default()
        };
        let result = convert(html, &options);
        assert!(!result.content.contains("Menu") && result.content.contains("Content"));
    }

    #[test]
    fn convert_strips_html_snippet_from_removals() {
        use crate::learn::types::Removals;
        let html =
            "<html><body><div><p>Footer text</p></div><main><p>Content</p></main></body></html>";
        let options = ConvertOptions {
            removals: Some(Removals {
                css_selectors_to_remove: vec![],
                html_to_remove: vec!["<p>Footer text</p>".to_string()],
            }),
            ..Default::default()
        };
        let result = convert(html, &options);
        assert!(!result.content.contains("Footer text") && result.content.contains("Content"));
    }

    #[test]
    fn convert_removes_links_by_href_prefix() {
        let html = "<html><body><main><a href=\"javascript:void(0)\">JS</a><a href=\"/safe\">Safe</a></main></body></html>";
        let options = ConvertOptions {
            link_hrefs_to_remove: vec!["javascript:".to_string()],
            ..Default::default()
        };
        let result = convert(html, &options);
        assert!(!result.content.contains("JS") && result.content.contains("Safe"));
    }

    #[test]
    fn convert_removes_links_by_text_content() {
        let html = "<html><body><main><a href=\"/close\">Close</a><a href=\"/keep\">Keep</a></main></body></html>";
        let options = ConvertOptions {
            link_text_content_to_remove: vec!["close".to_string()],
            ..Default::default()
        };
        let result = convert(html, &options);
        assert!(!result.content.contains("Close") && result.content.contains("Keep"));
    }

    #[test]
    fn convert_filters_link_rel_tokens() {
        let html = r#"<html><head><link rel="me" href="https://example.com/author"><link rel="canonical" href="https://example.com/page"></head><body><p>hi</p></body></html>"#;
        let options = ConvertOptions {
            link_rel_tokens_to_remove: vec!["me".to_string()],
            ..Default::default()
        };
        let result = convert(html, &options);
        assert!(
            result.link.get("me").is_none(),
            "me link should be filtered out"
        );
        assert!(
            result.link.get("canonical").is_some(),
            "canonical link should remain"
        );
    }

    #[test]
    fn convert_uses_content_selectors() {
        let html = "<html><body><nav>Nav</nav><article><h1>Article</h1></article></body></html>";
        let options = ConvertOptions {
            content_selectors: vec!["article".to_string()],
            ..Default::default()
        };
        let result = convert(html, &options);
        assert!(
            result.content.contains("Article"),
            "article content should be selected"
        );
        assert!(!result.content.contains("Nav"), "nav should be excluded");
    }

    #[test]
    fn convert_text_density_filter_respects_removals() {
        use crate::learn::types::Removals;
        let footer_text = "Terms of service. ".repeat(20);
        let html = format!(
            "<html><body><footer class=\"site-footer\">{footer_text}</footer><article>Real content here</article></body></html>",
        );
        let options = ConvertOptions {
            removals: Some(Removals {
                css_selectors_to_remove: vec![".site-footer".to_string()],
                html_to_remove: vec![],
            }),
            use_text_density_filter: true,
            ..Default::default()
        };
        let result = convert(&html, &options);
        assert!(!result.content.contains("Terms of service"));
        assert!(result.content.contains("Real content"));
    }
}
