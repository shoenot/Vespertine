use core::cmp;
use core::ops::Range;

use vespertine_abi::app::termios::*;
use vespertine_abi::packet::KIND_BYTES;
use vstd::fb::Framebuffer;
use vstd::packet::PacketRef;
use vstd::prelude::*;
use vte::Perform;

use crate::font;

pub const INPUT_BATCH_LIMIT: usize = 4096;

#[derive(Default)]
pub struct TerminalInput {
    queued: Vec<u8>,
    pending: Vec<u8>,
}

impl TerminalInput {
    pub fn enqueue(&mut self, bytes: &[u8]) {
        if bytes.len() <= INPUT_BATCH_LIMIT - self.queued.len() {
            self.queued.extend_from_slice(bytes);
        }
    }

    pub fn has_pending(&self) -> bool { !self.pending.is_empty() || !self.queued.is_empty() }

    pub fn flush(&mut self, sink: &Socket) -> Result<(), Error> {
        while self.has_pending() {
            if self.pending.is_empty() {
                core::mem::swap(&mut self.pending, &mut self.queued);
            }

            match sink.publish_packet(PacketRef::new(KIND_BYTES, &self.pending), true) {
                Ok(()) => self.pending.clear(),
                Err(error) if error.kind == ErrorKind::WouldBlock => return Ok(()),
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

pub const PADDING_X: usize = 12;
pub const PADDING_Y: usize = 12;

#[derive(Clone, Copy)]
pub struct Cell {
    pub char: char,
    pub fg: u32,
    pub bg: u32,
}

pub struct TerminalGrid {
    pub width_chars: usize,
    pub height_chars: usize,
    pub cursor_x: usize,
    pub cursor_y: usize,
    pub cursor_visible: bool,
    pub cursor_blink_on: bool,

    pub termios: Termios,
    pub can_buffer: Vec<u8>,

    pub current_fg: u32,
    pub current_bg: u32,

    pub cells: Vec<Cell>,
    pub back_buffer: Vec<u32>,
    pub scroll_region: Range<usize>,
    pub present_from: Option<usize>,
    pub saved_screen: Option<SavedScreen>,
    pub fb: Framebuffer,
    pub input: TerminalInput,
}

pub struct SavedScreen {
    cells: Vec<Cell>,
    back_buffer: Vec<u32>,
    cursor_x: usize,
    cursor_y: usize,
    cursor_visible: bool,
    scroll_region: Range<usize>,
    fg: u32,
    bg: u32,
}

impl Perform for TerminalGrid {
    // called when a char is printed
    fn print(&mut self, c: char) {
        if self.cursor_x >= self.width_chars {
            self.cursor_x = 0;
            self.newline();
        }

        // save to virtual grid
        let idx = self.cursor_y * self.width_chars + self.cursor_x;
        self.cells[idx] = Cell { char: c, fg: self.current_fg, bg: self.current_bg };

        // blit directly to fb
        self.draw_cell(self.cursor_x, self.cursor_y);
        self.cursor_x += 1;
    }

    // called when control chars are printed
    fn execute(&mut self, byte: u8) {
        match byte {
            b'\n' => {
                self.newline();
            },
            b'\r' => self.cursor_x = 0,
            b'\x08' => {
                self.cursor_x = self.cursor_x.saturating_sub(1);
            },
            _ => {},
        }
    }

    fn csi_dispatch(&mut self, params: &vte::Params, intermediates: &[u8], ignore: bool, action: char) {
        match action {
            'm' => {
                for param in params.iter() {
                    match param {
                        [0] => {
                            self.current_fg = 0xe0ddd8;
                            self.current_bg = 0x11080d;
                        },
                        [30..=37] => {
                            self.current_fg = translate_ansi_color(param[0] - 30);
                        },
                        [40..=47] => {
                            self.current_bg = translate_ansi_color(param[0] - 40);
                        },
                        _ => {},
                    }
                }
            },
            'J' => {
                // erase in display (ed)
                let mode = params.iter().next().map(|p| p[0]).unwrap_or(0);
                let (x, y) = (self.cursor_x, self.cursor_y);
                let col = x.min(self.width_chars - 1); 
                match mode {
                    0 => {
                        // cursor to end of screen
                        for c in col..self.width_chars {
                            self.clear_cell(c, y);
                        }
                        for row in y + 1..self.height_chars {
                            for c in 0..self.width_chars {
                                self.clear_cell(c, row);
                            }
                        }
                    },
                    1 => {
                        // start of screen to cursor
                        for row in 0..y {
                            for c in 0..self.width_chars {
                                self.clear_cell(c, row);
                            }
                        }
                        for c in 0..=col {
                            self.clear_cell(c, y);
                        }
                    },
                    2 => {
                        // whole screen, ED doesn't move the cursor
                        self.clear_screen();
                        self.cursor_x = x;
                        self.cursor_y = y;
                    },
                    _ => {}, 
                }
            },
            'N' => {
                if self.cursor_x > 0 {
                    self.newline();
                    self.cursor_x = 0;
                }
            },
            'n' => {
                for param in params.iter() {
                    match param {
                        [6] => {
                            let reply = format!("\x1b[{};{}R", self.cursor_y + 1, self.cursor_x + 1);
                            self.input.enqueue(reply.as_bytes());
                        },
                        _ => {},
                    }
                }
            },
            'H' | 'f' => {
                // set cursor position (cup)
                let mut row = 1;
                let mut col = 1;

                let mut iter = params.iter();
                if let Some(r_param) = iter.next() {
                    if r_param[0] > 0 {
                        row = r_param[0] as usize;
                    }
                }
                if let Some(c_param) = iter.next() {
                    if c_param[0] > 0 {
                        col = c_param[0] as usize;
                    }
                }

                self.cursor_y = cmp::min(row - 1, self.height_chars - 1);
                self.cursor_x = cmp::min(col - 1, self.width_chars - 1);
            },
            'A' => {
                // cursor up (cuu)
                let n = params.iter().next().map(|p| p[0] as usize).unwrap_or(1);
                self.cursor_y = self.cursor_y.saturating_sub(n);
            },
            'B' => {
                // cursor down (cud)
                let n = params.iter().next().map(|p| p[0] as usize).unwrap_or(1);
                self.cursor_y = core::cmp::min(self.cursor_y + n, self.height_chars - 1);
            },
            'C' => {
                // cursor forward/right (cuf)
                let n = params.iter().next().map(|p| p[0] as usize).unwrap_or(1);
                self.cursor_x = core::cmp::min(self.cursor_x + n, self.width_chars - 1);
            },
            'D' => {
                // cursor backward/left (cub)
                let n = params.iter().next().map(|p| p[0] as usize).unwrap_or(1);
                self.cursor_x = self.cursor_x.saturating_sub(n);
            },
            'P' | 'X' if !ignore && intermediates.is_empty() => {
                let count = params.iter().next().and_then(|param| param.first().copied()).unwrap_or(1).max(1) as usize;

                let row = self.cursor_y;
                let width = self.width_chars;
                let col = self.cursor_x.min(width);
                let count = count.min(width - col);

                if action == 'P' && count != 0 {
                    let row_start = row * width;
                    self.cells.copy_within(row_start + col + count..row_start + width, row_start + col);
                    for x in col..width - count {
                        self.draw_cell(x, row);
                    }
                    for x in width - count..width {
                        self.clear_cell(x, row);
                    }
                } else {
                    for x in col..col + count {
                        self.clear_cell(x, row);
                    }
                }
            },
            'K' => {
                // erase in line (el)
                let mode = params.iter().next().map(|p| p[0]).unwrap_or(0);
                let (x, y) = (self.cursor_x, self.cursor_y);
                let max = x.min(self.width_chars - 1); 
                match mode {
                    0 => {
                        // cursor to end of line
                        for col in self.cursor_x..self.width_chars {
                            self.clear_cell(col, self.cursor_y);
                        }
                    },
                    1 => {
                        // start of line to cursor
                        for col in 0..=max {
                            self.clear_cell(col, self.cursor_y);
                        }
                    },
                    2 => {
                        // clear entire line
                        for col in 0..self.width_chars {
                            self.clear_cell(col, self.cursor_y);
                        }
                    },
                    _ => {},
                }
            },
            'h' | 'l' if !ignore && intermediates == b"?" => {
                let enabled = action == 'h';
                for param in params.iter() {
                    match param {
                        [25] => self.cursor_visible = enabled,
                        [1049] if enabled => self.enter_alternate_screen(),
                        [1049] => self.leave_alternate_screen(),
                        _ => {},
                    }
                }
            },
            'G' if !ignore && intermediates.is_empty() => {
                let col = params.iter().next().map_or(1, |p| p[0].max(1) as usize);
                self.cursor_x = (col - 1).min(self.width_chars - 1);
            },
            'r' if !ignore && intermediates.is_empty() => {
                let mut values = params.iter();
                let top = values.next().map_or(1, |p| p[0].max(1) as usize);
                let bottom = values.next().map_or(self.height_chars, |p| if p[0] == 0 { self.height_chars } else { p[0] as usize });

                if top < bottom && bottom <= self.height_chars {
                    self.scroll_region = (top - 1)..bottom;
                    self.cursor_x = 0;
                    self.cursor_y = 0;
                }
            },
            'L' | 'M' if !ignore && intermediates.is_empty() => {
                let count = params.iter().next().map_or(1, |p| p[0].max(1) as usize);
                self.shift_rows(self.cursor_y, count, action == 'L');
            },
            _ => {},
        }
    }
}

impl TerminalGrid {
    pub fn draw_cell(&mut self, col: usize, row: usize) {
        let cell = self.cells[row * self.width_chars + col];

        let x_start = PADDING_X + col * font::glyph_width();
        let y_start = PADDING_Y + row * font::glyph_height();

        for y in 0..font::glyph_height() {
            let font_byte = font::glyph_row(cell.char, y);

            for x in 0..font::glyph_width() {
                let bit_is_set = (font_byte & (0x80 >> x)) != 0;
                let color = if bit_is_set { cell.fg } else { cell.bg };
                self.write_content_pixel(x_start + x, y_start + y, color);
            }
        }
    }

    fn clear_cell(&mut self, col: usize, row: usize) {
        let idx = row * self.width_chars + col;
        self.cells[idx] = Cell { char: ' ', fg: self.current_fg, bg: self.current_bg };

        let x_start = PADDING_X + col * font::glyph_width();
        let y_start = PADDING_Y + row * font::glyph_height();
        for y in 0..font::glyph_height() {
            for x in 0..font::glyph_width() {
                self.write_content_pixel(x_start + x, y_start + y, self.current_bg);
            }
        }
    }

    fn write_content_pixel(&mut self, x: usize, y: usize, color: u32) {
        let stride = self.fb.info().pitch / size_of::<u32>();
        self.back_buffer[y * stride + x] = color;

        if self.present_from.is_none() {
            self.fb.write_pixel(x, y, color);
        }
    }

    fn shift_rows(&mut self, row: usize, count: usize, insert: bool) {
        if !self.scroll_region.contains(&row) {
            return;
        }

        let end = self.scroll_region.end;
        let count = count.min(end - row);
        let width = self.width_chars;
        let start_cell = row * width;
        let end_cell = end * width;
        let shift = count * width;

        let blank = Cell { char: ' ', fg: self.current_fg, bg: self.current_bg };

        if insert {
            self.cells.copy_within(start_cell..end_cell - shift, start_cell + shift);
            self.cells[start_cell..start_cell + shift].fill(blank);
        } else {
            self.cells.copy_within(start_cell + shift..end_cell, start_cell);
            self.cells[end_cell - shift..end_cell].fill(blank);
        }

        for y in row..end {
            for x in 0..width {
                self.draw_cell(x, y);
            }
        }
    }

    fn newline(&mut self) {
        if self.cursor_y + 1 == self.scroll_region.end {
            if self.scroll_region.start == 0 && self.scroll_region.end == self.height_chars {
                self.scroll();
            } else {
                self.shift_rows(self.scroll_region.start, 1, false);
            }
        } else if self.cursor_y + 1 < self.height_chars {
            self.cursor_y += 1;
        }
    }

    fn scroll(&mut self) {
        let row_cells = self.width_chars;
        self.cells.copy_within(row_cells.., 0);

        let last_row = self.cells.len() - row_cells;
        self.cells[last_row..].fill(Cell { char: ' ', fg: self.current_fg, bg: self.current_bg });

        let stride = self.fb.info().pitch / size_of::<u32>();
        let glyph_height = font::glyph_height();

        let dst = PADDING_Y * stride;
        let src = dst + glyph_height * stride;
        let words = (self.height_chars - 1) * glyph_height * stride;

        self.back_buffer.copy_within(src..src + words, dst);
        self.back_buffer[dst + words..].fill(self.current_bg);

        self.present_from = Some(self.present_from.map_or(dst, |start| start.min(dst)));
    }

    pub fn present(&mut self) {
        let Some(start) = self.present_from.take() else {
            return;
        };

        let dst = self.fb.pixel_ptr;
        for (offset, &color) in self.back_buffer[start..].iter().enumerate() {
            unsafe { dst.add(start + offset).write_volatile(color) };
        }
    }

    pub fn clear_screen(&mut self) {
        let _w = self.width_chars;
        let _h = self.height_chars;
        for i in 0..self.cells.len() {
            self.cells[i] = Cell { char: ' ', fg: self.current_fg, bg: self.current_bg };
        }
        self.back_buffer.fill(self.current_bg);
        self.present_from = Some(0);
        self.cursor_x = 0;
        self.cursor_y = 0;
    }

    pub fn draw_cursor(&mut self, show: bool) {
        if !self.cursor_visible {
            return;
        }

        let col = self.cursor_x;
        let row = self.cursor_y;

        if col >= self.width_chars || row >= self.height_chars {
            return;
        }

        let cell = self.cells[row * self.width_chars + col];

        let x_start = PADDING_X + col * font::glyph_width();
        let y_start = PADDING_Y + row * font::glyph_height();

        for y in 0..font::glyph_height() {
            let font_byte = font::glyph_row(cell.char, y);

            for x in 0..font::glyph_width() {
                let bit_is_set = (font_byte & (0x80 >> x)) != 0;

                let color = if show { if bit_is_set { cell.bg } else { cell.fg } } else { if bit_is_set { cell.fg } else { cell.bg } };

                self.fb.write_pixel(x_start + x, y_start + y, color);
            }
        }
    }

    fn enter_alternate_screen(&mut self) {
        if self.saved_screen.is_some() {
            return;
        };
        self.saved_screen = Some(SavedScreen {
            cells: self.cells.clone(),
            back_buffer: self.back_buffer.clone(),
            cursor_x: self.cursor_x,
            cursor_y: self.cursor_y,
            cursor_visible: self.cursor_visible,
            scroll_region: self.scroll_region.clone(),
            fg: self.current_fg,
            bg: self.current_bg,
        });
        self.scroll_region = 0..self.height_chars;
        self.clear_screen();
    }

    fn leave_alternate_screen(&mut self) {
        let Some(saved) = self.saved_screen.take() else { return };
        self.cells = saved.cells;
        self.back_buffer = saved.back_buffer;
        self.cursor_x = saved.cursor_x;
        self.cursor_y = saved.cursor_y;
        self.cursor_visible = saved.cursor_visible;
        self.scroll_region = saved.scroll_region;
        self.current_fg = saved.fg;
        self.current_bg = saved.bg;
        self.present_from = Some(0);
    }
}

fn translate_ansi_color(index: u16) -> u32 {
    match index {
        0 => 0x1a1a1a, // black
        1 => 0xc85d5d, // red
        2 => 0x5a7548, // green
        3 => 0xf0ca93, // yellow
        4 => 0x5276b5, // blue
        5 => 0x7d4c68, // magenta
        6 => 0xad687d, // cyan
        7 => 0xe0ddd8, // white
        _ => 0xe0ddd8,
    }
}

fn blend_color(fg: u32, bg: u32, alpha: u8) -> u32 {
    let a = alpha as u32;
    let inv_a = 255 - a;

    let fg_r = (fg >> 16) & 0xff;
    let fg_g = (fg >> 8) & 0xff;
    let fg_b = fg & 0xff;

    let bg_r = (bg >> 16) & 0xff;
    let bg_g = (bg >> 8) & 0xff;
    let bg_b = bg & 0xff;

    let r = (fg_r * a + bg_r * inv_a) / 255;
    let g = (fg_g * a + bg_g * inv_a) / 255;
    let b = (fg_b * a + bg_b * inv_a) / 255;

    (r << 16) | (g << 8) | b
}
