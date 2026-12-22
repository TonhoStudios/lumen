//! Fonts with PostScript (`CFF `) outlines, built here byte by byte.

use lumen_limits::ResourceLimits;

use crate::tests::{
    assemble_sfnt, make_head, make_hhea, make_maxp, write_i16, write_u16, write_u32,
};
use crate::Font;

/// A Type 2 charstring operand.
fn num(out: &mut Vec<u8>, v: i16) {
    if (-107..=107).contains(&v) {
        out.push(u8::try_from(v + 139).unwrap());
    } else {
        out.push(28);
        out.extend_from_slice(&v.to_be_bytes());
    }
}

/// A charstring from operands and operators: numbers are operands, `Op(n)` operators.
enum Cs {
    N(i16),
    Op(u8),
    Raw(u8),
}

fn charstring(code: &[Cs]) -> Vec<u8> {
    let mut out = Vec::new();
    for item in code {
        match *item {
            Cs::N(v) => num(&mut out, v),
            Cs::Op(op) | Cs::Raw(op) => out.push(op),
        }
    }
    out
}

/// A CFF INDEX with 4-byte offsets.
fn index(items: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    write_u16(&mut out, u16::try_from(items.len()).unwrap());
    if items.is_empty() {
        return out;
    }
    out.push(4);
    let mut offset = 1u32;
    write_u32(&mut out, offset);
    for item in items {
        offset += u32::try_from(item.len()).unwrap();
        write_u32(&mut out, offset);
    }
    for item in items {
        out.extend_from_slice(item);
    }
    out
}

/// A DICT integer in its fixed five-byte form, so offsets can be computed up front.
fn dict_int(out: &mut Vec<u8>, v: i32) {
    out.push(29);
    out.extend_from_slice(&v.to_be_bytes());
}

/// A CFF table with these charstrings, global subroutines and local subroutines.
fn cff_table(charstrings: &[Vec<u8>], global: &[Vec<u8>], local: &[Vec<u8>]) -> Vec<u8> {
    let header = [1u8, 0, 4, 4];
    let names = index(&[b"T".to_vec()]);
    let strings = index(&[]);
    let globals = index(global);
    let chars = index(charstrings);
    let locals = index(local);
    // Top DICT: CharStrings (17) and Private (18); 5 + 1 + 5 + 5 + 1 bytes.
    let top_len = 17;
    let top_index_len = index(&[vec![0; top_len]]).len();
    let charstrings_at = header.len() + names.len() + top_index_len + strings.len() + globals.len();
    let private_at = charstrings_at + chars.len();
    // Private DICT: Subrs (19), relative to the Private DICT: 5 + 1 bytes.
    let private_len = 6;
    let mut top = Vec::new();
    dict_int(&mut top, i32::try_from(charstrings_at).unwrap());
    top.push(17);
    dict_int(&mut top, private_len);
    dict_int(&mut top, i32::try_from(private_at).unwrap());
    top.push(18);
    assert_eq!(top.len(), top_len);
    let mut private = Vec::new();
    dict_int(&mut private, private_len);
    private.push(19);

    let mut out = header.to_vec();
    out.extend(names);
    out.extend(index(&[top]));
    out.extend(strings);
    out.extend(globals);
    out.extend(chars);
    out.extend(private);
    out.extend(locals);
    out
}

/// An `OTTO` font mapping 'A' to glyph 1, with 1000 units per em.
fn otto_font(cff: Vec<u8>, num_glyphs: u16) -> Vec<u8> {
    otto_font_with(*b"CFF ", cff, num_glyphs)
}

