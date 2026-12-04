//! Home's own cards (Rekindle Launcher's take on PCL2's custom home page): a `home.toml` of cards,
//! each a title, some text, an icon and buttons that open a page or copy a text, drawn under the
//! home banner. The file comes from 复活企划 (announcements for every player, [`REKINDLE_URL`]),
//! from the player's own file ([`own_file`]), or from an address the player gives; or there are
//! none. A file fetched once is kept, so the cards stay when the network doesn't answer.
//!
//! ```toml
//! [[card]]
//! title = "公告"
//! icon = "notes"
//! accent = true
//! text = """
//! 第一段。
//!
//! - 一个要点
//! - 另一个要点
//! """
//! [[card.button]]
//! label = "打开 Wiki"
//! url = "https://wiki.bilimv.cn"
//! [[card.button]]
//! label = "复制群号"
//! copy = "362344872"
//! ```
use crate::i18n::tr;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::PathBuf;

/// 复活企划's home page, for every player who keeps the default source: a file on the launcher's
/// repository, so the team updates it with a commit.
pub const REKINDLE_URL: &str =
    "https://raw.githubusercontent.com/rianfalltwilight-lab/horizon/main/launcher/rekindle-home.toml";
/// Larger than any home page should be.
const MAX_BYTES: u64 = 256 << 10;
const MAX_CARDS: usize = 20;
const MAX_BUTTONS: usize = 4;
const MAX_TITLE: usize = 80;
const MAX_TEXT: usize = 4000;
const MAX_LABEL: usize = 40;

/// The icons a card may name: the launcher's own, those that fit a card.
pub const ICONS: [&str; 21] = [
    "book-open",
    "bug",
    "clock",
    "download",
    "folder",
    "gamepad",
    "globe",
    "heart",
    "home",
    "image",
    "info-box",
    "map",
    "message",
    "notes",
    "package",
    "play",
    "qq",
    "server",
    "star",
    "user",
    "zap",
];

