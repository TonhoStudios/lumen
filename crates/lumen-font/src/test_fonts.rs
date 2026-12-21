//! Small fonts built in memory for tests, in this crate and (with the `test-fonts` feature) in
//! crates that draw text.

#![allow(clippy::missing_panics_doc, clippy::cast_possible_truncation)]

pub fn write_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_be_bytes());
}

pub fn write_i16(out: &mut Vec<u8>, v: i16) {
    out.extend_from_slice(&v.to_be_bytes());
}

pub fn write_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}

pub fn assemble_sfnt(mut tables: Vec<([u8; 4], Vec<u8>)>) -> Vec<u8> {
    tables.sort_by_key(|(tag, _)| *tag);
    let num_tables = tables.len() as u16;
    let entry_selector = num_tables.ilog2() as u16;
    let search_range = (1u16 << entry_selector) * 16;
    let range_shift = num_tables * 16 - search_range;

    let mut out = Vec::new();
    write_u32(&mut out, 0x0001_0000);
    write_u16(&mut out, num_tables);
    write_u16(&mut out, search_range);
    write_u16(&mut out, entry_selector);
    write_u16(&mut out, range_shift);
    let dir_end = 12 + tables.len() * 16;
    out.resize(dir_end, 0);

    let mut dir_pos = 12usize;
    for (tag, mut data) in tables {
        let unpadded = data.len() as u32;
        while data.len() % 4 != 0 {
            data.push(0);
        }
        let offset = out.len() as u32;
        out.extend_from_slice(&data);
        out[dir_pos..dir_pos + 4].copy_from_slice(&tag);
        out[dir_pos + 4..dir_pos + 8].copy_from_slice(&0u32.to_be_bytes());
        out[dir_pos + 8..dir_pos + 12].copy_from_slice(&offset.to_be_bytes());
        out[dir_pos + 12..dir_pos + 16].copy_from_slice(&unpadded.to_be_bytes());
        dir_pos += 16;
    }
    out
}

