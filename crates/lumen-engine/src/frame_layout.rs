//! Laying a frame out, or drawing the last frame's layout again, and moving its display list
//! from the content side to the host side.

use std::collections::HashMap;

use lumen_display::{DisplayList, SharedPixels};
use lumen_error::{record, ErrorTier, LumenError, Subsystem};
use lumen_ipc::{ContentToHost, HostToContent, IpcChannel, OsIpcChannel};
use lumen_layout::{
    layout_page, scroll_page, LayoutInteractionState, LayoutTree, PageInputs, PaintCache,
    RetainedLayout, ViewportScroll,
};
use lumen_limits::ResourceLimits;

/// What a session keeps of its frames for the next one.
pub(crate) struct FrameLayout<'a> {
    /// Pixels painting computed, kept between the frames of one page.
    pub cache: &'a mut PaintCache,
    /// The layout the last frame kept; this frame's layout when the call returns.
    pub retained: &'a mut Option<RetainedLayout>,
    /// The last frame's tree, given when nothing its layout was computed from changed: the
    /// frame then draws `retained` again at the new scroll offset. It is left in place if
    /// that fails.
    pub previous_tree: &'a mut Option<LayoutTree>,
}

/// Whether [`lay_out`] laid the page out or drew the last layout again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LayoutWork {
    LaidOut,
    Reused,
}

/// Lays the page out at `scroll`, or with `kept` and a previous tree, draws that layout again.
pub(crate) fn lay_out(
    inputs: &PageInputs<'_>,
    viewport: (u32, u32),
    scroll: ViewportScroll,
    state: &LayoutInteractionState,
    kept: Option<FrameLayout<'_>>,
) -> Result<(LayoutTree, DisplayList, LayoutWork), LumenError> {
    let Some(kept) = kept else {
        let mut cache = PaintCache::default();
        let (tree, list, _) = layout_page(inputs, viewport, scroll, state, &mut cache)?;
        return Ok((tree, list, LayoutWork::LaidOut));
    };
    if let (Some(mut tree), Some(retained)) = (kept.previous_tree.take(), kept.retained.as_mut()) {
        return match scroll_page(inputs, &mut tree, retained, scroll, kept.cache) {
            Ok(list) => Ok((tree, list, LayoutWork::Reused)),
            Err(err) => {
                *kept.previous_tree = Some(tree);
                *kept.retained = None;
                Err(err)
            }
        };
    }
    *kept.retained = None;
    let (tree, list, retained) = layout_page(inputs, viewport, scroll, state, kept.cache)?;
    *kept.retained = Some(retained);
    Ok((tree, list, LayoutWork::LaidOut))
}

/// Sends `list` from `content` to `host` and returns what the host received, with the number
/// of bytes that travelled.
///
/// Both ends live in this process, so the images the list draws are already on the host side:
/// the list travels with each image written as its digest
/// ([`DisplayList::encode_binary_with_image_refs`]) and the host takes the pixels from the
/// sent list, instead of copying every image each frame. Everything else in the list is
/// still checked by the decoder as any frame from the content side is.
pub(crate) fn transfer_display_list(
    list: DisplayList,
    limits: &ResourceLimits,
    content: &OsIpcChannel<ContentToHost, HostToContent>,
    host: &OsIpcChannel<HostToContent, ContentToHost>,
) -> Result<(DisplayList, usize), LumenError> {
    let images: HashMap<u64, SharedPixels> = list
        .images()
        .into_iter()
        .map(|(_, _, pixels)| (pixels.digest(), pixels.clone()))
        .collect();
    let bytes = list.encode_binary_with_image_refs(limits)?;
    drop(list);
    let sent = content.send(&ContentToHost::ViewFrame(bytes))?;
    let ContentToHost::ViewFrame(bytes) = host.recv()? else {
        return Err(record(
            ErrorTier::High,
            Subsystem::Engine,
            "UNEXPECTED_IPC_MESSAGE",
            "host endpoint expected a frame",
        ));
    };
    let list = DisplayList::decode_binary_with_image_refs(&bytes, limits, &mut |digest| {
        images.get(&digest).cloned()
    })?;
    Ok((list, sent))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lumen_display::{Color, DisplayItem, Rect};
    use lumen_ipc::os_ipc_pair;

    fn list_with_image(pixels: &SharedPixels) -> DisplayList {
        let limits = ResourceLimits::default();
        let mut list = DisplayList::new(64, 64, Color::WHITE);
        list.push_item(
            DisplayItem::DrawImage {
                rect: Rect {
                    x: 0.0,
                    y: 0.0,
                    width: 64.0,
                    height: 64.0,
                },
                width: 64,
                height: 64,
                rgba_pixels: pixels.clone(),
            },
            &limits,
        )
        .unwrap();
        list
    }

    #[test]
    fn images_arrive_without_their_pixels_travelling() {
        let _logs = lumen_error::ScopedThreadLogDir::new_temp("frame_transfer");
        let limits = ResourceLimits::default();
        let (host, content) = os_ipc_pair::<HostToContent, ContentToHost>(limits).unwrap();
        let pixels = SharedPixels::new(vec![7; 64 * 64 * 4]);
        let list = list_with_image(&pixels);
        let full = list.encode_binary(&limits).unwrap().len();

        let (received, sent) =
            transfer_display_list(list.clone(), &limits, &content, &host).unwrap();
        assert_eq!(received, list);
        assert!(sent < full, "{sent} bytes sent, {full} with pixels");
        let DisplayItem::DrawImage { rgba_pixels, .. } = &received.items[0] else {
            panic!("an image");
        };
        assert_eq!(rgba_pixels.id(), pixels.id(), "the same buffer, not a copy");
    }
}
