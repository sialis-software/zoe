//! The dictionary tab: one entry of a dictionary or lexicon (a Strong's number, a word), with a
//! picker for which dictionary and a box for which entry. Links to dictionaries open here.
//! Self-contained like the other tab types: its own state, messages, update and view.

use crate::fonts;
use crate::history::History;
use crate::shared::{Shared, TabId};
use iced::widget::{button, column, container, pick_list, row, rule, scrollable, space, text, text_input};
use iced::{Element, Length};
use md_editor::{Action, Document};
use std::fmt;
use study_core::{LexiconEntry, ModuleId};

/// A definition as markdown, with the Strong's numbers in it as links to their entries, each named by how its word
/// is romanized: `From H215;`, and in a Strong's dictionary's own entries the bare numbers they cross-refer by (`the
/// same as 2509`), read in the entry's testament (`greek`), except within "of Hebrew (or Chaldee) origin (…)" in a
/// Greek entry, which gives Hebrew numbers. `word` gives the romanization of a number that has an entry (the number
/// itself, when the entry has none); a number with no entry stays as it is.
pub fn linked_definition(text: &str, greek: Option<bool>, mut word: impl FnMut(&str) -> Option<String>) -> String {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let at = |i: usize| chars.get(i).map(|&(_, c)| c);
    let byte = |i: usize| chars.get(i).map_or(text.len(), |&(b, _)| b);
    let mut out = String::with_capacity(text.len());
    let mut plain_from = 0;
    // For each bracket open, whether it gives a Greek word's Hebrew origin.
    let mut hebrew_origin: Vec<bool> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let (b, c) = chars[i];
        match c {
            '(' => {
                let before = text[..b].trim_end().to_lowercase();
                let tail = &before[before.len().saturating_sub(40)..];
                hebrew_origin.push(before.ends_with("origin") && (tail.contains("hebrew") || tail.contains("chaldee")));
            }
            ')' => {
                hebrew_origin.pop();
            }
            _ => {}
        }
        let starts_word = i == 0 || at(i - 1).is_some_and(|p| !p.is_alphanumeric());
        if !starts_word {
            i += 1;
            continue;
        }
        let lettered = matches!(c, 'G' | 'H');
        let from = if lettered { i + 1 } else { i };
        let digits = chars[from..].iter().take_while(|(_, d)| d.is_ascii_digit()).count();
        let end = from + digits;
        // A number on its own: not a part of a larger one (9,200 or 1.5) or of a word (43b).
        let ends_word = at(end).is_none_or(|d| !d.is_alphanumeric()) && !(matches!(at(end), Some(',' | '.')) && at(end + 1).is_some_and(|d| d.is_ascii_digit()));
        let part_of_number = i >= 2 && matches!(at(i - 1), Some(',' | '.')) && at(i - 2).is_some_and(|d| d.is_ascii_digit());
        // A count after a word, as some dictionaries give how often each rendering is used ("love(76)").
        let count = i >= 2 && at(i - 1) == Some('(') && at(i - 2).is_some_and(char::is_alphanumeric);
        let key = if !(1..=4).contains(&digits) || !ends_word || part_of_number {
            None
        } else if lettered {
            Some(text[b..byte(end)].to_string())
        } else if let Some(g) = greek.filter(|_| !count) {
            let hebrew = hebrew_origin.last() == Some(&true) || !g;
            let n: u32 = text[b..byte(end)].parse().unwrap_or(0);
            (n > 0).then(|| format!("{}{n}", if hebrew { 'H' } else { 'G' }))
        } else {
            None
        };
        if let Some(key) = key {
            if let Some(name) = word(&key) {
                let name: String = name.chars().filter(|c| !matches!(c, '[' | ']' | '|')).collect();
                let name = if name.trim().is_empty() { key.clone() } else { name.trim().to_string() };
                out.push_str(&crate::bible_tab::markdown_text(&text[plain_from..b]));
                out.push_str(&format!("[[%{key}|{name}]]"));
                plain_from = byte(end);
            }
            i = end;
            continue;
        }
        i = end.max(i + 1);
    }
    out.push_str(&crate::bible_tab::markdown_text(&text[plain_from..]));
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DictChoice(pub ModuleId, pub String);