/// [`otto_font`] with its outlines in the table `tag`.
fn otto_font_with(tag: [u8; 4], cff: Vec<u8>, num_glyphs: u16) -> Vec<u8> {
    let mut cmap = Vec::new();
    write_u16(&mut cmap, 0);
    write_u16(&mut cmap, 1);
    write_u16(&mut cmap, 3);
    write_u16(&mut cmap, 1);
    write_u32(&mut cmap, 12);
    write_u16(&mut cmap, 4);
    write_u16(&mut cmap, 32);
    write_u16(&mut cmap, 0);
    write_u16(&mut cmap, 4);
    write_u16(&mut cmap, 4);
    write_u16(&mut cmap, 1);
    write_u16(&mut cmap, 0);
    write_u16(&mut cmap, 0x0041);
    write_u16(&mut cmap, 0xFFFF);
    write_u16(&mut cmap, 0);
    write_u16(&mut cmap, 0x0041);
    write_u16(&mut cmap, 0xFFFF);
    write_i16(&mut cmap, 1 - 0x0041);
    write_i16(&mut cmap, 1);
    write_u16(&mut cmap, 0);
    write_u16(&mut cmap, 0);
    let mut hmtx = Vec::new();
    for _ in 0..num_glyphs {
        write_u16(&mut hmtx, 600);
        write_i16(&mut hmtx, 0);
    }
    let mut bytes = assemble_sfnt(vec![
        (*b"head", make_head(1000, 0)),
        (*b"hhea", make_hhea(800, -200, 0, num_glyphs)),
        (*b"maxp", make_maxp(num_glyphs)),
        (*b"cmap", cmap),
        (*b"hmtx", hmtx),
        (tag, cff),
    ]);
    bytes[0..4].copy_from_slice(b"OTTO");
    bytes
}

/// Glyph 1: a square (100..300, 0..200) drawn with hints, a hint mask and lines, then a
/// curve (400..500) drawn by a local subroutine, closed by a global one.
fn sample_font() -> Vec<u8> {
    use Cs::{Op, Raw, N};
    let notdef = charstring(&[Op(14)]);
    let glyph = charstring(&[
        // width 600, one hstem pair: hstemhm with an odd operand count carries the width
        N(600),
        N(0),
        N(10),
        Op(18),
        Op(19),
        Raw(0b1000_0000),
        N(100),
        N(0),
        Op(21),
        N(200),
        N(200),
        N(-200),
        Op(6),
        N(-107),
        Op(10),
        N(-107),
        Op(29),
        Op(14),
    ]);
    let local = charstring(&[
        N(300),
        N(-200),
        Op(21),
        N(0),
        N(100),
        N(100),
        N(0),
        N(0),
        N(-100),
        Op(8),
        Op(11),
    ]);
    let global = charstring(&[N(-100), N(0), Op(5), Op(11)]);
    otto_font(cff_table(&[notdef, glyph], &[global], &[local]), 2)
}

#[test]
fn fonts_with_cff_outlines_draw_their_glyphs() {
    let _logs = lumen_error::ScopedThreadLogDir::new_temp("cff_draw");
    let font = Font::from_ttf_bytes(&sample_font(), &ResourceLimits::default()).expect("CFF font");
    let metrics = font.glyph_metrics(1, 100.0).expect("metrics");
    assert_eq!(
        (
            metrics.bounds_xmin,
            metrics.bounds_ymin,
            metrics.bounds_xmax,
            metrics.bounds_ymax
        ),
        (100, 0, 500, 200)
    );
    assert!((metrics.advance_width - 60.0).abs() < 0.01);

    // At 100 px a font unit is 0.1 px: the glyph spans 40 x 20 px.
    let glyph = font.rasterize_char('A', 100.0).expect("rasterize");
    assert_eq!((glyph.width, glyph.height), (40, 20));
    let at = |x: u32, y: u32| glyph.coverage[(y * glyph.width + x) as usize];
    assert_eq!(at(10, 10), 255, "inside the square");
    assert_eq!(at(25, 10), 0, "between the square and the curve");
    assert_eq!(at(35, 18), 255, "inside the curve, near its base");
    assert_eq!(at(31, 12), 0, "outside the curve, near its start");
}

