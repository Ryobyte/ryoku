//! Orders results. Each one gets a score out of 100:
//!
//! | Points | For |
//! |---|---|
//! | 40 | engines agreeing on it, and placing it high |
//! | 30 | containing the words searched for, above all in its title |
//! | 15 | being the official site, when the search is for a site |
//! | 10 | being in the language of the search |
//! | 5 | being on a site the user asked to see higher |
//!
//! Encyclopedia pages get more for questions, and no site fills the page. The page then has up to
//! four parts ([`Section`]).

pub mod dedup;
mod site;
mod words;

use crate::models::{SearchResult, Section};
use std::collections::{HashMap, HashSet};

const AGREEMENT: f64 = 40.0;
const WORDS: f64 = 30.0;
const OFFICIAL: f64 = 15.0;
const LANGUAGE: f64 = 10.0;
const PREFERRED: f64 = 5.0;
const ENCYCLOPEDIA: f64 = 15.0;

/// Results of one site before the rest of them go to the end.
const PER_SITE: usize = 2;
/// Results before the discussions.
const BEST: usize = 6;
/// Discussions shown together; with fewer than two there is nothing to group.
const DISCUSSIONS: std::ops::RangeInclusive<usize> = 2..=4;
/// A discussion this near the top is the answer itself, and stays there.
const ANSWER_PLACES: usize = 2;

/// Sites the user asked to see higher, or never.
#[derive(Debug, Clone, Default)]
pub struct Sites {
    pub preferred: Vec<String>,
    pub hidden: Vec<String>,
}

/// Engines that take results from the same place speak with one voice: (voice, its weight).
fn voice(engine: &str) -> (&str, f64) {
    match engine {
        "google" | "startpage" => ("google", 1.0),
        "bing" | "duckduckgo" | "qwant" => ("bing", 0.9),
        "brave" => ("brave", 0.85),
        // Searches only its own titles, so being first there says little.
        "wikipedia" => ("wikipedia", 0.35),
        other => (other, 0.6),
    }
}

pub fn rank(query: &str, results: Vec<SearchResult>, sites: &Sites) -> Vec<SearchResult> {
    let heard = agreement(&results);
    let query = words::Query::new(query);

    let mut list: Vec<(SearchResult, site::Address)> = dedup::merge(results)
        .into_iter()
        .filter_map(|r| site::Address::of(&r.url).map(|a| (r, a)))
        .filter(|(_, a)| !sites.hidden.iter().any(|h| a.is_within(h)))
        .collect();

    for (r, address) in &mut list {
        r.is_official = site::is_official(&query, address);
        let key = dedup::normalize_url(&r.url);
        let mut score = AGREEMENT * heard.get(&key).copied().unwrap_or(0.0)
            + WORDS * query.found_in(&r.title, &r.snippet, &address.host)
            + LANGUAGE * query.same_language(&r.title, &r.snippet);
        if r.is_official {
            score += if address.is_front_page { OFFICIAL } else { OFFICIAL / 2.0 };
        }
        if sites.preferred.iter().any(|p| address.is_within(p)) {
            score += PREFERRED;
        }
        if query.is_question && address.site == "wikipedia.org" {
            score += ENCYCLOPEDIA;
        }
        r.score = score;
    }
    list.sort_by(|(a, _), (b, _)| b.score.total_cmp(&a.score).then_with(|| a.url.cmp(&b.url)));
    arrange(&query, list)
}

/// For each page, from 0 to 1, how much of what the engines could say for it they did.
fn agreement(results: &[SearchResult]) -> HashMap<String, f64> {
    let mut seen: HashMap<&str, usize> = HashMap::new();
    let mut said: HashMap<String, HashMap<&str, f64>> = HashMap::new();
    let mut voices: HashMap<&str, f64> = HashMap::new();
    for r in results {
        // Each engine's results come in its own order.
        let place = seen.entry(&r.engine).or_default();
        let (name, weight) = voice(&r.engine);
        let worth = weight / (1.0 + 0.15 * *place as f64);
        *place += 1;
        voices.insert(name, weight);
        said.entry(dedup::normalize_url(&r.url))
            .or_default()
            .entry(name)
            .and_modify(|w| *w = w.max(worth))
            .or_insert(worth);
    }
    let most: f64 = voices.iter().filter(|(v, _)| **v != "wikipedia").map(|(_, w)| w).sum();
    let most = if most > 0.0 { most } else { 0.35 };
    said.into_iter()
        .map(|(url, by)| (url, (by.values().sum::<f64>() / most).min(1.0)))
        .collect()
}

