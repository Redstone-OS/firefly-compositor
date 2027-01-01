//! A barra e as áreas de clique compartilham as mesmas medidas.
use gfx_types::color::Color;
use gfx_types::geometry::{Rect, Size};
use crate::render::Blitter;

use redpowder::window::font;

pub const TITLEBAR_HEIGHT: u32 = 30;
pub const BUTTON: i32 = 44;

pub fn draw(buffer: &mut [u32], size: Size, r: Rect, title: &str, focused: bool) {
    let bg = if focused { 0xff31313a } else { 0xff23232b };
    Blitter::fill_rect(buffer, size, Rect::new(r.x, r.y, r.width, TITLEBAR_HEIGHT), Color(bg));
    let y = r.y + TITLEBAR_HEIGHT as i32 / 2;
    let close = r.right() - BUTTON;
    let min = close - BUTTON;
    Blitter::fill_rect(buffer, size, Rect::new(close, r.y, BUTTON as u32, TITLEBAR_HEIGHT),
        Color(if focused { 0xffd63946 } else { 0xff62323c }));
    Blitter::fill_rect(buffer, size, Rect::new(min, r.y, BUTTON as u32, TITLEBAR_HEIGHT), Color(0xff464650));
    for x in -5..=5 {
        for dy in 0..2 {
            Blitter::put_pixel(buffer, size, min + BUTTON / 2 + x, y + dy, Color::WHITE);
            for slope in [-1, 1] {
                Blitter::put_pixel(buffer, size, close + BUTTON / 2 + x, y + slope * x + dy, Color::WHITE);
            }
        }
    }
    let width: i32 = title.chars().map(|ch| font::glyph(ch).1).sum();
    let mut x = (r.center().x - width / 2).min(min - width - 8).max(r.x + 10);
    for ch in title.chars() {
        let (rows, advance) = font::glyph(ch);
        if x + advance > min - 4 { break; }
        for (row, bits) in rows.iter().enumerate() {
            for col in 0..8 {
                if bits & (128 >> col) != 0 {
                    let top = y + (row as i32 * 3) / 2 - 8;
                    Blitter::fill_rect(buffer, size, Rect::new(x + col, top, 1, 1 + row as u32 % 2), Color::WHITE);
                }
            }
        }
        x += advance;
    }
    let color = if focused { Color(0xff7cb4ff) } else { Color(0xff44444e) };
    Blitter::stroke_rect(buffer, size, r, 1, color);
}
