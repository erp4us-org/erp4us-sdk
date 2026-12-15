//! The A4 business letter every printed document uses: an issued document is built from a
//! saved snapshot and the letterhead revision it was issued with, so it always renders the same
//! bytes. The layout follows DIN 5008 form B: the sender line above the address window, the
//! information block to its right, the logo top right, fold marks on the left edge and the
//! company details in a three-column footer. Text uses the standard Helvetica fonts in WinAnsi
//! encoding; characters outside it print as `?`.
//!
//! A service describes its document as a [`Letter`], writes its own table and terms into the
//! [`Document`] below the header, and calls [`Document::finish`].
use pdf_writer::{Content, Filter, Finish, Name, Pdf, Rect, Ref, Str, TextStr};
use serde::{Deserialize, Serialize};

/// Points per millimetre.
pub const MM: f32 = 72.0 / 25.4;
pub const WIDTH: f32 = 595.0;
pub const HEIGHT: f32 = 842.0;
/// The left and right text margins.
pub const LEFT: f32 = 70.0;
pub const RIGHT: f32 = 538.0;
/// Content stops above the footer.
pub const BOTTOM: f32 = 122.0;
pub const REGULAR: Name<'static> = Name(b"F1");
pub const BOLD: Name<'static> = Name(b"F2");
const LOGO: Name<'static> = Name(b"Logo");
const GREY: f32 = 0.45;
/// The information block (number, date, ...) right of the address window.
const FACTS: f32 = 125.0 * MM;
/// The largest logo box, top right.
const LOGO_WIDTH: f32 = 75.0 * MM;
const LOGO_HEIGHT: f32 = 22.0 * MM;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Address {
    pub street: String,
    pub postal_code: String,
    pub city: String,
    pub country: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Bank {
    pub bank_name: String,
    pub iban: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bic: Option<String>,
}

/// The printed parts of a company profile revision. Reads the Master Data profile as published;
/// other fields (ID, logo metadata, audit) are ignored.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Letterhead {
    pub revision: u32,
    pub legal_name: String,
    pub address: Address,
    #[serde(default)]
    pub contact_lines: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vat_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub register_entry: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bank: Option<Bank>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub footer_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent_color: Option<String>,
    /// The normalized RGBA PNG Master Data keeps for this revision.
    #[serde(skip)]
    pub logo: Option<Vec<u8>>,
}

/// A decoded logo, ready for a PDF image: 8-bit RGB samples and, when not fully opaque, an
/// 8-bit alpha mask, both zlib-compressed.
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
    pub alpha: Option<Vec<u8>>,
}

impl Letterhead {
    /// `#1F4E79` → `(0.12, 0.31, 0.47)`.
    pub fn accent(&self) -> Option<(f32, f32, f32)> {
        let hex = self.accent_color.as_deref()?.strip_prefix('#')?;
        let channel = |index: usize| {
            hex.get(index..index + 2)
                .and_then(|pair| u8::from_str_radix(pair, 16).ok())
                .map(|value| f32::from(value) / 255.0)
        };
        Some((channel(0)?, channel(2)?, channel(4)?))
    }

    /// `Name · Street · 12345 City`, the return address above the address window.
    pub fn sender_line(&self) -> String {
        format!(
            "{} · {} · {} {}",
            self.legal_name, self.address.street, self.address.postal_code, self.address.city
        )
    }

    /// The logo as PDF image data; `None` when there is none or it cannot be read.
    pub fn picture(&self) -> Option<Picture> {
        let bytes = self.logo.as_deref()?;
        let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
        decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let mut reader = decoder.read_info().ok()?;
        let mut buffer = vec![0; reader.output_buffer_size()?];
        let frame = reader.next_frame(&mut buffer).ok()?;
        let pixels = buffer.get(..frame.buffer_size())?;
        let (rgb, alpha): (Vec<u8>, Vec<u8>) = match frame.color_type {
            png::ColorType::Rgba => {
                let (quads, _) = pixels.as_chunks::<4>();
                (
                    quads.iter().flat_map(|&[r, g, b, _]| [r, g, b]).collect(),
                    quads.iter().map(|&[_, _, _, a]| a).collect(),
                )
            }
            png::ColorType::Rgb => (pixels.to_vec(), Vec::new()),
            _ => return None,
        };
        let compress = |data: &[u8]| miniz_oxide::deflate::compress_to_vec_zlib(data, 6);
        Some(Picture {
            width: frame.width,
            height: frame.height,
            rgb: compress(&rgb),
            alpha: (!alpha.iter().all(|&a| a == 255)).then(|| compress(&alpha)),
        })
    }
}