#[test]
fn cubic_curves_stay_close_to_their_quadratic_replacement() {
    let _logs = lumen_error::ScopedThreadLogDir::new_temp("cff_curve");
    // A full-height arch (0,0)-(0,1000)-(1000,1000)-(1000,0): its top is at y = 750.
    use Cs::{Op, N};
    let arch = charstring(&[
        N(0),
        N(0),
        Op(21),
        N(0),
        N(1000),
        N(1000),
        N(0),
        N(0),
        N(-1000),
        Op(8),
        Op(14),
    ]);
    let font = Font::from_ttf_bytes(
        &otto_font(cff_table(&[charstring(&[Op(14)]), arch], &[], &[]), 2),
        &ResourceLimits::default(),
    )
    .expect("CFF font");
    let glyph = font.rasterize_char('A', 1000.0).expect("rasterize");
    // The top row of pixels is the top of the arch: 750 px above the baseline.
    assert_eq!(glyph.bearing_y, 750);
    let middle = glyph.coverage[(glyph.width / 2) as usize];
    assert!(middle > 0, "the arch reaches its true top");
}

#[test]
fn malformed_cff_fonts_are_rejected() {
    let _logs = lumen_error::ScopedThreadLogDir::new_temp("cff_malformed");
    let limits = ResourceLimits::default();
    use Cs::{Op, N};
    let notdef = charstring(&[Op(14)]);

    // A subroutine that calls itself forever.
    let recursive = charstring(&[N(-107), Op(10), Op(11)]);
    let caller = charstring(&[N(-107), Op(10), Op(14)]);
    let err = Font::from_ttf_bytes(
        &otto_font(cff_table(&[notdef.clone(), caller], &[], &[recursive]), 2),
        &limits,
    )
    .expect_err("endless subroutines");
    assert_eq!(err.code, "CFF_INVALID");

    // More operands than the stack holds.
    let mut flood: Vec<Cs> = (0..49).map(|_| N(1)).collect();
    flood.push(Op(5));
    let err = Font::from_ttf_bytes(
        &otto_font(
            cff_table(&[notdef.clone(), charstring(&flood)], &[], &[]),
            2,
        ),
        &limits,
    )
    .expect_err("stack overflow");
    assert_eq!(err.code, "CFF_INVALID");

    // A missing subroutine and a deprecated operator.
    for code in [
        vec![N(5), Op(29), Op(14)],
        vec![N(1), N(2), Op(12), Op(9), Op(14)],
    ] {
        let err = Font::from_ttf_bytes(
            &otto_font(cff_table(&[notdef.clone(), charstring(&code)], &[], &[]), 2),
            &limits,
        )
        .expect_err("invalid charstring");
        assert_eq!(err.code, "CFF_INVALID");
    }

    // Fewer charstrings than glyphs.
    let err = Font::from_ttf_bytes(&otto_font(cff_table(&[notdef], &[], &[]), 2), &limits)
        .expect_err("charstring count");
    assert_eq!(err.code, "CFF_INVALID");

    // Every truncation of a valid table fails cleanly.
    let whole = sample_font();
    let cff_at = whole.windows(4).position(|w| w == b"CFF ").unwrap();
    let offset = u32::from_be_bytes(whole[cff_at + 8..cff_at + 12].try_into().unwrap()) as usize;
    let length = u32::from_be_bytes(whole[cff_at + 12..cff_at + 16].try_into().unwrap()) as usize;
    for cut in 0..length {
        let mut bytes = whole.clone();
        bytes[cff_at + 12..cff_at + 16].copy_from_slice(&u32::try_from(cut).unwrap().to_be_bytes());
        assert!(
            Font::from_ttf_bytes(&bytes, &limits).is_err(),
            "CFF table cut at {cut} of {length} (offset {offset}) was accepted"
        );
    }
}