fn arrange(query: &words::Query, list: Vec<(SearchResult, site::Address)>) -> Vec<SearchResult> {
    let (mut official, mut best, mut talk, mut more, mut extra) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());

    let front = list.iter().position(|(r, a)| r.is_official && a.is_front_page);
    let wants_talk = query.names_discussions();
    let talks: HashSet<usize> = list
        .iter()
        .enumerate()
        .filter(|(i, (_, a))| *i >= ANSWER_PLACES && a.is_discussion && !wants_talk)
        .map(|(i, _)| i)
        .take(*DISCUSSIONS.end())
        .collect();
    let grouped = DISCUSSIONS.contains(&talks.len());

    let mut per_site: HashMap<String, usize> = HashMap::new();
    for (i, (mut r, address)) in list.into_iter().enumerate() {
        if Some(i) == front {
            r.section = Section::Official;
            *per_site.entry(address.site).or_default() += 1;
            official.push(r);
            continue;
        }
        if grouped && talks.contains(&i) {
            r.section = Section::Discussions;
            talk.push(r);
            continue;
        }
        let count = per_site.entry(address.site).or_default();
        *count += 1;
        if *count > PER_SITE {
            r.section = Section::More;
            extra.push(r);
        } else if best.len() < BEST {
            r.section = Section::Best;
            best.push(r);
        } else {
            r.section = Section::More;
            more.push(r);
        }
    }
    // With little to show, there is nothing to set apart.
    if talk.is_empty() || more.is_empty() && extra.is_empty() {
        for r in more.iter_mut().chain(&mut extra) {
            r.section = Section::Best;
        }
    }
    [official, best, talk, more, extra].concat()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::EngineStage;

    /// Results of one engine, best first: (title, url).
    fn from(engine: &str, list: &[(&str, &str)]) -> Vec<SearchResult> {
        list.iter()
            .enumerate()
            .map(|(i, (title, url))| SearchResult::new(*title, *url, "", engine, EngineStage::Fast, i, 1.0))
            .collect()
    }
    fn urls(query: &str, results: Vec<SearchResult>) -> Vec<String> {
        rank(query, results, &Sites::default()).into_iter().map(|r| r.url).collect()
    }

    #[test]
    fn a_shop_does_not_win_a_search_about_a_forest() {
        let list = from("bing", &[
            ("Amazon.com", "https://www.amazon.com/"),
            ("Amazon rainforest - Britannica", "https://www.britannica.com/place/Amazon-Rainforest"),
        ]);
        let ranked = rank("amazon rainforest", list, &Sites::default());
        assert!(ranked[0].url.contains("britannica"));
        assert!(ranked.iter().all(|r| !r.is_official));
        let list = from("bing", &[
            ("Apple", "https://www.apple.com/"),
            ("Best apple pie recipe", "https://food.test/apple-pie"),
        ]);
        assert!(urls("apple pie recipe", list)[0].contains("food.test"));
    }

    #[test]
    fn the_site_searched_for_comes_first() {
        for (query, want) in [("يوتيوب", "youtube"), ("youtube", "youtube"), ("موقع يوتيوب", "youtube"), ("youtube.com", "youtube")] {
            let mut list = from("brave", &[("YouTube - Wikipedia", "https://en.wikipedia.org/wiki/YouTube")]);
            list.extend(from("bing", &[
                ("YouTube - Wikipedia", "https://en.wikipedia.org/wiki/YouTube"),
                ("Download YouTube", "https://apps.test/youtube"),
                ("YouTube", "https://www.youtube.com/"),
            ]));
            let ranked = rank(query, list, &Sites::default());
            assert!(ranked[0].url.contains(&format!("www.{want}.com")), "{query}");
            assert_eq!(ranked[0].section, Section::Official);
        }
    }

    #[test]
    fn agreement_beats_one_engine_and_twins_count_once() {
        let mut list = from("bing", &[("Page one", "https://one.test/a"), ("Page two", "https://two.test/a")]);
        list.extend(from("brave", &[("Page three", "https://three.test/a"), ("Page two", "https://two.test/a")]));
        assert!(urls("page", list)[0].contains("two.test"));

        let mut list = from("bing", &[("Page x", "https://x.test/"), ("Page y", "https://y.test/")]);
        list.extend(from("duckduckgo", &[("Page x", "https://x.test/")]));
        list.extend(from("brave", &[("Page y", "https://y.test/")]));
        assert!(urls("page", list)[0].contains("y.test"));
    }

    #[test]
    fn words_and_language_count() {
        let list = from("bing", &[
            ("Learn cooking online", "https://a.test/"),
            ("طريقة عمل الكشري المصري", "https://b.test/"),
        ]);
        assert!(urls("طريقه عمل كشري", list)[0].contains("b.test"));
    }

    #[test]
    fn questions_lift_the_encyclopedia() {
        let list = || from("bing", &[
            ("Marie Curie facts", "https://facts.test/marie-curie"),
            ("Marie Curie quotes", "https://quotes.test/marie-curie"),
            ("Marie Curie - Wikipedia", "https://en.wikipedia.org/wiki/Marie_Curie"),
        ]);
        assert!(urls("who is marie curie", list())[0].contains("wikipedia"));
        assert!(!urls("marie curie quotes", list())[0].contains("wikipedia"));
    }

    #[test]
    fn no_site_fills_the_page() {
        let mut list = from("bing", &[
            ("Rust one", "https://big.test/1"), ("Rust two", "https://big.test/2"),
            ("Rust three", "https://big.test/3"), ("Rust four", "https://www.big.test/4"),
        ]);
        list.extend(from("brave", &[("Other", "https://small.test/")]));
        let order = urls("rust", list);
        assert_eq!(order.len(), 5);
        assert!(order[..3].iter().any(|u| u.contains("small.test")));
    }

    #[test]
    fn obeys_the_user_about_sites() {
        let list = from("bing", &[
            ("Guide", "https://spam.test/guide"), ("Guide", "https://sub.spam.test/guide"),
            ("Guide", "https://a.test/guide"), ("Guide", "https://b.test/guide"),
        ]);
        let sites = Sites { preferred: vec!["b.test".into()], hidden: vec!["spam.test".into()] };
        let ranked = rank("guide", list, &sites);
        assert_eq!(ranked.iter().map(|r| r.url.as_str()).collect::<Vec<_>>(), ["https://b.test/guide", "https://a.test/guide"]);
    }

    #[test]
    fn groups_discussions_unless_one_is_the_answer() {
        let mut pages: Vec<(String, String)> = (0..10).map(|i| (format!("Fix a laptop {i}"), format!("https://s{i}.test/"))).collect();
        for (at, n) in [(0, 1), (3, 2), (5, 3)] {
            pages.insert(at, (format!("Fix a laptop? {n}"), format!("https://www.reddit.com/r/{n}")));
        }
        let pages: Vec<(&str, &str)> = pages.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        let ranked = rank("fix a laptop", from("bing", &pages), &Sites::default());
        assert_eq!(ranked.len(), 13);
        assert!(ranked[0].url.contains("reddit"), "the top answer stays on top");
        let parts: Vec<Section> = ranked.iter().map(|r| r.section).collect();
        assert_eq!(parts[..6], [Section::Best; 6]);
        assert_eq!(parts[6..8], [Section::Discussions; 2]);
        assert!(parts[8..].iter().all(|s| *s == Section::More));
        let asked = rank("fix a laptop reddit", from("bing", &pages), &Sites::default());
        assert!(asked.iter().all(|r| r.section != Section::Discussions));
    }
}