/// Who the letter goes to, printed in the address window: a small label (`Customer`,
/// `Supplier`, `Ship to`), the name in bold and the address lines.
pub struct Recipient {
    pub label: String,
    pub name: String,
    pub lines: Vec<String>,
}

/// What a document prints in its letter head.
pub struct Letter {
    /// `Quotation`, `Purchase order`, ...; printed with the number as the title.
    pub title: String,
    pub number: String,
    /// The information block: label and value per row.
    pub facts: Vec<(String, String)>,
    /// A bold line under the title, for example a cancellation.
    pub notice: Option<String>,
    pub recipient: Recipient,
}

/// Helvetica and Helvetica-Bold advance widths (per 1000 em) for ASCII 32..=126.
const HELVETICA: [u16; 95] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556,
    556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556, 1015, 667, 667, 722, 722, 667,
    611, 778, 722, 278, 500, 667, 556, 833, 722, 778, 667, 778, 722, 667, 611, 722, 667, 944, 667,
    667, 611, 278, 278, 278, 469, 556, 333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500,
    222, 833, 556, 556, 556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584,
];
const HELVETICA_BOLD: [u16; 95] = [
    278, 333, 474, 556, 556, 889, 722, 238, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556,
    556, 556, 556, 556, 556, 556, 556, 333, 333, 584, 584, 584, 611, 975, 722, 722, 722, 722, 667,
    611, 778, 722, 278, 556, 722, 611, 833, 722, 778, 667, 778, 722, 667, 611, 722, 667, 944, 667,
    667, 611, 333, 278, 333, 584, 556, 333, 556, 611, 556, 611, 556, 333, 611, 611, 278, 278, 556,
    278, 889, 611, 611, 611, 611, 389, 556, 333, 611, 556, 778, 556, 556, 500, 389, 280, 389, 584,
];

/// Maps text to WinAnsi bytes.
pub fn win_ansi(text: &str) -> Vec<u8> {
    text.chars()
        .map(|c| match c {
            ' '..='~' => c as u8,
            '\u{A0}'..='\u{FF}' => c as u8,
            '€' => 0x80,
            '…' => 0x85,
            '‘' => 0x91,
            '’' => 0x92,
            '“' => 0x93,
            '”' => 0x94,
            '•' => 0x95,
            '–' => 0x96,
            '—' => 0x97,
            c if c.is_control() => b' ',
            _ => b'?',
        })
        .collect()
}

/// The printed width of WinAnsi bytes in points.
pub fn width(bytes: &[u8], font: Name, size: f32) -> f32 {
    let table = if font == BOLD {
        &HELVETICA_BOLD
    } else {
        &HELVETICA
    };
    let units: u32 = bytes
        .iter()
        .map(|&b| {
            b.checked_sub(32)
                .and_then(|index| table.get(usize::from(index)))
                .map_or(556, |&w| u32::from(w))
        })
        .sum();
    units as f32 * size / 1000.0
}

/// Cuts text to fit `max` points, ending with `...` when shortened.
pub fn fit(text: &str, font: Name, size: f32, max: f32) -> Vec<u8> {
    let mut bytes = win_ansi(text);
    if width(&bytes, font, size) <= max {
        return bytes;
    }
    while !bytes.is_empty() && width(&bytes, font, size) + width(b"...", font, size) > max {
        bytes.pop();
    }
    bytes.extend_from_slice(b"...");
    bytes
}

/// `1234567.5` → `1,234,567.50`: thousands separators and at least two fractional digits.
pub fn amount(text: &str) -> String {
    let (sign, digits) = text
        .strip_prefix('-')
        .map_or(("", text), |rest| ("-", rest));
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    let mut grouped = String::new();
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    format!("{sign}{grouped}.{fraction:0<2}")
}

/// `2026-12-31T10:00:00Z` → `2026-12-31`, and with `time` → `2026-12-31 10:00 UTC`.
pub fn date(timestamp: &str, time: bool) -> String {
    match (timestamp.get(..10), timestamp.get(11..16)) {
        (Some(day), Some(clock)) if time => format!("{day} {clock} UTC"),
        (Some(day), _) => day.to_owned(),
        _ => timestamp.to_owned(),
    }
}

