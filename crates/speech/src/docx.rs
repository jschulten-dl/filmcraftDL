//! The plain text of a Word document (`.docx`), for Google Meet transcripts that Google Drive
//! downloads in that format.
//!
//! A `.docx` file is a ZIP archive (APPNOTE.TXT, the public ZIP specification) whose body is the
//! WordprocessingML part `word/document.xml` (ECMA-376). [`text`] finds that part through the
//! archive's central directory, inflates it with FilmCraft's own DEFLATE decoder and turns it into
//! lines: one per paragraph (`w:p`), with the text runs (`w:t`) joined, `w:tab` as a tab and `w:br`
//! as a line break. Formatting, tables of contents, headers and footers are left out.
//!
//! Every byte is hostile: offsets and sizes are checked against the file, the inflated size is
//! capped, ZIP64 and encrypted entries are refused, and nothing panics.

/// Largest inflated `word/document.xml` accepted.
pub const MAX_XML: usize = 256 * 1024 * 1024;

const BODY: &[u8] = b"word/document.xml";

fn u16_at(b: &[u8], at: usize) -> Option<usize> {
    let s = b.get(at..at.checked_add(2)?)?;
    Some(usize::from(u16::from_le_bytes([*s.first()?, *s.get(1)?])))
}

fn u32_at(b: &[u8], at: usize) -> Option<usize> {
    let s = b.get(at..at.checked_add(4)?)?;
    let v = u32::from_le_bytes([*s.first()?, *s.get(1)?, *s.get(2)?, *s.get(3)?]);
    usize::try_from(v).ok()
}

/// Whether the bytes start like a ZIP archive (and so may be a `.docx`).
pub fn is_zip(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK\x03\x04")
}

/// The raw (still compressed) `word/document.xml`: (compression method, data, uncompressed size).
fn body_entry(zip: &[u8]) -> Result<(usize, &[u8], usize), String> {
    // End of central directory: 22 bytes plus a comment of up to 65 535 bytes, at the end.
    let lowest = zip.len().saturating_sub(22 + 65_535);
    let eocd = (lowest..=zip.len().saturating_sub(22))
        .rev()
        .find(|&i| zip.get(i..i + 4) == Some(b"PK\x05\x06".as_slice()))
        .ok_or("not a ZIP archive (no central directory)")?;
    let entries = u16_at(zip, eocd + 10).ok_or("truncated ZIP directory")?;
    let mut at = u32_at(zip, eocd + 16).ok_or("truncated ZIP directory")?;
    for _ in 0..entries {
        if zip.get(at..at.saturating_add(4)) != Some(b"PK\x01\x02".as_slice()) {
            return Err("damaged ZIP directory".into());
        }
        let flags = u16_at(zip, at + 8).ok_or("truncated ZIP directory")?;
        let method = u16_at(zip, at + 10).ok_or("truncated ZIP directory")?;
        let packed = u32_at(zip, at + 20).ok_or("truncated ZIP directory")?;
        let size = u32_at(zip, at + 24).ok_or("truncated ZIP directory")?;
        let name_len = u16_at(zip, at + 28).ok_or("truncated ZIP directory")?;
        let extra_len = u16_at(zip, at + 30).ok_or("truncated ZIP directory")?;
        let comment_len = u16_at(zip, at + 32).ok_or("truncated ZIP directory")?;
        let local = u32_at(zip, at + 42).ok_or("truncated ZIP directory")?;
        let name = zip.get(at + 46..at + 46 + name_len).ok_or("truncated ZIP directory")?;
        if name == BODY {
            if flags & 1 != 0 {
                return Err("the document is encrypted".into());
            }
            if packed == 0xFFFF_FFFF || size == 0xFFFF_FFFF {
                return Err("the document is too large (ZIP64)".into());
            }
            if zip.get(local..local.saturating_add(4)) != Some(b"PK\x03\x04".as_slice()) {
                return Err("damaged ZIP entry".into());
            }
            let lname = u16_at(zip, local + 26).ok_or("damaged ZIP entry")?;
            let lextra = u16_at(zip, local + 28).ok_or("damaged ZIP entry")?;
            let start = local.checked_add(30 + lname + lextra).ok_or("damaged ZIP entry")?;
            let data = zip.get(start..start.checked_add(packed).ok_or("damaged ZIP entry")?).ok_or("truncated ZIP entry")?;
            return Ok((method, data, size));
        }
        at = at.checked_add(46 + name_len + extra_len + comment_len).ok_or("damaged ZIP directory")?;
    }
    Err("not a Word document (no word/document.xml)".into())
}