#[test]
fn cff_glyphs_obey_the_glyph_point_limit() {
    let _logs = lumen_error::ScopedThreadLogDir::new_temp("cff_points");
    use Cs::{Op, N};
    let mut code = vec![N(0), N(0), Op(21)];
    for _ in 0..40 {
        code.extend([N(10), N(0), N(0), N(10), Op(5)]);
    }
    code.push(Op(14));
    let bytes = otto_font(
        cff_table(&[charstring(&[Op(14)]), charstring(&code)], &[], &[]),
        2,
    );
    let tight = ResourceLimits {
        max_glyph_points: 32,
        ..ResourceLimits::default()
    };
    let err = Font::from_ttf_bytes(&bytes, &tight).expect_err("too many points");
    assert_eq!(err.code, "GLYPH_POINTS");
    assert!(Font::from_ttf_bytes(&bytes, &ResourceLimits::default()).is_ok());
}

/// A CID-keyed CFF table: two glyphs, two Font DICTs, each with its own local subroutines;
/// FDSelect gives glyph 0 the first Font DICT and glyph 1 the second.
fn cid_cff_table(charstrings: &[Vec<u8>], locals: [&[Vec<u8>]; 2]) -> Vec<u8> {
    let header = [1u8, 0, 4, 4];
    let names = index(&[b"T".to_vec()]);
    let strings = index(&[]);
    let globals = index(&[]);
    let chars = index(charstrings);
    // ROS (3 + 2 bytes op) 17, CharStrings 6, FDArray 7, FDSelect 7.
    let top_len = 37;
    let top_index_len = index(&[vec![0; top_len]]).len();
    let charstrings_at = header.len() + names.len() + top_index_len + strings.len() + globals.len();
    let fd_select_at = charstrings_at + chars.len();
    // Format 3, two ranges: glyph 0 -> FD 0, glyph 1 -> FD 1, sentinel 2.
    let fd_select = vec![3u8, 0, 2, 0, 0, 0, 0, 1, 1, 0, 2];
    let fd_array_at = fd_select_at + fd_select.len();
    let font_dict_len = 11;
    let fd_array_len = index(&[vec![0; font_dict_len], vec![0; font_dict_len]]).len();
    let private_len = 6;
    let private_at = [
        fd_array_at + fd_array_len,
        fd_array_at + fd_array_len + private_len,
    ];
    let local_index = [index(locals[0]), index(locals[1])];

    let mut top = Vec::new();
    for v in [0, 0, 0] {
        dict_int(&mut top, v);
    }
    top.extend([12, 30]);
    dict_int(&mut top, i32::try_from(charstrings_at).unwrap());
    top.push(17);
    dict_int(&mut top, i32::try_from(fd_array_at).unwrap());
    top.extend([12, 36]);
    dict_int(&mut top, i32::try_from(fd_select_at).unwrap());
    top.extend([12, 37]);
    assert_eq!(top.len(), top_len);

    let mut font_dicts = Vec::new();
    let mut privates = Vec::new();
    for fd in 0..2 {
        let mut dict = Vec::new();
        dict_int(&mut dict, private_len as i32);
        dict_int(&mut dict, i32::try_from(private_at[fd]).unwrap());
        dict.push(18);
        font_dicts.push(dict);
        // The local subroutines of each Font DICT follow both Private DICTs.
        let subrs_at = private_at[1] + private_len + if fd == 0 { 0 } else { local_index[0].len() };
        let mut private = Vec::new();
        dict_int(
            &mut private,
            i32::try_from(subrs_at - private_at[fd]).unwrap(),
        );
        private.push(19);
        privates.push(private);
    }

    let mut out = header.to_vec();
    out.extend(names);
    out.extend(index(&[top]));
    out.extend(strings);
    out.extend(globals);
    out.extend(chars);
    out.extend(fd_select);
    out.extend(index(&font_dicts));
    for private in privates {
        out.extend(private);
    }
    for local in local_index {
        out.extend(local);
    }
    out
}

