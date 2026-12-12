//! HTML media elements while no audio or video decoder is attached.
use super::{
    make_arena_promise_object, Document, LumenError, NodeId, PromiseStatus, ScriptContext,
    ScriptValue,
};
use lumen_error::{record, ErrorTier, Subsystem};

pub(super) const METHODS: &[&str] = &["load", "pause", "play", "canPlayType"];

pub(crate) fn is_media(doc: &Document, id: NodeId) -> bool {
    matches!(doc.tag_name(id), Some("video" | "audio"))
}

impl ScriptContext {
    pub(super) fn media_property(
        &self,
        doc: &Document,
        id: NodeId,
        name: &str,
    ) -> Option<ScriptValue> {
        if !is_media(doc, id) {
            return None;
        }
        Some(match name {
            "paused" => ScriptValue::Bool(true),
            "ended" | "seeking" | "muted" => ScriptValue::Bool(false),
            "autoplay" | "loop" | "controls" => {
                ScriptValue::Bool(doc.get_attribute(id, name).is_some())
            }
            "defaultMuted" => ScriptValue::Bool(doc.get_attribute(id, "muted").is_some()),
            "currentTime" | "readyState" | "networkState" => ScriptValue::Number(0.0),
            "videoWidth" | "videoHeight" if doc.tag_name(id) == Some("video") => {
                ScriptValue::Number(0.0)
            }
            "duration" => ScriptValue::Number(f64::NAN),
            "volume" | "playbackRate" | "defaultPlaybackRate" => ScriptValue::Number(1.0),
            "currentSrc" => ScriptValue::String(String::new()),
            "src" => ScriptValue::String(doc.get_attribute(id, "src").unwrap_or_default().into()),
            "error" | "srcObject" => ScriptValue::Null,
            _ if METHODS.contains(&name) => ScriptValue::Function(*self.dom_methods.get(name)?),
            _ => return None,
        })
    }

    pub(crate) fn media_call(
        &mut self,
        doc: &Document,
        id: NodeId,
        name: &str,
    ) -> Result<Option<ScriptValue>, LumenError> {
        if !is_media(doc, id) {
            return Ok(None);
        }
        Ok(Some(match name {
            "canPlayType" => ScriptValue::String(String::new()),
            "pause" => ScriptValue::Undefined,
            "load" => {
                if let Some(properties) = self.node_properties.get_mut(&id) {
                    properties
                        .retain(|(key, _)| !matches!(key.as_str(), "currentTime" | "playbackRate"));
                }
                ScriptValue::Undefined
            }
            "play" => {
                let message = "play() has no supported media source";
                let failure = record(
                    ErrorTier::Medium,
                    Subsystem::Script,
                    "MEDIA_NOT_SUPPORTED",
                    message,
                );
                let error = self.alloc_plain_object(vec![
                    (
                        "name".into(),
                        ScriptValue::String("NotSupportedError".into()),
                    ),
                    ("message".into(), ScriptValue::String(failure.message)),
                ])?;
                let pid = self.alloc_promise(PromiseStatus::Rejected(error))?;
                make_arena_promise_object(pid)
            }
            _ => return Ok(None),
        }))
    }
}
