use std::{
    ffi::OsStr,
    mem::{align_of, size_of, size_of_val},
    os::windows::ffi::OsStrExt,
    path::Path,
    ptr, slice,
};

use windows_sys::Win32::{
    Foundation::{ERROR_CANCELLED, GetLastError, HANDLE, RECT, SIZE},
    Graphics::{
        Gdi::{
            AddFontMemResourceEx, CreateDCW, CreateFontW, DEFAULT_CHARSET, DT_LEFT, DT_NOPREFIX,
            DT_RIGHT, DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject, DrawTextW, FW_BOLD,
            FW_NORMAL, GetDeviceCaps, GetTextExtentPoint32W, HDC, HFONT, HORZRES, LOGPIXELSX,
            LOGPIXELSY, LineTo, MoveToEx, RemoveFontMemResourceEx, SelectObject, SetBkMode,
            TRANSPARENT, VERTRES,
        },
        Printing::{
            EnumPrintersW, PRINTER_ATTRIBUTE_WORK_OFFLINE, PRINTER_ENUM_CONNECTIONS,
            PRINTER_ENUM_LOCAL, PRINTER_INFO_2W, PRINTER_STATUS_ERROR,
            PRINTER_STATUS_NOT_AVAILABLE, PRINTER_STATUS_OFFLINE, PRINTER_STATUS_PAUSED,
            PRINTER_STATUS_PENDING_DELETION, PRINTER_STATUS_SERVER_OFFLINE,
        },
    },
    Storage::Xps::{AbortDoc, DOCINFOW, EndDoc, EndPage, StartDocW, StartPage},
};

use crate::printing::PrintPage;

use super::{PrintDocument, PrintFailure, PrinterChoice};

const ENUM_FLAGS: u32 = PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS;
const UNAVAILABLE_FLAGS: u32 = PRINTER_STATUS_ERROR
    | PRINTER_STATUS_NOT_AVAILABLE
    | PRINTER_STATUS_OFFLINE
    | PRINTER_STATUS_PAUSED
    | PRINTER_STATUS_PENDING_DELETION
    | PRINTER_STATUS_SERVER_OFFLINE;
const WIDTH: i32 = 720;
const HEIGHT: i32 = 960;
const MARGIN: i32 = 24;
const TEXT_LINE: i32 = 16;
const CELL_PAD: i32 = 4;

pub(super) fn enumerate() -> Result<Vec<PrinterChoice>, PrintFailure> {
    let mut needed = 0;
    let mut returned = 0;
    // The probe reports the required size. Pointer arguments are either null
    // or live writable fields for the duration of the synchronous API call.
    let probe = unsafe {
        EnumPrintersW(
            ENUM_FLAGS,
            ptr::null(),
            2,
            ptr::null_mut(),
            0,
            &mut needed,
            &mut returned,
        )
    };
    if needed == 0 {
        return if probe != 0 {
            Ok(Vec::new())
        } else {
            Err(PrintFailure::Unavailable)
        };
    }
    if needed > 16 * 1024 * 1024 {
        return Err(PrintFailure::Unavailable);
    }
    let mut buffer = vec![0_usize; (needed as usize).div_ceil(size_of::<usize>())];
    // The word buffer has native alignment and at least the requested bytes.
    let received = unsafe {
        EnumPrintersW(
            ENUM_FLAGS,
            ptr::null(),
            2,
            buffer.as_mut_ptr().cast(),
            needed,
            &mut needed,
            &mut returned,
        )
    };
    if received == 0
        || returned as usize > size_of_val(buffer.as_slice()) / size_of::<PRINTER_INFO_2W>()
    {
        return Err(PrintFailure::Unavailable);
    }
    // Winspool supplies `returned` structures at the head of the output,
    // followed by their variable-length data and native string pointers.
    let entries = unsafe {
        slice::from_raw_parts(buffer.as_ptr().cast::<PRINTER_INFO_2W>(), returned as usize)
    };
    let mut choices: Vec<_> = entries
        .iter()
        .filter_map(|entry| {
            let name = printer_name(&buffer, entry.pPrinterName)?;
            Some(PrinterChoice {
                name,
                available: entry.Status & UNAVAILABLE_FLAGS == 0
                    && entry.Attributes & PRINTER_ATTRIBUTE_WORK_OFFLINE == 0,
            })
        })
        .collect();
    choices.sort_by(|left, right| left.name.cmp(&right.name));
    choices.dedup_by(|left, right| left.name == right.name);
    Ok(choices)
}

