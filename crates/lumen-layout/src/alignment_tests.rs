//! Alignment, order and tracks of flex and grid containers.

use crate::test_page::lay_out;

const BASE: &str = "body { margin: 0 } #box { width: 300px } #box > * { height: 10px }";

#[test]
fn flex_items_can_align_themselves() {
    let page = lay_out(
        &format!(
            "{BASE} #box {{ display: flex; height: 100px }} #box > * {{ width: 20px }} \
             #b {{ align-self: center }} #c {{ align-self: flex-end }} \
             #d {{ height: auto; align-self: stretch }}"
        ),
        "<div id=box><p id=a></p><div id=b></div><div id=c></div><div id=d></div></div>",
    );
    assert_eq!(page.at("b"), "20,45,20,10");
    assert_eq!(page.at("c"), "40,90,20,10");
    assert_eq!(page.at("d"), "60,0,20,100");
}

#[test]
fn order_moves_items_without_moving_equal_ones() {
    for display in ["flex", "grid; grid-template-columns: 20px 20px 20px"] {
        let page = lay_out(
            &format!(
                "{BASE} #box {{ display: {display} }} #box > * {{ width: 20px }} \
                 #a {{ order: 1 }} #c {{ order: -1 }}"
            ),
            "<div id=box><div id=a></div><div id=b></div><div id=c></div></div>",
        );
        assert_eq!(
            [page.at("c"), page.at("b"), page.at("a")],
            ["0,0,20,10", "20,0,20,10", "40,0,20,10"]
        );
    }
}

#[test]
fn space_evenly_leaves_the_same_space_everywhere() {
    let page = lay_out(
        &format!(
            "{BASE} #box {{ display: flex; justify-content: space-evenly }} \
             #box > * {{ width: 120px }}"
        ),
        "<div id=box><div id=a></div><div id=b></div></div>",
    );
    assert_eq!(
        [page.at("a"), page.at("b")],
        ["20,0,120,10", "160,0,120,10"]
    );
}

#[test]
fn grid_items_align_in_both_directions() {
    let page = lay_out(
        &format!(
            "{BASE} #box {{ display: grid; place-items: center; grid-template-rows: 50px 50px }} \
             i {{ display: block; width: 20px; height: 10px }} #b {{ place-self: end start }}"
        ),
        "<div id=box><div id=a><i></i></div><div id=b><i></i></div></div>",
    );
    assert_eq!(page.at("a"), "140,20,20,10");
    assert_eq!(page.at("b"), "0,90,20,10");
}

#[test]
fn tracks_repeat_to_fill_the_grid() {
    let body = "<div id=box><div id=a></div><div id=b></div></div>";
    let css = |count: &str| {
        format!(
            "{BASE} #box {{ display: grid; \
             grid-template-columns: repeat({count}, minmax(90px, 1fr)) }}"
        )
    };
    let fill = lay_out(&css("auto-fill"), body);
    assert_eq!([fill.at("a"), fill.at("b")], ["0,0,100,10", "100,0,100,10"]);
    let fit = lay_out(&css("auto-fit"), body);
    assert_eq!([fit.at("a"), fit.at("b")], ["0,0,150,10", "150,0,150,10"]);
}

#[test]
fn named_areas_make_a_page() {
    let page = lay_out(
        &format!(
            "{BASE} #box {{ display: grid; grid-template-columns: 100px 1fr; \
             grid-template-areas: 'top top' 'side main' }} \
             #a {{ grid-area: main }} #b {{ grid-area: top }} #c {{ grid-area: side }}"
        ),
        "<div id=box><div id=a></div><div id=b></div><div id=c></div></div>",
    );
    assert_eq!(page.at("b"), "0,0,300,10");
    assert_eq!(page.at("c"), "0,10,100,10");
    assert_eq!(page.at("a"), "100,10,200,10");
}

#[test]
fn columns_of_a_percentage_and_a_length() {
    let page = lay_out(
        &format!(
            "{BASE} #box {{ display: grid; \
             grid-template-columns: calc(50% + 30px) 25% calc(25% - 30px) }} \
             #c {{ width: calc(100% - 5px) }}"
        ),
        "<div id=box><div id=a></div><div id=b></div><div id=c></div></div>",
    );
    assert_eq!(page.at("b"), "180,0,75,10");
    assert_eq!(page.at("c"), "255,0,40,10");
}

