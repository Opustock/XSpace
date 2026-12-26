// Copyright 2026 Debi Kurnia
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! QuickTime and XMP carry the same three values in different forms.

use super::{Metadata, atom};

fn item(tag: &[u8; 4], text: &str) -> Vec<u8> {
    // Type 1 is UTF-8; locale 0 is the default.
    let data = atom(b"data", &[&1u32.to_be_bytes(), &[0; 4], text.as_bytes()]);
    atom(tag, &[&data])
}

pub(super) fn user_data(handler: &[u8], items: &[u8], row: &Metadata) -> Vec<u8> {
    let title = item(b"\xa9nam", &row.title);
    let description = item(b"\xa9des", &row.description);
    let list = atom(b"ilst", &[items, &title, &description]);
    let handler = atom(b"hdlr", &[handler]);
    let meta = atom(b"meta", &[&[0; 4], &handler, &list]);
    // This field has a 16-bit byte count and a language code, not a data atom.
    let len = (row.description.len() as u16).to_be_bytes();
    let info = atom(b"\xa9inf", &[&len, &[0; 2], row.description.as_bytes()]);
    atom(b"udta", &[&meta, &info])
}

pub(super) fn keys(row: &Metadata) -> Vec<u8> {
    let values = [
        ("com.apple.quicktime.description", &row.description),
        ("com.apple.quicktime.displayname", &row.title),
        ("com.apple.quicktime.keywords", &row.keywords),
    ];
    let mut names = Vec::new();
    let mut items = Vec::new();
    for (i, (key, value)) in values.iter().enumerate() {
        names.extend(atom(b"mdta", &[key.as_bytes()]));
        items.extend(item(&(i as u32 + 1).to_be_bytes(), value));
    }
    let handler = atom(b"hdlr", &[&[0; 8], b"mdta", &[0; 12]]);
    let count = (values.len() as u32).to_be_bytes();
    let keys = atom(b"keys", &[&[0; 4], &count, &names]);
    let list = atom(b"ilst", &[&items]);
    // Unlike udta/meta, this QuickTime meta has no version and flags.
    atom(b"meta", &[&handler, &keys, &list])
}

fn text(out: &mut String, value: &str) {
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\r' => out.push_str("&#13;"),
            _ => out.push(c),
        }
    }
}

pub(super) fn xmp(row: &Metadata) -> Vec<u8> {
    const XMP: [u8; 16] = 0xbe7acfcb_97a9_42e8_9c71_999491e3afacu128.to_be_bytes();
    let mut xml = String::from(concat!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n",
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/">"#,
        r##"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">"##,
        r#"<rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/" "#,
        r#"xmlns:pdf="http://ns.adobe.com/pdf/1.3/">"#,
        r#"<dc:title><rdf:Alt><rdf:li xml:lang="x-default">"#,
    ));
    text(&mut xml, &row.title);
    xml.push_str("</rdf:li></rdf:Alt></dc:title>");
    xml.push_str(r#"<dc:description><rdf:Alt><rdf:li xml:lang="x-default">"#);
    text(&mut xml, &row.description);
    xml.push_str("</rdf:li></rdf:Alt></dc:description><dc:subject><rdf:Bag>");
    for word in row.keywords() {
        xml.push_str("<rdf:li>");
        text(&mut xml, word);
        xml.push_str("</rdf:li>");
    }
    xml.push_str("</rdf:Bag></dc:subject><pdf:Keywords>");
    text(&mut xml, &row.keywords);
    xml.push_str("</pdf:Keywords></rdf:Description></rdf:RDF></x:xmpmeta>\n<?xpacket end=\"w\"?>");
    atom(b"uuid", &[&XMP, xml.as_bytes()])
}
