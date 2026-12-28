//! HTML mail is hostile input. This is the first of two barriers: active and
//! form content is removed here, and the renderer has no script engine and no
//! network access of its own.

use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::LazyLock;

pub struct Clean {
    pub html: String,
    pub remote_images: bool,
}

static CLEANER: LazyLock<ammonia::Builder<'static>> = LazyLock::new(|| {
    let mut b = ammonia::Builder::default();
    b.add_tags(["font", "center", "style", "u", "big", "tt", "section", "main", "address", "html", "head", "body"]);
    b.rm_clean_content_tags(["style"]);
    b.add_clean_content_tags(["title", "noscript", "template", "textarea", "select", "object", "iframe", "svg", "math"]);
    b.add_generic_attributes([
        "style",
        "class",
        "id",
        "align",
        "valign",
        "width",
        "height",
        "bgcolor",
        "background",
        "border",
        "cellpadding",
        "cellspacing",
        "color",
        "dir",
        "lang",
    ]);
    b.add_tag_attributes("font", ["face", "size"]);
    b.add_tag_attributes("td", ["nowrap"]);
    b.url_schemes(HashSet::from(["http", "https", "mailto", "tel", "cid", "data"]));
    b.url_relative(ammonia::UrlRelative::Deny);
    b.link_rel(None);
    b.attribute_filter(|tag, attr, value| {
        let lower = value.trim_start().to_ascii_lowercase();
        match attr {
            // `data:` is fine for pictures and nothing else.
            "href" if lower.starts_with("data:") || lower.starts_with("cid:") => None,
            "src" if tag == "img" && lower.starts_with("data:") && !lower.starts_with("data:image/") => None,
            // One-pixel images exist to report that the message was opened.
            _ => Some(Cow::Borrowed(value)),
        }
    });
    b
});

pub fn clean_html(html: &str) -> Clean {
    let html = CLEANER.clean(&keep_body(html)).to_string();
    let remote_images = refers_to_remote(&html);
    Clean { html, remote_images }
}

/// The cleaner works on fragments and drops `<body>`, but its colours matter:
/// losing a dark background would leave white text on white.
fn keep_body(html: &str) -> Cow<'_, str> {
    let lower = html.to_ascii_lowercase();
    let Some(at) = lower.match_indices("<body").map(|(i, _)| i).find(|i| lower[i + 5..].starts_with([' ', '>', '\n', '\r', '\t'])) else {
        return Cow::Borrowed(html);
    };
    let end = lower.rfind("</body").filter(|e| *e > at).unwrap_or(html.len());
    let attrs = &html[at + 5..end];
    let tag = &attrs[..attrs.find('>').unwrap_or(0)];
    let mut style = String::new();
    for (name, property) in [("bgcolor", "background"), ("text", "color")] {
        let value = tag.to_ascii_lowercase().split_once(&format!(" {name}=")).map(|(_, v)| {
            v.trim_start_matches(['"', '\'']).chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '#').collect::<String>()
        });
        if let Some(v) = value.filter(|v| !v.is_empty()) {
            style += &format!("{property}:{v};");
        }
    }
    Cow::Owned(format!("{}<div style=\"{style}\"><div{attrs}</div></div>", &html[..at]))
}

fn refers_to_remote(html: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    let after = |needle: &str| {
        lower.match_indices(needle).any(|(i, _)| {
            lower[i + needle.len()..].trim_start_matches(['"', '\'', ' ', '&']).trim_start_matches("quot;").starts_with("http")
        })
    };
    after("src=") || after("background=") || after("url(")
}

/// Readable text from HTML, for previews, search and quoting.
pub fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 3);
    let mut rest = html;
    while let Some(lt) = rest.find('<') {
        push_text(&mut out, &rest[..lt]);
        rest = &rest[lt..];
        let Some(gt) = rest.find('>') else {
            rest = "";
            break;
        };
        let tag = rest[1..gt].trim_start_matches('/').split([' ', '/', '\n', '\t']).next().unwrap_or("").to_ascii_lowercase();
        let closing = rest[1..].starts_with('/');
        rest = &rest[gt + 1..];
        match tag.as_str() {
            "style" | "script" | "title" if !closing => {
                let end = rest.to_ascii_lowercase().find(&format!("</{tag}")).unwrap_or(rest.len());
                rest = &rest[end..];
            }
            "br" | "p" | "div" | "tr" | "li" | "h1" | "h2" | "h3" | "h4" | "table" | "blockquote" | "hr" => {
                if !out.ends_with('\n') && !out.is_empty() {
                    out.push('\n');
                }
            }
            "td" | "th" => out.push(' '),
            _ => {}
        }
    }
    push_text(&mut out, rest);
    out.trim().to_string()
}