pub fn make_head(units_per_em: u16, index_to_loc_format: i16) -> Vec<u8> {
    let mut head = vec![0u8; 54];
    head[0..2].copy_from_slice(&1u16.to_be_bytes());
    head[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
    head[18..20].copy_from_slice(&units_per_em.to_be_bytes());
    head[50..52].copy_from_slice(&index_to_loc_format.to_be_bytes());
    head
}

pub fn make_hhea(asc: i16, desc: i16, gap: i16, num_h_metrics: u16) -> Vec<u8> {
    let mut hhea = vec![0u8; 36];
    hhea[0..2].copy_from_slice(&1u16.to_be_bytes());
    hhea[4..6].copy_from_slice(&asc.to_be_bytes());
    hhea[6..8].copy_from_slice(&desc.to_be_bytes());
    hhea[8..10].copy_from_slice(&gap.to_be_bytes());
    hhea[34..36].copy_from_slice(&num_h_metrics.to_be_bytes());
    hhea
}

pub fn make_maxp(num_glyphs: u16) -> Vec<u8> {
    let mut maxp = Vec::with_capacity(6);
    write_u32(&mut maxp, 0x0000_5000);
    write_u16(&mut maxp, num_glyphs);
    maxp
}

pub fn encode_simple_square_glyph(x0: i16, y0: i16, x1: i16, y1: i16) -> Vec<u8> {
    let mut g = Vec::new();
    write_i16(&mut g, 1); // 1 contour
    write_i16(&mut g, x0);
    write_i16(&mut g, y0);
    write_i16(&mut g, x1);
    write_i16(&mut g, y1);
    write_u16(&mut g, 3); // endPtsOfContours[0]
    write_u16(&mut g, 0); // instructionLength
                          // flags: 1 byte repeat or 4x on-curve (0x01)
    g.push(0x01 | 0x08); // on-curve + repeat
    g.push(3); // repeat 3 more times => 4 points
               // x deltas (CW): (x0,y0) -> (x0,y1) -> (x1,y1) -> (x1,y0)
    write_i16(&mut g, x0);
    write_i16(&mut g, 0);
    write_i16(&mut g, x1 - x0);
    write_i16(&mut g, 0);
    // y deltas
    write_i16(&mut g, y0);
    write_i16(&mut g, y1 - y0);
    write_i16(&mut g, 0);
    write_i16(&mut g, y0 - y1);
    while g.len() % 4 != 0 {
        g.push(0);
    }
    g
}

/// A format 4 `cmap` that maps 'A' to glyph 1.
pub fn cmap_a_to_1() -> Vec<u8> {
    let code = u16::from(b'A');
    let mut cmap = Vec::new();
    for v in [0u16, 1, 3, 1] {
        write_u16(&mut cmap, v);
    }
    write_u32(&mut cmap, 12);
    for v in [4u16, 32, 0, 4, 4, 1, 0, code, 0xFFFF, 0, code, 0xFFFF] {
        write_u16(&mut cmap, v);
    }
    write_i16(&mut cmap, (1 - i32::from(code)) as i16);
    write_i16(&mut cmap, 1);
    write_u16(&mut cmap, 0);
    write_u16(&mut cmap, 0);
    cmap
}

pub fn hmtx(glyphs: u16) -> Vec<u8> {
    let mut hmtx = Vec::new();
    for _ in 0..glyphs {
        write_u16(&mut hmtx, 1000);
        write_i16(&mut hmtx, 0);
    }
    hmtx
}

/// `COLR` v0 that gives glyph 1 two layers: glyph 2 in palette color 0, then glyph 3 in the
/// text color.
pub fn colr() -> Vec<u8> {
    let mut colr = Vec::new();
    for v in [0u16, 1] {
        write_u16(&mut colr, v);
    }
    write_u32(&mut colr, 14);
    write_u32(&mut colr, 20);
    write_u16(&mut colr, 2);
    for v in [1u16, 0, 2] {
        write_u16(&mut colr, v);
    }
    for v in [2u16, 0, 3, 0xFFFF] {
        write_u16(&mut colr, v);
    }
    colr
}

/// `CPAL` with one palette holding red.
pub fn cpal() -> Vec<u8> {
    let mut cpal = Vec::new();
    for v in [0u16, 1, 1, 1] {
        write_u16(&mut cpal, v);
    }
    write_u32(&mut cpal, 14);
    write_u16(&mut cpal, 0);
    cpal.extend_from_slice(&[0, 0, 255, 255]);
    cpal
}

/// A layered emoji font: glyph 1 ('A') is a plain square with two color layers, a full square
/// (glyph 2) and a smaller one inside it (glyph 3).
pub fn layered_font(colr: Vec<u8>, cpal: Vec<u8>) -> Vec<u8> {
    let glyphs = [
        Vec::new(),
        encode_simple_square_glyph(0, 0, 800, 800),
        encode_simple_square_glyph(0, 0, 800, 800),
        encode_simple_square_glyph(200, 200, 600, 600),
    ];
    let mut loca = Vec::new();
    let mut glyf = Vec::new();
    for glyph in &glyphs {
        write_u32(&mut loca, u32::try_from(glyf.len()).unwrap());
        glyf.extend_from_slice(glyph);
    }
    write_u32(&mut loca, u32::try_from(glyf.len()).unwrap());
    assemble_sfnt(vec![
        (*b"head", make_head(1000, 1)),
        (*b"hhea", make_hhea(880, -120, 0, 4)),
        (*b"maxp", make_maxp(4)),
        (*b"cmap", cmap_a_to_1()),
        (*b"hmtx", hmtx(4)),
        (*b"loca", loca),
        (*b"glyf", glyf),
        (*b"COLR", colr),
        (*b"CPAL", cpal),
    ])
}

/// The bytes of [`layered_font`] with its usual color tables: 'A' draws as a red square with a
/// smaller square inside it in the text color.
#[must_use]
pub fn layered_emoji_font_bytes() -> Vec<u8> {
    layered_font(colr(), cpal())
}
