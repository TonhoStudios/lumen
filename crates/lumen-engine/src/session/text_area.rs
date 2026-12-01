use super::*;

impl NavigatorSession {
    pub(super) fn is_textarea(&self, id: NodeId) -> bool {
        self.current_doc.as_ref().and_then(|doc| doc.tag_name(id)) == Some("textarea")
    }

    pub(super) fn handle_textarea_key(
        &mut self,
        key: KeyCode,
        shift: bool,
        control: bool,
    ) -> Result<bool, LumenError> {
        let Some(id) = self.focused_node.filter(|id| self.is_textarea(*id)) else {
            return Ok(false);
        };
        match key {
            KeyCode::Enter | KeyCode::Space => {
                self.edit_textarea(Some(if key == KeyCode::Enter { '\n' } else { ' ' }), None)?;
            }
            KeyCode::Backspace | KeyCode::Delete => {
                self.edit_textarea(
                    None,
                    Some(if key == KeyCode::Backspace {
                        KeyCode::Left
                    } else {
                        KeyCode::Right
                    }),
                )?;
            }
            KeyCode::Left
            | KeyCode::Right
            | KeyCode::Up
            | KeyCode::Down
            | KeyCode::Home
            | KeyCode::End => {
                let text = self.current_doc.as_ref().unwrap().textarea_value(id);
                let selection = self
                    .selections
                    .entry(id)
                    .or_insert_with(|| Selection::collapsed(text.len()));
                *selection = selection.bounded(&text);
                selection.navigate(&text, key, shift, control);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    pub(super) fn edit_textarea(
        &mut self,
        insert: Option<char>,
        delete_direction: Option<KeyCode>,
    ) -> Result<bool, LumenError> {
        let Some(id) = self.focused_node else {
            return Ok(false);
        };
        let Some(doc) = self.current_doc.as_mut() else {
            return Ok(false);
        };
        if doc.get_attribute(id, "readonly").is_some()
            || doc.get_attribute(id, "disabled").is_some()
        {
            return Ok(false);
        }
        let mut value = doc.textarea_value(id);
        let mut selection = self
            .selections
            .get(&id)
            .copied()
            .unwrap_or_else(|| Selection::collapsed(value.len()))
            .bounded(&value);
        if selection.range().is_empty() {
            if let Some(direction) = delete_direction {
                selection.navigate(&value, direction, true, false);
            }
        }
        let range = selection.range();
        if range.is_empty() && insert.is_none() {
            return Ok(false);
        }
        let mut buffer = [0; 4];
        let replacement = insert.map_or("", |ch| ch.encode_utf8(&mut buffer));
        let size = (value.len() - range.len()).saturating_add(replacement.len());
        if let Err(v) = check_limit(
            LimitKind::FormTextBytes,
            size,
            self.options.limits.max_form_text_bytes,
        ) {
            let _ = record(
                ErrorTier::Medium,
                Subsystem::Engine,
                v.kind.as_str(),
                v.to_string(),
            );
            return Ok(false);
        }
        let caret = range.start + replacement.len();
        value.replace_range(range, replacement);
        doc.set_textarea_value(id, &value)?;
        self.selections.insert(id, Selection::collapsed(caret));
        self.form_values.insert(id, value.clone());
        self.dispatch_ui_event(&ScriptEvent {
            kind: ScriptEventKind::Input,
            target: id,
            key: None,
            value: Some(value),
        });
        Ok(true)
    }
}