/// The text of a `.docx` file, one line per paragraph.
pub fn text(zip: &[u8]) -> Result<String, String> {
    let (method, data, size) = body_entry(zip)?;
    if size > MAX_XML {
        return Err(format!("the document is larger than {} MB", MAX_XML / (1024 * 1024)));
    }
    let xml = match method {
        0 => data.to_vec(),
        8 => filmcraft_media::still::exr::inflate::inflate(data, size).map_err(|e| format!("the document does not unpack: {e}"))?,
        m => return Err(format!("unsupported ZIP compression method {m}")),
    };
    Ok(xml_text(&String::from_utf8_lossy(&xml)))
}

/// Decode the five XML entities and character references.
fn unescape(s: &str, out: &mut String) {
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(rest.get(..i).unwrap_or_default());
        let after = rest.get(i..).unwrap_or_default();
        let Some(end) = after.find(';').filter(|&e| e <= 10) else {
            out.push('&');
            rest = after.get(1..).unwrap_or_default();
            continue;
        };
        let name = after.get(1..end).unwrap_or_default();
        let c = match name {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => name
                .strip_prefix("#x")
                .or_else(|| name.strip_prefix("#X"))
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| name.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match c {
            Some(c) => {
                out.push(c);
                rest = after.get(end + 1..).unwrap_or_default();
            }
            None => {
                out.push('&');
                rest = after.get(1..).unwrap_or_default();
            }
        }
    }
    out.push_str(rest);
}