fn push_text(out: &mut String, text: &str) {
    let decoded = text
        .replace("&nbsp;", " ")
        .replace('\u{a0}', " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&zwnj;", "")
        .replace("&amp;", "&");
    let mut space = decoded.starts_with(char::is_whitespace);
    for word in decoded.split_whitespace() {
        if space && !out.is_empty() && !out.ends_with(char::is_whitespace) {
            out.push(' ');
        }
        out.push_str(word);
        space = true;
    }
    if decoded.ends_with(char::is_whitespace) && !out.is_empty() && !out.ends_with(char::is_whitespace) {
        out.push(' ');
    }
}

/// Remove the parameters that only identify who clicked.
pub fn strip_tracking(link: &str) -> String {
    let Ok(mut url) = url::Url::parse(link) else { return link.to_string() };
    if url.query().is_none() || !matches!(url.scheme(), "http" | "https") {
        return link.to_string();
    }
    let tracked = |k: &str| {
        let k = k.to_ascii_lowercase();
        k.starts_with("utm_")
            || matches!(
                k.as_str(),
                "fbclid"
                    | "gclid"
                    | "dclid"
                    | "msclkid"
                    | "mc_eid"
                    | "mc_cid"
                    | "igshid"
                    | "_hsenc"
                    | "_hsmi"
                    | "mkt_tok"
                    | "vero_id"
                    | "yclid"
                    | "oly_enc_id"
                    | "oly_anon_id"
            )
    };
    if !url.query_pairs().any(|(k, _)| tracked(&k)) {
        return link.to_string();
    }
    let keep: Vec<(String, String)> =
        url.query_pairs().filter(|(k, _)| !tracked(k)).map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
    url.set_query(None);
    if !keep.is_empty() {
        url.query_pairs_mut().extend_pairs(keep);
    }
    url.to_string()
}

/// A link whose visible text names one site while it leads to another.
pub fn is_deceptive(text: &str, href: &str) -> bool {
    let text = text.trim();
    if text.is_empty() || text.contains(char::is_whitespace) || !text.contains('.') || text.contains('@') {
        return false;
    }
    let Some(target) = url::Url::parse(href).ok().and_then(|u| u.host_str().map(str::to_string)) else { return false };
    let shown = if text.contains("://") { text.to_string() } else { format!("https://{text}") };
    let Some(shown) = url::Url::parse(&shown).ok().and_then(|u| u.host_str().map(str::to_string)) else { return false };
    let norm = |h: &str| h.trim_start_matches("www.").to_ascii_lowercase();
    let (a, b) = (norm(&shown), norm(&target));
    a != b && !b.ends_with(&format!(".{a}")) && !a.ends_with(&format!(".{b}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_content_is_removed() {
        for bad in [
            "<script>alert(1)</script>",
            "<img src=x onerror=alert(1)>",
            "<a href=\"javascript:alert(1)\">x</a>",
            "<iframe src=\"https://evil.test\"></iframe>",
            "<form action=\"https://evil.test\"><input name=password></form>",
            "<svg onload=alert(1)><circle/></svg>",
            "<object data=\"x\"></object>",
            "<meta http-equiv=refresh content=\"0;url=https://evil.test\">",
            "<base href=\"https://evil.test\">",
            "<link rel=stylesheet href=\"https://evil.test/a.css\">",
            "<a href=\"data:text/html,<script>alert(1)</script>\">x</a>",
        ] {
            let out = clean_html(bad).html.to_lowercase();
            for word in
                ["script", "onerror", "onload", "iframe", "<form", "<input", "evil.test", "<svg", "<object", "<base", "<link", "data:text"]
            {
                assert!(!out.contains(word), "{bad} -> {out}");
            }
        }
    }

    #[test]
    fn layout_survives_and_remote_images_are_noticed() {
        let c = clean_html(
            "<style>.a{color:red}</style><table bgcolor=\"#fff\" width=\"600\"><tr><td class=a style=\"padding:4px\"><img src=\"https://t.test/p.gif\"></td></tr></table>",
        );
        assert!(c.html.contains(".a{color:red}") && c.html.contains("bgcolor") && c.html.contains("padding:4px"));
        assert!(c.remote_images);
        let dark = clean_html("<html><BODY bgcolor=\"#000\" style=\"color:#fff\"><p>x</p></body></html>").html;
        assert!(dark.contains("background:#000") && dark.contains("color:#fff"), "{dark}");
        assert!(!clean_html("<a href=\"https://x.test\">x</a>").remote_images);
        assert!(clean_html("<div style=\"background:url('https://x.test/a.png')\">x</div>").remote_images);
    }

    #[test]
    fn text_links_and_tracking() {
        assert_eq!(html_to_text("<style>x{}</style><p>Hi&nbsp;<b>there</b></p><p>Bye</p>"), "Hi there\nBye");
        assert_eq!(strip_tracking("https://a.test/p?utm_source=x&id=4&fbclid=z"), "https://a.test/p?id=4");
        assert_eq!(strip_tracking("https://a.test/p?utm_source=x"), "https://a.test/p");
        assert!(is_deceptive("www.mybank.com", "https://mybank.evil.test/login"));
        assert!(!is_deceptive("mybank.com", "https://www.mybank.com/login"));
        assert!(!is_deceptive("Click here", "https://x.test"));
    }
}
