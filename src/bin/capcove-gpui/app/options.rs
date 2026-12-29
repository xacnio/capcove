use std::cmp::Ordering;

use crate::i18n::{t, upper};
use crate::format;
use crate::library::{Tag, VideoItem};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Sort {
    DateDesc,
    DateAsc,
    NameAsc,
    NameDesc,
    SizeDesc,
    SizeAsc,
    AppAsc,
    AppDesc,
}

impl Sort {
    pub const ALL: [Sort; 8] = [
        Sort::DateDesc,
        Sort::DateAsc,
        Sort::NameAsc,
        Sort::NameDesc,
        Sort::SizeDesc,
        Sort::SizeAsc,
        Sort::AppAsc,
        Sort::AppDesc,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Sort::DateDesc => t("Date ↓"),
            Sort::DateAsc => t("Date ↑"),
            Sort::NameAsc => t("Name A→Z"),
            Sort::NameDesc => t("Name Z→A"),
            Sort::SizeDesc => t("Size ↓"),
            Sort::SizeAsc => t("Size ↑"),
            Sort::AppAsc => t("App A→Z"),
            Sort::AppDesc => t("App Z→A"),
        }
    }

    pub fn compare(self, a: &VideoItem, b: &VideoItem) -> Ordering {
        let name = |item: &VideoItem| item.name.to_lowercase();
        let app = |item: &VideoItem| item.app.as_deref().unwrap_or("").to_lowercase();
        match self {
            Sort::DateDesc => b.modified_ms.cmp(&a.modified_ms),
            Sort::DateAsc => a.modified_ms.cmp(&b.modified_ms),
            Sort::NameAsc => name(a).cmp(&name(b)),
            Sort::NameDesc => name(b).cmp(&name(a)),
            Sort::SizeDesc => b.size.cmp(&a.size),
            Sort::SizeAsc => a.size.cmp(&b.size),
            Sort::AppAsc => app(a).cmp(&app(b)),
            Sort::AppDesc => app(b).cmp(&app(a)),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Group {
    None,
    Day,
    Month,
    Year,
    App,
    Source,
    Tag,
}

impl Group {
    pub const ALL: [Group; 7] = [
        Group::None,
        Group::Day,
        Group::Month,
        Group::Year,
        Group::App,
        Group::Source,
        Group::Tag,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Group::None => t("None"),
            Group::Day => t("By Day"),
            Group::Month => t("By Month"),
            Group::Year => t("By Year"),
            Group::App => t("By App"),
            Group::Source => t("By Source"),
            Group::Tag => t("By Tag"),
        }
    }

    /// An item lands in every group it has a key for, so tag groups can overlap.
    pub fn keys(self, item: &VideoItem, tags: &[Tag]) -> Vec<String> {
        match self {
            Group::None => vec![String::new()],
            Group::Day => vec![format::date_label(item.modified_ms, "%B %-d, %Y")],
            Group::Month => vec![format::date_label(item.modified_ms, "%B %Y")],
            Group::Year => vec![format::date_label(item.modified_ms, "%Y")],
            Group::App => vec![item.app.as_deref().unwrap_or(t("General")).to_uppercase()],
            Group::Source => vec![upper(t("Local only"))],
            Group::Tag => {
                let names: Vec<String> = item
                    .tags
                    .iter()
                    .filter_map(|id| tags.iter().find(|tag| &tag.id == id))
                    .map(|tag| tag.name.to_uppercase())
                    .collect();
                if names.is_empty() {
                    vec!["UNTAGGED".into()]
                } else {
                    names
                }
            }
        }
    }
}
