use super::*;

/// Encode directly into the bounded request buffer, normalizing HTML newlines to CRLF.
fn append_component(
    out: &mut String,
    value: &str,
    limit: usize,
    kind: LimitKind,
) -> Result<(), LumenError> {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut bytes = value.bytes().peekable();
    while let Some(b) = bytes.next() {
        let mut escaped = [b'%', HEX[(b >> 4) as usize], HEX[(b & 15) as usize]];
        let chunk = match b {
            b'\r' | b'\n' => {
                if b == b'\r' && bytes.peek() == Some(&b'\n') {
                    bytes.next();
                }
                "%0D%0A"
            }
            b' ' => "+",
            _ => {
                let len = if b.is_ascii_alphanumeric() || b"*-._".contains(&b) {
                    escaped[0] = b;
                    1
                } else {
                    3
                };
                std::str::from_utf8(&escaped[..len]).expect("ASCII form encoding")
            }
        };
        check_size(out.len().saturating_add(chunk.len()), limit, kind)?;
        out.push_str(chunk);
    }
    Ok(())
}

fn check_size(size: usize, limit: usize, kind: LimitKind) -> Result<(), LumenError> {
    check_limit(kind, size, limit).map_err(|v| {
        record(
            ErrorTier::Medium,
            Subsystem::Engine,
            v.kind.as_str(),
            v.to_string(),
        )
    })
}

fn append_pair(
    data: &mut String,
    name: &str,
    value: &str,
    limit: usize,
    kind: LimitKind,
) -> Result<(), LumenError> {
    check_size(
        data.len().saturating_add(1 + usize::from(!data.is_empty())),
        limit,
        kind,
    )?;
    if !data.is_empty() {
        data.push('&');
    }
    append_component(data, name, limit, kind)?;
    check_size(data.len().saturating_add(1), limit, kind)?;
    data.push('=');
    append_component(data, value, limit, kind)?;
    Ok(())
}

pub(super) fn encode(
    doc: &Document,
    form: NodeId,
    submitter: Option<NodeId>,
    limit: usize,
    kind: LimitKind,
) -> Result<String, LumenError> {
    let mut data = String::new();
    for id in controls(doc, form) {
        let Some(name) = doc.get_attribute(id, "name").filter(|s| !s.is_empty()) else {
            continue;
        };
        if disabled(doc, id) {
            continue;
        }
        let ty = doc
            .get_attribute(id, "type")
            .unwrap_or("")
            .to_ascii_lowercase();
        let value = match doc.tag_name(id) {
            Some("textarea") => doc.textarea_value(id),
            Some("select") => {
                for value in selected_values(doc, id) {
                    append_pair(&mut data, name, &value, limit, kind)?;
                }
                continue;
            }
            Some("input" | "button") if is_submit_button(doc, id) => {
                if Some(id) != submitter {
                    continue;
                }
                doc.get_attribute(id, "value").unwrap_or("").to_owned()
            }
            Some("input") if matches!(ty.as_str(), "radio" | "checkbox") => {
                if doc.get_attribute(id, "checked").is_none() {
                    continue;
                }
                doc.get_attribute(id, "value").unwrap_or("on").to_owned()
            }
            Some("input") if !matches!(ty.as_str(), "button" | "reset" | "image" | "file") => {
                doc.get_attribute(id, "value").unwrap_or("").to_owned()
            }
            _ => continue,
        };
        append_pair(&mut data, name, &value, limit, kind)?;
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn successful_controls_keep_order_and_exclude_other_forms_and_disabled_fields() {
        let limits = ResourceLimits::default();
        let doc=lumen_html::parse_html(r#"
            <input form="f" name="v" value="one"><form id="f">
            <input name="skip" disabled><input type="checkbox" name="skip">
            <input type="checkbox" name="check" checked><input type="hidden" name="v" value="two">
            <input type="radio" name="group"><input type="radio" name="group" value="chosen" checked>
            <select multiple name="v"><option selected>A</option><option selected>B</option>
            <option selected disabled>C</option></select>
            <fieldset disabled><legend><input name="legend" value="ok"></legend><input name="skip"></fieldset>
            <button name="skip">Other</button><input id="s" type="submit" name="send" value="yes">
            </form><form><input name="skip"></form>"#, &limits).unwrap().document;
        let form = doc.get_element_by_id("f").unwrap();
        let submitter = doc.get_element_by_id("s");
        let result = encode(&doc, form, submitter, 1024, LimitKind::UrlBytes).unwrap();
        assert_eq!(
            result,
            "v=one&check=on&v=two&group=chosen&v=A&v=B&legend=ok&send=yes"
        );
        assert_eq!(
            encode(&doc, form, submitter, result.len() - 1, LimitKind::UrlBytes)
                .unwrap_err()
                .code,
            "URL_BYTES"
        );
    }
}