#[test]
fn cid_keyed_cff_fonts_use_the_subroutines_of_each_glyphs_font_dict() {
    let _logs = lumen_error::ScopedThreadLogDir::new_temp("cff_cid");
    use Cs::{Op, N};
    let square = |size: i16| {
        charstring(&[
            N(0),
            N(0),
            Op(21),
            N(size),
            N(size),
            N(-size),
            Op(6),
            Op(11),
        ])
    };
    let calls_local = charstring(&[N(-107), Op(10), Op(14)]);
    let bytes = otto_font(
        cid_cff_table(
            &[calls_local.clone(), calls_local],
            [&[square(500)], &[square(100)]],
        ),
        2,
    );
    let font = Font::from_ttf_bytes(&bytes, &ResourceLimits::default()).expect("CID-keyed font");
    let notdef = font.glyph_metrics(0, 100.0).expect("glyph 0");
    let glyph = font.glyph_metrics(1, 100.0).expect("glyph 1");
    assert_eq!((notdef.bounds_xmax, notdef.bounds_ymax), (500, 500));
    assert_eq!((glyph.bounds_xmax, glyph.bounds_ymax), (100, 100));

    // An FDSelect that names a Font DICT the font does not have is rejected.
    let mut broken = cid_cff_table(&[charstring(&[Op(14)]), charstring(&[Op(14)])], [&[], &[]]);
    let select = broken
        .windows(5)
        .position(|w| w == [3, 0, 2, 0, 0])
        .unwrap();
    broken[select + 8] = 7;
    let err = Font::from_ttf_bytes(&otto_font(broken, 2), &ResourceLimits::default())
        .expect_err("missing Font DICT");
    assert_eq!(err.code, "CFF_INVALID");
}

/// A CFF2 INDEX (32-bit count) with 4-byte offsets.
fn index2(items: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    write_u32(&mut out, u32::try_from(items.len()).unwrap());
    if items.is_empty() {
        return out;
    }
    out.extend_from_slice(&index(items)[2..]);
    out
}

/// A CFF2 table with these charstrings, one Font DICT and a variation store of one item
/// variation data with two regions. Its Private DICT blends its `BlueValues`.
fn cff2_table(charstrings: &[Vec<u8>]) -> Vec<u8> {
    // Top DICT: CharStrings (17), FDArray (12 36), VariationStore (24).
    let top_len = 19;
    let header = [2u8, 0, 5, 0, top_len as u8];
    let globals = index2(&[]);
    let vstore_at = header.len() + top_len + globals.len();
    let mut vstore = Vec::new();
    write_u16(&mut vstore, 22); // length of what follows
    write_u16(&mut vstore, 1); // format
    write_u32(&mut vstore, 12); // region list (not read)
    write_u16(&mut vstore, 1); // one item variation data
    write_u32(&mut vstore, 12); // at 12 from the store
    write_u16(&mut vstore, 0); // item count
    write_u16(&mut vstore, 0); // word delta count
    write_u16(&mut vstore, 2); // two regions
    write_u16(&mut vstore, 0);
    write_u16(&mut vstore, 1);
    let chars_at = vstore_at + vstore.len();
    let chars = index2(charstrings);
    // Private DICT: vsindex 0 (22), then BlueValues -10 0 with deltas for two regions (6).
    let mut private = Vec::new();
    dict_int(&mut private, 0);
    private.push(22);
    for v in [-10, 0, 1, 2, 3, 4, 2] {
        dict_int(&mut private, v);
    }
    private.push(23);
    private.push(6);
    let private_len = private.len();
    let mut font_dict = Vec::new();
    dict_int(&mut font_dict, i32::try_from(private_len).unwrap());
    dict_int(&mut font_dict, 0); // patched below
    font_dict.push(18);
    let fd_array_at = chars_at + chars.len();
    let fd_array_len = index2(&[font_dict.clone()]).len();
    let private_at = fd_array_at + fd_array_len;
    font_dict.clear();
    dict_int(&mut font_dict, i32::try_from(private_len).unwrap());
    dict_int(&mut font_dict, i32::try_from(private_at).unwrap());
    font_dict.push(18);

    let mut top = Vec::new();
    dict_int(&mut top, i32::try_from(chars_at).unwrap());
    top.push(17);
    dict_int(&mut top, i32::try_from(fd_array_at).unwrap());
    top.extend_from_slice(&[12, 36]);
    dict_int(&mut top, i32::try_from(vstore_at).unwrap());
    top.push(24);
    assert_eq!(top.len(), top_len);

    let mut out = header.to_vec();
    out.extend(top);
    out.extend(globals);
    out.extend(vstore);
    out.extend(chars);
    out.extend(index2(&[font_dict]));
    out.extend(private);
    out
}