/// WordprocessingML → lines of text.
fn xml_text(xml: &str) -> String {
    let mut out = String::new();
    let mut in_text = false;
    let mut runs = 0usize;
    let mut rest = xml;
    while let Some(lt) = rest.find('<') {
        if in_text {
            unescape(rest.get(..lt).unwrap_or_default(), &mut out);
        }
        let tag_start = rest.get(lt + 1..).unwrap_or_default();
        let Some(gt) = tag_start.find('>') else { break };
        let tag = tag_start.get(..gt).unwrap_or_default();
        rest = tag_start.get(gt + 1..).unwrap_or_default();
        let closing = tag.starts_with('/');
        let empty = tag.ends_with('/');
        let name = tag.trim_start_matches('/').split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or_default();
        match (name, closing) {
            ("w:t", false) => in_text = !empty,
            ("w:t", true) => in_text = false,
            ("w:r", false) if !empty => runs = runs.saturating_add(1),
            ("w:r", true) => runs = runs.saturating_sub(1),
            // tab stops in paragraph properties are `w:tab` too: only those inside a run are text
            ("w:tab", false) if runs > 0 => out.push('\t'),
            ("w:br" | "w:cr", false) if runs > 0 => out.push('\n'),
            ("w:p", true) => out.push('\n'),
            ("w:p", false) if empty => out.push('\n'),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A ZIP archive with stored (method 0) entries.
    fn zip(entries: &[(&[u8], &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut dir = Vec::new();
        for (name, data) in entries {
            let local = out.len() as u32;
            out.extend_from_slice(b"PK\x03\x04");
            out.extend_from_slice(&[20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name);
            out.extend_from_slice(data);
            dir.extend_from_slice(b"PK\x01\x02");
            dir.extend_from_slice(&[20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            dir.extend_from_slice(&(data.len() as u32).to_le_bytes());
            dir.extend_from_slice(&(data.len() as u32).to_le_bytes());
            dir.extend_from_slice(&(name.len() as u16).to_le_bytes());
            dir.extend_from_slice(&[0; 12]);
            dir.extend_from_slice(&local.to_le_bytes());
            dir.extend_from_slice(name);
        }
        let dir_at = out.len() as u32;
        out.extend_from_slice(&dir);
        out.extend_from_slice(b"PK\x05\x06");
        out.extend_from_slice(&[0, 0, 0, 0]);
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(dir.len() as u32).to_le_bytes());
        out.extend_from_slice(&dir_at.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    const DOC: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>
<w:p><w:pPr><w:pStyle w:val="Heading1"/><w:tabs><w:tab w:val="left" w:pos="720"/></w:tabs></w:pPr><w:r><w:t>Transkript</w:t></w:r></w:p>
<w:p><w:r><w:t>00:00:00</w:t></w:r></w:p>
<w:p><w:r><w:rPr><w:b/></w:rPr><w:t xml:space="preserve">Anna Müller: </w:t></w:r><w:r><w:t>Hört ihr mich? Ich &amp; Ben &#x2013; gleich.</w:t></w:r></w:p>
<w:p/>
<w:p><w:r><w:t>Ben:</w:t></w:r><w:r><w:tab/><w:t>Ja.</w:t><w:br/><w:t>Weiter</w:t></w:r></w:p>
</w:body></w:document>"#;

    #[test]
    fn reads_the_paragraphs_of_a_stored_docx() {
        let z = zip(&[(b"[Content_Types].xml", b"<Types/>"), (BODY, DOC.as_bytes())]);
        assert!(is_zip(&z));
        let t = text(&z).unwrap();
        let lines: Vec<&str> = t.lines().collect();
        assert_eq!(lines, ["Transkript", "00:00:00", "Anna Müller: Hört ihr mich? Ich & Ben – gleich.", "", "Ben:\tJa.", "Weiter"]);
        let m = crate::meet::parse(&t).unwrap();
        assert_eq!(m.speakers, ["Anna Müller", "Ben"]);
    }

    #[test]
    fn refuses_other_archives_and_hostile_bytes() {
        assert!(text(&zip(&[(b"content.xml", b"<x/>")])).unwrap_err().contains("not a Word document"));
        assert!(text(b"PK\x03\x04 nothing else").is_err());
        assert!(text(&[]).is_err());
        // every truncation of a good file fails cleanly or still reads
        let z = zip(&[(BODY, DOC.as_bytes())]);
        for n in 0..z.len() {
            let _ = text(&z[..n]);
        }
        // a bad compression method, and flipped bytes everywhere
        for i in 0..z.len() {
            let mut b = z.clone();
            b[i] ^= 0xFF;
            let _ = text(&b);
        }
        let mut out = String::new();
        unescape("&; &amp &#xZZ; &#99999999; &lt;ok&gt;", &mut out);
        assert_eq!(out, "&; &amp &#xZZ; &#99999999; <ok>");
    }

    #[test]
    fn reads_a_deflated_docx() {
        // one stored DEFLATE block (BFINAL 1, BTYPE 00) is valid method-8 data
        let xml = b"<w:p><w:r><w:t>A: Hi</w:t></w:r></w:p>";
        let mut deflated = vec![0x01];
        deflated.extend_from_slice(&(xml.len() as u16).to_le_bytes());
        deflated.extend_from_slice(&(!(xml.len() as u16)).to_le_bytes());
        deflated.extend_from_slice(xml);
        let mut z = zip(&[(BODY, &deflated)]);
        // switch both headers to method 8 and the sizes to the inflated size
        let cd = z.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
        z[8] = 8;
        z[cd + 10] = 8;
        z[22..26].copy_from_slice(&(xml.len() as u32).to_le_bytes());
        z[cd + 24..cd + 28].copy_from_slice(&(xml.len() as u32).to_le_bytes());
        assert_eq!(text(&z).unwrap(), "A: Hi\n");
    }
}