fn printer_name(buffer: &[usize], name: *const u16) -> Option<String> {
    let start = buffer.as_ptr().addr();
    let end = start.checked_add(size_of_val(buffer))?;
    let address = name.addr();
    if !(start..end).contains(&address) || !address.is_multiple_of(align_of::<u16>()) {
        return None;
    }
    // Further reads stop at the supplied output buffer's boundary.
    let units = unsafe { slice::from_raw_parts(name, (end - address) / size_of::<u16>()) };
    let length = units.iter().position(|unit| *unit == 0)?;
    String::from_utf16(&units[..length])
        .ok()
        .filter(|name| !name.is_empty())
}

pub(super) fn submit(
    document: &PrintDocument,
    printer: &str,
    output: Option<&Path>,
    current: impl Fn() -> bool,
) -> Result<(), PrintFailure> {
    require_current(&current)?;
    if !enumerate()?
        .iter()
        .any(|entry| entry.name == printer && entry.available)
    {
        return Err(PrintFailure::Unavailable);
    }
    let driver = wide(OsStr::new("WINSPOOL"))?;
    let printer = wide(OsStr::new(printer))?;
    // Driver and queue names are NUL terminated and owned for the call.
    let context =
        Device(unsafe { CreateDCW(driver.as_ptr(), printer.as_ptr(), ptr::null(), ptr::null()) });
    if context.0.is_null() {
        return Err(PrintFailure::Unavailable);
    }
    let paper = Paper::new(context.0)?;
    let font = PrivateFont::load()?;
    let face = wide(OsStr::new("Noto Sans"))?;
    let paint = Painter {
        dc: context.0,
        paper,
        body: Font::new(paper, &face, 13, FW_NORMAL)?,
        strong: Font::new(paper, &face, 13, FW_BOLD)?,
        title: Font::new(paper, &face, 24, FW_BOLD)?,
        face: &face,
    };
    let label = wide(OsStr::new("MyDmsVn"))?;
    let output = output.map(|path| wide(path.as_os_str())).transpose()?;
    let info = DOCINFOW {
        cbSize: size_of::<DOCINFOW>() as i32,
        lpszDocName: label.as_ptr(),
        lpszOutput: output.as_ref().map_or(ptr::null(), |name| name.as_ptr()),
        lpszDatatype: ptr::null(),
        fwType: 0,
    };
    if document.pages.is_empty() {
        return Err(PrintFailure::ChangedDocument);
    }
    require_current(&current)?;
    // The potentially blocking driver call and all DC use stay on one worker.
    let mut job = Job::start(context.0, &info)?;
    for page in &document.pages {
        require_current(&current)?;
        job.start_page()?;
        paint.draw(page)?;
        job.end_page()?;
    }
    require_current(&current)?;
    job.finish()?;
    drop(paint);
    drop(font);
    Ok(())
}

fn require_current(current: &impl Fn() -> bool) -> Result<(), PrintFailure> {
    if current() {
        Ok(())
    } else {
        Err(PrintFailure::SessionChanged)
    }
}

fn wide(value: &OsStr) -> Result<Vec<u16>, PrintFailure> {
    let mut encoded: Vec<_> = value.encode_wide().collect();
    if encoded.is_empty() || encoded.contains(&0) {
        return Err(PrintFailure::Unavailable);
    }
    encoded.push(0);
    Ok(encoded)
}

struct Device(HDC);
impl Drop for Device {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // Device owns the handle returned by CreateDCW.
            unsafe {
                DeleteDC(self.0);
            }
        }
    }
}

struct PrivateFont(HANDLE);
impl PrivateFont {
    fn load() -> Result<Self, PrintFailure> {
        let font = include_bytes!("../assets/NotoSans.ttf");
        let mut count = 0;
        // GDI copies the font data. This registration is process-private.
        let handle = unsafe {
            AddFontMemResourceEx(
                font.as_ptr().cast(),
                font.len() as u32,
                ptr::null(),
                &raw mut count,
            )
        };
        if handle.is_null() {
            Err(PrintFailure::Spool)
        } else {
            Ok(Self(handle))
        }
    }
}
impl Drop for PrivateFont {
    fn drop(&mut self) {
        unsafe {
            RemoveFontMemResourceEx(self.0);
        }
    }
}

struct Font(HFONT);
impl Font {
    fn new(paper: Paper, face: &[u16], size: i32, weight: u32) -> Result<Self, PrintFailure> {
        // Create a font sized in device pixels with the embedded face.
        let handle = unsafe {
            CreateFontW(
                -paper.height(size).max(1),
                0,
                0,
                0,
                weight as i32,
                0,
                0,
                0,
                u32::from(DEFAULT_CHARSET),
                0,
                0,
                0,
                0,
                face.as_ptr(),
            )
        };
        if handle.is_null() {
            Err(PrintFailure::Spool)
        } else {
            Ok(Self(handle))
        }
    }
}
impl Drop for Font {
    fn drop(&mut self) {
        unsafe {
            DeleteObject(self.0);
        }
    }
}

