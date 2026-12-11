//! How a markdown note is stored in Apple Notes.
//!
//! Notes keeps HTML and reports a plain-text view of it. The first line of
//! that text is the note's name. Sensei writes the title, a blank line, and
//! then one paragraph per markdown line, so the markdown can be read back
//! without turning it into rich text.

use anyhow::{Result, ensure};

const MAX_TITLE: usize = 200;
const MAX_BODY: usize = 1_000_000;

/// Refuse a title or body Notes could not store as the markdown we read back.
pub fn validate(title: &str, markdown: &str) -> Result<()> {
    let title = title.trim();
    ensure!(!title.is_empty(), "A note needs a title");
    ensure!(
        title.chars().count() <= MAX_TITLE,
        "A title can be at most {MAX_TITLE} characters"
    );
    ensure!(
        !title.chars().any(char::is_control),
        "A title cannot contain a line break or other control character"
    );
    ensure!(
        markdown.len() <= MAX_BODY,
        "A note cannot be larger than 1 MB"
    );
    ensure!(
        !markdown
            .chars()
            .any(|ch| ch.is_control() && ch != '\n' && ch != '\t'),
        "A note must be plain text"
    );
    Ok(())
}

/// The HTML body to give Notes: the title, a blank line, then the markdown.
pub fn document(title: &str, markdown: &str) -> String {
    let mut html = String::from("<html><body>");
    push_line(&mut html, title.trim());
    push_line(&mut html, "");
    if !markdown.is_empty() {
        for line in markdown.split('\n') {
            push_line(&mut html, line);
        }
    }
    html.push_str("</body></html>");
    html
}

fn push_line(html: &mut String, line: &str) {
    html.push_str("<div>");
    if line.is_empty() {
        html.push_str("<br>");
    } else {
        for ch in line.chars() {
            match ch {
                '&' => html.push_str("&amp;"),
                '<' => html.push_str("&lt;"),
                '>' => html.push_str("&gt;"),
                ch => html.push(ch),
            }
        }
    }
    html.push_str("</div>");
}

/// The markdown Notes will report for a note whose name is `title`.
///
/// Notes puts the name on the first line. A following blank line is the gap
/// before the body. When the text does not start with that name, it is
/// returned unchanged so an edit made in Notes is not cut apart.
pub fn markdown(title: &str, plaintext: &str) -> String {
    let text = plaintext.replace("\r\n", "\n").replace('\r', "\n");
    let Some(rest) = text.strip_prefix(title) else {
        return text;
    };
    let Some(rest) = rest.strip_prefix('\n') else {
        return if rest.is_empty() { String::new() } else { text };
    };
    rest.strip_prefix('\n').unwrap_or(rest).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_markdown_through_the_plaintext_notes_reports() {
        let markdown = "# Heading\n\nA <tag> & more\n\tindented\n";
        let html = document("Week & review", markdown);
        assert!(html.starts_with("<html><body><div>Week &amp; review</div><div><br></div>"));
        assert!(html.contains("<div># Heading</div>"));
        assert!(html.contains("<div>A &lt;tag&gt; &amp; more</div>"));
        assert!(html.ends_with("<div><br></div></body></html>"));
        let plaintext = "Week & review\n\n# Heading\n\nA <tag> & more\n\tindented\n";
        assert_eq!(self::markdown("Week & review", plaintext), markdown);
    }

    #[test]
    fn keeps_text_that_does_not_start_with_the_title() {
        assert_eq!(markdown("Title", "Edited in Notes"), "Edited in Notes");
        assert_eq!(markdown("Title", "Title"), "");
        assert_eq!(markdown("Hi", "Higher\n\nnope"), "Higher\n\nnope");
    }

    #[test]
    fn rejects_empty_titles_and_control_characters() {
        assert!(validate("  ", "body").is_err());
        assert!(validate("a line\nbreak", "body").is_err());
        assert!(validate("ok", "bell\u{7}").is_err());
        assert!(validate("  ok  ", "line\n\n\tmore").is_ok());
    }
}
