//! Arranges items for the list: filtering, sorting, and grouping.

use crate::secrets::{config::TuiView, host, labels, provider::Item, source, tags, type_label};
use std::cmp::Ordering;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Grouping {
    #[default]
    Flat,
    Tag,
    Type,
}

impl Grouping {
    pub const ALL: [(Self, &str); 3] = [
        (Self::Flat, "Flat list"),
        (Self::Tag, "Group by tag"),
        (Self::Type, "Group by type"),
    ];
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Name,
    Type,
    Created,
    Updated,
}

impl Sort {
    pub const ALL: [(Self, &str); 4] = [
        (Self::Name, "Name"),
        (Self::Type, "Type"),
        (Self::Created, "Creation date"),
        (Self::Updated, "Update date"),
    ];
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct View {
    pub grouping: Grouping,
    pub sort: Sort,
    pub descending: bool,
}

impl From<&TuiView> for View {
    /// Unknown names, such as from a newer version, fall back to the default.
    fn from(saved: &TuiView) -> Self {
        Self {
            grouping: match saved.grouping.as_str() {
                "tag" => Grouping::Tag,
                "type" => Grouping::Type,
                _ => Grouping::Flat,
            },
            sort: match saved.sort_by.as_str() {
                "type" => Sort::Type,
                "created" => Sort::Created,
                "updated" => Sort::Updated,
                _ => Sort::Name,
            },
            descending: saved.descending,
        }
    }
}

impl From<View> for TuiView {
    fn from(view: View) -> Self {
        Self {
            grouping: match view.grouping {
                Grouping::Flat => "",
                Grouping::Tag => "tag",
                Grouping::Type => "type",
            }
            .into(),
            sort_by: match view.sort {
                Sort::Name => "",
                Sort::Type => "type",
                Sort::Created => "created",
                Sort::Updated => "updated",
            }
            .into(),
            descending: view.descending,
        }
    }
}

impl View {
    /// A short reminder of how the list is arranged.
    pub fn summary(self) -> String {
        let sort = match self.sort {
            Sort::Name => "name",
            Sort::Type => "type",
            Sort::Created => "created",
            Sort::Updated => "updated",
        };
        let arrow = if self.descending { "↓" } else { "↑" };
        match self.grouping {
            Grouping::Flat => format!("{arrow} {sort}"),
            Grouping::Tag => format!("by tag · {arrow} {sort}"),
            Grouping::Type => format!("by type · {arrow} {sort}"),
        }
    }

    fn compare(self, a: &Item, b: &Item) -> Ordering {
        let direction = |order: Ordering| {
            if self.descending {
                order.reverse()
            } else {
                order
            }
        };
        let primary = match self.sort {
            Sort::Name => direction(compare_text(&a.title, &b.title)),
            Sort::Type => direction(compare_text(&type_label(a), &type_label(b))),
            Sort::Created | Sort::Updated => {
                let date = |item: &Item| match self.sort {
                    Sort::Created => item.created,
                    _ => item.updated,
                };
                match (date(a), date(b)) {
                    (Some(a), Some(b)) => direction(a.cmp(&b)),
                    // Items without a date stay last in either direction.
                    (a, b) => b.is_some().cmp(&a.is_some()),
                }
            }
        };
        primary
            .then_with(|| compare_text(&a.title, &b.title))
            .then_with(|| a.id.cmp(&b.id))
    }
}

/// Ignore case, then use it to keep the order stable.
fn compare_text(a: &str, b: &str) -> Ordering {
    a.to_lowercase()
        .cmp(&b.to_lowercase())
        .then_with(|| a.cmp(b))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    Group {
        title: String,
        count: usize,
    },
    /// An item by position, with its group: one item can be in several.
    Item {
        index: usize,
        group: String,
    },
}

/// Lay out the items matching `filter`. Its words must all appear somewhere in
/// an item's metadata, and `tag:` terms must match whole tag segments.
pub fn rows(items: &[Item], filter: &str, view: View) -> Vec<Row> {
    let mut matching: Vec<usize> = match Filter::parse(filter) {
        Some(filter) => (0..items.len())
            .filter(|index| filter.matches(&items[*index]))
            .collect(),
        None => vec![],
    };
    matching.sort_by(|a, b| view.compare(&items[*a], &items[*b]));
    let row = |index, group: &str| Row::Item {
        index,
        group: group.into(),
    };
    if view.grouping == Grouping::Flat {
        return matching.into_iter().map(|index| row(index, "")).collect();
    }
    let mut groups: Vec<(String, Vec<usize>)> = vec![];
    for index in matching {
        let item = &items[index];
        let mut names: Vec<String> = match view.grouping {
            Grouping::Type => vec![type_label(item)],
            _ => labels(item).into_iter().map(String::from).collect(),
        };
        if names.is_empty() {
            names.push("Untagged".into());
        }
        names.dedup();
        for name in names {
            match groups.iter_mut().find(|(known, _)| *known == name) {
                Some((_, members)) => members.push(index),
                None => groups.push((name, vec![index])),
            }
        }
    }
    groups.sort_by(|(a, _), (b, _)| compare_text(a, b));
    if view.grouping == Grouping::Type && view.sort == Sort::Type && view.descending {
        groups.reverse();
    }
    groups
        .into_iter()
        .flat_map(|(title, members)| {
            let mut rows: Vec<Row> = members.iter().map(|index| row(*index, &title)).collect();
            let count = rows.len();
            rows.insert(0, Row::Group { title, count });
            rows
        })
        .collect()
}

struct Filter {
    words: Vec<String>,
    tags: Vec<String>,
}

impl Filter {
    /// Nothing can match an incomplete or invalid `tag:` term.
    fn parse(text: &str) -> Option<Self> {
        let mut filter = Self {
            words: vec![],
            tags: vec![],
        };
        for word in text.split_whitespace() {
            match word.strip_prefix("tag:") {
                Some(tag) => filter.tags.push(tags::normalize(tag).ok()?),
                None => filter.words.push(word.to_lowercase()),
            }
        }
        Some(filter)
    }

