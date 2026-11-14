//! Random documents for the differential: namespaces, attributes, comments,
//! processing instructions, CDATA, entities, `xml:id` attributes (valid,
//! duplicate and invalid), deep and wide shapes, long texts that cross the
//! chunks of a buffer, and documents that do not parse.

use proptest::prelude::*;

/// Where the text of a document comes from.
const TEXT_PIECES: &[&str] = &[
    "a", "b", "cd", " ", "  ", "\n", "\t", "é", "日本", "𝄞", "1", "-", "x y", "<", ">", "&", "\"",
    "'", "\r\n", "\r", "]", "]]", "\u{a0}",
];

/// The predefined entities and character references.
const ENTITIES: &[&str] = &[
    "&amp;",
    "&lt;",
    "&gt;",
    "&quot;",
    "&apos;",
    "&#65;",
    "&#x42;",
    "&#233;",
    "&#x1D11E;",
    "&#10;",
    "&#13;",
];

/// Values of an `xml:id` attribute that are not names.
const INVALID_IDS: &[&str] = &[
    "",
    " ",
    "a b",
    "1",
    "-x",
    "a:b",
    "  id  x  ",
    "ü",
    "x\u{9}z",
];

/// Namespace URIs of a declaration, by prefix.
const URIS: &[[&str; 3]] = &[
    ["", "urn:example:d0", "urn:example:d1"],
    ["urn:example:p", "urn:example:p2", "urn:example:p"],
    ["urn:example:q", "urn:example:q-b", "urn:example:q"],
    ["urn:example:r-a", "urn:example:r-b", "urn:example:r-a"],
];

const PREFIXES: &[&str] = &["", "p", "q", "r"];

/// How an element gets an `xml:id` attribute.
#[derive(Debug, Clone)]
pub enum IdMode {
    None,
    /// A value that no element has yet.
    Fresh,
    /// The value of an earlier element, or a fresh one if there is none.
    Reuse(u8),
    /// A value from [`INVALID_IDS`].
    Invalid(u8),
}

#[derive(Debug, Clone)]
pub struct Element {
    /// 0 for none, 1 for `p`, 2 for `q`, 3 for `r`.
    pub prefix: u8,
    pub name: u8,
    /// A prefix (0 to 3, or 4 for `xml`), a name and a raw value.
    pub attributes: Vec<(u8, u8, String)>,
    /// A prefix (0 to 3) and which URI of its row of [`URIS`].
    pub declarations: Vec<(u8, u8)>,
    pub id: IdMode,
    pub children: Vec<Item>,
}

#[derive(Debug, Clone)]
pub enum Item {
    Element(Box<Element>),
    Text(String),
    /// A text of this many bytes, a pattern repeated.
    BigText(usize, u8),
    Entity(u8),
    Cdata(String),
    Comment(String),
    Pi(u8, Option<String>),
}

#[derive(Debug, Clone)]
pub enum Misc {
    Comment(String),
    Pi(u8, Option<String>),
}

/// A document, or a fragment: a list of items at the top.
#[derive(Debug, Clone)]
pub struct Doc {
    pub fragment: bool,
    pub declaration: bool,
    pub before: Vec<Misc>,
    pub root: Item,
    /// More items after the root of a fragment.
    pub more: Vec<Item>,
    pub after: Vec<Misc>,
}

struct Render {
    out: String,
    next_id: u32,
    ids: Vec<String>,
}

fn escape_text(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '&' => out.push_str("&amp;"),
            '>' => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
}

fn escape_attribute(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
}

/// `text` without what a comment, a CDATA section or a processing
/// instruction cannot hold.
fn clean_comment(text: &str) -> String {
    let mut text = text.replace("--", "- -");
    if text.ends_with('-') {
        text.push(' ');
    }
    text
}

fn clean_cdata(text: &str) -> String {
    text.replace("]]>", "]] >")
}

fn clean_pi(text: &str) -> String {
    text.replace("?>", "? >")
}

impl Render {
    fn misc(&mut self, misc: &Misc) {
        match misc {
            Misc::Comment(text) => {
                self.out.push_str("<!--");
                self.out.push_str(&clean_comment(text));
                self.out.push_str("-->");
            }
            Misc::Pi(target, data) => self.pi(*target, data),
        }
    }