struct Job {
    dc: HDC,
    open: bool,
}
impl Job {
    fn start(dc: HDC, info: &DOCINFOW) -> Result<Self, PrintFailure> {
        spool_result(unsafe { StartDocW(dc, info) })?;
        Ok(Self { dc, open: true })
    }

    fn start_page(&self) -> Result<(), PrintFailure> {
        spool_result(unsafe { StartPage(self.dc) })
    }

    fn end_page(&self) -> Result<(), PrintFailure> {
        spool_result(unsafe { EndPage(self.dc) })
    }

    fn finish(&mut self) -> Result<(), PrintFailure> {
        spool_result(unsafe { EndDoc(self.dc) })?;
        self.open = false;
        Ok(())
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        if self.open {
            unsafe {
                AbortDoc(self.dc);
            }
        }
    }
}

fn spool_result(code: i32) -> Result<(), PrintFailure> {
    if code > 0 {
        return Ok(());
    }
    // GDI reports cancellation either as SP_USERABORT (-3) or via Win32.
    if code == -3 || unsafe { GetLastError() } == ERROR_CANCELLED {
        Err(PrintFailure::Cancelled)
    } else {
        Err(PrintFailure::Spool)
    }
}

#[derive(Clone, Copy)]
struct Paper {
    x_start: i32,
    y_start: i32,
    scale_x: f64,
    scale_y: f64,
}

impl Paper {
    fn new(dc: HDC) -> Result<Self, PrintFailure> {
        let cap = |index| unsafe { GetDeviceCaps(dc, index) };
        let width = cap(HORZRES as i32);
        let height = cap(VERTRES as i32);
        let dpi_x = cap(LOGPIXELSX as i32);
        let dpi_y = cap(LOGPIXELSY as i32);
        if [width, height, dpi_x, dpi_y]
            .into_iter()
            .any(|value| value <= 0)
        {
            return Err(PrintFailure::Unavailable);
        }
        let scale = (f64::from(width) / f64::from(dpi_x) / f64::from(WIDTH + 2 * MARGIN))
            .min(f64::from(height) / f64::from(dpi_y) / f64::from(HEIGHT + 2 * MARGIN));
        let scale_x = scale * f64::from(dpi_x);
        let scale_y = scale * f64::from(dpi_y);
        Ok(Self {
            x_start: (width - (f64::from(WIDTH) * scale_x).round() as i32) / 2,
            y_start: (height - (f64::from(HEIGHT) * scale_y).round() as i32) / 2,
            scale_x,
            scale_y,
        })
    }

    fn x(self, value: i32) -> i32 {
        self.x_start + (f64::from(value) * self.scale_x).round() as i32
    }

    fn y(self, value: i32) -> i32 {
        self.y_start + self.height(value)
    }

    fn height(self, value: i32) -> i32 {
        (f64::from(value) * self.scale_y).round() as i32
    }
}

struct Painter<'a> {
    dc: HDC,
    paper: Paper,
    body: Font,
    strong: Font,
    title: Font,
    face: &'a [u16],
}

#[derive(Clone, Copy)]
enum Style {
    Body,
    Strong,
    Title,
}