    fn matches(&self, item: &Item) -> bool {
        if !tags::matches_all(&item.tags, &self.tags) {
            return false;
        }
        let text = [
            item.title.as_str(),
            &item.category,
            &type_label(item),
            &labels(item).join(" "),
            host(item).unwrap_or_default(),
            &source(item).unwrap_or_default(),
        ]
        .join("\n")
        .to_lowercase();
        self.words.iter().all(|word| text.contains(word))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::provider::Kind;
    use chrono::{DateTime, Utc};

    fn item(id: &str, title: &str, kind: Kind, tags: &[&str], day: Option<u32>) -> Item {
        Item {
            id: id.into(),
            title: title.into(),
            category: if kind == Kind::Fields {
                "Login"
            } else {
                "Other"
            }
            .into(),
            kind,
            tags: tags.iter().map(|tag| tag.to_string()).collect(),
            created: None,
            updated: day.map(|day| {
                DateTime::parse_from_rfc3339(&format!("2026-01-{day:02}T00:00:00Z"))
                    .unwrap()
                    .with_timezone(&Utc)
            }),
        }
    }

    fn items() -> Vec<Item> {
        vec![
            item(
                "a",
                "alpha env",
                Kind::Document,
                &["store/project/api"],
                Some(2),
            ),
            item(
                "b",
                "Beta",
                Kind::Note,
                &["store/project/web", "store/x"],
                Some(3),
            ),
            item(
                "c",
                "project/api",
                Kind::Fields,
                &["store/projectile"],
                None,
            ),
            item(
                "d",
                "Delta",
                Kind::Fields,
                &["project/api", "store/meta/host/box"],
                Some(1),
            ),
        ]
    }

    fn show(filter: &str, view: View) -> String {
        let items = items();
        rows(&items, filter, view)
            .iter()
            .map(|row| match row {
                Row::Group { title, count } => format!("[{title} {count}]"),
                Row::Item { index, .. } => items[*index].id.clone(),
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn filters_by_words_and_tags() {
        for (filter, expected) in [
            ("", "a b d c"),
            ("ENV", "a"),
            ("env alpha", "a"),
            ("env beta", ""),
            ("box", "d"),
            ("login", "d c"),
            ("tag:project", "a b"),
            ("tag:store/project/api", "a"),
            ("beta tag:project", "b"),
            ("tag:project tag:x", "b"),
            ("tag:meta/host/box", "d"),
            ("tag:", ""),
            ("tag:a//b", ""),
        ] {
            assert_eq!(show(filter, View::default()), expected, "{filter:?}");
        }
    }

    #[test]
    fn sorts_with_undated_items_last() {
        for (sort, descending, expected) in [
            (Sort::Name, true, "c d b a"),
            (Sort::Updated, false, "d a b c"),
            (Sort::Updated, true, "b a d c"),
            (Sort::Type, false, "a d c b"),
        ] {
            let view = View {
                sort,
                descending,
                ..View::default()
            };
            assert_eq!(show("", view), expected, "{sort:?} {descending}");
        }
    }

    #[test]
    fn groups_repeat_items_under_each_tag() {
        let view = |grouping, descending| View {
            grouping,
            sort: Sort::Type,
            descending,
        };
        assert_eq!(
            show("", view(Grouping::Tag, false)),
            "[project/api 1] a [project/web 1] b [projectile 1] c [Untagged 1] d [x 1] b"
        );
        assert_eq!(
            show("", view(Grouping::Type, true)),
            "[note 1] b [login 2] d c [file 1] a"
        );
        assert_eq!(show("zzz", view(Grouping::Tag, false)), "");
    }

    #[test]
    fn views_round_trip_through_settings() {
        for (grouping, _) in Grouping::ALL {
            for (sort, _) in Sort::ALL {
                let view = View {
                    grouping,
                    sort,
                    descending: true,
                };
                assert_eq!(View::from(&TuiView::from(view)), view);
            }
        }
        let unknown = TuiView {
            grouping: "folder".into(),
            sort_by: "size".into(),
            descending: false,
        };
        assert_eq!(View::from(&unknown), View::default());
    }
}