/// Where Home's cards come from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "url")]
pub enum Source {
    /// 复活企划's page ([`REKINDLE_URL`]).
    #[default]
    Rekindle,
    /// The player's own file ([`own_file`]).
    File,
    /// A page at this address (`https://`).
    Url(String),
    /// No cards.
    Off,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Home {
    pub cards: Vec<Card>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub title: String,
    /// Paragraphs, in order.
    pub blocks: Vec<Block>,
    /// One of [`ICONS`].
    pub icon: Option<&'static str>,
    /// Drawn in the accent colour: the card that matters most.
    pub accent: bool,
    pub buttons: Vec<Button>,
}

/// A paragraph of a card's text: blank lines part them, and lines that start with `- ` are a list.
#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Text(String),
    List(Vec<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Button {
    pub label: String,
    pub action: Action,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Opens this `http(s)://` address in the browser.
    Open(String),
    /// Copies this text.
    Copy(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileForm {
    #[serde(default)]
    card: Vec<CardForm>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CardForm {
    title: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    icon: Option<String>,
    #[serde(default)]
    accent: bool,
    #[serde(default)]
    button: Vec<ButtonForm>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ButtonForm {
    label: String,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    copy: Option<String>,
}

/// Reads a home page, or says what is wrong with it (where, in its words).
pub fn parse(text: &str) -> Result<Home, String> {
    let form: FileForm = toml::from_str(text).map_err(|e| e.to_string())?;
    if form.card.len() > MAX_CARDS {
        return Err(format!("{} cards, at most {MAX_CARDS}", form.card.len()));
    }
    let cards = form
        .card
        .into_iter()
        .enumerate()
        .map(|(i, c)| card(c).map_err(|e| format!("card {}: {e}", i + 1)))
        .collect::<Result<_, _>>()?;
    Ok(Home { cards })
}

fn card(c: CardForm) -> Result<Card, String> {
    let title = c.title.trim().to_owned();
    if title.is_empty() || title.chars().count() > MAX_TITLE {
        return Err(format!("a title of 1 to {MAX_TITLE} characters"));
    }
    if c.text.chars().count() > MAX_TEXT {
        return Err(format!("its text is over {MAX_TEXT} characters"));
    }
    let icon = match c.icon.as_deref() {
        None => None,
        Some(name) => Some(
            *ICONS
                .iter()
                .find(|i| **i == name)
                .ok_or_else(|| format!("no icon {name:?}: one of {}", ICONS.join(", ")))?,
        ),
    };
    if c.button.len() > MAX_BUTTONS {
        return Err(format!("{} buttons, at most {MAX_BUTTONS}", c.button.len()));
    }
    let buttons = c.button.into_iter().map(button).collect::<Result<_, _>>()?;
    Ok(Card {
        title,
        blocks: blocks(&c.text),
        icon,
        accent: c.accent,
        buttons,
    })
}

fn button(b: ButtonForm) -> Result<Button, String> {
    let label = b.label.trim().to_owned();
    if label.is_empty() || label.chars().count() > MAX_LABEL {
        return Err(format!("a button's label is 1 to {MAX_LABEL} characters"));
    }
    let action = match (b.url, b.copy) {
        (Some(url), None) => {
            let url = url.trim().to_owned();
            let web = url.starts_with("https://") || url.starts_with("http://");
            if !web || url.chars().any(char::is_whitespace) {
                return Err(format!("{url:?} is not an http(s):// address"));
            }
            Action::Open(url)
        }
        (None, Some(copy)) if !copy.is_empty() => Action::Copy(copy),
        _ => return Err(format!("{label}: either url or copy")),
    };
    Ok(Button { label, action })
}

/// A card's text as paragraphs and lists.
fn blocks(text: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let mut para: Vec<&str> = Vec::new();
    let mut list: Vec<String> = Vec::new();
    let flush = |para: &mut Vec<&str>, list: &mut Vec<String>, out: &mut Vec<Block>| {
        if !para.is_empty() {
            out.push(Block::Text(para.join("\n")));
            para.clear();
        }
        if !list.is_empty() {
            out.push(Block::List(std::mem::take(list)));
        }
    };
    for line in text.lines().map(str::trim) {
        if line.is_empty() {
            flush(&mut para, &mut list, &mut out);
        } else if let Some(item) = line.strip_prefix("- ") {
            if !para.is_empty() {
                out.push(Block::Text(para.join("\n")));
                para.clear();
            }
            list.push(item.trim().to_owned());
        } else {
            if !list.is_empty() {
                out.push(Block::List(std::mem::take(&mut list)));
            }
            para.push(line);
        }
    }
    flush(&mut para, &mut list, &mut out);
    out
}

/// The player's own home page, which they edit.
pub fn own_file() -> PathBuf {
    crate::backend::data_dir().join("home.toml")
}

/// Where the page fetched last from an address is kept, for when the network doesn't answer.
fn kept_file() -> PathBuf {
    crate::backend::data_dir().join("home-fetched.toml")
}

/// Writes a starting point for the player's own file, unless they have one.
pub fn create_own_file() -> Result<PathBuf, String> {
    let path = own_file();
    if !path.exists() {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        std::fs::write(&path, template()).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(path)
}

/// The starting file: one card that says how the file works, in the player's language.
fn template() -> String {
    let quote = |s: &str| toml::Value::String(s.to_owned()).to_string();
    format!(
        "# {comment}\n# {icons}: {list}\n\n[[card]]\ntitle = {title}\nicon = \"star\"\naccent = true\ntext = {text}\n\n[[card.button]]\nlabel = {label}\nurl = \"{wiki}\"\n",
        comment = tr("Rekindle Launcher's home page: every [[card]] is a card under the banner."),
        icons = tr("Icons"),
        list = ICONS.join(", "),
        title = quote(tr("My home page")),
        text = quote(tr(
            "Edit this file, then press Reload in Settings. A blank line starts a paragraph; lines that start with - make a list."
        )),
        label = quote(tr("Open the wiki")),
        wiki = crate::backend::WIKI_URL,
    )
}

/// The cards `source` gives: None when it gives none (off, or 复活企划's page isn't there).
/// A page fetched from an address is kept and is the answer when the address can't be read.
pub fn load(source: &Source) -> Result<Option<Home>, String> {
    let url = match source {
        Source::Off => return Ok(None),
        Source::File => {
            let path = own_file();
            let text = match std::fs::read_to_string(&path) {
                Ok(text) => text,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(format!("{}: {e}", path.display())),
            };
            return parse(&text).map(Some);
        }
        Source::Rekindle => REKINDLE_URL,
        // Address chosen, nothing typed yet.
        Source::Url(url) if url.trim().is_empty() => return Ok(None),
        Source::Url(url) if !url.starts_with("https://") && !url.starts_with("http://") => {
            return Err(format!("{url:?} is not an http(s):// address"));
        }
        Source::Url(url) => url.as_str(),
    };
    let kept = kept_file();
    match fetch(url) {
        Ok(Some(text)) => {
            let home = parse(&text)?;
            let _ = std::fs::write(&kept, format!("# {url}\n{text}"));
            Ok(Some(home))
        }
        // 复活企划's page not published (yet): no cards, and nothing to complain about.
        Ok(None) if *source == Source::Rekindle => Ok(None),
        Ok(None) => Err(format!("{url} answered 404")),
        Err(e) => match std::fs::read_to_string(&kept)
            .ok()
            .and_then(|t| t.strip_prefix(&format!("# {url}\n")).map(str::to_owned))
        {
            Some(text) => parse(&text).map(Some),
            None if *source == Source::Rekindle => Ok(None),
            None => Err(e),
        },
    }
}

fn fetch(url: &str) -> Result<Option<String>, String> {
    let Some(response) = crate::backend::get_unless_missing(url)? else {
        return Ok(None);
    };
    let mut text = String::new();
    response
        .into_reader()
        .take(MAX_BYTES)
        .read_to_string(&mut text)
        .map_err(|e| format!("{url}: {e}"))?;
    Ok(Some(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_reads_as_its_cards() {
        let home = parse(
            r#"
            [[card]]
            title = "公告"
            icon = "notes"
            accent = true
            text = """
            第一段，
            还是第一段。

            - 一
            - 二
            最后一段。
            """
            [[card.button]]
            label = "Wiki"
            url = "https://wiki.bilimv.cn"
            [[card.button]]
            label = "复制群号"
            copy = "362344872"

            [[card]]
            title = "Second"
            "#,
        )
        .unwrap();
        assert_eq!(home.cards.len(), 2);
        let c = &home.cards[0];
        assert_eq!(
            (c.title.as_str(), c.icon, c.accent),
            ("公告", Some("notes"), true)
        );
        assert_eq!(
            c.blocks,
            vec![
                Block::Text("第一段，\n还是第一段。".into()),
                Block::List(vec!["一".into(), "二".into()]),
                Block::Text("最后一段。".into()),
            ]
        );
        assert_eq!(
            c.buttons[0].action,
            Action::Open("https://wiki.bilimv.cn".into())
        );
        assert_eq!(c.buttons[1].action, Action::Copy("362344872".into()));
        assert!(home.cards[1].blocks.is_empty());
    }

    #[test]
    fn what_a_page_may_not_do_is_refused_with_where() {
        for (text, says) in [
            ("[[card]]\ntitle = \"\"", "card 1"),
            ("[[card]]\ntitle = \"a\"\nicon = \"skull\"", "no icon"),
            (
                "[[card]]\ntitle = \"a\"\n[[card.button]]\nlabel = \"x\"\nurl = \"javascript:alert(1)\"",
                "not an http",
            ),
            (
                "[[card]]\ntitle = \"a\"\n[[card.button]]\nlabel = \"x\"\nurl = \"https://a\"\ncopy = \"b\"",
                "either url or copy",
            ),
            ("[[card]]\ntitle = \"a\"\ncolour = \"red\"", "colour"),
        ] {
            let e = parse(text).unwrap_err();
            assert!(e.contains(says), "{text}: {e}");
        }
    }

    /// 复活企划's page, which every player reads ([`REKINDLE_URL`]): a mistake in it is caught here.
    #[test]
    fn rekindles_page_is_a_valid_page() {
        let home = parse(include_str!("../rekindle-home.toml")).unwrap();
        assert!(!home.cards.is_empty());
    }

    #[test]
    fn the_starting_file_is_a_valid_page() {
        let home = parse(&template()).unwrap();
        assert_eq!(home.cards.len(), 1);
        assert_eq!(home.cards[0].icon, Some("star"));
    }

    #[test]
    fn sources_keep_their_address_in_settings() {
        let url = Source::Url("https://example.org/home.toml".into());
        let json = serde_json::to_string(&url).unwrap();
        assert_eq!(serde_json::from_str::<Source>(&json).unwrap(), url);
        assert_eq!(
            serde_json::from_str::<Source>(r#"{"kind":"off"}"#).unwrap(),
            Source::Off
        );
    }
}
