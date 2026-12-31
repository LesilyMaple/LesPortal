use super::{Line, LineStyle, Package, Page, Result, attr, is, parse, relation_id};
use resvg::usvg::roxmltree::Node;

// PresentationML stores slide order separately from filenames. Read only
// the requested slide, never the notes, master, audio or linked media.
pub(super) fn read(package: &mut Package<'_>, main: &str, page: usize) -> Result<Page> {
    let links = package.relations(main)?;
    let (path, page, pages) = {
        let xml = package.xml(main)?;
        let doc = parse(&xml)?;
        let root = doc.root_element();
        if !is(root, "presentation") {
            return Err("office");
        }
        let list = root
            .children()
            .find(|&n| is(n, "sldIdLst"))
            .ok_or("office")?;
        let ids = list
            .children()
            .filter(|&n| is(n, "sldId"))
            .collect::<Vec<_>>();
        let pages = ids.len();
        let page = page.min(pages.saturating_sub(1));
        let path = ids
            .get(page)
            .and_then(|&n| relation_id(n))
            .and_then(|id| links.get(id))
            .ok_or("office")?;
        (path, page, pages)
    };
    let links = package.relations(path)?;
    let xml = package.xml(path)?;
    let doc = parse(&xml)?;
    let root = doc.root_element();
    if !is(root, "sld") {
        return Err("office");
    }
    let mut result = Page {
        label: "PowerPoint".into(),
        lines: Vec::new(),
        page,
        pages,
        truncated: false,
    };
    if matches!(attr(root, "show"), Some("false" | "0")) {
        result.lines.push(Line {
            text: "此幻灯片已隐藏。".into(),
            style: LineStyle::Normal,
        });
        return Ok(result);
    }
    let tree = root
        .children()
        .find(|&n| is(n, "cSld"))
        .and_then(|n| n.children().find(|&n| is(n, "spTree")))
        .ok_or("office")?;
    let mut cells = 0;
    let mut remaining = 512 * 1024;
    for shape in tree
        .descendants()
        .filter(|&n| is(n, "sp") || is(n, "pic") || is(n, "graphicFrame"))
    {
        if result.lines.len() >= 256 || remaining == 0 {
            result.truncated = true;
            break;
        }
        if shape
            .ancestors()
            .any(|a| is(a, "Fallback") || (is(a, "grpSp") && hidden_shape(a)))
            || hidden_shape(shape)
        {
            continue;
        }
        if is(shape, "pic") {
            let picture = shape
                .descendants()
                .find(|&n| is(n, "blip"))
                .and_then(|n| attr(n, "embed"))
                .and_then(|id| links.get(id))
                .and_then(|path| package.picture(path));
            let caption = shape
                .descendants()
                .find(|&n| is(n, "cNvPr"))
                .and_then(|n| attr(n, "descr"))
                .unwrap_or("");
            let caption = limited(caption, &mut remaining, 1024, &mut result.truncated);
            result.truncated |= picture.is_none();
            result.lines.push(Line {
                text: caption,
                style: LineStyle::Image(picture),
            });
        } else if is(shape, "graphicFrame") {
            let Some(table) = shape.descendants().find(|&n| is(n, "tbl")) else {
                continue;
            };
            let mut rows = Vec::new();
            for tr in table.children().filter(|&n| is(n, "tr")) {
                if rows.len() >= 64 || cells >= 1024 || remaining == 0 {
                    result.truncated = true;
                    break;
                }
                let mut row = Vec::new();
                for tc in tr.children().filter(|&n| is(n, "tc")) {
                    if row.len() >= 32 || cells >= 1024 {
                        result.truncated = true;
                        break;
                    }
                    let mut value = String::new();
                    for p in tc.descendants().filter(|&n| is(n, "p")) {
                        if value.len() >= 4096 || remaining == 0 {
                            result.truncated = true;
                            break;
                        }
                        if !value.is_empty() {
                            value.push('\n');
                            remaining -= 1;
                        }
                        value.push_str(&paragraph(
                            p,
                            &mut remaining,
                            4096 - value.len(),
                            &mut result.truncated,
                        ));
                    }
                    cells += 1;
                    row.push(value);
                }
                if !row.is_empty() {
                    rows.push(row);
                }
            }
            if !rows.is_empty() {
                result.lines.push(Line {
                    text: String::new(),
                    style: LineStyle::Grid(rows),
                });
            }
        } else if let Some(body) = shape.children().find(|&n| is(n, "txBody")) {
            let role = shape
                .descendants()
                .find(|&n| is(n, "ph"))
                .and_then(|n| attr(n, "type"));
            for p in body.children().filter(|&n| is(n, "p")) {
                if result.lines.len() >= 256 || remaining == 0 {
                    result.truncated = true;
                    break;
                }
                let mut text = paragraph(p, &mut remaining, 16 * 1024, &mut result.truncated);
                if text.trim().is_empty() {
                    continue;
                }
                let style = match role {
                    Some("title" | "ctrTitle") => LineStyle::Heading(1),
                    Some("subTitle") => LineStyle::Heading(2),
                    _ => {
                        if p.descendants()
                            .any(|n| is(n, "buChar") || is(n, "buAutoNum"))
                        {
                            text.insert_str(0, "• ");
                        }
                        LineStyle::Normal
                    }
                };
                result.lines.push(Line { text, style });
            }
        }
    }
    Ok(result)
}

fn hidden_shape(shape: Node<'_, '_>) -> bool {
    shape
        .children()
        .find(Node::is_element)
        .filter(|n| {
            matches!(
                n.tag_name().name(),
                "nvSpPr" | "nvPicPr" | "nvGraphicFramePr" | "nvGrpSpPr"
            )
        })
        .and_then(|n| n.children().find(|&p| is(p, "cNvPr")))
        .is_some_and(|n| matches!(attr(n, "hidden"), Some("1" | "true")))
}

fn limited(value: &str, remaining: &mut usize, cap: usize, truncated: &mut bool) -> String {
    let end = value.floor_char_boundary(cap.min(*remaining));
    *remaining -= end;
    *truncated |= end < value.len();
    value[..end].to_owned()
}

fn paragraph(p: Node<'_, '_>, remaining: &mut usize, cap: usize, truncated: &mut bool) -> String {
    let mut text = String::new();
    for run in p.children().filter(|n| n.is_element()) {
        if text.len() >= cap || *remaining == 0 {
            *truncated = true;
            break;
        }
        if is(run, "br") {
            text.push('\n');
            *remaining -= 1;
        } else if is(run, "r") || is(run, "fld") {
            for value in run.children().filter(|&n| is(n, "t")) {
                text.push_str(&limited(
                    value.text().unwrap_or(""),
                    remaining,
                    cap - text.len(),
                    truncated,
                ));
            }
        }
    }
    text
}
