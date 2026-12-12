//! Sample notes used only to render help-site screenshots.

use super::{Book, Done, NotesTab, Summary, notion};
use anyhow::bail;
use chrono::{TimeZone, Utc};
use std::sync::Arc;

const MARKDOWN: &str = "\
# Week review

## Shipped
- Added a search shortcut to the notes list.
- Updated the onboarding guide with examples.

## Next week
- Try the new flow with a fresh workspace.
- Share feedback at the Friday check-in.";

pub(in crate::tui) fn scenes() -> [(&'static str, NotesTab); 3] {
    let mut reader = library();
    let note = reader.current().cloned().expect("fixture note selected");
    reader.finish(Ok(Done::Read {
        note: note.clone(),
        markdown: MARKDOWN.into(),
        edit: false,
    }));

    let mut editor = library();
    editor.finish(Ok(Done::Read {
        note,
        markdown: MARKDOWN.into(),
        edit: true,
    }));
    [("list", library()), ("read", reader), ("edit", editor)]
}

fn library() -> NotesTab {
    let mut tab = NotesTab::new(None);
    tab.connect = |_| bail!("screenshot notes use fixture data");
    tab.book = Some(Book {
        provider: notion::DEFINITION.display_name,
        deletion: notion::DEFINITION.deletion,
        location: "Notion database \"Sensei\"".into(),
        open: Arc::new(|_| bail!("screenshot notes use fixture data")),
    });
    let notes = [
        ("week-review", "Week review", 11),
        ("release-checklist", "Release checklist", 9),
        ("design-sync", "Design sync", 7),
        ("onboarding", "Onboarding outline", 3),
    ]
    .into_iter()
    .map(|(id, title, day)| Summary {
        id: id.into(),
        title: title.into(),
        created: Utc.with_ymd_and_hms(2026, 12, day - 2, 16, 30, 0).single(),
        updated: Utc.with_ymd_and_hms(2026, 12, day, 16, 30, 0).single(),
    })
    .collect();
    tab.finish(Ok(Done::Notes(notes)));
    tab
}
