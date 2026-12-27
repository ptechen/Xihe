//! Extract text from a user-selected copy. Never follow archive paths, links or macros.
mod pdf;
mod presentation;
type Result<T> = std::result::Result<T, String>;
use calamine::{Reader, Xlsx};
use presentation::Presentation;
use quick_xml::events::Event;
use std::fmt::Write;
use std::io::{Cursor, Read};

const LIMIT: usize = 48 * 1024;
const INVALID: &str = "无法解析文档，请检查格式、密码或文本内容";
type Office<'a> = zip::ZipArchive<Cursor<&'a [u8]>>;
/// A user-selected copy. The name is used only to identify the format.
pub struct Import<'a> {
    /// Name including the extension.
    pub name: &'a str,
    /// Raw file contents, already decoded by the host.
    pub data: &'a [u8],
}

/// Text available for inclusion in the user's draft.
#[derive(Debug, PartialEq, Eq)]
pub struct Extracted {
    /// Text, including page markers when available.
    pub text: String,
    /// Whether the parser stopped at the output limit.
    pub truncated: bool,
}

/// Read a supported document without following links or archive paths.
pub trait DocumentText {
    /// Extract text with bounded input, archive size and output.
    fn extract(self) -> Result<Extracted>;
}
impl DocumentText for Import<'_> {
    fn extract(self) -> Result<Extracted> {
        if self.data.len() > 6 * 1024 * 1024 || self.name.len() > 512 {
            return Err("文件过大".into());
        }
        let bytes = self.data;
        let suffix = self
            .name
            .rsplit('.')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        let mut output = String::new();
        match suffix.as_str() {
            "pdf" if bytes.starts_with(b"%PDF-") => pdf::extract(bytes, &mut output)?,
            "docx" | "pptx" | "xlsx" => {
                let mut archive = Office::new(Cursor::new(bytes)).map_err(|_| INVALID)?;
                if archive.len() > 2048 {
                    return Err(INVALID.into());
                }
                let mut left = 24 * 1024 * 1024u64;
                for i in 0..archive.len() {
                    let f = archive.by_index(i).map_err(|_| INVALID)?;
                    left = left.checked_sub(f.size()).ok_or("文档解压后超过 24 MiB")?;
                }
                match suffix.as_str() {
                    "xlsx" => Self::sheets(bytes, &mut output)?,
                    "docx" => Self::xml(
                        archive.by_name("word/document.xml").map_err(|_| INVALID)?,
                        &mut output,
                    )?,
                    _ => archive.slide_text(&mut output)?,
                }
            }
            "txt" | "md" | "tsv" | "csv" | "log" | "json" if bytes.len() <= LIMIT => {
                output = String::from_utf8(bytes.to_vec()).map_err(|_| INVALID)?
            }
            _ => return Err(INVALID.into()),
        }
        if output.trim().is_empty() || output.contains('\0') {
            return Err(INVALID.into());
        }
        let truncated = output.len() > LIMIT;
        if truncated {
            output.truncate(output.floor_char_boundary(LIMIT - 70));
            output.push_str("\n[… 已截断 / partial text …]");
        }
        Ok(Extracted {
            text: output,
            truncated,
        })
    }
}
impl Import<'_> {
    fn sheets(bytes: &[u8], output: &mut String) -> Result<()> {
        let mut book: Xlsx<_> = Xlsx::new(Cursor::new(bytes)).map_err(|_| INVALID)?;
        for name in book.sheet_names() {
            let mut cells = book.worksheet_cells_reader(&name).map_err(|_| INVALID)?;
            let mut row = None;
            while let Some(cell) = cells.next_cell().map_err(|_| INVALID)? {
                let (y, x) = cell.get_position();
                if row != Some(y) {
                    let _ = write!(output, "\n[{name} #{}]", y + 1);
                    row = Some(y);
                }
                let _ = write!(
                    output,
                    "\t{}={}",
                    x + 1,
                    calamine::Data::from(cell.get_value().clone())
                );
                if output.len() > LIMIT {
                    return Ok(());
                }
            }
        }
        Ok(())
    }
    fn xml(source: impl Read, output: &mut String) -> Result<()> {
        let mut buf = String::new();
        source
            .take(24 * 1024 * 1024 + 1)
            .read_to_string(&mut buf)
            .map_err(|_| INVALID)?;
        let mut reader = quick_xml::Reader::from_str(&buf);
        // Office producers may use either <w:tab/> or an explicit pair of tags.
        reader.config_mut().expand_empty_elements = true;
        let mut text = false;
        while output.len() <= LIMIT {
            match reader.read_event().map_err(|_| INVALID)? {
                Event::Eof => break,
                Event::Start(tag) => text = tag.local_name().as_ref() == "t",
                Event::End(tag) => {
                    text = false;
                    match tag.local_name().as_ref() {
                        "p" | "br" | "cr" => output.push('\n'),
                        "tc" | "tab" => output.push('\t'),
                        _ => {}
                    }
                }
                Event::Text(v) if text => output.push_str(v.as_ref()),
                Event::GeneralRef(v) if text => {
                    let entity = v.as_ref();
                    output.push_str(
                        &quick_xml::escape::unescape(&format!("&{entity};"))
                            .map_err(|_| INVALID)?,
                    );
                }
                Event::DocType(_) => return Err(INVALID.into()),
                _ => {}
            }
        }
        Ok(())
    }
}

#[test]
fn office_text_keeps_tabs_and_line_breaks_between_runs() {
    let mut out = String::new();
    Import::xml(
        b"<w:p><w:r><w:t>123</w:t><w:tab/><w:t>456</w:t><w:br/><w:t>789</w:t><w:cr/><w:t>0</w:t></w:r></w:p>".as_slice(),
        &mut out,
    ).unwrap();
    Import::xml(
        b"<a:p><a:r><a:t>A</a:t></a:r><a:br/><a:r><a:t>B</a:t></a:r></a:p>".as_slice(),
        &mut out,
    )
    .unwrap();
    assert_eq!(out, "123\t456\n789\n0\nA\nB\n");
}

#[test]
fn office_text_keeps_entities_and_rejects_invalid_archives() {
    let mut out = String::new();
    Import::xml(b"<w:p><w:t>A &amp; B</w:t></w:p>".as_slice(), &mut out).unwrap();
    assert_eq!(out, "A & B\n");
    let item = Import {
        name: "bad.docx",
        data: b"not a zip",
    };
    assert!(item.extract().is_err());
}

#[test]
fn text_limit_preserves_valid_utf8_and_rejects_untrusted_input() {
    let extract = |data: &[u8]| {
        Import {
            name: "notes.MD",
            data,
        }
        .extract()
    };
    let text = "读".repeat(LIMIT / 3);
    assert_eq!(
        extract(text.as_bytes()).unwrap(),
        Extracted {
            text,
            truncated: false
        }
    );
    assert!(extract(&vec![b'x'; LIMIT + 1]).is_err());
    assert!(extract(b"a\0b").is_err());
    assert!(extract(&[0xff]).is_err());
}