    fn pi(&mut self, target: u8, data: &Option<String>) {
        self.out.push_str(&format!("<?pi{}", target % 3));
        if let Some(data) = data {
            self.out.push(' ');
            self.out.push_str(&clean_pi(data));
        }
        self.out.push_str("?>");
    }

    /// `scope` has a bit for each prefix 1 to 3 that is declared.
    fn item(&mut self, item: &Item, scope: u8, top: bool) {
        match item {
            Item::Text(text) => escape_text(&mut self.out, text),
            Item::BigText(len, seed) => {
                let pattern = ["lorem ", "ipsum<", "é日 ", "dolor&", "\n"][*seed as usize % 5];
                let mut done = 0;
                while done < *len {
                    escape_text(&mut self.out, pattern);
                    done += pattern.len();
                }
            }
            Item::Entity(entity) => self
                .out
                .push_str(ENTITIES[*entity as usize % ENTITIES.len()]),
            Item::Cdata(text) => {
                self.out.push_str("<![CDATA[");
                self.out.push_str(&clean_cdata(text));
                self.out.push_str("]]>");
            }
            Item::Comment(text) => self.misc(&Misc::Comment(text.clone())),
            Item::Pi(target, data) => self.pi(*target, data),
            Item::Element(element) => self.element(element, scope, top),
        }
    }

    fn element(&mut self, element: &Element, scope: u8, top: bool) {
        // the root, and the elements at the top of a fragment, declare p and q
        let mut declarations: Vec<(u8, u8)> = Vec::new();
        if top {
            declarations.push((1, 0));
            declarations.push((2, 0));
        }
        for &(prefix, which) in &element.declarations {
            let prefix = prefix % 4;
            if !declarations.iter().any(|&(p, _)| p == prefix) {
                declarations.push((prefix, which % 3));
            }
        }
        let mut scope = scope;
        for &(prefix, _) in &declarations {
            if prefix != 0 {
                scope |= 1 << prefix;
            }
        }
        let usable = |prefix: u8| prefix == 0 || scope & (1 << prefix) != 0;
        let prefix = if usable(element.prefix % 4) {
            element.prefix % 4
        } else {
            0
        };
        let mut tag = String::new();
        if prefix != 0 {
            tag.push_str(PREFIXES[prefix as usize]);
            tag.push(':');
        }
        tag.push_str(&format!("e{}", element.name % 4));
        self.out.push('<');
        self.out.push_str(&tag);
        for &(declared, which) in &declarations {
            let uri = URIS[declared as usize][which as usize];
            if declared == 0 {
                self.out.push_str(&format!(" xmlns=\"{uri}\""));
            } else {
                self.out
                    .push_str(&format!(" xmlns:{}=\"{uri}\"", PREFIXES[declared as usize]));
            }
        }
        let mut seen: Vec<(u8, u8)> = Vec::new();
        for (attribute_prefix, name, value) in &element.attributes {
            let mut prefix = attribute_prefix % 5;
            if prefix == 4 {
                let name = if name % 2 == 0 { "lang" } else { "space" };
                if seen.contains(&(4, name.len() as u8)) {
                    continue;
                }
                seen.push((4, name.len() as u8));
                self.out.push_str(&format!(" xml:{name}=\""));
                let value = if name == "space" {
                    ["default", "preserve"][value.len() % 2].to_string()
                } else {
                    value.clone()
                };
                escape_attribute(&mut self.out, &value);
                self.out.push('"');
                continue;
            }
            if !usable(prefix) {
                prefix = 0;
            }
            let name = name % 4;
            if seen.contains(&(prefix, name)) {
                continue;
            }
            seen.push((prefix, name));
            self.out.push(' ');
            if prefix != 0 {
                self.out.push_str(PREFIXES[prefix as usize]);
                self.out.push(':');
            }
            self.out.push_str(&format!("a{name}=\""));
            escape_attribute(&mut self.out, value);
            self.out.push('"');
        }
        match &element.id {
            IdMode::None => {}
            IdMode::Fresh => {
                let id = format!("id{}", self.next_id);
                self.next_id += 1;
                self.out.push_str(&format!(" xml:id=\"{id}\""));
                self.ids.push(id);
            }
            IdMode::Reuse(which) => {
                let id = if self.ids.is_empty() {
                    let id = format!("id{}", self.next_id);
                    self.next_id += 1;
                    self.ids.push(id.clone());
                    id
                } else {
                    self.ids[*which as usize % self.ids.len()].clone()
                };
                self.out.push_str(&format!(" xml:id=\"{id}\""));
            }
            IdMode::Invalid(which) => {
                let id = INVALID_IDS[*which as usize % INVALID_IDS.len()];
                self.out.push_str(" xml:id=\"");
                escape_attribute(&mut self.out, id);
                self.out.push('"');
                self.ids.push(id.to_string());
            }
        }
        if element.children.is_empty() {
            self.out.push_str("/>");
            return;
        }
        self.out.push('>');
        for child in &element.children {
            self.item(child, scope, false);
        }
        self.out.push_str("</");
        self.out.push_str(&tag);
        self.out.push('>');
    }
}