/// `DE22600501010001234567` → `DE22 6005 0101 0001 2345 67`.
fn iban(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    chars
        .chunks(4)
        .map(|group| group.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join(" ")
}

/// A letter being written: the first page starts with the letter head, the content follows
/// from `y` downwards, and [`Document::reserve`] continues on a new page above the footer.
pub struct Document<'a> {
    done: Vec<Content>,
    page: Content,
    /// Where the next content line goes, in points from the bottom.
    pub y: f32,
    accent: Option<(f32, f32, f32)>,
    letter: Letter,
    letterhead: Option<&'a Letterhead>,
    picture: Option<Picture>,
}

impl<'a> Document<'a> {
    /// Starts the letter with its head, with the letterhead it was issued with, if any.
    pub fn new(letter: Letter, letterhead: Option<&'a Letterhead>) -> Self {
        let mut document = Self {
            done: Vec::new(),
            page: Content::new(),
            y: HEIGHT - 50.0,
            accent: letterhead.and_then(Letterhead::accent),
            letter,
            letterhead,
            picture: letterhead.and_then(Letterhead::picture),
        };
        document.header();
        document
    }

    /// Fills and strokes in the accent color, or black.
    pub fn accent(&mut self, on: bool) {
        match self.accent.filter(|_| on) {
            Some((r, g, b)) => {
                self.page.set_fill_rgb(r, g, b).set_stroke_rgb(r, g, b);
            }
            None => {
                self.page.set_fill_gray(0.0).set_stroke_gray(0.0);
            }
        }
    }

    /// Prints WinAnsi bytes with their left edge at `x`.
    pub fn text(&mut self, font: Name, size: f32, x: f32, y: f32, bytes: &[u8]) {
        self.page
            .begin_text()
            .set_font(font, size)
            .next_line(x, y)
            .show(Str(bytes))
            .end_text();
    }

    pub fn left(&mut self, font: Name, size: f32, x: f32, y: f32, text: &str) {
        self.text(font, size, x, y, &win_ansi(text));
    }

    /// Prints text with its right edge at `x`.
    pub fn right(&mut self, font: Name, size: f32, x: f32, y: f32, text: &str) {
        let bytes = win_ansi(text);
        let start = x - width(&bytes, font, size);
        self.text(font, size, start, y, &bytes);
    }

    /// Fills in grey, or black.
    pub fn grey(&mut self, on: bool) {
        let gray = if on { GREY } else { 0.0 };
        self.page.set_fill_gray(gray);
    }

    /// A straight line in the current stroke color.
    pub fn line(&mut self, from: (f32, f32), to: (f32, f32), line_width: f32) {
        self.page
            .set_line_width(line_width)
            .move_to(from.0, from.1)
            .line_to(to.0, to.1)
            .stroke();
    }

    /// A rule across the text width.
    pub fn rule(&mut self, y: f32, line_width: f32) {
        self.line((LEFT, y), (RIGHT, y), line_width);
    }

    /// Starts a new page unless `needed` points still fit above the footer.
    pub fn reserve(&mut self, needed: f32) -> bool {
        if self.y - needed >= BOTTOM {
            return false;
        }
        let page = std::mem::replace(&mut self.page, Content::new());
        self.done.push(page);
        self.y = HEIGHT - 50.0;
        true
    }

    /// The printed logo size: as large as fits the logo box, keeping the aspect ratio.
    fn logo_size(&self) -> Option<(f32, f32)> {
        let picture = self.picture.as_ref()?;
        let (width, height) = (picture.width as f32, picture.height as f32);
        let scale = (LOGO_WIDTH / width).min(LOGO_HEIGHT / height);
        Some((width * scale, height * scale))
    }