impl Painter<'_> {
    fn draw(&self, page: &PrintPage) -> Result<(), PrintFailure> {
        unsafe {
            SetBkMode(self.dc, TRANSPARENT as i32);
        }
        self.text(page.title, 0, WIDTH, 0, 36, false, Style::Title)?;
        let mut y = 44;
        for (label, value) in &page.metadata {
            y += self.pair(label, value, y, Style::Body)?;
        }
        y += 8;
        if !page.columns.is_empty() {
            let widths: Vec<_> = page
                .columns
                .iter()
                .map(|column| i32::from(column.width))
                .collect();
            let total: i32 = widths.iter().sum();
            if total <= 0 {
                return Err(PrintFailure::Spool);
            }
            let mut edges = vec![0];
            let mut weight = 0;
            for width in widths {
                weight += width;
                edges.push(WIDTH * weight / total);
            }
            self.rule(y)?;
            for (column, edge) in page.columns.iter().zip(edges.windows(2)) {
                self.text(
                    column.label,
                    edge[0] + CELL_PAD,
                    edge[1] - CELL_PAD,
                    y + 4,
                    TEXT_LINE,
                    column.numeric,
                    Style::Strong,
                )?;
            }
            y += 24;
            self.rule(y)?;
            for row in &page.rows {
                let row_height =
                    i32::try_from(row.height.max(1)).map_err(|_| PrintFailure::Spool)? * TEXT_LINE
                        + 4;
                for ((cell, column), edge) in
                    row.cells.iter().zip(&page.columns).zip(edges.windows(2))
                {
                    for (index, line) in cell.split('\n').enumerate() {
                        self.text(
                            line,
                            edge[0] + CELL_PAD,
                            edge[1] - CELL_PAD,
                            y + 2 + index as i32 * TEXT_LINE,
                            TEXT_LINE,
                            column.numeric,
                            Style::Body,
                        )?;
                    }
                }
                y += row_height;
                self.rule(y)?;
            }
        }
        if !page.totals.is_empty() {
            y += 12;
            for (label, value) in &page.totals {
                y += self.pair(label, value, y, Style::Strong)?;
            }
        }
        if y > HEIGHT - 44 {
            return Err(PrintFailure::Spool);
        }
        self.rule(HEIGHT - 30)?;
        self.text(
            &page.page_mark(),
            0,
            WIDTH,
            HEIGHT - 25,
            22,
            true,
            Style::Body,
        )
    }

    fn pair(&self, label: &str, value: &str, y: i32, style: Style) -> Result<i32, PrintFailure> {
        const LABEL_RIGHT: i32 = 146;
        self.text(label, 0, LABEL_RIGHT - 6, y, TEXT_LINE, false, style)?;
        let mut height = 0;
        for line in value.split('\n') {
            self.text(
                line,
                LABEL_RIGHT,
                WIDTH,
                y + height,
                TEXT_LINE,
                false,
                style,
            )?;
            height += TEXT_LINE;
        }
        Ok(height)
    }

    fn rule(&self, y: i32) -> Result<(), PrintFailure> {
        // Coordinates are already in the current printer device context.
        let ok = unsafe {
            MoveToEx(self.dc, self.paper.x(0), self.paper.y(y), ptr::null_mut()) != 0
                && LineTo(self.dc, self.paper.x(WIDTH), self.paper.y(y)) != 0
        };
        if ok { Ok(()) } else { Err(PrintFailure::Spool) }
    }

    #[allow(clippy::too_many_arguments)]
    fn text(
        &self,
        text: &str,
        left: i32,
        right: i32,
        y: i32,
        height: i32,
        right_aligned: bool,
        style: Style,
    ) -> Result<(), PrintFailure> {
        if text.is_empty() {
            return Ok(());
        }
        let text: Vec<_> = text.encode_utf16().collect();
        let (mut size, weight, preferred) = match style {
            Style::Body => (13, FW_NORMAL, &self.body),
            Style::Strong => (13, FW_BOLD, &self.strong),
            Style::Title => (24, FW_BOLD, &self.title),
        };
        let mut rect = RECT {
            left: self.paper.x(left),
            top: self.paper.y(y),
            right: self.paper.x(right),
            bottom: self.paper.y(y + height),
        };
        let capacity = rect.right - rect.left;
        let mut smaller = None;
        loop {
            let font = smaller.as_ref().unwrap_or(preferred);
            let old = unsafe { SelectObject(self.dc, font.0) };
            if old.is_null() {
                return Err(PrintFailure::Spool);
            }
            let mut extent = SIZE::default();
            // Measure with the exact face before drawing. Shrink an unusually
            // wide run instead of dropping characters from a name or amount.
            let measured = unsafe {
                GetTextExtentPoint32W(self.dc, text.as_ptr(), text.len() as i32, &mut extent)
            };
            if measured != 0 && extent.cx <= capacity && extent.cy <= rect.bottom - rect.top {
                let alignment = if right_aligned { DT_RIGHT } else { DT_LEFT };
                let drawn = unsafe {
                    DrawTextW(
                        self.dc,
                        text.as_ptr(),
                        text.len() as i32,
                        &mut rect,
                        alignment | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
                    )
                };
                unsafe {
                    SelectObject(self.dc, old);
                }
                return if drawn > 0 {
                    Ok(())
                } else {
                    Err(PrintFailure::Spool)
                };
            }
            unsafe {
                SelectObject(self.dc, old);
            }
            if measured == 0 || size <= 7 {
                return Err(PrintFailure::Spool);
            }
            size -= 1;
            smaller = Some(Font::new(self.paper, self.face, size, weight)?);
        }
    }
}
