//! Incremental UTF-8/ANSI log decoding. This is an output viewer, not a terminal emulator.
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Style {
    pub foreground: Option<u32>,
    pub background: Option<u32>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
}
#[derive(Clone, Debug)]
pub struct Span {
    pub text: String,
    pub style: Style,
}
#[derive(Clone, Debug, Default)]
pub struct Line {
    pub spans: Vec<Span>,
}
impl Line {
    pub fn text(&self) -> String {
        self.spans.iter().map(|s| s.text.as_str()).collect()
    }
}
#[derive(Default)]
struct Decoder {
    utf8: Vec<u8>,
    escape: String,
    style: Style,
    osc: bool,
}
pub struct Log {
    pub lines: VecDeque<Line>,
    decoders: [Decoder; 2],
    bytes: usize,
    carriage: bool,
    pub revision: u64,
}
impl Default for Log {
    fn default() -> Self {
        Self {
            lines: VecDeque::from([Line::default()]),
            decoders: Default::default(),
            bytes: 0,
            carriage: false,
            revision: 0,
        }
    }
}
impl Log {
    pub fn feed(&mut self, stderr: bool, bytes: &[u8]) {
        let index = usize::from(stderr);
        let mut decoder = std::mem::take(&mut self.decoders[index]);
        decoder.utf8.extend_from_slice(bytes);
        let mut text = String::new();
        let mut consumed = 0;
        while consumed < decoder.utf8.len() {
            match std::str::from_utf8(&decoder.utf8[consumed..]) {
                Ok(valid) => {
                    text.push_str(valid);
                    consumed = decoder.utf8.len();
                }
                Err(error) => {
                    let valid = error.valid_up_to();
                    text.push_str(
                        std::str::from_utf8(&decoder.utf8[consumed..consumed + valid]).unwrap(),
                    );
                    consumed += valid;
                    if let Some(length) = error.error_len() {
                        text.push('\u{fffd}');
                        consumed += length;
                    } else {
                        break;
                    }
                }
            }
        }
        decoder.utf8.drain(..consumed);
        for c in text.chars() {
            if !decoder.escape.is_empty() {
                decoder.escape.push(c);
                let escape = &decoder.escape;
                if escape == "\u{1b}]" {
                    decoder.osc = true;
                    continue;
                }
                if decoder.osc {
                    if c == '\u{7}' || escape.ends_with("\u{1b}\\") || escape.len() > 8192 {
                        decoder.escape.clear();
                        decoder.osc = false;
                    }
                    continue;
                }
                let start = 2; // ESC [ and UTF-8 U+009B both occupy two bytes.
                if escape == "\u{1b}[" {
                    continue;
                }
                if escape.starts_with("\u{1b}[") || escape.starts_with('\u{9b}') {
                    if ('@'..='~').contains(&c) {
                        if c == 'm' {
                            sgr(&mut decoder.style, &escape[start..escape.len() - 1]);
                        }
                        decoder.escape.clear();
                    } else if escape.len() > 8192 {
                        decoder.escape.clear();
                    }
                } else {
                    decoder.escape.clear();
                }
                continue;
            }
            if c == '\u{1b}' || c == '\u{9b}' {
                decoder.escape.push(c);
                continue;
            }
            self.character(c, decoder.style);
        }
        self.decoders[index] = decoder;
        self.revision = self.revision.wrapping_add(1);
    }
    pub fn finish(&mut self) {
        for index in 0..2 {
            if !self.decoders[index].utf8.is_empty() {
                let style = self.decoders[index].style;
                self.character('\u{fffd}', style);
            }
        }
        self.decoders = Default::default();
        self.carriage = false;
    }
    pub fn append(&mut self, text: &str) {
        self.feed(false, text.as_bytes());
    }
    fn character(&mut self, c: char, style: Style) {
        if self.carriage
            && c != '\n'
            && let Some(line) = self.lines.back_mut()
        {
            self.bytes -= line.spans.iter().map(|s| s.text.len()).sum::<usize>();
            line.spans.clear();
        }
        self.carriage = false;
        if c == '\r' {
            self.carriage = true;
            return;
        }
        if c == '\n' {
            self.lines.push_back(Line::default());
            self.bytes += 1;
        } else if c == '\u{8}' {
            if let Some(span) = self.lines.back_mut().and_then(|l| l.spans.last_mut())
                && let Some(c) = span.text.pop()
            {
                self.bytes -= c.len_utf8();
            }
        } else if !c.is_control() || c == '\t' {
            let line = self.lines.back_mut().unwrap();
            if line.spans.last().is_none_or(|s| s.style != style) {
                line.spans.push(Span {
                    text: String::new(),
                    style,
                });
            }
            line.spans.last_mut().unwrap().text.push(c);
            self.bytes += c.len_utf8();
        }
        while self.lines.len() > 10_000 || self.bytes > 1_000_000 {
            if self.lines.len() > 1 {
                let removed = self.lines.pop_front().unwrap();
                self.bytes -= removed.spans.iter().map(|s| s.text.len()).sum::<usize>() + 1;
            } else {
                // Bound a single unbroken line too, without splitting UTF-8.
                let line = self.lines.back_mut().unwrap();
                let span = &mut line.spans[0];
                let end = span
                    .text
                    .char_indices()
                    .nth(4096)
                    .map(|(i, _)| i)
                    .unwrap_or(span.text.len());
                span.text.drain(..end);
                self.bytes -= end;
                if span.text.is_empty() {
                    line.spans.remove(0);
                }
            }
        }
    }
    pub fn text(&self) -> String {
        self.lines
            .iter()
            .map(Line::text)
            .collect::<Vec<_>>()
            .join("\n")
    }
}
fn sgr(style: &mut Style, params: &str) {
    let values: Vec<u16> = params.split(';').map(|p| p.parse().unwrap_or(0)).collect();
    let mut i = 0;
    while i < values.len() {
        match values[i] {
            0 => *style = Style::default(),
            1 => style.bold = true,
            2 => style.foreground = Some(0x7d899a),
            3 => style.italic = true,
            4 => style.underline = true,
            22 => style.bold = false,
            23 => style.italic = false,
            24 => style.underline = false,
            39 => style.foreground = None,
            49 => style.background = None,
            n @ (30..=37 | 90..=97) => {
                style.foreground = Some(color(if n >= 90 { n - 82 } else { n - 30 }))
            }
            n @ (40..=47 | 100..=107) => {
                style.background = Some(color(if n >= 100 { n - 92 } else { n - 40 }))
            }
            n @ (38 | 48) => {
                let rgb = if values.get(i + 1) == Some(&5) && i + 2 < values.len() {
                    i += 2;
                    Some(color(values[i].min(255)))
                } else if values.get(i + 1) == Some(&2) && i + 4 < values.len() {
                    let c = (u32::from(values[i + 2].min(255)) << 16)
                        | (u32::from(values[i + 3].min(255)) << 8)
                        | u32::from(values[i + 4].min(255));
                    i += 4;
                    Some(c)
                } else {
                    None
                };
                if n == 38 {
                    style.foreground = rgb;
                } else {
                    style.background = rgb;
                }
            }
            _ => {}
        }
        i += 1;
    }
}
fn color(index: u16) -> u32 {
    const COLORS: [u32; 16] = [
        0x19222e, 0xf07178, 0x9bd49c, 0xf0cb80, 0x82aaff, 0xc792ea, 0x89ddff, 0xd8e2ee, 0x69798c,
        0xff8b92, 0xb2e3ac, 0xffe29b, 0xa6c3ff, 0xdab3ff, 0xb2f0ff, 0xffffff,
    ];
    if index < 16 {
        return COLORS[index as usize];
    }
    if index >= 232 {
        let v = u32::from(8 + (index - 232) * 10);
        return (v << 16) | (v << 8) | v;
    }
    let n = index - 16;
    let c = |n: u16| if n == 0 { 0 } else { u32::from(55 + n * 40) };
    (c(n / 36) << 16) | (c(n / 6 % 6) << 8) | c(n % 6)
}
