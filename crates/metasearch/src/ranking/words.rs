//! What was searched for, and how well a result's text matches it.

use std::collections::HashSet;

/// Words that say nothing about the subject.
const COMMON: &[&str] = &[
    "the", "a", "an", "of", "in", "on", "to", "for", "and", "or", "is", "are", "was", "how", "what", "who", "why",
    "when", "where", "which", "do", "does", "i", "my", "with", "from", "by", "at", "it",
    "في", "من", "علي", "الي", "عن", "مع", "او", "هو", "هي", "ما", "ماذا", "كيف", "ازاي", "ايه", "مين", "فين",
    "امتي", "ليه", "يعني", "هل", "لماذا", "متي", "اين", "انا", "ده", "دي", "و",
];

/// Words that mean a site is wanted, rather than something to read.
const SITE_WORDS: &[&str] = &[
    "official", "website", "site", "homepage", "login", "download", "app", "موقع", "رسمي", "تحميل",
    "تنزيل", "دخول", "تسجيل", "برنامج", "تطبيق",
];

const QUESTIONS: &[&str] = &[
    "who is", "who was", "who are", "what is", "what are", "what was", "whats", "define", "meaning of", "definition",
    "مين هو", "مين هي", "من هو", "من هي", "ما هو", "ما هي", "ماهو", "ماهي", "يعني ايه", "ايه هو", "ايه هي", "معني",
    "تعريف", "مين",
];

const DISCUSSIONS: &[&str] = &["reddit", "ريديت", "quora", "كورا", "stackoverflow", "forum", "forums", "منتدي"];

pub struct Query {
    /// Every word, normalized.
    pub all: Vec<String>,
    /// The words that matter.
    subject: Vec<String>,
    /// The words without those that ask for a site.
    pub name: Vec<String>,
    pub asks_for_site: bool,
    pub is_question: bool,
    arabic: bool,
}

impl Query {
    pub fn new(text: &str) -> Self {
        let all = split(text);
        let subject: Vec<String> = all.iter().filter(|w| !COMMON.contains(&w.as_str())).cloned().collect();
        let name: Vec<String> = all.iter().filter(|w| !SITE_WORDS.contains(&w.as_str())).cloned().collect();
        let spaced = format!("{} ", all.join(" "));
        Self {
            is_question: QUESTIONS.iter().any(|q| spaced.starts_with(&format!("{q} "))),
            asks_for_site: !name.is_empty() && name.len() < all.len(),
            subject: if subject.is_empty() { all.clone() } else { subject },
            arabic: script(text).0,
            name,
            all,
        }
    }

    pub fn names_discussions(&self) -> bool {
        self.all.iter().any(|w| DISCUSSIONS.contains(&w.as_str()))
    }

    /// From 0 to 1.
    pub fn found_in(&self, title: &str, snippet: &str, host: &str) -> f64 {
        if self.subject.is_empty() {
            return 0.0;
        }
        let in_title = split(title);
        let mut head: HashSet<String> = in_title.iter().cloned().collect();
        head.extend(split(host));
        let body: HashSet<String> = split(snippet).into_iter().collect();
        let share = |found: &dyn Fn(&str) -> bool| {
            self.subject.iter().filter(|w| found(w)).count() as f64 / self.subject.len() as f64
        };
        let head_share = share(&|w| has(&head, w));
        let any_share = share(&|w| has(&head, w) || has(&body, w));
        let phrase = format!(" {} ", in_title.join(" ")).contains(&format!(" {} ", self.subject.join(" ")));
        0.65 * head_share + 0.25 * any_share + if phrase { 0.10 } else { 0.0 }
    }

    /// 1 when the result can be read by someone who wrote this, 0 when not.
    pub fn same_language(&self, title: &str, snippet: &str) -> f64 {
        let (arabic, latin) = script(&format!("{title} {snippet}"));
        let same = if self.arabic { arabic } else { latin };
        f64::from(u8::from(same))
    }
}

/// Whether most letters are Arabic, and whether most are Latin.
fn script(text: &str) -> (bool, bool) {
    let letters = text.chars().filter(|c| c.is_alphabetic());
    let (mut arabic, mut latin, mut all) = (0, 0, 0);
    for c in letters {
        all += 1;
        arabic += usize::from(('\u{600}'..='\u{6ff}').contains(&c));
        latin += usize::from(c < '\u{250}');
    }
    (arabic * 3 > all && all > 0, latin * 2 >= all)
}

/// The word itself, or a longer form of it ("recipe" in "recipes").
fn has(words: &HashSet<String>, word: &str) -> bool {
    words.contains(word)
        || word.chars().count() >= 4
            && words.iter().any(|w| w.starts_with(word) && w.chars().count() <= word.chars().count() + 3)
}

/// Lower-case words, with the spellings of Arabic letters that people mix made the same.
pub fn split(text: &str) -> Vec<String> {
    text.to_lowercase()
        .chars()
        .filter(|c| !matches!(c, '\u{64b}'..='\u{652}' | '\u{640}' | '\'' | '’'))
        .map(|c| match c {
            'أ' | 'إ' | 'آ' => 'ا',
            'ة' => 'ه',
            'ى' => 'ي',
            c => c,
        })
        .collect::<String>()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| match w.strip_prefix("ال") {
            Some(rest) if rest.chars().count() >= 3 => rest.to_string(),
            _ => w.to_string(),
        })
        .collect()
}
