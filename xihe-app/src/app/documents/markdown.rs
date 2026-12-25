use super::{TextKey, tr};
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd, html};
use pulldown_cmark_escape::escape_html_body_text;
use std::fmt::Write;

pub(super) trait Markdown {
    fn preview(&self) -> String;
    fn highlighted(&self) -> String;
}

impl Markdown for str {
    fn preview(&self) -> String {
        if self.trim().is_empty() {
            return format!(
                r#"<p class="emptydraft">{}</p>"#,
                tr(TextKey::EmptyMarkdown)
            );
        }
        // Document text is untrusted. Keep link labels and image descriptions,
        // but never navigate, load external resources or interpret raw HTML.
        let events = Parser::new_ext(self, Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES)
            .filter_map(|event| match event {
                Event::Start(Tag::Link { .. } | Tag::Image { .. })
                | Event::End(TagEnd::Link | TagEnd::Image) => None,
                Event::Html(raw) | Event::InlineHtml(raw) => Some(Event::Text(raw)),
                other => Some(other),
            });
        let mut output = String::new();
        html::push_html(&mut output, events);
        output
    }

    fn highlighted(&self) -> String {
        let mut html = String::with_capacity(self.len());
        for (index, line) in self.split('\n').enumerate() {
            let _ = write!(html, "<div data-line=\"{}\">", index + 1);
            let title = line.trim_start_matches('#');
            let hashes = line.len() - title.len();
            if (1..=6).contains(&hashes) && title.starts_with(' ') {
                let _ = write!(html, "<em>{}</em><b>", &line[..hashes]);
                let _ = escape_html_body_text(&mut html, title);
                html.push_str("</b>");
            } else if ["- ", "* ", "+ "].iter().any(|s| line.starts_with(s)) {
                let _ = write!(html, "<em>{}</em>", &line[..1]);
                let _ = escape_html_body_text(&mut html, &line[1..]);
            } else if line.is_empty() {
                html.push_str("<br>");
            } else {
                let _ = escape_html_body_text(&mut html, line);
            }
            html.push_str("</div>");
        }
        html
    }
}

#[cfg(test)]
mod tests {
    use super::Markdown;

    #[test]
    fn renders_structure_without_executable_or_remote_content() {
        let text = "## 标题\n- **内容** [链接](javascript:alert(1)) ![说明](https://example.org/pic)\n\n<img src=x>\n<script>alert(1)</script>";
        let html = text.preview();
        assert!(html.contains("<h2>标题</h2>"));
        assert!(html.contains("<strong>内容</strong> 链接 说明"));
        for forbidden in ["<script", "<img", "href=", "https://", "javascript:"] {
            assert!(!html.contains(forbidden));
        }
    }

    #[test]
    fn editor_escapes_all_lines_and_preserves_trailing_line() {
        let html = "## <img>\n- </div>\n你好 & 你\n".highlighted();
        assert_eq!(html.matches("data-line=").count(), 4);
        assert_eq!(html.matches("</div>").count(), 4);
        assert!(html.contains("&lt;img&gt;"));
        assert!(html.contains("你好 &amp; 你"));
        assert!(html.ends_with("<br></div>"));
    }
}
