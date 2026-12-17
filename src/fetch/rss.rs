//! RSS 2.0 / Atom フィードから見出しを取り出す最小限のパーサ。
use anyhow::Result;
use chrono::{DateTime, Utc};
use quick_xml::events::Event;
use quick_xml::Reader;

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub title: String,
    pub link: String,
    pub published: Option<DateTime<Utc>>,
}

fn parse_date(s: &str) -> Option<DateTime<Utc>> {
    let s = s.trim();
    DateTime::parse_from_rfc2822(s)
        .or_else(|_| DateTime::parse_from_rfc3339(s))
        .map(|d| d.with_timezone(&Utc))
        .ok()
}

pub fn parse(xml: &str) -> Result<Vec<Item>> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut items = vec![];
    let mut in_item = false;
    let mut field: Option<String> = None;
    let (mut title, mut link, mut date) = (String::new(), String::new(), String::new());
    loop {
        match reader.read_event()? {
            ev @ (Event::Start(_) | Event::Empty(_)) => {
                let is_empty = matches!(ev, Event::Empty(_));
                let (Event::Start(e) | Event::Empty(e)) = ev else { unreachable!() };
                let name = String::from_utf8_lossy(e.local_name().as_ref()).to_string();
                if name == "item" || name == "entry" {
                    in_item = true;
                    title.clear();
                    link.clear();
                    date.clear();
                } else if in_item {
                    if name == "link" {
                        // Atom: <link href="..."/>
                        for a in e.attributes().flatten() {
                            if a.key.as_ref() == b"href" && link.is_empty() {
                                link = a.unescape_value()?.to_string();
                            }
                        }
                    }
                    field = if is_empty { None } else { Some(name) };
                }
            }
            Event::Text(t) => {
                if let (true, Some(f)) = (in_item, field.as_deref()) {
                    let txt = t.unescape().map(|c| c.to_string()).unwrap_or_default();
                    match f {
                        "title" => title.push_str(&txt),
                        "link" if link.is_empty() => link = txt,
                        "pubDate" | "published" | "updated" | "date" if date.is_empty() => date = txt,
                        _ => {}
                    }
                }
            }
            Event::CData(t) => {
                if let (true, Some("title")) = (in_item, field.as_deref()) {
                    title.push_str(&String::from_utf8_lossy(&t));
                }
            }
            Event::End(e) => {
                let name = e.local_name();
                if name.as_ref() == b"item" || name.as_ref() == b"entry" {
                    in_item = false;
                    if !title.trim().is_empty() {
                        items.push(Item {
                            title: title.trim().to_string(),
                            link: link.trim().to_string(),
                            published: parse_date(&date),
                        });
                    }
                }
                field = None;
            }
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rss() {
        let xml = r#"<?xml version="1.0"?><rss><channel><title>x</title>
          <item><title><![CDATA[日銀が金利据え置き]]></title><link>https://ex.com/a</link>
          <pubDate>Tue, 16 Dec 2025 09:00:00 +0900</pubDate></item>
          <item><title>Stocks &amp; bonds</title><link>https://ex.com/b</link></item></channel></rss>"#;
        let items = parse(xml).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].title, "日銀が金利据え置き");
        assert_eq!(items[0].published.unwrap().to_rfc3339(), "2025-12-16T00:00:00+00:00");
        assert_eq!(items[1].title, "Stocks & bonds");
    }

    #[test]
    fn parses_atom() {
        let xml = r#"<feed xmlns="http://www.w3.org/2005/Atom"><entry><title>Hello</title>
          <link href="https://ex.com/c"/><updated>2025-12-01T10:00:00Z</updated></entry></feed>"#;
        let items = parse(xml).unwrap();
        assert_eq!(items[0].link, "https://ex.com/c");
        assert!(items[0].published.is_some());
    }
}