    /// The first page's letter head: logo, sender line, address window, information block,
    /// fold marks and the document title.
    fn header(&mut self) {
        if let Some((width, height)) = self.logo_size() {
            let top = HEIGHT - 12.0 * MM;
            self.page
                .save_state()
                .transform([width, 0.0, 0.0, height, RIGHT - width, top - height])
                .x_object(LOGO)
                .restore_state();
        } else if let Some(letterhead) = self.letterhead {
            self.accent(true);
            self.right(
                BOLD,
                14.0,
                RIGHT,
                HEIGHT - 22.0 * MM,
                &letterhead.legal_name,
            );
            self.accent(false);
        }
        // Fold marks at 105 and 210 mm, the punch mark at 148.5 mm.
        self.page.set_line_width(0.4).set_stroke_gray(GREY);
        for (from_top, length) in [(105.0, 4.0), (148.5, 6.0), (210.0, 4.0)] {
            let y = HEIGHT - from_top * MM;
            self.page
                .move_to(4.0 * MM, y)
                .line_to((4.0 + length) * MM, y);
        }
        self.page.stroke().set_stroke_gray(0.0);

        let window = HEIGHT - 48.5 * MM;
        if let Some(letterhead) = self.letterhead {
            let line = fit(&letterhead.sender_line(), REGULAR, 7.0, 85.0 * MM - 10.0);
            self.grey(true);
            self.text(REGULAR, 7.0, LEFT, window, &line);
            let underline = width(&line, REGULAR, 7.0);
            self.page
                .set_line_width(0.3)
                .set_stroke_gray(GREY)
                .move_to(LEFT, window - 2.0)
                .line_to(LEFT + underline, window - 2.0)
                .stroke()
                .set_stroke_gray(0.0);
            self.grey(false);
        }
        let recipient = std::mem::replace(
            &mut self.letter.recipient,
            Recipient {
                label: String::new(),
                name: String::new(),
                lines: Vec::new(),
            },
        );
        let mut y = window - 15.0;
        self.grey(true);
        self.left(REGULAR, 7.0, LEFT, y, &recipient.label);
        self.grey(false);
        y -= 14.0;
        let name = fit(&recipient.name, BOLD, 11.0, 85.0 * MM - 10.0);
        self.text(BOLD, 11.0, LEFT, y, &name);
        for line in &recipient.lines {
            y -= 13.0;
            let bytes = fit(line, REGULAR, 10.0, 85.0 * MM - 10.0);
            self.text(REGULAR, 10.0, LEFT, y, &bytes);
        }
        self.letter.recipient = recipient;

        let facts = std::mem::take(&mut self.letter.facts);
        let mut y = window;
        for (label, value) in &facts {
            self.grey(true);
            self.left(REGULAR, 9.0, FACTS, y, label);
            self.grey(false);
            let value = fit(value, REGULAR, 9.0, RIGHT - FACTS - 70.0);
            let start = RIGHT - width(&value, REGULAR, 9.0);
            self.text(REGULAR, 9.0, start, y, &value);
            y -= 13.0;
        }
        self.letter.facts = facts;

        let title = format!("{} {}", self.letter.title, self.letter.number);
        self.accent(true);
        self.left(BOLD, 14.0, LEFT, HEIGHT - 103.0 * MM, &title);
        self.accent(false);
        self.y = HEIGHT - 103.0 * MM - 32.0;
        if let Some(notice) = self.letter.notice.clone() {
            let bytes = fit(&notice, BOLD, 11.0, RIGHT - LEFT);
            self.text(BOLD, 11.0, LEFT, self.y + 12.0, &bytes);
            self.y -= 14.0;
        }
    }

    /// The three footer columns: address and contact, legal details, bank.
    fn footer_columns(letterhead: &Letterhead) -> [Vec<String>; 3] {
        let address = &letterhead.address;
        let mut sender = vec![
            letterhead.legal_name.clone(),
            address.street.clone(),
            format!("{} {}", address.postal_code, address.city),
        ];
        sender.extend(letterhead.contact_lines.iter().cloned());
        let mut legal = Vec::new();
        if let Some(entry) = &letterhead.register_entry {
            legal.push(entry.clone());
        }
        if let Some(vat_id) = &letterhead.vat_id {
            legal.push(format!("VAT ID {vat_id}"));
        }
        let mut bank = Vec::new();
        if let Some(account) = &letterhead.bank {
            bank.push(account.bank_name.clone());
            bank.push(format!("IBAN {}", iban(&account.iban)));
            if let Some(bic) = &account.bic {
                bank.push(format!("BIC {bic}"));
            }
        }
        [sender, legal, bank]
    }

