//! Export a Quiet document as editable WordprocessingML (not Quiet's DocxXML).
use std::fmt::Write as _;
use std::path::Path;

use base64::Engine as _;

use crate::model::{Align, Block, BlockKind, Document, InlineKind, Marks, RichText, Table};
use crate::{palette, store};

const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const RELS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
const DECL: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#;

fn xml(s: &str) -> String {
    let clean: String = s.chars().filter(|&c| matches!(c, '\t' | '\r' | '\n' | '\u{20}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..='\u{10ffff}')).collect();
    quick_xml::escape::escape(&clean).into_owned()
}

fn rgb(c: palette::Rgba) -> String {
    let on_white = |v| (f32::from(v) * c.a + 255. * (1. - c.a)).round() as u8;
    format!("{:02X}{:02X}{:02X}", on_white(c.r), on_white(c.g), on_white(c.b))
}

fn shade(c: palette::Rgba) -> String { format!(r#"<w:shd w:val="clear" w:fill="{}"/>"#, rgb(c)) }

struct Word<'a> {
    body: String,
    rels: String,
    links: std::collections::BTreeMap<String, usize>,
    numbering: String,
    lists: usize,
    media: Vec<(String, Vec<u8>)>,
    media_size: usize,
    root: &'a Path,
    sub_pages: &'a [String],
    simplified: bool,
}

impl Word<'_> {
    fn text(&mut self, text: &str, marks: &Marks, monospace: bool) {
        if text.is_empty() { return }
        let link = marks.link.as_deref().filter(|s| {
            s.split_once(':').is_some_and(|(scheme, _)| ["http", "https", "mailto"].iter().any(|p| scheme.eq_ignore_ascii_case(p)))
        });
        if let Some(link) = link {
            let next = self.links.len() + 1;
            let id = *self.links.entry(link.to_owned()).or_insert_with(|| {
                let _ = write!(self.rels, r#"<Relationship Id="link{next}" Type="{R}/hyperlink" Target="{}" TargetMode="External"/>"#, xml(link));
                next
            });
            let _ = write!(self.body, r#"<w:hyperlink r:id="link{id}">"#);
        }
        self.body.push_str("<w:r><w:rPr>");
        if marks.code || monospace { self.body.push_str(r#"<w:rFonts w:ascii="Consolas" w:hAnsi="Consolas"/>"#); }
        if marks.bold { self.body.push_str("<w:b/>"); }
        if marks.italic { self.body.push_str("<w:i/>"); }
        if marks.strike { self.body.push_str("<w:strike/>"); }
        if let Some(c) = marks.text_color.as_ref().and_then(|c| palette::text_color(&c.0)) {
            let _ = write!(self.body, r#"<w:color w:val="{}"/>"#, rgb(c));
        } else if link.is_some() {
            let _ = write!(self.body, r#"<w:color w:val="{}"/>"#, rgb(palette::text_color("blue").unwrap()));
        }
        if marks.underline || link.is_some() { self.body.push_str(r#"<w:u w:val="single"/>"#); }
        if let Some(c) = marks.bg_color.as_ref().and_then(|c| palette::bg_color(&c.0)) { self.body.push_str(&shade(c)); }
        self.body.push_str("</w:rPr>");
        let mut start = 0;
        for (i, c) in text.char_indices().filter(|(_, c)| matches!(c, '\n' | '\t')) {
            self.text_piece(&text[start..i]);
            self.body.push_str(if c == '\t' { "<w:tab/>" } else { "<w:br/>" });
            start = i + 1;
        }
        self.text_piece(&text[start..]);
        self.body.push_str("</w:r>");
        if link.is_some() { self.body.push_str("</w:hyperlink>"); }
    }

    fn text_piece(&mut self, text: &str) {
        if !text.is_empty() { let _ = write!(self.body, r#"<w:t xml:space="preserve">{}</w:t>"#, xml(text)); }
    }

    fn rich(&mut self, text: &RichText, code: bool) {
        for (range, marks) in text.spans() {
            let Some(inline) = &marks.inline else { self.text(&text.text[range], marks, code); continue };
            let label = match &inline.kind {
                InlineKind::Equation(s) => { self.simplified = true; s.clone() }
                InlineKind::Footnote(s) => format!("[{s}]"),
                InlineKind::DocLink(d) => { self.simplified = true; d.title.clone() }
                InlineKind::File(f) => { self.simplified = true; f.name.clone() }
                InlineKind::Button(b) => { self.simplified = true; b.text.clone() }
                InlineKind::Reminder(r) => { self.simplified = true; r.label(" ") }
                InlineKind::Other { .. } => { self.simplified = true; crate::docxml::raw_summary(&inline.xml).0 }
            };
            for _ in text.text[range].chars() { self.text(&label, marks, code); }
        }
    }

    fn paragraph(&mut self, style: &str, depth: usize, block: Option<&Block>, num: Option<usize>) {
        self.body.push_str("<w:p><w:pPr>");
        if !style.is_empty() { let _ = write!(self.body, r#"<w:pStyle w:val="{style}"/>"#); }
        if let Some(id) = num { let _ = write!(self.body, r#"<w:numPr><w:ilvl w:val="0"/><w:numId w:val="{id}"/></w:numPr>"#); }
        if let Some(b) = block {
            if matches!(b.kind, BlockKind::Divider) {
                self.body.push_str(r#"<w:pBdr><w:bottom w:val="single" w:sz="4" w:space="1" w:color="auto"/></w:pBdr>"#);
            }
            if let Some(c) = b.bg.as_ref().and_then(|c| palette::block_bg(&c.0)) { self.body.push_str(&shade(c)); }
        }
        let left = (depth.min(10) + usize::from(num.is_some())) * 360;
        if left != 0 {
            let hanging = if num.is_some() { r#" w:hanging="360""# } else { "" };
            let _ = write!(self.body, r#"<w:ind w:left="{left}"{hanging}/>"#);
        }
        if let Some(b) = block {
            let align = match b.align { Align::Center => "center", Align::Right => "right", Align::Justify => "both", Align::Left => "" };
            if !align.is_empty() { let _ = write!(self.body, r#"<w:jc w:val="{align}"/>"#); }
        }
        self.body.push_str("</w:pPr>");
    }

    fn line(&mut self, text: &str, style: &str, depth: usize) {
        self.paragraph(style, depth, None, None);
        self.text(text, &Marks::default(), false);
        self.body.push_str("</w:p>");
    }

    fn list(&mut self, ordered: bool, start: u32) -> usize {
        self.lists += 1;
        let id = self.lists;
        let abs = usize::from(ordered);
        let _ = write!(self.numbering, r#"<w:num w:numId="{id}"><w:abstractNumId w:val="{abs}"/>"#);
        if ordered && start != 1 {
            let _ = write!(self.numbering, r#"<w:lvlOverride w:ilvl="0"><w:startOverride w:val="{start}"/></w:lvlOverride>"#);
        }
        self.numbering.push_str("</w:num>");
        id
    }

    fn blocks(&mut self, blocks: &[Block], depth: usize) {
        let (mut ordered, mut bullet) = (None, None);
        for b in blocks {
            let num = match b.kind {
                BlockKind::Ordered { seq } => {
                    let number = seq.or(ordered.map(|(_, next)| next)).unwrap_or(1).clamp(1, i32::MAX as u32);
                    let id = ordered.filter(|&(_, next)| next == number).map(|(id, _)| id).unwrap_or_else(|| self.list(true, number));
                    ordered = Some((id, number.saturating_add(1)));
                    Some(id)
                }
                _ => { ordered = None; None }
            };
            let num = if b.kind == BlockKind::Bullet {
                Some(*bullet.get_or_insert_with(|| self.list(false, 1)))
            } else { bullet = None; num };
            match &b.kind {
                BlockKind::Heading { level, .. } => self.block_line(b, &format!("Heading{}", (*level).clamp(1, 9)), depth, None, ""),
                BlockKind::Text | BlockKind::Bullet | BlockKind::Ordered { .. } | BlockKind::Divider => self.block_line(b, "", depth, num, ""),
                BlockKind::Todo { done } => self.block_line(b, "", depth, None, if *done { "☑ " } else { "☐ " }),
                BlockKind::Code { caption, .. } => {
                    if let Some(caption) = caption { self.line(caption, "Caption", depth); }
                    self.block_line(b, "Code", depth, None, "");
                }
                BlockKind::Table(t) => self.table(t, depth),
                BlockKind::Image { src, caption, width, height, crop, .. } => {
                    if !self.image(src, caption.as_deref().unwrap_or(""), depth, [*width, *height], *crop) {
                        self.simplified = true;
                        if caption.is_none() { self.line("[Image]", "Caption", depth); }
                    }
                    if let Some(caption) = caption { self.line(caption, "Caption", depth); }
                }
                BlockKind::File(f) => { self.simplified = true; self.line(&f.name, "", depth); }
                BlockKind::SubPageList => {
                    for page in self.sub_pages { self.line(page, "", depth); }
                }
                BlockKind::Quote | BlockKind::Callout { .. } | BlockKind::Grid | BlockKind::Column { .. } => {
                    self.simplified = true;
                    if !b.text.text.is_empty() { self.block_line(b, "", depth, None, ""); }
                }
                BlockKind::Raw { xml, .. } => {
                    self.simplified = true;
                    self.line(&crate::docxml::raw_summary(xml).0, "", depth);
                }
                BlockKind::Board(_) | BlockKind::DataTable(_) | BlockKind::Countdown(_) => {
                    self.simplified = true;
                    let label = match b.kind { BlockKind::Board(_) => "[Board]", BlockKind::DataTable(_) => "[Database]", _ => "[Countdown]" };
                    self.line(label, "", depth);
                }
            }
            let indent = usize::from(b.kind.nests() || matches!(b.kind, BlockKind::Quote | BlockKind::Callout { .. }));
            self.blocks(&b.children, depth.saturating_add(indent));
        }
    }

    fn block_line(&mut self, b: &Block, style: &str, depth: usize, num: Option<usize>, prefix: &str) {
        self.paragraph(style, depth, Some(b), num);
        self.text(prefix, &Marks::default(), false);
        self.rich(&b.text, style == "Code");
        self.body.push_str("</w:p>");
    }

    fn table(&mut self, t: &Table, depth: usize) {
        if t.ncols() == 0 || t.rows.is_empty() { return }
        if let Some(caption) = &t.caption { self.line(caption, "Caption", depth); }
        let widths: Vec<_> = t.col_widths.iter().map(|&x| if x.is_finite() { x.clamp(1., 100_000.) } else { 100. }).collect();
        let sum = widths.iter().sum::<f32>();
        self.body.push_str(r#"<w:tbl><w:tblPr><w:tblStyle w:val="TableGrid"/><w:tblW w:w="0" w:type="auto"/></w:tblPr><w:tblGrid>"#);
        for w in widths { let _ = write!(self.body, r#"<w:gridCol w:w="{}"/>"#, ((w / sum * 9000.) as u32).max(1)); }
        self.body.push_str("</w:tblGrid>");
        let mut vertical = vec![None; t.ncols()];
        for (r, row) in t.rows.iter().enumerate() {
            self.body.push_str("<w:tr>");
            if r < t.header_rows { self.body.push_str("<w:trPr><w:tblHeader/></w:trPr>"); }
            for (c, cell) in row.iter().take(t.ncols()).enumerate() {
                let continuation = vertical[c].filter(|&(end, _)| r < end);
                if cell.is_covered() && continuation.is_none() { continue }
                let span = continuation.map_or(cell.colspan.max(1), |(_, span)| span);
                self.body.push_str("<w:tc><w:tcPr>");
                if span > 1 { let _ = write!(self.body, r#"<w:gridSpan w:val="{span}"/>"#); }
                if continuation.is_some() {
                    self.body.push_str("<w:vMerge/>");
                } else if cell.rowspan > 1 {
                    vertical[c] = Some((r.saturating_add(cell.rowspan as usize), span));
                    self.body.push_str(r#"<w:vMerge w:val="restart"/>"#);
                }
                if let Some(bg) = cell.bg.as_ref().and_then(|c| palette::block_bg(&c.0)) { self.body.push_str(&shade(bg)); }
                if let Some(v) = cell.valign.as_deref().map(|v| if v == "middle" { "center" } else { v }).filter(|v| matches!(*v, "top" | "center" | "bottom")) {
                    let _ = write!(self.body, r#"<w:vAlign w:val="{v}"/>"#);
                }
                self.body.push_str("</w:tcPr>");
                let before = self.body.len();
                if continuation.is_none() { self.blocks(&cell.blocks, 0); }
                if self.body.len() == before || self.body.ends_with("</w:tbl>") { self.body.push_str("<w:p/>"); }
                self.body.push_str("</w:tc>");
            }
            self.body.push_str("</w:tr>");
        }
        self.body.push_str("</w:tbl>");
    }

    fn image(&mut self, src: &str, alt: &str, depth: usize, size: [Option<f32>; 2], crop: Option<[f32; 4]>) -> bool {
        const MAX: usize = 20 * 1024 * 1024;
        let bytes = if let Some((_, encoded)) = src.split_once(";base64,").filter(|(mime, _)| mime.starts_with("data:image/")) {
            if encoded.len() > MAX * 4 / 3 + 4 { return false }
            base64::engine::general_purpose::STANDARD.decode(encoded).ok()
        } else {
            store::export_path_in(self.root, src).and_then(|p| store::read_bounded(&p, MAX as u64).ok())
        };
        let Some(bytes) = bytes else { return false };
        let ext = match crate::data_images::image_mime(&bytes) {
            Some("image/png") => "png", Some("image/jpeg") => "jpeg", Some("image/gif") => "gif", _ => return false,
        };
        let Ok(natural) = imagesize::blob_size(&bytes) else { return false };
        let crop = crop.filter(|[l, t, r, b]| (0. ..=1.).contains(l) && (0. ..=1.).contains(t) && r > l && *r <= 1. && b > t && *b <= 1.);
        let ([l, t, r, b], mut crop_xml) = (crop.unwrap_or([0., 0., 1., 1.]), String::new());
        if crop.is_some() {
            let [l, t, r, b] = [l, t, 1. - r, 1. - b].map(|v| (v * 100_000.).round() as u32);
            let _ = write!(crop_xml, r#"<a:srcRect l="{l}" t="{t}" r="{r}" b="{b}"/>"#);
        }
        let nw = (natural.width as f32 * (r - l)).max(1.);
        let nh = (natural.height as f32 * (b - t)).max(1.);
        let [w, h] = size.map(|x| x.filter(|n| n.is_finite() && *n > 0.));
        let width = w.unwrap_or_else(|| h.map_or(nw, |h| h * nw / nh));
        let height = h.unwrap_or_else(|| w.map_or(nh, |w| w * nh / nw));
        let scale = 1f32.min(600. / width).min(820. / height);
        let [cx, cy] = [width, height].map(|v| (v * scale * 9525.).round().max(1.) as u32);
        if self.media_size.saturating_add(bytes.len()) > 256 * 1024 * 1024 || self.media.len() >= 4096 { return false }
        self.media_size += bytes.len();
        let id = self.media.len() + 1;
        let name = format!("media/image{id}.{ext}");
        let _ = write!(self.rels, r#"<Relationship Id="image{id}" Type="{R}/image" Target="{name}"/>"#);
        self.media.push((format!("word/{name}"), bytes));
        self.paragraph("", depth, None, None);
        let _ = write!(self.body, r#"<w:r><w:drawing><wp:inline><wp:extent cx="{cx}" cy="{cy}"/><wp:docPr id="{id}" name="Image {id}" descr="{}"/><a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="{id}" name="Image {id}"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="image{id}"/>{crop_xml}<a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{cx}" cy="{cy}"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#, xml(alt));
        true
    }
}

fn styles() -> String {
    let mut s = format!(r#"{DECL}<w:styles xmlns:w="{W}"><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/><w:pPr><w:spacing w:after="120"/></w:pPr></w:style><w:style w:type="paragraph" w:styleId="Title"><w:name w:val="Title"/><w:basedOn w:val="Normal"/><w:qFormat/><w:pPr><w:keepNext/></w:pPr><w:rPr><w:b/><w:sz w:val="48"/></w:rPr></w:style>"#);
    for level in 1..=9 {
        let _ = write!(s, r#"<w:style w:type="paragraph" w:styleId="Heading{level}"><w:name w:val="heading {level}"/><w:basedOn w:val="Normal"/><w:next w:val="Normal"/><w:qFormat/><w:pPr><w:keepNext/><w:keepLines/><w:spacing w:before="240" w:after="120"/><w:outlineLvl w:val="{}"/></w:pPr><w:rPr><w:b/><w:sz w:val="{}"/></w:rPr></w:style>"#, level - 1, (38 - level * 4).max(22));
    }
    s.push_str(r#"<w:style w:type="paragraph" w:styleId="Caption"><w:name w:val="Caption"/><w:basedOn w:val="Normal"/><w:rPr><w:i/><w:sz w:val="20"/></w:rPr></w:style><w:style w:type="paragraph" w:styleId="Code"><w:name w:val="Code"/><w:basedOn w:val="Normal"/></w:style><w:style w:type="table" w:styleId="TableGrid"><w:name w:val="Table Grid"/><w:tblPr><w:tblBorders><w:top w:val="single"/><w:left w:val="single"/><w:bottom w:val="single"/><w:right w:val="single"/><w:insideH w:val="single"/><w:insideV w:val="single"/></w:tblBorders></w:tblPr></w:style></w:styles>"#);
    s
}

/// The .docx bytes and whether content without a Word counterpart was simplified.
pub fn encode(doc: &Document, root: &Path, sub_pages: &[String]) -> anyhow::Result<(Vec<u8>, bool)> {
    let mut w = Word {
        body: format!(r#"{DECL}<w:document xmlns:w="{W}" xmlns:r="{R}" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><w:body>"#),
        rels: format!(r#"{DECL}<Relationships xmlns="{RELS}"><Relationship Id="styles" Type="{R}/styles" Target="styles.xml"/><Relationship Id="numbering" Type="{R}/numbering" Target="numbering.xml"/>"#),
        numbering: format!(r#"{DECL}<w:numbering xmlns:w="{W}">"#),
        links: Default::default(), lists: 0, media: vec![], media_size: 0, root, sub_pages,
        simplified: doc.cover.is_some() || doc.icon.is_some() || !doc.comments.is_empty() || doc.props.is_some(),
    };
    for (i, (kind, label)) in [("bullet", "•"), ("decimal", "%1.")].into_iter().enumerate() {
        let _ = write!(w.numbering, r#"<w:abstractNum w:abstractNumId="{i}"><w:multiLevelType w:val="singleLevel"/><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="{kind}"/><w:lvlText w:val="{label}"/><w:lvlJc w:val="left"/></w:lvl></w:abstractNum>"#);
    }
    w.paragraph("Title", 0, None, None);
    if doc.title.text.trim().is_empty() { w.text(crate::model::untitled(), &Marks::default(), false); }
    else { w.rich(&doc.title, false); }
    w.body.push_str("</w:p>");
    w.blocks(&doc.blocks, 0);
    w.body.push_str(r#"<w:sectPr><w:pgSz w:w="11906" w:h="16838"/><w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/></w:sectPr></w:body></w:document>"#);
    w.rels.push_str("</Relationships>");
    w.numbering.push_str("</w:numbering>");
    let content_types = format!(r#"{DECL}<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="png" ContentType="image/png"/><Default Extension="jpeg" ContentType="image/jpeg"/><Default Extension="gif" ContentType="image/gif"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/><Override PartName="/word/numbering.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml"/></Types>"#);
    let root_rels = format!(r#"{DECL}<Relationships xmlns="{RELS}"><Relationship Id="document" Type="{R}/officeDocument" Target="word/document.xml"/></Relationships>"#);
    let styles = styles();
    let mut parts = vec![
        ("[Content_Types].xml", content_types.as_bytes()), ("_rels/.rels", root_rels.as_bytes()), ("word/document.xml", w.body.as_bytes()),
        ("word/_rels/document.xml.rels", w.rels.as_bytes()), ("word/styles.xml", styles.as_bytes()), ("word/numbering.xml", w.numbering.as_bytes()),
    ];
    parts.extend(w.media.iter().map(|(name, bytes)| (name.as_str(), bytes.as_slice())));
    anyhow::ensure!(parts.iter().map(|(_, b)| b.len() as u64).sum::<u64>() <= 512 * 1024 * 1024, "Word document exceeds the export size limit");
    Ok((crate::siyuan::zip::pack(&parts), w.simplified))
}

/// Replace atomically when the picker named the file, or create a new file.
pub fn export(doc: &Document, path: &Path, root: &Path, sub_pages: &[String], replace: bool) -> anyhow::Result<bool> {
    let (bytes, simplified) = encode(doc, root, sub_pages)?;
    if replace {
        store::write_atomic(path, &bytes)?;
    } else {
        use std::io::Write as _;
        let mut file = crate::vfs::OpenOptions::new().write(true).create_new(true).open(path)?;
        let result = file.write_all(&bytes).and_then(|_| file.sync_all());
        drop(file);
        if result.is_err() { let _ = crate::vfs::remove_file(path); }
        result?;
    }
    Ok(simplified)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_parts_preserve_editable_content() {
        let mut doc = crate::docxml::parse(include_str!("../tests/fixtures/all-blocks.xml")).unwrap();
        let image = "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7";
        doc.blocks.push(Block::new(BlockKind::Image {
            src_kind: "src".into(), src: image.into(), width: Some(60.), height: None, crop: None, caption: Some("示例图片".into()),
        }, RichText::default()));
        let (bytes, simplified) = encode(&doc, Path::new(""), &[]).unwrap();
        assert!(simplified);
        let parts: std::collections::BTreeMap<_, _> = crate::siyuan::zip::files(&bytes).unwrap().into_iter().collect();
        let get = |name: &str| std::str::from_utf8(&parts[Path::new(name)]).unwrap();
        for (path, bytes) in &parts {
            if path.extension().is_some_and(|e| matches!(e.to_str(), Some("xml" | "rels"))) {
                let mut r = quick_xml::Reader::from_reader(bytes.as_slice());
                while !matches!(r.read_event().unwrap(), quick_xml::events::Event::Eof) {}
            }
        }
        let body = get("word/document.xml");
        for expected in ["标题", "<w:b/>", "<w:i/>", "<w:strike/>", "<w:u ", "D83931", "<w:shd ", "<w:tbl>", "<w:gridSpan ",
            "<w:vMerge", "<w:numPr>", "<w:br/>", "彩色", "示例图片", r#"r:embed="image1""#] {
            assert!(body.contains(expected), "missing {expected}");
        }
        let rels = get("word/_rels/document.xml.rels");
        assert!(rels.contains("https://a.com/?x=1&amp;y=2"));
        assert!(rels.contains("media/image1.gif"));
        assert!(parts[Path::new("word/media/image1.gif")].starts_with(b"GIF89a"));
        assert!(get("[Content_Types].xml").contains("wordprocessingml.document.main+xml"));
    }

    #[test]
    fn word_export_does_not_replace_a_name_the_picker_did_not_confirm() {
        let dir = crate::vfs::temp_dir();
        let path = dir.join(format!("保留-{}.docx", uuid::Uuid::new_v4()));
        crate::vfs::write(&path, b"existing").unwrap();
        let doc = crate::docxml::parse("<p>正文</p>").unwrap();
        assert!(export(&doc, &path, &dir, &[], false).is_err());
        assert_eq!(crate::vfs::read(&path).unwrap(), b"existing");
        assert!(!export(&doc, &path, &dir, &[], true).unwrap());
        assert!(crate::vfs::read(&path).unwrap().starts_with(b"PK"));
        crate::vfs::remove_file(path).unwrap();
    }
}
