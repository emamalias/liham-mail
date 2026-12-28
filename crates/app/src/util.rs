use chrono::{DateTime, Datelike, Local, NaiveDate};
use gpui_kit::base::SelectableText;
use gpui_kit::{ElementId, SharedString};
use liham_engine::*;

/// Text that can be selected and copied. The id must be unique among its siblings.
pub fn text(id: impl Into<ElementId>, s: impl Into<SharedString>) -> SelectableText {
    SelectableText::new(id, s).in_paint_order()
}

fn local(ts: i64) -> DateTime<Local> {
    DateTime::from_timestamp(ts, 0).unwrap_or_default().with_timezone(&Local)
}

/// Time today, weekday this week, date otherwise.
pub fn short_date(ts: i64, now: DateTime<Local>) -> String {
    let d = local(ts);
    let days = (now.date_naive() - d.date_naive()).num_days();
    match days {
        0 => d.format("%H:%M").to_string(),
        1..=6 => d.format("%a").to_string(),
        _ if d.year() == now.year() => d.format("%-d %b").to_string(),
        _ => d.format("%-d %b %Y").to_string(),
    }
}

pub fn long_date(ts: i64) -> String {
    local(ts).format("%a %-d %b %Y, %H:%M").to_string()
}

/// Heading a message belongs under in the list.
pub fn group(ts: i64, now: DateTime<Local>) -> String {
    let (d, today) = (local(ts).date_naive(), now.date_naive());
    let monday = |d: NaiveDate| d - chrono::Days::new(d.weekday().num_days_from_monday() as u64);
    match (today - d).num_days() {
        ..=0 => "Today".into(),
        1 => "Yesterday".into(),
        _ if monday(d) == monday(today) => "Earlier this week".into(),
        _ if (monday(today) - monday(d)).num_days() == 7 => "Last week".into(),
        _ if d.year() == today.year() => d.format("%B").to_string(),
        _ => d.format("%B %Y").to_string(),
    }
}

pub fn initials(a: &Address) -> String {
    let mut words = a.label().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty());
    let first = words.next().and_then(|w| w.chars().next());
    let last = if a.name.trim().is_empty() { None } else { words.next_back().and_then(|w| w.chars().next()) };
    first.into_iter().chain(last).flat_map(char::to_uppercase).collect()
}

pub fn size(bytes: usize) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{} KB", bytes / 1024),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.),
    }
}

pub fn people(list: &[Address], me: &[String]) -> String {
    let name = |a: &Address| {
        if me.iter().any(|m| m.eq_ignore_ascii_case(&a.email)) { "me".to_string() } else { a.label().to_string() }
    };
    match list {
        [] => String::new(),
        [a, b, c, rest @ ..] if !rest.is_empty() => format!("{}, {}, {} and {} more", name(a), name(b), name(c), rest.len()),
        _ => list.iter().map(name).collect::<Vec<_>>().join(", "),
    }
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn link_urls(line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some(i) = rest.find("https://").into_iter().chain(rest.find("http://")).min() {
        let (before, tail) = rest.split_at(i);
        let end = tail.find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"')).unwrap_or(tail.len());
        let mut url = tail[..end].trim_end_matches(['.', ',', ';', ':', '!', '?', '\'']);
        // A closing bracket belongs to the sentence unless it was opened in the link.
        while url.ends_with(')') && !url.contains('(') {
            url = &url[..url.len() - 1];
        }
        out += &escape(before);
        out += &format!("<a href=\"{0}\">{0}</a>", escape(url));
        rest = &tail[url.len()..];
    }
    out + &escape(rest)
}

/// Where the quoted earlier mail starts at the end of a plain message.
fn quote_start(lines: &[&str]) -> usize {
    let mut at = lines.len();
    while at > 0 && (lines[at - 1].starts_with('>') || lines[at - 1].trim().is_empty()) {
        at -= 1;
    }
    if !lines[at..].iter().any(|l| l.starts_with('>')) {
        return lines.len();
    }
    // The "On Monday, X wrote:" line above it, which may be wrapped.
    for back in 1..=2 {
        if at >= back && lines[at - 1].trim_end().ends_with(':') && (back == 1 || lines[at - back].starts_with("On ")) {
            return at - back;
        }
    }
    at
}

/// Plain mail as HTML, so both kinds share selection, links and quoting.
pub fn text_to_html(text: &str) -> String {
    let lines: Vec<&str> = text.trim_end().lines().collect();
    let at = quote_start(&lines);
    let part = |l: &[&str]| l.iter().map(|l| link_urls(l)).collect::<Vec<_>>().join("<br>");
    let mut html = format!("<div class=\"plain\">{}</div>", part(&lines[..at]));
    if at < lines.len() {
        html += &format!("<div class=\"plain quoted\"><br>{}</div>", part(&lines[at..]));
    }
    html
}

pub fn has_quote(html: &str) -> bool {
    ["quoted\"", "gmail_quote", "yahoo_quoted", "type=\"cite\"", "moz-cite-prefix"].iter().any(|n| html.contains(n))
}

/// Whether the sender chose colours, which only work on the paper they expected.
pub fn is_designed(html: &str) -> bool {
    let h = html.to_ascii_lowercase();
    h.contains("bgcolor") || h.contains("background") || h.contains("color:") || h.contains("color=") || h.contains("color :")
}

pub fn quote_reply(m: &Message, text: &str) -> String {
    let quoted: Vec<String> =
        text.trim_end().lines().map(|l| if l.starts_with('>') { format!(">{l}") } else { format!("> {l}") }).collect();
    format!("\n\nOn {}, {} wrote:\n{}", long_date(m.date), m.from.label(), quoted.join("\n"))
}

pub fn prefixed(prefix: &str, subject: &str) -> String {
    if subject.to_lowercase().starts_with(&prefix.to_lowercase()) { subject.into() } else { format!("{prefix} {subject}") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn plain_mail_becomes_safe_html() {
        let h = text_to_html("Hi <b>\nsee (https://a.test/x?a=1&b=2).\n\nOn Monday, Ana wrote:\n> old\n> mail\n");
        assert!(h.contains("Hi &lt;b&gt;"));
        assert!(h.contains("<a href=\"https://a.test/x?a=1&amp;b=2\">") && h.contains("</a>)."), "{h}");
        let (_, q) = h.split_once("quoted").unwrap();
        assert!(q.contains("On Monday") && q.contains("&gt; old"));
        assert!(!text_to_html("just text").contains("quoted"));
    }

    #[test]
    fn labels() {
        assert_eq!(initials(&Address::new("Lena Hofer", "l@x")), "LH");
        assert_eq!(initials(&Address::new("", "zoe@x.org")), "Z");
        assert_eq!(prefixed("Re:", "RE: hi"), "RE: hi");
        assert_eq!(size(2048), "2 KB");
    }
}