#[test]
fn variable_fonts_with_cff2_outlines_draw_their_default_instance() {
    let _logs = lumen_error::ScopedThreadLogDir::new_temp("cff2_draw");
    use Cs::{Op, N};
    // No width and no endchar; `blend` keeps 100 and drops the deltas 50 and 60.
    let glyph = charstring(&[
        N(0),
        Op(15),
        N(100),
        N(50),
        N(60),
        N(1),
        Op(16),
        N(0),
        Op(21),
        N(200),
        N(200),
        N(-200),
        Op(6),
    ]);
    let font = Font::from_ttf_bytes(
        &otto_font_with(*b"CFF2", cff2_table(&[Vec::new(), glyph]), 2),
        &ResourceLimits::default(),
    )
    .expect("CFF2 font");
    let metrics = font.glyph_metrics(1, 100.0).expect("metrics");
    assert_eq!(
        (
            metrics.bounds_xmin,
            metrics.bounds_ymin,
            metrics.bounds_xmax,
            metrics.bounds_ymax
        ),
        (100, 0, 300, 200)
    );
    let glyph = font.rasterize_char('A', 100.0).expect("rasterize");
    assert_eq!((glyph.width, glyph.height), (20, 20));
}

#[test]
fn malformed_cff2_fonts_are_rejected() {
    let _logs = lumen_error::ScopedThreadLogDir::new_temp("cff2_malformed");
    use Cs::{Op, N};
    let limits = ResourceLimits::default();
    // A blend of one value needs three operands with two regions.
    let short = charstring(&[N(100), N(1), Op(16), N(0), Op(21)]);
    let err = Font::from_ttf_bytes(
        &otto_font_with(*b"CFF2", cff2_table(&[Vec::new(), short]), 2),
        &limits,
    )
    .expect_err("blend underflow");
    assert_eq!(err.code, "CFF_INVALID");
    // A variation data the store does not have.
    let missing = charstring(&[N(3), Op(15), N(1), N(2), N(3), N(1), Op(16)]);
    assert!(Font::from_ttf_bytes(
        &otto_font_with(*b"CFF2", cff2_table(&[Vec::new(), missing]), 2),
        &limits,
    )
    .is_err());
    // An INDEX whose count runs past the table, and a truncated table.
    let mut huge = cff2_table(&[Vec::new(), Vec::new()]);
    let globals_at = 5 + 19;
    huge[globals_at..globals_at + 4].copy_from_slice(&u32::MAX.to_be_bytes());
    assert!(Font::from_ttf_bytes(&otto_font_with(*b"CFF2", huge, 2), &limits).is_err());
    let whole = cff2_table(&[Vec::new(), Vec::new()]);
    for cut in [0, 3, 10, whole.len() / 2] {
        let truncated = whole[..cut].to_vec();
        assert!(
            Font::from_ttf_bytes(&otto_font_with(*b"CFF2", truncated, 2), &limits).is_err(),
            "cut at {cut}"
        );
    }
}
