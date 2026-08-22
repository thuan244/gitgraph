//! Lane colours.
//!
//! Ten hues, spread far enough apart that neighbouring lanes never read as the
//! same line, with a lighter set for dark backgrounds. The layout keys colour
//! off the lane index, so a line keeps one colour for its whole length.

use gtk::gdk;

const LIGHT: [u32; 10] = [
    0x1c71d8, // blue
    0xe66100, // orange
    0x2ec27e, // green
    0x9141ac, // purple
    0xb5890a, // ochre
    0xc01c28, // red
    0x0e8faa, // teal
    0xc0468c, // magenta
    0x6c8f00, // olive
    0x865e3c, // brown
];

const DARK: [u32; 10] = [
    0x78aeed, //
    0xffa348, //
    0x57e389, //
    0xdc8add, //
    0xf8e45c, //
    0xff7b63, //
    0x5bc8de, //
    0xf4a3c8, //
    0xb3d411, //
    0xcdab8f, //
];

pub fn lane(color: u8, dark: bool) -> gdk::RGBA {
    let table = if dark { &DARK } else { &LIGHT };
    rgb(table[color as usize % table.len()])
}

/// How much of a colour survives on a row that HEAD cannot reach.
///
/// Faded rather than greyed: the line keeps its identity, so a branch can still
/// be followed across the rows that are not yours.
const OFF_LINE_ALPHA: f32 = 0.3;

/// A lane colour, dimmed when the row is not on the line HEAD is on.
pub fn lane_on_line(color: u8, dark: bool, on_line: bool) -> gdk::RGBA {
    let mut rgba = lane(color, dark);
    if !on_line {
        rgba.set_alpha(OFF_LINE_ALPHA);
    }
    rgba
}

fn rgb(hex: u32) -> gdk::RGBA {
    gdk::RGBA::new(
        ((hex >> 16) & 0xff) as f32 / 255.0,
        ((hex >> 8) & 0xff) as f32 / 255.0,
        (hex & 0xff) as f32 / 255.0,
        1.0,
    )
}

/// Fill for a hollow vertex, so the ring reads as an outline rather than a blob.
pub fn surface(dark: bool) -> gdk::RGBA {
    if dark { rgb(0x1d1d20) } else { rgb(0xffffff) }
}