#[test]
fn items_go_to_lines_with_a_name() {
    let page = lay_out(
        &format!(
            "{BASE} #box {{ display: grid; grid-template-columns: \
             [full-start] 50px [content-start] 1fr [content-end] 50px [full-end] }} \
             #a {{ grid-column: content }} #b {{ grid-column: full }} \
             #c {{ grid-column: content-end / full-end }} #d {{ grid-column: nowhere }}"
        ),
        "<div id=box><div id=a></div><div id=b></div><div id=c></div><div id=d></div></div>",
    );
    assert_eq!(page.at("a"), "50,0,200,10");
    assert_eq!(page.at("b"), "0,10,300,10");
    assert_eq!(page.at("c"), "250,20,50,10");
    assert_eq!(page.at("d"), "0,30,50,10");
}

#[test]
fn shorthands_make_rows_columns_and_areas() {
    let page = lay_out(
        &format!(
            "{BASE} #box {{ display: grid; \
             grid-template: 'top top' 20px 'side main' 30px / 100px 1fr; grid-auto-rows: 40px }} \
             #a {{ grid-area: main }} #b {{ grid-area: top }} #box > * {{ height: auto }}"
        ),
        "<div id=box><div id=a></div><div id=b></div><div id=c></div><div id=d></div></div>",
    );
    assert_eq!(page.at("a"), "100,20,200,30");
    assert_eq!(page.at("b"), "0,0,300,20");
    assert_eq!(page.at("c"), "0,20,100,30");
    assert_eq!(page.at("d"), "0,50,100,40");
}

#[test]
fn rows_share_the_height_of_the_grid() {
    let body = "<div id=box><div id=a></div></div>";
    let at = |css: &str| {
        let rules = format!("{BASE} #box {{ display: grid; {css} }} #a {{ width: 20px }}");
        lay_out(&rules, body).at("a")
    };
    assert_eq!(at("height: 100px; place-items: center"), "140,45,20,10");
    assert_eq!(at("min-height: 100px; align-items: end"), "0,90,20,10");
    assert_eq!(at("height: 100px; place-content: center"), "140,45,20,10");
    assert_eq!(at("height: 100px; align-content: end"), "0,90,20,10");
}

#[test]
fn lines_of_flex_containers_share_the_height() {
    let at = |how: &str| {
        let page = lay_out(
            &format!(
                "{BASE} #box {{ display: flex; flex-wrap: wrap; height: 100px; \
                 align-content: {how} }} #box > * {{ width: 200px }}"
            ),
            "<div id=box><div id=a></div><div id=b></div></div>",
        );
        [page.at("a"), page.at("b")]
    };
    assert_eq!(at("stretch"), ["0,0,200,10", "0,50,200,10"]);
    assert_eq!(at("center"), ["0,40,200,10", "0,50,200,10"]);
    assert_eq!(at("space-between"), ["0,0,200,10", "0,90,200,10"]);
}

#[test]
fn nested_containers_are_measured_once() {
    let depth = 24;
    let body = format!(
        "{}<i id=deep>x</i>{}",
        "<div class=g>".repeat(depth),
        "</div>".repeat(depth)
    );
    let page = lay_out(
        "body { margin: 0 } .g { display: grid; justify-items: center; \
         grid-template-columns: auto 1fr } .g .g { display: flex } .g .g .g { display: grid }",
        &body,
    );
    assert!(page.rects.contains_key("deep"));
}

#[test]
fn blocks_in_links_do_not_widen_columns() {
    let page = lay_out(
        "body { margin: 0 } #box { display: grid; width: 200px; grid-template-columns: 1fr 1fr }",
        "<div id=box><div id=a><a><div>one two three four five six seven eight nine ten</div>\
         </a></div><div id=b>x</div></div>",
    );
    assert!(page.at("b").starts_with("100,0,100,"), "{}", page.at("b"));
}
