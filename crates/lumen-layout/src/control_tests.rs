//! Form controls: buttons are boxes with their own content, and style sheets decide how controls look.

use lumen_display::{DisplayItem, Rect};

use crate::test_page::{lay_out, Page};

#[test]
fn buttons_show_the_elements_in_them() {
    let page = lay_out(
        "svg { display: inline-block }",
        "<button id=b><svg id=icon width=20 height=20><rect width=20 height=20 /></svg></button>",
    );
    let (button, icon) = (page.rects["b"], page.rects["icon"]);
    assert_eq!(icon.width, 20.0);
    assert!(icon.x >= button.x && icon.x + icon.width <= button.x + button.width);
    assert!(page
        .list
        .items
        .iter()
        .any(|item| matches!(item, DisplayItem::DrawImage { .. })));
}

#[test]
fn style_rules_can_take_the_look_of_a_control_away() {
    let body = "<button>a</button><input value=b><select><option>c</select>";
    let plain = lay_out("", body);
    let boxes = |page: &Page| {
        page.list
            .items
            .iter()
            .filter(|item| {
                matches!(
                    item,
                    DisplayItem::FillRect { .. } | DisplayItem::StrokeBorder { .. }
                )
            })
            .count()
    };
    let bare = lay_out("button, input, select { background: 0 0; border: 0 }", body);
    assert_eq!(boxes(&plain) - boxes(&bare), 6);
}

#[test]
fn block_buttons_are_as_wide_as_their_content() {
    let page = lay_out(
        "button { display: block } #wide { width: 300px }",
        "<button id=narrow>a</button><button id=wide>a</button>",
    );
    assert!(page.rects["narrow"].width < 100.0);
    assert_eq!(page.rects["wide"].x, page.rects["narrow"].x);
    assert!(page.rects["wide"].width >= 300.0);
}

#[test]
fn the_content_of_a_tall_button_is_in_its_middle() {
    let page = lay_out(
        "button { height: 100px; box-sizing: border-box } i { display: block; height: 10px }",
        "<button id=b><i id=i></i></button>",
    );
    let (button, inner) = (page.rects["b"], page.rects["i"]);
    let middle = |rect: Rect| rect.y + rect.height / 2.0;
    assert!((middle(button) - middle(inner)).abs() < 0.5);
}

#[test]
fn check_boxes_without_an_appearance_are_not_drawn() {
    let css = "input { background: none; border: 0; width: 48px; height: 48px }";
    let body = "<input id=c type=checkbox checked>";
    let drawn = lay_out(css, body);
    assert_eq!(drawn.rects["c"].width, 48.0);
    assert!(!drawn.list.items.is_empty());
    let bare = lay_out(&format!("{css} input {{ appearance: none }}"), body);
    assert!(bare.list.items.is_empty(), "{:?}", bare.list.items);
}
