//! Stream into the draft through one traversal, keeping the library's text layout.
use super::{INVALID, LIMIT};
use pdf_extract::{
    ConvertToFmt, Document, MediaBox, OutputDev, OutputError, PlainTextOutput, Transform,
};
use std::{
    cell::Cell,
    fmt::{self, Write},
};

const MAX_PAGES: usize = 512;

pub(super) fn extract(bytes: &[u8], text: &mut String) -> super::Result<()> {
    let mut doc = Document::load_mem(bytes).map_err(|_| INVALID)?;
    if doc.is_encrypted() {
        doc.decrypt("").map_err(|_| INVALID)?;
    }
    // Count real page references, independent of the declared /Count.
    if doc.page_iter().nth(MAX_PAGES).is_some() {
        return Err(format!("PDF 最多支持 {MAX_PAGES} 页，请拆分后导入"));
    }
    let heading = Cell::new(None);
    let writer = PageWriter {
        text,
        heading: &heading,
    };
    let mut output = Pages {
        heading: &heading,
        layout: PlainTextOutput::new(writer),
    };
    match pdf_extract::output_doc(&doc, &mut output) {
        Ok(()) => Ok(()),
        Err(OutputError::FormatError(_)) if text.len() > LIMIT => Ok(()),
        Err(_) => Err(INVALID.into()),
    }
}

struct PageWriter<'a> {
    text: &'a mut String,
    heading: &'a Cell<Option<u32>>,
}

impl ConvertToFmt for PageWriter<'_> {
    type Writer = Self;
    fn convert(self) -> Self {
        self
    }
}

impl Write for PageWriter<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if self.heading.get().is_some() && s.trim().is_empty() {
            return Ok(());
        }
        if let Some(page) = self.heading.take() {
            if !self.text.is_empty() {
                self.text.push('\n')
            }
            writeln!(self.text, "[p. {page}]")?;
        }
        let remaining = LIMIT.saturating_sub(self.text.len());
        if s.len() > remaining {
            // Keep the first character crossing the limit so the shared formatter
            // detects truncation even if a multibyte character straddles the boundary.
            self.text
                .push_str(&s[..s.ceil_char_boundary(remaining + 1)]);
            return Err(fmt::Error);
        }
        self.text.push_str(s);
        Ok(())
    }
}

struct Pages<'a> {
    heading: &'a Cell<Option<u32>>,
    layout: PlainTextOutput<PageWriter<'a>>,
}

impl OutputDev for Pages<'_> {
    fn begin_page(
        &mut self,
        n: u32,
        bounds: &MediaBox,
        art: Option<(f64, f64, f64, f64)>,
    ) -> Result<(), OutputError> {
        self.heading.set(Some(n));
        self.layout.begin_page(n, bounds, art)
    }
    fn end_page(&mut self) -> Result<(), OutputError> {
        self.layout.end_page()
    }
    fn begin_word(&mut self) -> Result<(), OutputError> {
        self.layout.begin_word()
    }
    fn end_word(&mut self) -> Result<(), OutputError> {
        self.layout.end_word()
    }
    fn end_line(&mut self) -> Result<(), OutputError> {
        self.layout.end_line()
    }
    fn output_character(
        &mut self,
        trm: &Transform,
        width: f64,
        spacing: f64,
        size: f64,
        ch: &str,
    ) -> Result<(), OutputError> {
        self.layout.output_character(trm, width, spacing, size, ch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdf_extract::{Object, Stream, dictionary};

    fn fixture(bodies: impl IntoIterator<Item = String>) -> Vec<u8> {
        let mut doc = Document::with_version("1.5");
        let pages = doc.new_object_id();
        let font =
            doc.add_object(dictionary! {"Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Courier"});
        let mut kids = Vec::new();
        for body in bodies {
            let content = format!("BT /F1 12 Tf 30 750 Td ({body}) Tj ET");
            let stream = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
            let page = doc.add_object(dictionary! {
                "Type"=>"Page","Parent"=>pages,"Contents"=>stream,
                "MediaBox"=>vec![0.into(),0.into(),600.into(),800.into()],
                "Resources"=>dictionary!{"Font"=>dictionary!{"F1"=>font}},
            });
            kids.push(Object::Reference(page));
        }
        doc.objects.insert(
            pages,
            dictionary! {"Type"=>"Pages","Count"=>kids.len() as i64,"Kids"=>kids}.into(),
        );
        let root = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>pages});
        doc.trailer.set("Root", root);
        let mut bytes = Vec::new();
        doc.save_to(&mut bytes).unwrap();
        bytes
    }

    #[test]
    fn labels_real_pages_and_stops_within_a_long_page() {
        let mut text = String::new();
        let bytes = fixture(["first".into(), String::new(), "last".into()]);
        extract(&bytes, &mut text).unwrap();
        assert_eq!(text, "[p. 1]\nfirst\n[p. 3]\nlast");
        let bytes = fixture(["x".repeat(LIMIT * 2), "ignored".into()]);
        text.clear();
        extract(&bytes, &mut text).unwrap();
        assert!(text.len() > LIMIT && text.len() <= LIMIT + 4);
        assert!(!text.contains("ignored"));
    }

    #[test]
    fn limit_inside_a_multibyte_character_is_truncation() {
        let mut text = "x".repeat(LIMIT - 3);
        let heading = Cell::new(None);
        let mut writer = PageWriter {
            text: &mut text,
            heading: &heading,
        };
        assert!(writer.write_str("𠮷后文").is_err());
        assert_eq!(text.len(), LIMIT + 1);
        assert!(text.ends_with('𠮷'));
    }

    #[test]
    fn rejects_excess_pages_before_extracting_text() {
        let bytes = fixture((0..=MAX_PAGES).map(|_| "small".to_owned()));
        let mut text = String::new();
        assert!(extract(&bytes, &mut text).unwrap_err().contains("512"));
        assert!(text.is_empty());
    }
}
