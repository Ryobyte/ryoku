//! Which site a result is on, and whether it is the one searched for.

use super::words::{split, Query};
use url::Url;

/// Sites people search for by a name that is not simply their address.
const KNOWN: &[(&[&str], &[&str])] = &[
    (&["google", "جوجل", "قوقل", "غوغل", "كوكل"], &["google.com", "google.com.eg"]),
    (&["youtube", "yt", "يوتيوب", "اليوتيوب"], &["youtube.com"]),
    (&["facebook", "fb", "فيسبوك", "فيس", "الفيسبوك"], &["facebook.com"]),
    (&["instagram", "insta", "ig", "انستجرام", "انستقرام", "انستا"], &["instagram.com"]),
    (&["pinterest", "بنتريست", "بينتريست", "بنترست"], &["pinterest.com"]),
    (&["twitter", "x", "تويتر", "اكس"], &["x.com", "twitter.com"]),
    (&["whatsapp", "واتساب", "واتس", "الواتس"], &["whatsapp.com"]),
    (&["telegram", "تليجرام", "تلجرام", "تيليجرام"], &["telegram.org"]),
    (&["tiktok", "تيكتوك", "تيك توك"], &["tiktok.com"]),
    (&["netflix", "نتفلكس", "نتفليكس"], &["netflix.com"]),
    (&["amazon", "امازون", "أمازون"], &["amazon.com", "amazon.eg"]),
    (&["github", "جيتهاب", "جيت هاب", "جيتهب"], &["github.com"]),
    (&["chatgpt", "openai", "شات جي بي تي", "شاتجيبيتي"], &["chatgpt.com", "openai.com"]),
    (&["gmail", "جيميل", "جي ميل"], &["mail.google.com", "gmail.com"]),
    (&["reddit", "ريديت"], &["reddit.com"]),
    (&["linkedin", "لينكدان", "لينكد ان"], &["linkedin.com"]),
    (&["spotify", "سبوتيفاي"], &["spotify.com"]),
    (&["discord", "ديسكورد"], &["discord.com"]),
    (&["wikipedia", "wiki", "ويكيبيديا", "وكيبيديا"], &["wikipedia.org"]),
    (&["twitch", "تويتش"], &["twitch.tv"]),
    (&["canva", "كانفا"], &["canva.com"]),
    (&["figma", "فيجما"], &["figma.com"]),
    (&["notion", "نوشن"], &["notion.so", "notion.com"]),
    (&["claude", "كلود"], &["claude.ai"]),
    (&["gemini", "جيميناي", "جيمني"], &["gemini.google.com"]),
];

/// Places that host many people's sites, so each name under them is a site of its own.
const HOSTS: &[&str] = &[
    "blogspot.com", "wordpress.com", "github.io", "substack.com", "fandom.com", "stackexchange.com", "tumblr.com",
];

const DISCUSSIONS: &[&str] = &[
    "reddit.com", "quora.com", "stackoverflow.com", "stackexchange.com", "superuser.com", "askubuntu.com",
    "serverfault.com", "news.ycombinator.com",
];

pub struct Address {
    /// Without `www.`.
    pub host: String,
    /// The name someone registered, such as `example.co.uk`.
    pub site: String,
    /// That name without its ending: `example`.
    label: String,
    pub is_front_page: bool,
    pub is_discussion: bool,
}

impl Address {
    pub fn of(url: &str) -> Option<Self> {
        let url = Url::parse(url).ok()?;
        let host = url.host_str()?.to_ascii_lowercase();
        let host = host.strip_prefix("www.").unwrap_or(&host).to_string();
        let (label, registered) = extract_sld_and_registrable(&host);
        let parts: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
        let is_discussion = DISCUSSIONS.iter().any(|d| host == *d || registered == *d)
            || ["forum.", "forums.", "community.", "discuss."].iter().any(|p| host.starts_with(p))
            || registered == "github.com" && parts.iter().any(|p| matches!(*p, "issues" | "discussions"));
        Some(Self {
            is_front_page: match parts[..] {
                [] => true,
                [one] => is_locale_segment(one) || one.eq_ignore_ascii_case("index.html"),
                _ => false,
            },
            is_discussion,
            site: if HOSTS.contains(&registered.as_str()) { host.clone() } else { registered },
            label,
            host,
        })
    }

    /// Whether this is on `site`, as `example.com` or any name under it.
    pub fn is_within(&self, site: &str) -> bool {
        self.host == site || self.host.strip_suffix(site).is_some_and(|rest| rest.ends_with('.'))
    }
}

/// The search has to be for the site: its name alone, or with words like "official site".
pub fn is_official(query: &Query, address: &Address) -> bool {
    if query.name.is_empty() {
        return false;
    }
    let name = query.name.join(" ");
    let known = KNOWN
        .iter()
        .find(|(names, _)| names.iter().any(|n| split(n).join(" ") == name));
    if let Some((_, sites)) = known {
        return sites.iter().any(|s| address.host == *s || address.site == *s);
    }
    let joined = query.name.concat();
    let plain = |s: &str| s.replace(['-', '.'], "");
    plain(&address.label) == joined
        || plain(&address.site) == joined
        || query.asks_for_site && query.name[0] == address.label
}

fn extract_sld_and_registrable(host: &str) -> (String, String) {
    let labels: Vec<&str> = host.split('.').filter(|s| !s.is_empty()).collect();
    if labels.len() < 2 {
        return (host.to_string(), host.to_string());
    }

    let last = labels[labels.len() - 1];
    let second_last = labels[labels.len() - 2];
    let has_two_part_tld = labels.len() >= 3
        && last.len() == 2
        && matches!(second_last, "co" | "com" | "org" | "net" | "gov" | "edu" | "ac");

    if has_two_part_tld {
        let sld = labels[labels.len() - 3].to_string();
        let registrable = format!("{sld}.{second_last}.{last}");
        (sld, registrable)
    } else {
        let sld = second_last.to_string();
        let registrable = format!("{sld}.{last}");
        (sld, registrable)
    }
}

fn is_locale_segment(seg: &str) -> bool {
    let lower = seg.to_ascii_lowercase();
    lower.len() == 2
        || (lower.len() == 5 && (lower.as_bytes()[2] == b'-' || lower.as_bytes()[2] == b'_'))
}