impl Doc {
    /// The text of the document, and the `xml:id` values it holds.
    pub fn render(&self) -> (String, Vec<String>) {
        let mut render = Render {
            out: String::new(),
            next_id: 0,
            ids: Vec::new(),
        };
        if self.declaration && !self.fragment {
            render.out.push_str("<?xml version=\"1.0\"?>");
        }
        if !self.fragment {
            for misc in &self.before {
                render.misc(misc);
            }
        }
        // a document has an element as its root; a fragment, any items
        match &self.root {
            Item::Element(_) => render.item(&self.root, 0, true),
            other if self.fragment => render.item(other, 0, true),
            _ => render.out.push_str("<e0/>"),
        }
        if self.fragment {
            for item in &self.more {
                render.item(item, 0, true);
            }
        } else {
            for misc in &self.after {
                render.misc(misc);
            }
        }
        (render.out, render.ids)
    }
}

// ---------------------------------------------------------------------------
// Strategies.

fn text() -> impl Strategy<Value = String> {
    prop::collection::vec(prop::sample::select(TEXT_PIECES), 0..8)
        .prop_map(|pieces| pieces.concat())
}

/// A short text, and now and then one that is longer than 63 bytes, so that
/// the length in front of a value takes more than one byte, and longer than
/// 4,095 bytes, so that it takes three.
fn short_text() -> impl Strategy<Value = String> {
    prop_oneof![
        30 => prop::collection::vec(prop::sample::select(TEXT_PIECES), 0..4)
            .prop_map(|pieces| pieces.concat()),
        2 => (prop::sample::select(TEXT_PIECES), 20usize..160)
            .prop_map(|(piece, times)| piece.repeat(times)),
        1 => (prop::sample::select(TEXT_PIECES), 2000usize..4500)
            .prop_map(|(piece, times)| piece.repeat(times)),
    ]
}

fn pi() -> impl Strategy<Value = (u8, Option<String>)> {
    (0u8..3, prop::option::of(short_text()))
}

fn attribute() -> impl Strategy<Value = (u8, u8, String)> {
    (0u8..5, 0u8..4, short_text())
}

fn declaration() -> impl Strategy<Value = (u8, u8)> {
    (0u8..4, 0u8..3)
}

fn id_mode() -> impl Strategy<Value = IdMode> {
    prop_oneof![
        24 => Just(IdMode::None),
        3 => Just(IdMode::Fresh),
        1 => (0u8..8).prop_map(IdMode::Reuse),
        1 => (0u8..9).prop_map(IdMode::Invalid),
    ]
}

fn leaf() -> impl Strategy<Value = Item> {
    prop_oneof![
        6 => text().prop_map(Item::Text),
        1 => (0u8..16).prop_map(Item::Entity),
        1 => text().prop_map(Item::Cdata),
        1 => text().prop_map(Item::Comment),
        1 => pi().prop_map(|(target, data)| Item::Pi(target, data)),
        3 => element_with(Just(Vec::new())),
    ]
}

/// A few hundred simple children, to cross the steps before a walk back
/// makes its array.
fn wide() -> impl Strategy<Value = Vec<Item>> {
    prop::collection::vec(
        prop_oneof![
            2 => element_with(Just(Vec::new())),
            1 => text().prop_map(Item::Text),
            1 => short_text().prop_map(Item::Comment),
        ],
        58..140,
    )
}