impl fmt::Display for DictChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.1)
    }
}

#[derive(Debug, Clone)]
pub enum DictMsg {
    PickModule(DictChoice),
    /// What is typed in the entry box.
    Draft(String),
    /// Look up what is typed.
    Go,
    /// Show one of the entries a search found (by its key).
    Open(String),
    Back,
    /// Say the entry's word aloud.
    Speak(String),
    /// The entry was scrolled this far.
    Scrolled(f32),
    Forward,
    /// Show a verse that has the word (the app decides where, as for any link).
    OpenVerse(scripture::RefRange, ModuleId, Vec<(usize, usize)>),
    /// Something done in a piece of the entry's text (by its name): only what selects or moves is taken.
    Text(String, Action),
    /// A link in the entry's text (to another entry): the app decides where it opens, as for any link.
    Link(study_core::markdown::LinkTarget),
    /// The pointer came onto a link in the entry's text (at this point of the window), or left it.
    LinkHover(Option<(study_core::markdown::LinkTarget, iced::Point)>),
}

/// The most entries a search of the definitions lists.
const SEARCH_LIMIT: usize = 200;

/// Markdown as plain words, for a line of a list: links as their text, emphasis marks and line breaks gone.
fn plain(markdown: &str) -> String {
    let mut out = String::with_capacity(markdown.len());
    let mut chars = markdown.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            // A link's target, after its text: left out.
            ']' if chars.peek() == Some(&'(') => {
                for c in chars.by_ref() {
                    if c == ')' {
                        break;
                    }
                }
            }
            '[' | ']' | '*' | '_' | '#' | '`' | '\\' => {}
            '\n' | '\r' | '\t' => {
                if !out.ends_with(' ') {
                    out.push(' ');
                }
            }
            c => out.push(c),
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub struct DictTab {
    pub id: TabId,
    pub module: ModuleId,
    /// The entry being shown (as asked for), and what the box says.
    pub key: String,
    pub draft: String,
    /// What the dictionary says for `key`, if it has an entry.
    pub entry: Option<LexiconEntry>,
    /// With no entry for `key`, the entries whose definitions hold its words, the likeliest first.
    pub results: Vec<LexiconEntry>,
    /// How far down the entry is scrolled, to put back when the tab is shown again.
    pub scroll: f32,
    /// The entries this tab has shown, as dictionary and key.
    pub history: History<(ModuleId, String)>,
    /// The pieces of the entry as they are selected, by name, with the markdown each was made from.
    texts: std::cell::RefCell<std::collections::HashMap<String, (String, Document)>>,
    /// How each Strong's number a definition refers to is romanized (none: no entry), as looked up.
    words: std::cell::RefCell<std::collections::HashMap<String, Option<String>>>,
}

impl DictTab {
    pub fn new(id: TabId, sh: &Shared, module: ModuleId, key: &str) -> Self {
        let mut tab = DictTab { id, history: History::new((module.clone(), String::new())), module, key: String::new(), draft: String::new(), entry: None, results: Vec::new(), scroll: 0.0, texts: Default::default(), words: Default::default() };
        tab.show(sh, key);
        tab.history = History::new((tab.module.clone(), tab.key.clone()));
        tab
    }

    /// Start the tab's own history over at where it is (a tab made to show a link is not a tab that went there).
    pub fn forget_history(&mut self) {
        self.history = History::new((self.module.clone(), self.key.clone()));
    }

    /// Show `key` of the current dictionary.
    pub fn show(&mut self, sh: &Shared, key: &str) {
        self.look_up(sh, key);
        self.history.go((self.module.clone(), self.key.clone()), |a, b| a == b);
    }

    /// Show `key`, with the history left as it is.
    fn look_up(&mut self, sh: &Shared, key: &str) {
        self.key = key.trim().to_string();
        self.draft = self.key.clone();
        self.entry = (!self.key.is_empty()).then(|| sh.backend.dictionary_entry(&self.module, &self.key)).flatten();
        // Not an entry's key (a Strong's dictionary's are numbers): what it says is searched for in the definitions.
        self.results = if self.entry.is_none() && self.is_search() { sh.backend.search_dictionary(&self.module, &self.key, SEARCH_LIMIT) } else { Vec::new() };
    }

    /// Whether what was asked for is words to search for, not a key: anything but a number (`G25`, `430`).
    fn is_search(&self) -> bool {
        let mut chars = self.key.chars().peekable();
        chars.next_if(|c| c.is_ascii_alphabetic());
        let number = chars.peek().is_some() && chars.all(|c| c.is_ascii_digit());
        !self.key.is_empty() && !number
    }

    /// Show `key` of `module`.
    pub fn open(&mut self, sh: &Shared, module: ModuleId, key: &str) {
        self.module = module;
        self.show(sh, key);
    }

    fn module_name(&self, sh: &Shared) -> String {
        sh.backend
            .dictionaries()
            .into_iter()
            .find(|d| d.id == self.module)
            .map_or_else(|| self.module.0.clone(), |d| d.abbreviation)
    }

    pub fn scroll_id(&self) -> iced::widget::Id {
        iced::widget::Id::from(format!("dict-{}", self.id))
    }

    pub fn title(&self, sh: &Shared) -> String {
        let module = self.module_name(sh);
        if self.key.is_empty() { module } else { format!("{} · {module}", self.key) }
    }

    pub fn update(&mut self, sh: &mut Shared, message: DictMsg) {
        match message {
            DictMsg::PickModule(DictChoice(module, _)) => {
                let key = self.draft.clone();
                self.open(sh, module, &key);
            }
            DictMsg::Draft(draft) => self.draft = draft,
            DictMsg::Scrolled(y) => self.scroll = y,
            DictMsg::Speak(word) => {
                if let Err(why) = crate::speech::speak(&word) {
                    sh.toast(why);
                }
            }
            DictMsg::Back | DictMsg::Forward => {
                let place = if matches!(message, DictMsg::Back) { self.history.back() } else { self.history.forward() }.cloned();
                if let Some((module, key)) = place {
                    self.module = module;
                    self.look_up(sh, &key);
                }
            }
            // Opening a verse is for the workspace to do.
            DictMsg::OpenVerse(..) => {}
            // Following a link is for the workspace to do.
            DictMsg::Link(_) => {}
            // Showing a card for it is for the workspace to do.
            DictMsg::LinkHover(_) => {}
            // The text is read, not written: only what selects or moves is taken.
            DictMsg::Text(name, action) => {
                if matches!(
                    action,
                    Action::Move { .. } | Action::SetCaret { .. } | Action::Select(_) | Action::SelectBetween { .. } | Action::SelectAll | Action::SelectWord(_) | Action::SelectLine(_)
                ) {
                    let mut texts = self.texts.borrow_mut();
                    if let Some((_, doc)) = texts.get_mut(&name) {
                        doc.perform(action);
                    }
                    // One selection at a time: what was selected in another piece is let go of.
                    for (other, (_, doc)) in texts.iter_mut().filter(|(other, _)| **other != name) {
                        let _ = other;
                        let sel = doc.selection();
                        if sel.anchor != sel.head {
                            doc.perform(Action::SetCaret { offset: sel.head, extend: false });
                        }
                    }
                }
            }
            DictMsg::Go => {
                let key = self.draft.clone();
                self.show(sh, &key);
            }
            DictMsg::Open(key) => self.show(sh, &key),
        }
    }

    /// `searched`: the Bible whose verses a Strong's entry lists, if there is one with Strong's numbers.
    /// Every verse of `module` that has a word with this Strong's number, as links, by book.
    fn occurrences<'a>(&self, sh: &Shared, module: &ModuleId, key: &str) -> Element<'a, DictMsg> {
        let verses = sh.strongs_occurrences(module, key);
        if verses.is_empty() {
            return space::vertical().height(0).into();
        }
        let name = sh.module_abbreviation(module);
        let mut out = column![
            rule::horizontal(1),
            text(format!("{} verse{} in {name}", verses.len(), if verses.len() == 1 { "" } else { "s" })).size(14).style(text::secondary),
        ]
        .spacing(10);
        let mut at = 0;
        while at < verses.len() {
            let book = verses[at].range.book;
            let end = at + verses[at..].iter().take_while(|v| v.range.book == book).count();
            let mut links = row![].spacing(10);
            for found in &verses[at..end] {
                let (chapter, verse) = (found.range.chapter, found.range.verses.map_or(0, |v| v.0));
                links = links.push(
                    button(text(format!("{chapter}:{verse}")).size(14))
                        .padding(0)
                        .style(|theme: &iced::Theme, status| {
                            let link = crate::palette::Palette::for_theme(theme).link;
                            let shown = if matches!(status, button::Status::Hovered) { iced::Color { a: 0.8, ..link } } else { link };
                            button::Style { text_color: shown, ..button::Style::default() }
                        })
                        .on_press(DictMsg::OpenVerse(found.range, module.clone(), found.words.clone())),
                );
            }
            out = out.push(column![text(book.name()).size(13).style(text::secondary), links.wrap().vertical_spacing(4)].spacing(3));
            at = end;
        }
        out.into()
    }

    /// The markdown a piece of the entry's text is made from, and whether any of it is selected (for the tests to
    /// look in: the text is drawn by the editor widget, which a search of the screen for words does not look inside).
    #[cfg(test)]
    pub fn piece(&self, name: &str) -> Option<(String, bool)> {
        self.texts.borrow().get(name).map(|(markdown, doc)| (markdown.clone(), doc.selection().anchor != doc.selection().head))
    }

    /// A piece of the entry's text that can be selected and copied: `name` says which, so that its selection
    /// is kept as the tab is drawn again.
    fn selectable<'a>(&self, sh: &Shared, name: &str, markdown: String, size: f32, quiet: bool) -> Element<'a, DictMsg> {
        let doc = {
            let mut texts = self.texts.borrow_mut();
            let kept = texts.entry(name.to_string()).or_insert_with(|| (markdown.clone(), Document::new(&markdown)));
            if kept.0 != markdown {
                *kept = (markdown.clone(), Document::new(&markdown));
            }
            kept.1.clone()
        };
        let name = name.to_string();
        let editor: Element<'a, DictMsg> = crate::live_editor::live_reader(doc, crate::palette::Palette::for_theme(&sh.theme()))
            .reading(true)
            .copy_as(crate::commentary_tab::plain_text)
            .fit_width()
            .height(Length::Shrink)
            .size(size)
            .font(fonts::UI)
            .padding([2.0, 0.0])
            .on_action(move |action| DictMsg::Text(name.clone(), action))
            .follow_links(true)
            .on_link(DictMsg::Link)
            .on_link_hover(DictMsg::LinkHover)
            .into();
        if !quiet {
            return editor;
        }
        container(editor)
            .style(|theme: &iced::Theme| container::Style { text_color: Some(theme.extended_palette().secondary.base.color), ..container::Style::default() })
            .into()
    }

    /// An entry's definition with the other entries it refers to linked, by their romanized words (looked up once each).
    fn linked(&self, sh: &Shared, e: &LexiconEntry) -> String {
        let greek = match e.key.chars().next() {
            Some('G') if sh.backend.strongs_dictionary(&e.key).is_some() => Some(true),
            Some('H') if sh.backend.strongs_dictionary(&e.key).is_some() => Some(false),
            _ => None,
        };
        let mut words = self.words.borrow_mut();
        linked_definition(&e.definition, greek, |key| {
            words
                .entry(key.to_string())
                .or_insert_with(|| sh.backend.lexicon_entry(key).map(|w| if w.transliteration.trim().is_empty() { key.to_string() } else { w.transliteration }))
                .clone()
        })
    }

    /// The entries a search found: each its key, word and transliteration, and the start of its definition; a link to it.
    fn results_view<'a>(&'a self, sh: &Shared) -> Element<'a, DictMsg> {
        let font = sh.settings.text_font();
        let count = match self.results.len() {
            n if n >= SEARCH_LIMIT => format!("The first {n} entries whose definitions have \u{201C}{}\u{201D}", self.key),
            1 => format!("1 entry whose definition has \u{201C}{}\u{201D}", self.key),
            n => format!("{n} entries whose definitions have \u{201C}{}\u{201D}", self.key),
        };
        let mut list = column![text(count).size(14).style(text::secondary)].spacing(4);
        for e in &self.results {
            let mut head = row![text(e.key.clone()).size(12).style(text::secondary).width(52)].spacing(10).align_y(iced::Alignment::End);
            if !e.lemma.is_empty() {
                head = head.push(text(plain(&e.lemma)).size(18).font(font));
            }
            if !e.transliteration.is_empty() {
                head = head.push(text(plain(&e.transliteration)).size(14).font(iced::Font { style: iced::font::Style::Italic, ..font }));
            }
            let gist: String = {
                let p = plain(&e.definition);
                let mut g: String = p.chars().take(160).collect();
                if p.chars().count() > 160 {
                    g.push('\u{2026}');
                }
                g
            };
            let item = column![head, container(text(gist).size(13).font(font).style(text::secondary)).padding(iced::Padding { left: 62.0, ..Default::default() })].spacing(2);
            list = list.push(button(item).padding([6, 8]).width(Length::Fill).style(button::text).on_press(DictMsg::Open(e.key.clone())));
        }
        list.into()
    }

    pub fn view<'a>(&'a self, sh: &'a Shared, searched: Option<&ModuleId>, outer: crate::shared::Outer) -> Element<'a, DictMsg> {
        let choices: Vec<DictChoice> =
            sh.backend.dictionaries().into_iter().map(|d| DictChoice(d.id, d.abbreviation)).collect();
        let current = choices.iter().find(|c| c.0 == self.module).cloned();
        // The same bar as the Bible tab's: a dictionary picker, then the entry wanted.
        let arrow = |icon: crate::icons::Icon, on: bool, tip: String, msg: DictMsg| icon.arrow_button(on, tip, msg);
        let bar = row![
            row![
                arrow(crate::icons::Icon::Back, self.history.can_back() || outer.back, crate::commands::tip("Back", crate::commands::Command::Back), DictMsg::Back),
                arrow(crate::icons::Icon::Forward, self.history.can_forward() || outer.forward, crate::commands::tip("Forward", crate::commands::Command::Forward), DictMsg::Forward),
            ]
            .spacing(4),
            pick_list(choices, current, DictMsg::PickModule),
            container(text_input("Look up…", &self.draft).on_input(DictMsg::Draft).on_submit(DictMsg::Go).size(16).padding([4, 10]))
                .max_width(220)
                .width(Length::Fill),
            button(container(text("Go").size(14)).center_y(Length::Fill)).height(31).padding([0, 14]).style(button::secondary).on_press(DictMsg::Go),
        ]
        .spacing(16)
        .align_y(iced::Center);

        let body: Element<'_, DictMsg> = match (&self.entry, self.key.is_empty()) {
            (Some(e), _) => {
                // Centered, so that a long transliteration wrapping onto two lines sits level with the word and
                // its speaker button rather than hanging above them.
                let mut head = row![].spacing(12).align_y(iced::Alignment::Center);
                if !e.lemma.is_empty() {
                    head = head.push(self.selectable(sh, "lemma", crate::bible_tab::markdown_text(&e.lemma), 34.0, false));
                    if crate::speech::can_say(&e.lemma) {
                        head = head.push(
                            crate::icons::with_tip(
                                button(crate::icons::Icon::Speaker.view(22.0)).padding([2, 6]).style(button::text).on_press(DictMsg::Speak(e.lemma.clone())),
                                "Say the word aloud",
                                iced::widget::tooltip::Position::Bottom,
                            ),
                        );
                    }
                }
                if !e.transliteration.is_empty() {
                    head = head.push(self.selectable(sh, "transliteration", format!("*{}*", crate::bible_tab::markdown_text(&e.transliteration)), 18.0, true));
                }
                let mut entry = column![
                    self.selectable(sh, "key", crate::bible_tab::markdown_text(&e.key), 12.0, true),
                    head,
                    self.selectable(sh, "definition", self.linked(sh, e), 17.0, false),
                ]
                .spacing(10);
                if let Some(module) = searched {
                    entry = entry.push(self.occurrences(sh, module, &e.key));
                }
                entry.into()
            }
            (None, true) => text("Type an entry to look up.").size(14).style(text::secondary).into(),
            (None, false) if !self.results.is_empty() => self.results_view(sh),
            (None, false) if self.is_search() => text(format!("No definition in {} has \u{201C}{}\u{201D}.", self.module_name(sh), self.key))
                .size(15)
                .style(text::secondary)
                .into(),
            (None, false) => text(format!("{} has no entry for \u{201C}{}\u{201D}.", self.module_name(sh), self.key))
                .size(15)
                .style(text::secondary)
                .into(),
        };
        column![
            container(bar).padding([8, 16]),
            rule::horizontal(1),
            scrollable(container(body).padding(24).width(Length::Fill))
                .id(self.scroll_id())
                .on_scroll(|v| DictMsg::Scrolled(v.absolute_offset().y))
                .height(Length::Fill),
            space::vertical().height(0),
        ]
        .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_definition_in_a_list_is_plain_words() {
        assert_eq!(plain("*agape*; from [G25](strongs:G25);\n love, i.e. _affection_"), "agape; from G25; love, i.e. affection");
    }

    #[test]
    fn strongs_numbers_in_a_definition_link_to_their_entries_where_there_are_any() {
        let word = |key: &str| (key != "H9999").then(|| format!("w{key}"));
        assert_eq!(
            linked_definition("From H215; a {luminary} (see G25, not H9999 or xH5 or H12345).", None, word),
            "From [[%H215|wH215]]; a {luminary} (see [[%G25|wG25]], not H9999 or xH5 or H12345)."
        );
        assert_eq!(linked_definition("H1", None, word), "[[%H1|wH1]]");
        assert_eq!(linked_definition("No numbers *here*.", None, word), "No numbers \\*here\\*.");
        assert_eq!(linked_definition("", None, word), "");
        // Outside a Strong's dictionary a bare number is only a number.
        assert_eq!(linked_definition("about 12 miles", None, word), "about 12 miles");
    }

    #[test]
    fn a_strongs_entry_links_the_bare_numbers_it_refers_to_by_their_words() {
        let word = |key: &str| Some(format!("w{key}"));
        // A Hebrew entry's numbers are Hebrew.
        assert_eq!(linked_definition("the same as 2509; bare; Chalak", Some(false), word), "the same as [[%H2509|wH2509]]; bare; Chalak");
        // A Greek entry's are Greek, but those of a Hebrew or Chaldee origin are Hebrew.
        assert_eq!(
            linked_definition("from a compound of 473 and 3408; of Chaldee origin (1123 and 7266); sons", Some(true), word),
            "from a compound of [[%G473|wG473]] and [[%G3408|wG3408]]; of Chaldee origin ([[%H1123|wH1123]] and [[%H7266|wH7266]]); sons"
        );
        // Not a part of a larger number, a word's number, or a count of renderings.
        assert_eq!(linked_definition("9,200 feet, 1.5 ells, (43b), love(76)", Some(true), word), "9,200 feet, 1.5 ells, (43b), love(76)");
        // A number with no entry stays.
        assert_eq!(linked_definition("compare 99", Some(true), |_: &str| None), "compare 99");
    }
}
