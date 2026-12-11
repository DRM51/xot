//! Whitespace stripping while a tree is made: a parse, or a copy of a
//! document, leaves out the text nodes of whitespace only under the elements
//! that a [`WhitespaceStripping`] names.

use crate::id::NameId;
use crate::xotdata::Xot;

/// Which elements lose their text nodes of whitespace only, as
/// [`Xot::parse_with_stripping`], [`Xot::parse_bytes_with_stripping`] and
/// [`Xot::copy_with_stripping`] ask it.
///
/// A text node is left out if it is a child of an element that
/// [`WhitespaceStripping::strips`] names, and every character of it is a
/// space, a tab, a carriage return or a newline, and no `xml:space`
/// attribute with the value `preserve` is on that element or on an element
/// around it, unless an `xml:space` attribute with the value `default` is on
/// an element closer to it. An `xml:space` attribute with another value
/// changes nothing. The text node is the one the tree would have: the text,
/// the CDATA sections and the references next to each other, as one.
///
/// It is asked once per name for each tree that is made, so what it says has
/// to depend on the name only.
///
/// ```rust
/// use xot::{ParseOptions, WhitespaceStripping, Xot};
///
/// struct All;
///
/// impl WhitespaceStripping for All {
///     fn strips(&self, _namespace: &str, _local_name: &str) -> bool {
///         true
///     }
/// }
///
/// let mut xot = Xot::new();
/// let xml = "<a>\n  <b> </b>\n  <c xml:space='preserve'> </c>\n</a>";
/// let document = xot.parse_with_stripping(xml, ParseOptions::new(), &All)?;
/// assert_eq!(
///     xot.to_string(document)?,
///     "<a><b/><c xml:space=\"preserve\"> </c></a>"
/// );
/// # Ok::<(), xot::Error>(())
/// ```
pub trait WhitespaceStripping {
    /// Whether the text nodes of whitespace only that are children of an
    /// element with this name are left out: `namespace` is its namespace URI,
    /// empty for no namespace, and `local_name` its local name.
    fn strips(&self, namespace: &str, local_name: &str) -> bool;

    /// Whether the text nodes of whitespace only that are children of the
    /// document node of a fragment are left out. A document has none.
    fn strips_fragment_root(&self) -> bool {
        false
    }
}

/// What a tree that is being made does with text of whitespace only: a parse
/// without stripping keeps it all, with no cost ([`KeepText`]), and a parse
/// or a copy with stripping asks a [`StripText`].
pub(crate) trait TextFilter {
    /// Whether text can be left out at all; when not, the other methods are
    /// never called.
    const STRIPS: bool;

    /// An element named `name_id` was opened, with an `xml:space` attribute
    /// of the value `preserve` (`Some(true)`), `default` (`Some(false)`), or
    /// none or another value (`None`).
    fn open(&mut self, xot: &Xot, name_id: NameId, space: Option<bool>);

    /// The element that was opened last is closed.
    fn close(&mut self);

    /// Whether text of whitespace only in the element that was opened last,
    /// or in the document node, is left out.
    fn strips_here(&self) -> bool;
}

/// Keeps every text node.
pub(crate) struct KeepText;

impl TextFilter for KeepText {
    const STRIPS: bool = false;

    #[inline(always)]
    fn open(&mut self, _xot: &Xot, _name_id: NameId, _space: Option<bool>) {}

    #[inline(always)]
    fn close(&mut self) {}

    #[inline(always)]
    fn strips_here(&self) -> bool {
        false
    }
}

/// Leaves out text of whitespace only where a [`WhitespaceStripping`] says.
pub(crate) struct StripText<'s> {
    stripping: &'s dyn WhitespaceStripping,
    /// What `stripping` said for each name id seen so far: 0 not asked yet,
    /// 1 keeps, 2 strips.
    decisions: Vec<u8>,
    /// For the document node and each open element, the innermost last:
    /// whether its text of whitespace only is left out, and whether
    /// `xml:space` says `preserve` there.
    open: Vec<(bool, bool)>,
}

impl<'s> StripText<'s> {
    /// The filter of a tree whose document node is the root of a fragment
    /// (`fragment`) or of a document.
    pub(crate) fn new(stripping: &'s dyn WhitespaceStripping, fragment: bool) -> Self {
        let root = fragment && stripping.strips_fragment_root();
        StripText {
            stripping,
            decisions: Vec::new(),
            open: vec![(root, false)],
        }
    }

    fn decide(&mut self, xot: &Xot, name_id: NameId) -> bool {
        let index = name_id.0 as usize;
        if index >= self.decisions.len() {
            self.decisions.resize(index + 1, 0);
        }
        match self.decisions[index] {
            0 => {
                let (local_name, namespace) = xot.name_ns_str(name_id);
                let strips = self.stripping.strips(namespace, local_name);
                self.decisions[index] = if strips { 2 } else { 1 };
                strips
            }
            decision => decision == 2,
        }
    }
}

impl TextFilter for StripText<'_> {
    const STRIPS: bool = true;

    fn open(&mut self, xot: &Xot, name_id: NameId, space: Option<bool>) {
        let preserve = match space {
            Some(preserve) => preserve,
            None => self.open.last().is_some_and(|&(_, preserve)| preserve),
        };
        let strips = !preserve && self.decide(xot, name_id);
        self.open.push((strips, preserve));
    }

    fn close(&mut self) {
        self.open.pop();
    }

    #[inline]
    fn strips_here(&self) -> bool {
        self.open.last().is_some_and(|&(strips, _)| strips)
    }
}

/// The value of an `xml:space` attribute as [`TextFilter::open`] takes it.
#[inline]
pub(crate) fn xml_space(value: &str) -> Option<bool> {
    match value {
        "preserve" => Some(true),
        "default" => Some(false),
        _ => None,
    }
}

/// Whether `text` is whitespace only: spaces, tabs, carriage returns and
/// newlines (<https://www.w3.org/TR/xml/#NT-S>).
#[inline]
pub(crate) fn is_whitespace(text: &str) -> bool {
    text.bytes()
        .all(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
}