fn element_with(children: impl Strategy<Value = Vec<Item>>) -> impl Strategy<Value = Item> {
    (
        0u8..4,
        0u8..4,
        prop::collection::vec(attribute(), 0..5),
        prop::collection::vec(declaration(), 0..3),
        id_mode(),
        children,
    )
        .prop_map(|(prefix, name, attributes, declarations, id, children)| {
            Item::Element(Box::new(Element {
                prefix,
                name,
                attributes,
                declarations,
                id,
                children,
            }))
        })
}

fn item() -> BoxedStrategy<Item> {
    leaf()
        .prop_recursive(7, 90, 6, |inner| {
            prop_oneof![
                12 => element_with(prop::collection::vec(inner.clone(), 0..6)),
                1 => element_with(wide()),
                1 => (500usize..3500, 0u8..5).prop_map(|(len, seed)| {
                    Item::Element(Box::new(Element {
                        prefix: 0,
                        name: 0,
                        attributes: Vec::new(),
                        declarations: Vec::new(),
                        id: IdMode::None,
                        children: vec![Item::BigText(len, seed)],
                    }))
                }),
                1 => inner,
            ]
        })
        .boxed()
}

/// A chain of elements, each in the next.
fn deep() -> impl Strategy<Value = Item> {
    (30usize..120, 0u8..4).prop_map(|(depth, seed)| {
        let mut item = Item::Text("bottom".to_string());
        for level in (0..depth).rev() {
            let mut children = vec![item];
            if level % 7 == seed as usize {
                children.push(Item::Comment(format!("level {level}")));
            }
            item = Item::Element(Box::new(Element {
                prefix: (level % 3) as u8,
                name: (level % 4) as u8,
                attributes: vec![(0, (level % 4) as u8, format!("v{level}"))],
                declarations: Vec::new(),
                id: IdMode::None,
                children,
            }));
        }
        item
    })
}

fn misc() -> impl Strategy<Value = Vec<Misc>> {
    prop::collection::vec(
        prop_oneof![
            short_text().prop_map(Misc::Comment),
            pi().prop_map(|(target, data)| Misc::Pi(target, data)),
        ],
        0..3,
    )
}

fn root_element() -> BoxedStrategy<Item> {
    prop_oneof![
        24 => element_with(prop::collection::vec(item(), 0..6)).boxed(),
        1 => deep().boxed(),
        1 => element_with(wide()).boxed(),
    ]
    .boxed()
}

/// A document or a fragment that parses, or fails on an `xml:id` value.
pub fn doc() -> BoxedStrategy<Doc> {
    prop_oneof![
        8 => (any::<bool>(), misc(), root_element(), misc()).prop_map(
            |(declaration, before, root, after)| Doc {
                fragment: false,
                declaration,
                before,
                root,
                more: Vec::new(),
                after,
            }
        ),
        1 => (item(), prop::collection::vec(item(), 0..4)).prop_map(|(root, more)| Doc {
            fragment: true,
            declaration: false,
            before: Vec::new(),
            root,
            more,
            after: Vec::new(),
        }),
    ]
    .boxed()
}

/// A way to break the text of a document.
#[derive(Debug, Clone)]
pub struct Corruption {
    pub kind: u8,
    pub at: usize,
}

pub fn corruption() -> impl Strategy<Value = Corruption> {
    (0u8..11, any::<usize>()).prop_map(|(kind, at)| Corruption { kind, at })
}

impl Corruption {
    pub fn apply(&self, xml: &str) -> String {
        let mut at = if xml.is_empty() {
            0
        } else {
            self.at % xml.len()
        };
        while !xml.is_char_boundary(at) {
            at -= 1;
        }
        let (head, tail) = xml.split_at(at);
        match self.kind {
            0 => head.to_string(),
            1 => format!("{head}<{tail}"),
            2 => format!("{head}&bogus;{tail}"),
            3 => format!("{head}</e0>{tail}"),
            4 => format!("{xml}<e0/>"),
            5 => format!("{head}<z:e1 a0=\"1\"/>{tail}"),
            6 => format!("{head}\u{1}{tail}"),
            7 => format!("{head} a0=\"1\" a0=\"2\" {tail}"),
            8 => format!("{head}<e0 xml:id=\"dup\"/><e1 xml:id=\"dup\"/>{tail}"),
            9 => format!("{head}]]>{tail}"),
            _ => format!("{head}<!-- -- -->{tail}"),
        }
    }
}
