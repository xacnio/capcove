//! Release notes from GitHub and a small markdown subset for showing them.

use std::cmp::Ordering;
use std::ops::Range;

use serde_json::Value;

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

pub struct Release {
    pub version: String,
    pub name: Option<String>,
    pub body: String,
}

pub fn fetch() -> Result<Vec<Release>, String> {
    let resp = ureq::get("https://api.github.com/repos/xacnio/capcove/releases")
        .set("User-Agent", "capcove-app")
        .timeout(std::time::Duration::from_secs(20))
        .call()
        .map_err(|err| err.to_string())?;
    let text = resp.into_string().map_err(|err| err.to_string())?;
    let list: Vec<Value> = serde_json::from_str(&text).map_err(|err| err.to_string())?;
    Ok(list
        .iter()
        .filter(|r| !r["draft"].as_bool().unwrap_or(false) && !r["prerelease"].as_bool().unwrap_or(false))
        .take(20)
        .filter_map(|r| {
            Some(Release {
                version: r["tag_name"].as_str()?.to_owned(),
                name: r["name"].as_str().filter(|name| !name.is_empty()).map(str::to_owned),
                body: r["body"].as_str().unwrap_or_default().to_owned(),
            })
        })
        .collect())
}

#[derive(Clone)]
pub struct Update {
    pub version: String,
    pub notes: String,
    /// Set when this copy can install the release itself.
    pub package: Option<crate::updater::Package>,
}

/// The newer release the installer feed points at, if any.
pub fn check_update() -> Result<Option<Update>, String> {
    let resp = ureq::get("https://github.com/xacnio/capcove/releases/latest/download/latest.json")
        .set("User-Agent", "capcove-app")
        .timeout(std::time::Duration::from_secs(20))
        .call()
        .map_err(|err| err.to_string())?;
    let text = resp.into_string().map_err(|err| err.to_string())?;
    let feed: Value = serde_json::from_str(&text).map_err(|err| err.to_string())?;
    let version = feed["version"].as_str().ok_or("Missing version in update feed")?.trim_start_matches('v');
    Ok((compare(version, CURRENT) == Ordering::Greater).then(|| Update {
        version: version.to_owned(),
        notes: feed["notes"].as_str().unwrap_or_default().to_owned(),
        package: crate::updater::package(&feed),
    }))
}

pub fn release_page(version: &str) -> String {
    format!("https://github.com/xacnio/capcove/releases/tag/v{}", version.trim_start_matches('v'))
}

/// Numeric dotted-version compare ("1.0.2" < "1.0.10").
pub fn compare(a: &str, b: &str) -> Ordering {
    let parts = |v: &str| -> Vec<u64> { v.trim_start_matches('v').split('.').map(|p| p.parse().unwrap_or(0)).collect() };
    let (pa, pb) = (parts(a), parts(b));
    (0..pa.len().max(pb.len()))
        .map(|i| pa.get(i).unwrap_or(&0).cmp(pb.get(i).unwrap_or(&0)))
        .find(|o| o.is_ne())
        .unwrap_or(Ordering::Equal)
}

/// The "What's New" section of a CI release body, or the whole body.
pub fn changelog(body: &str) -> &str {
    let Some(at) = body.find("What's New") else { return body.trim() };
    let Some(start) = body[at..].find('\n').map(|n| at + n + 1) else { return body.trim() };
    let rest = &body[start..];
    let end = ["\n---", "\n*Automatically generated"].iter().filter_map(|m| rest.find(m)).min().unwrap_or(rest.len());
    rest[..end].trim()
}

#[derive(Default)]
pub struct Inline {
    pub text: String,
    pub bold: Vec<Range<usize>>,
    pub code: Vec<Range<usize>>,
    pub links: Vec<(Range<usize>, String)>,
}

pub enum Block {
    Heading(Inline),
    Bullet(Inline),
    Paragraph(Inline),
}

fn inline(src: &str) -> Inline {
    let mut out = Inline::default();
    let mut rest = src;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("**") {
            if let Some(end) = after.find("**") {
                let start = out.text.len();
                out.text.push_str(&after[..end]);
                out.bold.push(start..out.text.len());
                rest = &after[end + 2..];
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix('`') {
            if let Some(end) = after.find('`') {
                let start = out.text.len();
                out.text.push_str(&after[..end]);
                out.code.push(start..out.text.len());
                rest = &after[end + 1..];
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix('[') {
            if let Some(close) = after.find("](") {
                if let Some(end) = after[close + 2..].find(')') {
                    let start = out.text.len();
                    out.text.push_str(&after[..close]);
                    out.links.push((start..out.text.len(), after[close + 2..close + 2 + end].to_owned()));
                    rest = &after[close + 2 + end + 1..];
                    continue;
                }
            }
        }
        let ch = rest.chars().next().unwrap_or_default();
        out.text.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    out
}

pub fn parse(markdown: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut paragraph = String::new();
    let flush = |paragraph: &mut String, blocks: &mut Vec<Block>| {
        if !paragraph.is_empty() {
            blocks.push(Block::Paragraph(inline(paragraph)));
            paragraph.clear();
        }
    };
    for line in markdown.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('<') || line.starts_with('|') {
            flush(&mut paragraph, &mut blocks);
        } else if line.starts_with('#') {
            flush(&mut paragraph, &mut blocks);
            blocks.push(Block::Heading(inline(line.trim_start_matches('#').trim())));
        } else if let Some(item) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            flush(&mut paragraph, &mut blocks);
            blocks.push(Block::Bullet(inline(item)));
        } else {
            if !paragraph.is_empty() {
                paragraph.push(' ');
            }
            paragraph.push_str(line);
        }
    }
    flush(&mut paragraph, &mut blocks);
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(compare("1.0.10", "1.0.2"), Ordering::Greater);
        assert_eq!(compare("v1.1", "1.1.0"), Ordering::Equal);
    }

    #[test]
    fn extracts_whats_new() {
        let body = "### Links\n| a |\n### 🎉 What's New\n- one\n- two\n\n---\n*Automatically generated by CI*\n";
        assert_eq!(changelog(body), "- one\n- two");
    }

    #[test]
    fn inline_spans() {
        let parsed = inline("fix: **bold** `code` ([abc](https://x.y/z))");
        assert_eq!(parsed.text, "fix: bold code (abc)");
        assert_eq!(parsed.bold, vec![5..9]);
        assert_eq!(parsed.code, vec![10..14]);
        assert_eq!(parsed.links, vec![(16..19, "https://x.y/z".to_owned())]);
    }
}