    /// Writes the footer of one page: the footer text and page number above an accent rule,
    /// and the company details below it.
    fn footer(&mut self, number: usize, count: usize) {
        let numbering = format!("{}   Page {number} of {count}", self.letter.number);
        self.grey(true);
        self.right(REGULAR, 8.0, RIGHT, 104.0, &numbering);
        let Some(letterhead) = self.letterhead else {
            self.grey(false);
            return;
        };
        if let Some(text) = &letterhead.footer_text {
            let bytes = fit(text, REGULAR, 7.0, RIGHT - LEFT - 140.0);
            self.text(REGULAR, 7.0, LEFT, 104.0, &bytes);
        }
        self.grey(false);
        self.accent(true);
        self.rule(97.0, 0.5);
        self.accent(false);
        self.grey(true);
        let column = (RIGHT - LEFT) / 3.0;
        for (index, lines) in Self::footer_columns(letterhead).iter().enumerate() {
            let x = LEFT + column * index as f32;
            for (row, line) in lines.iter().take(7).enumerate() {
                let font = if index == 0 && row == 0 {
                    BOLD
                } else {
                    REGULAR
                };
                let bytes = fit(line, font, 7.0, column - 8.0);
                self.text(font, 7.0, x, 86.0 - 8.5 * row as f32, &bytes);
            }
        }
        self.grey(false);
    }

    /// The PDF file: every page with its footer, the fonts and the logo.
    pub fn finish(mut self) -> Vec<u8> {
        let last = std::mem::replace(&mut self.page, Content::new());
        let mut written = std::mem::take(&mut self.done);
        written.push(last);
        let count = written.len();
        let mut contents = Vec::with_capacity(count);
        for (index, page) in written.into_iter().enumerate() {
            self.page = page;
            self.footer(index + 1, count);
            contents.push(std::mem::replace(&mut self.page, Content::new()));
        }

        let catalog = Ref::new(1);
        let tree = Ref::new(2);
        let regular = Ref::new(3);
        let bold = Ref::new(4);
        let info = Ref::new(5);
        let logo = Ref::new(6);
        let mask = Ref::new(7);
        let first = 8;
        let count = i32::try_from(contents.len()).unwrap_or(i32::MAX);
        let ids: Vec<(Ref, Ref)> = (0..count)
            .map(|index| {
                let page = first + 2 * index;
                (Ref::new(page), Ref::new(page + 1))
            })
            .collect();

        let mut pdf = Pdf::new();
        pdf.set_version(1, 4);
        pdf.catalog(catalog).pages(tree);
        pdf.pages(tree)
            .kids(ids.iter().map(|(page, _)| *page))
            .count(count);
        for (id, font) in [(regular, "Helvetica"), (bold, "Helvetica-Bold")] {
            pdf.type1_font(id)
                .base_font(Name(font.as_bytes()))
                .encoding_predefined(Name(b"WinAnsiEncoding"));
        }
        let title = format!("{} {}", self.letter.title, self.letter.number);
        let mut document_info = pdf.document_info(info);
        document_info
            .title(TextStr(&title))
            .producer(TextStr("erp4us"));
        if let Some(letterhead) = self.letterhead {
            document_info.author(TextStr(&letterhead.legal_name));
        }
        document_info.finish();
        if let Some(picture) = &self.picture {
            let mut image = pdf.image_xobject(logo, &picture.rgb);
            image.filter(Filter::FlateDecode);
            image
                .width(i32::try_from(picture.width).unwrap_or(1))
                .height(i32::try_from(picture.height).unwrap_or(1))
                .bits_per_component(8);
            image.color_space().device_rgb();
            if picture.alpha.is_some() {
                image.s_mask(mask);
            }
            image.finish();
            if let Some(alpha) = &picture.alpha {
                let mut soft = pdf.image_xobject(mask, alpha);
                soft.filter(Filter::FlateDecode);
                soft.width(i32::try_from(picture.width).unwrap_or(1))
                    .height(i32::try_from(picture.height).unwrap_or(1))
                    .bits_per_component(8);
                soft.color_space().device_gray();
                soft.finish();
            }
        }
        for (content, (page_id, content_id)) in contents.into_iter().zip(&ids) {
            let mut page = pdf.page(*page_id);
            page.media_box(Rect::new(0.0, 0.0, WIDTH, HEIGHT))
                .parent(tree)
                .contents(*content_id);
            let mut resources = page.resources();
            resources.fonts().pair(REGULAR, regular).pair(BOLD, bold);
            if self.picture.is_some() {
                resources.x_objects().pair(LOGO, logo);
            }
            resources.finish();
            page.finish();
            pdf.stream(*content_id, &content.finish());
        }
        pdf.finish()
    }
}

#[cfg(test)]
mod tests;
