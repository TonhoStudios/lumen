use lumen_display::DisplayItem;
use lumen_engine::{render_html_to_png, RenderOptions, RenderOutput};
use lumen_error::ScopedThreadLogDir;

fn render(css: &str, max_blur: u32, max_width: u32) -> RenderOutput {
    let mut options = RenderOptions {
        width: 80,
        height: 60,
        ..RenderOptions::default()
    };
    options.limits.max_shadow_blur_px = max_blur;
    options.limits.max_image_width = max_width;
    let html = format!(
        "<style>body{{margin:0;background:white}}div::after{{content:'';position:absolute;\
         left:20px;top:10px;width:40px;height:40px;background:black;{css}}}</style><div></div>"
    );
    render_html_to_png(&html, &options).unwrap()
}

fn red(out: &RenderOutput, x: usize, y: usize) -> u8 {
    out.framebuffer.pixels[(80 * y + x) * 4]
}

#[test]
fn rounded_pseudo_element_blurs_across_its_edges() {
    let _logs = ScopedThreadLogDir::new_temp("blur-rounded");
    let out = render(
        "border-radius:8px;--b:blur(4px);filter:var(--b) var(--other, )",
        128,
        256,
    );
    assert_eq!(red(&out, 0, 30), 255);
    assert!(red(&out, 16, 30) < 255);
    assert!(red(&out, 16, 30) > red(&out, 20, 30));
    assert!(red(&out, 20, 30) > red(&out, 26, 30));
    assert!(red(&out, 20, 10) > red(&out, 20, 30));
    assert!(red(&out, 40, 30) < 3);
}

#[test]
fn blur_preserves_thin_and_offscreen_sources() {
    let _logs = ScopedThreadLogDir::new_temp("blur-thin");
    let thin = render("width:1px;filter:blur(12px)", 128, 256);
    assert!((240..255).contains(&red(&thin, 20, 30)));
    let outside = render("left:-41px;filter:blur(4px)", 128, 256);
    assert!(red(&outside, 0, 30) < 255);
    assert_eq!(red(&outside, 20, 30), 255);
}

#[test]
fn invalid_filters_are_ignored_and_oversized_radii_are_capped() {
    let logs = ScopedThreadLogDir::new_temp("blur-invalid");
    let plain = render("filter:blur(4px);filter:none", 4, 256);
    assert_eq!(red(&plain, 20, 30), 0);
    assert_eq!(red(&plain, 19, 30), 255);
    for invalid in ["blur(-1px)", "blur(2px", "blur(20%)"] {
        let out = render(&format!("filter:{invalid}"), 4, 256);
        assert_eq!(plain.framebuffer, out.framebuffer);
    }
    let capped = render("filter:blur(100000px)", 4, 256);
    assert_eq!(
        capped.framebuffer,
        render("filter:blur(4px)", 4, 256).framebuffer
    );
    let medium = std::fs::read_to_string(logs.path().join("medium.jsonl")).unwrap();
    assert!(medium.contains("SHADOW_BLUR_PX"));
    let low = std::fs::read_to_string(logs.path().join("low.jsonl")).unwrap();
    assert!(low.contains("CSS_FILTER_UNSUPPORTED"));
}

#[test]
fn blur_allocation_is_bounded_by_viewport_and_image_limits() {
    let logs = ScopedThreadLogDir::new_temp("blur-budget");
    let css = "left:-40px;top:-40px;width:50000px;height:50000px;filter:blur(2px)";
    let out = render(css, 128, 256);
    assert_eq!(red(&out, 0, 0), 0);
    assert!(out.display_list.items.iter().any(|item| matches!(
        item, DisplayItem::DrawImage { rgba_pixels, .. } if rgba_pixels.len() <= 94 * 74 * 4
    )));
    let rejected = render(css, 128, 80);
    assert_eq!(red(&rejected, 40, 30), 255);
    let medium = std::fs::read_to_string(logs.path().join("medium.jsonl")).unwrap();
    assert!(medium.contains("IMAGE_WIDTH"));
}
