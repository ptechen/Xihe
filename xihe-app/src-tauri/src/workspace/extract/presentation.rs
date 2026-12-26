//! The presentation owns the order. Slide part names may be stable across edits.
use super::{INVALID, Import, LIMIT, Office, Result};
use quick_xml::{
    NsReader, XmlVersion,
    events::{BytesStart, Event},
    name::ResolveResult,
};
use std::{
    collections::{HashMap, HashSet},
    fmt::Write,
    io::Read,
};

const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const STRICT_REL_NS: &str = "http://purl.oclc.org/ooxml/officeDocument/relationships";

pub(super) trait Presentation {
    fn slide_text(&mut self, output: &mut String) -> Result<()>;
}

impl Presentation for Office<'_> {
    fn slide_text(&mut self, output: &mut String) -> Result<()> {
        let mut metadata = String::new();
        self.by_name("ppt/presentation.xml")
            .map_err(|_| INVALID)?
            .read_to_string(&mut metadata)
            .map_err(|_| INVALID)?;
        let order = slide_ids(&metadata)?;
        metadata.clear();
        self.by_name("ppt/_rels/presentation.xml.rels")
            .map_err(|_| INVALID)?
            .read_to_string(&mut metadata)
            .map_err(|_| INVALID)?;
        let paths = ordered_parts(&metadata, order)?;
        for (index, path) in paths.iter().enumerate() {
            let mut text = String::new();
            Import::xml(self.by_name(path.as_str()).map_err(|_| INVALID)?, &mut text)?;
            if !text.trim().is_empty() {
                let _ = writeln!(output, "[slide {}]\n{text}", index + 1);
            }
            if output.len() > LIMIT {
                break;
            }
        }
        Ok(())
    }
}

fn slide_ids(xml: &str) -> Result<Vec<String>> {
    let mut reader = NsReader::from_str(xml);
    reader.config_mut().expand_empty_elements = true;
    let mut order = Vec::new();
    let mut depth = 0usize;
    let mut in_list = false;
    loop {
        match reader.read_event().map_err(|_| INVALID)? {
            Event::Start(tag) => {
                depth += 1;
                if depth == 2 {
                    in_list = tag.local_name().as_ref() == "sldIdLst"
                }
                if !in_list || depth != 3 || tag.local_name().as_ref() != "sldId" {
                    continue;
                }
                // The numeric id belongs to the slide. Only the namespaced id links a part.
                let mut id = None;
                for attr in tag.attributes() {
                    let attr = attr.map_err(|_| INVALID)?;
                    let (ns, name) = reader.resolver().resolve_attribute(attr.key);
                    if name.as_ref() == "id"
                        && let ResolveResult::Bound(ns) = ns
                        && [REL_NS, STRICT_REL_NS].contains(&ns.as_ref())
                    {
                        id = Some(
                            attr.normalized_value(XmlVersion::Implicit1_0)
                                .map_err(|_| INVALID)?
                                .into_owned(),
                        );
                    }
                }
                if order.len() >= 2048 {
                    return Err(INVALID.into());
                }
                order.push(id.ok_or(INVALID)?);
            }
            Event::End(_) => depth = depth.checked_sub(1).ok_or(INVALID)?,
            Event::DocType(_) => return Err(INVALID.into()),
            Event::Eof if depth == 0 && !order.is_empty() => return Ok(order),
            Event::Eof => return Err(INVALID.into()),
            _ => {}
        }
    }
}

fn attribute(tag: &BytesStart<'_>, name: &str) -> Result<Option<String>> {
    tag.try_get_attribute(name)
        .map_err(|_| INVALID)?
        .map(|a| {
            a.normalized_value(XmlVersion::Implicit1_0)
                .map(|v| v.into_owned())
                .map_err(|_| INVALID.into())
        })
        .transpose()
}

fn ordered_parts(xml: &str, order: Vec<String>) -> Result<Vec<String>> {
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut targets = HashMap::new();
    let mut seen = HashSet::new();
    loop {
        match reader.read_event().map_err(|_| INVALID)? {
            Event::Start(tag) | Event::Empty(tag)
                if tag.local_name().as_ref() == "Relationship" =>
            {
                let kind = attribute(&tag, "Type")?.ok_or(INVALID)?;
                if !kind
                    .strip_suffix("/slide")
                    .is_some_and(|ns| [REL_NS, STRICT_REL_NS].contains(&ns))
                {
                    continue;
                }
                if attribute(&tag, "TargetMode")?.is_some_and(|m| m != "Internal") {
                    continue;
                }
                let id = attribute(&tag, "Id")?.ok_or(INVALID)?;
                let target = attribute(&tag, "Target")?.ok_or(INVALID)?;
                if targets.len() >= 2048 || targets.insert(id, target).is_some() {
                    return Err(INVALID.into());
                }
            }
            Event::DocType(_) => return Err(INVALID.into()),
            Event::Eof => break,
            _ => {}
        }
    }
    let mut paths = Vec::with_capacity(order.len());
    for id in order {
        let target = targets.remove(&id).ok_or(INVALID)?;
        let name = target
            .strip_prefix("/ppt/slides/")
            .or_else(|| target.trim_start_matches("./").strip_prefix("slides/"))
            .ok_or(INVALID)?;
        if name.contains(['/', '\\']) || !name.ends_with(".xml") || !seen.insert(name.to_owned()) {
            return Err(INVALID.into());
        }
        paths.push(format!("ppt/slides/{name}"));
    }
    Ok(paths)
}

#[test]
fn follows_presentation_order_and_rejects_missing_or_external_parts() {
    let order=slide_ids(r#"<presentation xmlns:link="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sldIdLst>
        <sldId id="33" link:id="r2"/><sldId link:id="r1" id="81"/>
        </sldIdLst><extLst><sldIdLst><sldId id="81"/></sldIdLst></extLst></presentation>"#).unwrap();
    let rels = r#"<Relationships>
        <Relationship Id="r1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>
        <Relationship Id="orphan" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide2.xml"/>
        <Relationship Id="r2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="/ppt/slides/slide9.xml"/>
        </Relationships>"#;
    assert_eq!(
        ordered_parts(rels, order.clone()).unwrap(),
        ["ppt/slides/slide9.xml", "ppt/slides/slide1.xml"]
    );
    assert!(ordered_parts(&rels.replace("r2", "missing"), order.clone()).is_err());
    assert!(
        ordered_parts(
            &rels.replace("Id=\"r2\"", "Id=\"r2\" TargetMode=\"External\""),
            order
        )
        .is_err()
    );
}
