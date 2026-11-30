//! prntvpt.dll: Windows Print Ticket Services API (`PTOpenProvider`,
//! `PTOpenProviderEx`, `PTCloseProvider`, `PTQuerySchemaVersionSupport`,
//! `PTConvertDevModeToPrintTicket`, `PTConvertPrintTicketToDevMode`,
//! `PTMergeAndValidatePrintTicket`, `PTGetPrintCapabilities`, `PTReleaseMemory`).
//!
//! Ported from Wine 11.23 dlls/prntvpt/ (LGPL-2.1-or-later).

use crate::com::{com_call_release, com_call_slot};
use crate::misc::ole32::{CoTaskMemAlloc, CreateStreamOnHGlobal, GetHGlobalFromStream};
use crate::misc::winspool_drv::{self, devmode::*, state::*};
use crate::strings::{read_wide_z_opt, to_wide_z};
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub const S_PT_NO_CONFLICT: HRESULT = 0x0004_0001;
pub const E_VERSION_NOT_SUPPORTED: HRESULT = 0x8004_0001u32 as i32;
pub const E_PRINTTICKET_FORMAT: HRESULT = 0x8004_0003u32 as i32;
pub const E_HANDLE: HRESULT = 0x8007_0006u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

// EPrintTicketScope
pub const K_PT_PAGE_SCOPE: u32 = 0;
pub const K_PT_DOCUMENT_SCOPE: u32 = 1;
pub const K_PT_JOB_SCOPE: u32 = 2;

const PSF_NS: &str = "http://schemas.microsoft.com/windows/2003/08/printing/printschemaframework";
const PSK_NS: &str = "http://schemas.microsoft.com/windows/2003/08/printing/printschemakeywords";
const XSI_NS: &str = "http://www.w3.org/2001/XMLSchema-instance";
const XSD_NS: &str = "http://www.w3.org/2001/XMLSchema";

fn hresult_from_win32(err: u32) -> HRESULT {
    if err == 0 {
        S_OK
    } else {
        ((err & 0xFFFF) | 0x8007_0000) as i32
    }
}

struct ProviderEntry {
    owner_tid: std::thread::ThreadId,
    printer_name: String,
    hprn: HANDLE,
}

unsafe impl Send for ProviderEntry {}

struct PrntvptState {
    next_id: usize,
    providers: HashMap<usize, ProviderEntry>,
}

fn state() -> &'static Mutex<PrntvptState> {
    static S: OnceLock<Mutex<PrntvptState>> = OnceLock::new();
    S.get_or_init(|| {
        Mutex::new(PrntvptState { next_id: 0x5054_0001, providers: HashMap::new() })
    })
}

fn lookup_provider_for_current_thread(provider: HANDLE) -> Option<(String, HANDLE)> {
    let tid = std::thread::current().id();
    let st = state().lock().unwrap_or_else(|e| e.into_inner());
    let entry = st.providers.get(&(provider as usize))?;
    if entry.owner_tid != tid {
        return None;
    }
    Some((entry.printer_name.clone(), entry.hprn))
}

// ---------------------------------------------------------------------------
// Ticket model & DEVMODEW mapping
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Ticket {
    paper: i16,
    width_um: i32,
    height_um: i32,
    res_x: i32,
    res_y: i32,
    orientation: i16,
    scaling: i16,
    color: i16,
    collate: i16,
    copies: i16,
    input_bin: i16,
}

impl Default for Ticket {
    fn default() -> Self {
        Self {
            paper: DMPAPER_LETTER,
            width_um: 215_900,
            height_um: 279_400,
            res_x: 600,
            res_y: 600,
            orientation: DMORIENT_PORTRAIT,
            scaling: 100,
            color: DMCOLOR_COLOR,
            collate: DMCOLLATE_FALSE,
            copies: 1,
            input_bin: DMBIN_AUTO,
        }
    }
}

const PSK_MEDIA: &[(&str, i16)] = &[
    ("psk:NorthAmericaLetter", DMPAPER_LETTER),
    ("psk:NorthAmericaLegal", DMPAPER_LEGAL),
    ("psk:NorthAmericaExecutive", DMPAPER_EXECUTIVE),
    ("psk:ISOA3", DMPAPER_A3),
    ("psk:ISOA4", DMPAPER_A4),
    ("psk:ISOA5", DMPAPER_A5),
    ("psk:JISB4", DMPAPER_B4),
    ("psk:JISB5", DMPAPER_B5),
];

fn media_to_paper(name: &str) -> i16 {
    for &(n, id) in PSK_MEDIA {
        if n == name {
            return id;
        }
    }
    DMPAPER_A4
}

fn paper_to_media(paper: i16) -> Option<&'static str> {
    PSK_MEDIA.iter().find(|&&(_, id)| id == paper).map(|&(n, _)| n)
}

fn devmode_to_ticket(dm: &DEVMODEW, t: &mut Ticket) {
    if (dm.dmFields & DM_ORIENTATION) != 0 {
        t.orientation = dm.dmOrientation;
    }
    if (dm.dmFields & DM_PAPERSIZE) != 0 {
        t.paper = dm.dmPaperSize;
    }
    if (dm.dmFields & DM_PAPERWIDTH) != 0 {
        t.width_um = (dm.dmPaperWidth as i32) * 100;
    }
    if (dm.dmFields & DM_PAPERLENGTH) != 0 {
        t.height_um = (dm.dmPaperLength as i32) * 100;
    }
    if (dm.dmFields & DM_SCALE) != 0 && dm.dmScale > 0 {
        t.scaling = dm.dmScale;
    }
    if (dm.dmFields & DM_COPIES) != 0 && dm.dmCopies > 0 {
        t.copies = dm.dmCopies;
    }
    if (dm.dmFields & DM_DEFAULTSOURCE) != 0 {
        t.input_bin = dm.dmDefaultSource;
    }
    if (dm.dmFields & DM_COLOR) != 0 {
        t.color = dm.dmColor;
    }
    if (dm.dmFields & DM_PRINTQUALITY) != 0 && dm.dmPrintQuality > 0 {
        t.res_x = dm.dmPrintQuality as i32;
        t.res_y = dm.dmPrintQuality as i32;
    }
    if (dm.dmFields & DM_YRESOLUTION) != 0 && dm.dmYResolution > 0 {
        t.res_y = dm.dmYResolution as i32;
    }
    if (dm.dmFields & DM_LOGPIXELS) != 0 && dm.dmLogPixels > 0 {
        t.res_x = dm.dmLogPixels as i32;
        t.res_y = dm.dmLogPixels as i32;
    }
    if (dm.dmFields & DM_COLLATE) != 0 {
        t.collate = dm.dmCollate;
    }
}

fn ticket_to_devmode(t: &Ticket, printer_name: &str) -> DEVMODEW {
    let mut dm = default_devmode_w(printer_name);
    dm.dmFields = DM_ORIENTATION
        | DM_PAPERSIZE
        | DM_PAPERLENGTH
        | DM_PAPERWIDTH
        | DM_SCALE
        | DM_COPIES
        | DM_DEFAULTSOURCE
        | DM_COLOR
        | DM_PRINTQUALITY
        | DM_YRESOLUTION
        | DM_COLLATE;
    dm.dmOrientation = t.orientation;
    dm.dmPaperSize = t.paper;
    dm.dmPaperWidth = (t.width_um / 100) as i16;
    dm.dmPaperLength = (t.height_um / 100) as i16;
    dm.dmScale = t.scaling;
    dm.dmCopies = t.copies;
    dm.dmDefaultSource = t.input_bin;
    dm.dmColor = t.color;
    dm.dmPrintQuality = t.res_x as i16;
    dm.dmYResolution = t.res_y as i16;
    dm.dmCollate = t.collate;
    dm
}

unsafe fn initialize_ticket_from_printer(hprn: HANDLE) -> Result<Ticket, HRESULT> {
    let mut needed = 0u32;
    winspool_drv::GetPrinterW(hprn, 2, std::ptr::null_mut(), 0, &mut needed);
    let err_code = crate::teb::last_error();
    if err_code != err::ERROR_INSUFFICIENT_BUFFER || needed == 0 {
        return Err(hresult_from_win32(err_code));
    }
    let mut buf = vec![0u8; needed as usize];
    if winspool_drv::GetPrinterW(hprn, 2, buf.as_mut_ptr(), needed, &mut needed) == FALSE {
        return Err(hresult_from_win32(crate::teb::last_error()));
    }
    let pi2 = std::ptr::read_unaligned(buf.as_ptr() as *const PRINTER_INFO_2W);
    let mut t = Ticket::default();
    if let Some(dm) = read_devmode_w_unaligned(pi2.pDevMode) {
        devmode_to_ticket(&dm, &mut t);
    }
    Ok(t)
}

// ---------------------------------------------------------------------------
// Minimal Print Schema XML parser & serializer (no external XML COM dep)
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct XmlElem {
    tag: String,
    attrs: Vec<(String, String)>,
    text: String,
    children: Vec<XmlElem>,
}

impl XmlElem {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }

    fn local_name(name: &str) -> &str {
        name.rsplit_once(':').map_or(name, |(_, l)| l)
    }

    fn child_by_tag_and_name(&self, local_tag: &str, name_attr: &str) -> Option<&XmlElem> {
        self.children.iter().find(|c| {
            Self::local_name(&c.tag) == local_tag && c.attr("name") == Some(name_attr)
        })
    }

    fn first_child_local(&self, local_tag: &str) -> Option<&XmlElem> {
        self.children.iter().find(|c| Self::local_name(&c.tag) == local_tag)
    }

    fn int_value(&self) -> Option<i32> {
        let val_node = self.first_child_local("Value")?;
        val_node.text.trim().parse::<i32>().ok()
    }
}

fn decode_xml_bytes(raw: &[u8]) -> Result<String, HRESULT> {
    if raw.len() >= 2 && raw[0] == 0xFF && raw[1] == 0xFE {
        let units: Vec<u16> = raw[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return Ok(String::from_utf16_lossy(&units));
    }
    if raw.len() >= 2 && raw[0] == 0xFE && raw[1] == 0xFF {
        let units: Vec<u16> = raw[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return Ok(String::from_utf16_lossy(&units));
    }
    let slice = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(raw);
    std::str::from_utf8(slice)
        .map(|s| s.to_string())
        .map_err(|_| E_PRINTTICKET_FORMAT)
}

struct XmlParser<'a> {
    chars: Vec<char>,
    pos: usize,
    _marker: std::marker::PhantomData<&'a str>,
}

impl<'a> XmlParser<'a> {
    fn new(s: &'a str) -> Self {
        Self { chars: s.chars().collect(), pos: 0, _marker: std::marker::PhantomData }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn starts_with(&self, pat: &str) -> bool {
        let p: Vec<char> = pat.chars().collect();
        self.chars.get(self.pos..self.pos + p.len()).is_some_and(|s| s == p.as_slice())
    }

    fn skip_ws(&mut self) {
        while self.peek().is_some_and(|c| c.is_whitespace()) {
            self.pos += 1;
        }
    }

    fn skip_misc(&mut self) -> Result<(), HRESULT> {
        loop {
            self.skip_ws();
            if self.starts_with("<?") {
                self.pos += 2;
                while self.pos < self.chars.len() && !self.starts_with("?>") {
                    self.pos += 1;
                }
                if !self.starts_with("?>") {
                    return Err(E_PRINTTICKET_FORMAT);
                }
                self.pos += 2;
            } else if self.starts_with("<!--") {
                self.pos += 4;
                while self.pos < self.chars.len() && !self.starts_with("-->") {
                    self.pos += 1;
                }
                if !self.starts_with("-->") {
                    return Err(E_PRINTTICKET_FORMAT);
                }
                self.pos += 3;
            } else {
                break;
            }
        }
        Ok(())
    }

    fn read_name(&mut self) -> Result<String, HRESULT> {
        let start = self.pos;
        while let Some(c) = self.peek() {
            if c.is_alphanumeric() || matches!(c, '_' | '-' | ':' | '.') {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err(E_PRINTTICKET_FORMAT);
        }
        Ok(self.chars[start..self.pos].iter().collect())
    }

    fn read_attr_value(&mut self) -> Result<String, HRESULT> {
        let quote = self.peek().ok_or(E_PRINTTICKET_FORMAT)?;
        if quote != '"' && quote != '\'' {
            return Err(E_PRINTTICKET_FORMAT);
        }
        self.pos += 1;
        let mut out = String::new();
        while let Some(c) = self.peek() {
            self.pos += 1;
            if c == quote {
                return Ok(out);
            }
            out.push(c);
        }
        Err(E_PRINTTICKET_FORMAT)
    }

    fn parse_element(&mut self, depth: usize) -> Result<XmlElem, HRESULT> {
        if depth > 64 {
            return Err(E_PRINTTICKET_FORMAT);
        }
        self.skip_misc()?;
        if self.peek() != Some('<') {
            return Err(E_PRINTTICKET_FORMAT);
        }
        self.pos += 1;
        let tag = self.read_name()?;
        let mut attrs = Vec::new();
        loop {
            self.skip_ws();
            if self.starts_with("/>") {
                self.pos += 2;
                return Ok(XmlElem { tag, attrs, text: String::new(), children: Vec::new() });
            }
            if self.peek() == Some('>') {
                self.pos += 1;
                break;
            }
            let k = self.read_name()?;
            self.skip_ws();
            if self.peek() != Some('=') {
                return Err(E_PRINTTICKET_FORMAT);
            }
            self.pos += 1;
            self.skip_ws();
            let v = self.read_attr_value()?;
            attrs.push((k, v));
        }

        let mut text = String::new();
        let mut children = Vec::new();
        loop {
            if self.pos >= self.chars.len() {
                return Err(E_PRINTTICKET_FORMAT);
            }
            if self.starts_with("</") {
                self.pos += 2;
                let end_tag = self.read_name()?;
                self.skip_ws();
                if self.peek() != Some('>') || end_tag != tag {
                    return Err(E_PRINTTICKET_FORMAT);
                }
                self.pos += 1;
                return Ok(XmlElem { tag, attrs, text, children });
            }
            if self.starts_with("<!--") || self.starts_with("<?") {
                self.skip_misc()?;
                continue;
            }
            if self.peek() == Some('<') {
                children.push(self.parse_element(depth + 1)?);
            } else {
                let c = self.chars[self.pos];
                self.pos += 1;
                text.push(c);
            }
        }
    }
}

fn parse_ticket_xml(raw: &[u8], scope: u32, ticket: &mut Ticket) -> Result<(), HRESULT> {
    let xml = decode_xml_bytes(raw)?;
    let mut parser = XmlParser::new(&xml);
    let root = parser.parse_element(0)?;
    if XmlElem::local_name(&root.tag) != "PrintTicket" {
        return Err(E_PRINTTICKET_FORMAT);
    }

    // Validate top-level child tags and required `name` attribute (matches Wine verify_ticket)
    for child in &root.children {
        let local = XmlElem::local_name(&child.tag);
        if local != "Feature" && local != "ParameterInit" && local != "Property" {
            return Err(E_PRINTTICKET_FORMAT);
        }
        if child.attr("name").is_none() {
            return Err(E_PRINTTICKET_FORMAT);
        }
    }

    // Page scope features (always read)
    if let Some(feat) = root.child_by_tag_and_name("Feature", "psk:PageMediaSize") {
        if let Some(opt) = feat.first_child_local("Option") {
            if let Some(name) = opt.attr("name") {
                ticket.paper = media_to_paper(name);
            }
            if let Some(w_prop) = opt.child_by_tag_and_name("ScoredProperty", "psk:MediaSizeWidth") {
                if let Some(w) = w_prop.int_value() {
                    ticket.width_um = w;
                }
            }
            if let Some(h_prop) = opt.child_by_tag_and_name("ScoredProperty", "psk:MediaSizeHeight") {
                if let Some(h) = h_prop.int_value() {
                    ticket.height_um = h;
                }
            }
        }
    }

    if let Some(feat) = root.child_by_tag_and_name("Feature", "psk:PageOutputColor") {
        if let Some(opt) = feat.first_child_local("Option") {
            if let Some(name) = opt.attr("name") {
                ticket.color = if name == "psk:Color" {
                    DMCOLOR_COLOR
                } else {
                    DMCOLOR_MONOCHROME
                };
            }
        }
    }

    if let Some(feat) = root.child_by_tag_and_name("Feature", "psk:PageScaling") {
        let mut scaling = 0i32;
        if let Some(opt) = feat.first_child_local("Option") {
            if opt.attr("name") == Some("psk:None") {
                scaling = 100;
            }
        }
        if scaling == 0 {
            if let Some(param) = root.child_by_tag_and_name("ParameterInit", "psk:PageScalingScale") {
                if let Some(v) = param.int_value() {
                    scaling = v;
                }
            }
        }
        ticket.scaling = if scaling > 0 { scaling as i16 } else { 100 };
    }

    if let Some(feat) = root.child_by_tag_and_name("Feature", "psk:PageResolution") {
        if let Some(opt) = feat.first_child_local("Option") {
            if let Some(rx) = opt.child_by_tag_and_name("ScoredProperty", "psk:ResolutionX").and_then(|p| p.int_value()) {
                ticket.res_x = rx;
            }
            if let Some(ry) = opt.child_by_tag_and_name("ScoredProperty", "psk:ResolutionY").and_then(|p| p.int_value()) {
                ticket.res_y = ry;
            }
        }
    }

    if let Some(feat) = root.child_by_tag_and_name("Feature", "psk:PageOrientation") {
        if let Some(opt) = feat.first_child_local("Option") {
            if let Some(name) = opt.attr("name") {
                ticket.orientation = if name == "psk:Landscape" {
                    DMORIENT_LANDSCAPE
                } else {
                    DMORIENT_PORTRAIT
                };
            }
        }
    }

    if scope >= K_PT_DOCUMENT_SCOPE {
        if let Some(feat) = root.child_by_tag_and_name("Feature", "psk:DocumentCollate") {
            if let Some(opt) = feat.first_child_local("Option") {
                if let Some(name) = opt.attr("name") {
                    ticket.collate = if name == "psk:Collated" {
                        DMCOLLATE_TRUE
                    } else {
                        DMCOLLATE_FALSE
                    };
                }
            }
        }
    }

    if scope >= K_PT_JOB_SCOPE {
        if let Some(feat) = root.child_by_tag_and_name("Feature", "psk:JobInputBin") {
            if let Some(opt) = feat.first_child_local("Option") {
                if opt.attr("name") == Some("psk:AutoSelect") {
                    ticket.input_bin = DMBIN_AUTO;
                }
            }
        }
        if let Some(param) = root.child_by_tag_and_name("ParameterInit", "psk:JobCopiesAllDocuments") {
            if let Some(v) = param.int_value() {
                if v > 0 {
                    ticket.copies = v as i16;
                }
            }
        }
    }

    Ok(())
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

fn serialize_ticket_xml(t: &Ticket, scope: u32) -> Result<String, HRESULT> {
    let media = paper_to_media(t.paper).unwrap_or("psk:NorthAmericaLetter");
    let color = if t.color == DMCOLOR_COLOR { "psk:Color" } else { "psk:Monochrome" };
    let orient = if t.orientation == DMORIENT_LANDSCAPE { "psk:Landscape" } else { "psk:Portrait" };

    let mut xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n\
         <psf:PrintTicket xmlns:psf=\"{PSF_NS}\" xmlns:psk=\"{PSK_NS}\" \
         xmlns:xsi=\"{XSI_NS}\" xmlns:xsd=\"{XSD_NS}\" version=\"1\">"
    );

    xml.push_str(&format!(
        "<psf:Feature name=\"psk:PageMediaSize\">\
         <psf:Option name=\"{media}\">\
         <psf:ScoredProperty name=\"psk:MediaSizeWidth\"><psf:Value xsi:type=\"xsd:integer\">{}</psf:Value></psf:ScoredProperty>\
         <psf:ScoredProperty name=\"psk:MediaSizeHeight\"><psf:Value xsi:type=\"xsd:integer\">{}</psf:Value></psf:ScoredProperty>\
         </psf:Option></psf:Feature>",
        t.width_um, t.height_um
    ));

    xml.push_str(&format!(
        "<psf:Feature name=\"psk:PageOutputColor\"><psf:Option name=\"{color}\"/></psf:Feature>"
    ));

    if t.scaling == 100 || t.scaling <= 0 {
        xml.push_str(
            "<psf:Feature name=\"psk:PageScaling\"><psf:Option name=\"psk:None\"/></psf:Feature>",
        );
    } else {
        xml.push_str(&format!(
            "<psf:Feature name=\"psk:PageScaling\"><psf:Option name=\"psk:CustomSquare\">\
             <psf:ScoredProperty name=\"psk:Scale\"><psf:ParameterRef name=\"psk:PageScalingScale\"/></psf:ScoredProperty>\
             </psf:Option></psf:Feature>\
             <psf:ParameterInit name=\"psk:PageScalingScale\"><psf:Value xsi:type=\"xsd:integer\">{}</psf:Value></psf:ParameterInit>",
            t.scaling
        ));
    }

    xml.push_str(&format!(
        "<psf:Feature name=\"psk:PageResolution\"><psf:Option>\
         <psf:ScoredProperty name=\"psk:ResolutionX\"><psf:Value xsi:type=\"xsd:integer\">{}</psf:Value></psf:ScoredProperty>\
         <psf:ScoredProperty name=\"psk:ResolutionY\"><psf:Value xsi:type=\"xsd:integer\">{}</psf:Value></psf:ScoredProperty>\
         </psf:Option></psf:Feature>",
        t.res_x, t.res_y
    ));

    xml.push_str(&format!(
        "<psf:Feature name=\"psk:PageOrientation\"><psf:Option name=\"{orient}\"/></psf:Feature>"
    ));

    if scope >= K_PT_DOCUMENT_SCOPE {
        let col = if t.collate == DMCOLLATE_TRUE { "psk:Collated" } else { "psk:Uncollated" };
        xml.push_str(&format!(
            "<psf:Feature name=\"psk:DocumentCollate\"><psf:Option name=\"{col}\"/></psf:Feature>"
        ));
    }

    if scope >= K_PT_JOB_SCOPE {
        xml.push_str(
            "<psf:Feature name=\"psk:JobInputBin\"><psf:Option name=\"psk:AutoSelect\"/></psf:Feature>",
        );
        xml.push_str(&format!(
            "<psf:ParameterInit name=\"psk:JobCopiesAllDocuments\"><psf:Value xsi:type=\"xsd:integer\">{}</psf:Value></psf:ParameterInit>",
            t.copies.max(1)
        ));
    }

    xml.push_str("</psf:PrintTicket>");
    Ok(xml)
}

unsafe fn serialize_capabilities_xml(printer_name: &str, orientation: i16) -> String {
    let w_dev = to_wide_z(printer_name);
    let mut xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n\
         <psf:PrintCapabilities xmlns:psf=\"{PSF_NS}\" xmlns:psk=\"{PSK_NS}\" \
         xmlns:xsi=\"{XSI_NS}\" xmlns:xsd=\"{XSD_NS}\" version=\"1\">"
    );

    // PageMediaSize from DeviceCapabilitiesW
    let n_papers = winspool_drv::DeviceCapabilitiesW(
        w_dev.as_ptr(),
        std::ptr::null(),
        DC_PAPERS,
        std::ptr::null_mut(),
        std::ptr::null(),
    );
    xml.push_str(
        "<psf:Feature name=\"psk:PageMediaSize\">\
         <psf:Property name=\"psk:SelectionType\"><psf:Value xsi:type=\"xsd:QName\">psk:PickOne</psf:Value></psf:Property>\
         <psf:Property name=\"psk:DisplayName\"><psf:Value xsi:type=\"xsd:string\">PageSize</psf:Value></psf:Property>",
    );
    if n_papers > 0 {
        let cnt = n_papers as usize;
        let mut papers = vec![0u16; cnt];
        let mut sizes = vec![0i32; cnt * 2];
        let mut names = vec![0u16; cnt * 64];
        winspool_drv::DeviceCapabilitiesW(w_dev.as_ptr(), std::ptr::null(), DC_PAPERS, papers.as_mut_ptr(), std::ptr::null());
        winspool_drv::DeviceCapabilitiesW(w_dev.as_ptr(), std::ptr::null(), DC_PAPERSIZE, sizes.as_mut_ptr() as LPWSTR, std::ptr::null());
        winspool_drv::DeviceCapabilitiesW(w_dev.as_ptr(), std::ptr::null(), DC_PAPERNAMES, names.as_mut_ptr(), std::ptr::null());
        for i in 0..cnt {
            if let Some(media) = paper_to_media(papers[i] as i16) {
                let disp = xml_escape(&read_wide_fixed(&names[i * 64..(i + 1) * 64]));
                let w_um = sizes[i * 2] * 100;
                let h_um = sizes[i * 2 + 1] * 100;
                xml.push_str(&format!(
                    "<psf:Option name=\"{media}\">\
                     <psf:Property name=\"psk:DisplayName\"><psf:Value xsi:type=\"xsd:string\">{disp}</psf:Value></psf:Property>\
                     <psf:ScoredProperty name=\"psk:MediaSizeWidth\"><psf:Value xsi:type=\"xsd:integer\">{w_um}</psf:Value></psf:ScoredProperty>\
                     <psf:ScoredProperty name=\"psk:MediaSizeHeight\"><psf:Value xsi:type=\"xsd:integer\">{h_um}</psf:Value></psf:ScoredProperty>\
                     </psf:Option>"
                ));
            }
        }
    }
    xml.push_str("</psf:Feature>");

    // PageImageableSize (Letter 215900 x 279400 um)
    let (iw, ih) = if orientation == DMORIENT_LANDSCAPE {
        (279_400, 215_900)
    } else {
        (215_900, 279_400)
    };
    xml.push_str(&format!(
        "<psf:Property name=\"psk:PageImageableSize\">\
         <psf:Property name=\"psk:ImageableSizeWidth\"><psf:Value xsi:type=\"xsd:integer\">{iw}</psf:Value></psf:Property>\
         <psf:Property name=\"psk:ImageableSizeHeight\"><psf:Value xsi:type=\"xsd:integer\">{ih}</psf:Value></psf:Property>\
         <psf:Property name=\"psk:ImageableArea\">\
         <psf:Property name=\"psk:OriginWidth\"><psf:Value xsi:type=\"xsd:integer\">0</psf:Value></psf:Property>\
         <psf:Property name=\"psk:OriginHeight\"><psf:Value xsi:type=\"xsd:integer\">0</psf:Value></psf:Property>\
         <psf:Property name=\"psk:ExtentWidth\"><psf:Value xsi:type=\"xsd:integer\">{iw}</psf:Value></psf:Property>\
         <psf:Property name=\"psk:ExtentHeight\"><psf:Value xsi:type=\"xsd:integer\">{ih}</psf:Value></psf:Property>\
         </psf:Property></psf:Property>"
    ));

    xml.push_str(
        "<psf:Feature name=\"psk:PageOutputColor\">\
         <psf:Option name=\"psk:Color\"/><psf:Option name=\"psk:Monochrome\"/>\
         </psf:Feature>\
         <psf:Feature name=\"psk:PageScaling\">\
         <psf:Option name=\"psk:None\"/><psf:Option name=\"psk:CustomSquare\"/>\
         </psf:Feature>\
         <psf:Feature name=\"psk:PageResolution\">\
         <psf:Option><psf:ScoredProperty name=\"psk:ResolutionX\"><psf:Value xsi:type=\"xsd:integer\">600</psf:Value></psf:ScoredProperty>\
         <psf:ScoredProperty name=\"psk:ResolutionY\"><psf:Value xsi:type=\"xsd:integer\">600</psf:Value></psf:ScoredProperty></psf:Option>\
         </psf:Feature>\
         <psf:Feature name=\"psk:PageOrientation\">\
         <psf:Option name=\"psk:Portrait\"/><psf:Option name=\"psk:Landscape\"/>\
         </psf:Feature>\
         <psf:Feature name=\"psk:DocumentCollate\">\
         <psf:Option name=\"psk:Collated\"/><psf:Option name=\"psk:Uncollated\"/>\
         </psf:Feature>\
         <psf:Feature name=\"psk:JobInputBin\">\
         <psf:Option name=\"psk:AutoSelect\"/>\
         </psf:Feature>\
         <psf:ParameterDef name=\"psk:JobCopiesAllDocuments\"/>\
         </psf:PrintCapabilities>",
    );
    xml
}

// ---------------------------------------------------------------------------
// IStream read / write helpers (lock-free COM dispatch)
// ---------------------------------------------------------------------------

unsafe fn istream_read_all(stream: *mut c_void) -> Result<Vec<u8>, HRESULT> {
    let mut out = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let mut cb_read = 0u32;
        let hr = com_call_slot(
            stream,
            3, // ISequentialStream::Read
            chunk.as_mut_ptr() as u64,
            chunk.len() as u64,
            &mut cb_read as *mut u32 as u64,
        );
        if hr < 0 {
            return Err(hr);
        }
        if cb_read == 0 {
            break;
        }
        out.extend_from_slice(&chunk[..(cb_read as usize).min(chunk.len())]);
        if (cb_read as usize) < chunk.len() && hr == S_FALSE {
            break;
        }
        if out.len() > 16 * 1024 * 1024 {
            return Err(E_OUTOFMEMORY);
        }
    }
    Ok(out)
}

unsafe fn istream_write_all(stream: *mut c_void, data: &[u8]) -> HRESULT {
    let mut written = 0u32;
    com_call_slot(
        stream,
        4, // ISequentialStream::Write
        data.as_ptr() as u64,
        data.len() as u64,
        &mut written as *mut u32 as u64,
    )
}

unsafe fn istream_seek_start(stream: *mut c_void) {
    let _ = com_call_slot(stream, 5, 0, 0, 0);
}

// ---------------------------------------------------------------------------
// Exported prntvpt.dll API
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn PTReleaseMemory(mem: LPVOID) -> HRESULT {
    if !mem.is_null() {
        crate::heap::free(mem);
    }
    S_OK
}

pub unsafe extern "win64" fn PTQuerySchemaVersionSupport(
    printer: LPCWSTR,
    version: *mut u32,
) -> HRESULT {
    if printer.is_null() || version.is_null() {
        return E_INVALIDARG;
    }
    let Some(name) = read_wide_z_opt(printer, 1024).filter(|s| !s.is_empty()) else {
        return E_INVALIDARG;
    };
    let mut w = to_wide_z(&name);
    let mut hprn: HANDLE = std::ptr::null_mut();
    if winspool_drv::OpenPrinterW(w.as_mut_ptr(), &mut hprn, std::ptr::null_mut()) == FALSE {
        return hresult_from_win32(crate::teb::last_error());
    }
    winspool_drv::ClosePrinter(hprn);
    std::ptr::write_unaligned(version, 1);
    S_OK
}

pub unsafe extern "win64" fn PTOpenProviderEx(
    printer: LPCWSTR,
    max_version: u32,
    _pref_version: u32,
    provider: *mut HANDLE,
    used_version: *mut u32,
) -> HRESULT {
    if max_version == 0 || provider.is_null() || used_version.is_null() {
        return E_INVALIDARG;
    }
    let Some(name) = read_wide_z_opt(printer, 1024).filter(|s| !s.is_empty()) else {
        return E_INVALIDARG;
    };
    let mut w = to_wide_z(&name);
    let mut hprn: HANDLE = std::ptr::null_mut();
    if winspool_drv::OpenPrinterW(w.as_mut_ptr(), &mut hprn, std::ptr::null_mut()) == FALSE {
        return hresult_from_win32(crate::teb::last_error());
    }
    let tid = std::thread::current().id();
    let id = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let id = st.next_id;
        st.next_id = st.next_id.wrapping_add(1).max(0x5054_0001);
        st.providers.insert(id, ProviderEntry { owner_tid: tid, printer_name: name, hprn });
        id
    };
    std::ptr::write_unaligned(provider, id as HANDLE);
    std::ptr::write_unaligned(used_version, 1);
    S_OK
}

pub unsafe extern "win64" fn PTOpenProvider(
    printer: LPCWSTR,
    version: u32,
    provider: *mut HANDLE,
) -> HRESULT {
    if version == 0 {
        return E_INVALIDARG;
    }
    if version != 1 {
        return E_VERSION_NOT_SUPPORTED;
    }
    let mut used_version = 0u32;
    PTOpenProviderEx(printer, 1, 1, provider, &mut used_version)
}

pub unsafe extern "win64" fn PTCloseProvider(provider: HANDLE) -> HRESULT {
    let tid = std::thread::current().id();
    let hprn = {
        let mut st = state().lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = st.providers.get(&(provider as usize)) else {
            return E_HANDLE;
        };
        if entry.owner_tid != tid {
            return E_HANDLE;
        }
        st.providers.remove(&(provider as usize)).map(|e| e.hprn)
    };
    if let Some(h) = hprn {
        winspool_drv::ClosePrinter(h);
    }
    S_OK
}

pub unsafe extern "win64" fn BindPTProviderThunk(
    printer: LPCWSTR,
    max_version: u32,
    pref_version: u32,
    provider: *mut HANDLE,
    used_version: *mut u32,
) -> HRESULT {
    PTOpenProviderEx(printer, max_version, pref_version, provider, used_version)
}

pub unsafe extern "win64" fn UnbindPTProviderThunk(provider: HANDLE) -> HRESULT {
    PTCloseProvider(provider)
}

pub unsafe extern "win64" fn PTConvertDevModeToPrintTicket(
    provider: HANDLE,
    size: u32,
    dm_ptr: *mut DEVMODEW,
    scope: u32,
    stream: *mut c_void,
) -> HRESULT {
    let Some((_, hprn)) = lookup_provider_for_current_thread(provider) else {
        return E_INVALIDARG;
    };
    if dm_ptr.is_null() || stream.is_null() {
        return E_INVALIDARG;
    }
    if winspool_drv::IsValidDevmodeW(dm_ptr, size as usize) == FALSE {
        return E_INVALIDARG;
    }
    let mut ticket = match initialize_ticket_from_printer(hprn) {
        Ok(t) => t,
        Err(hr) => return hr,
    };
    if let Some(dm) = read_devmode_w_unaligned(dm_ptr) {
        devmode_to_ticket(&dm, &mut ticket);
    }
    let xml = match serialize_ticket_xml(&ticket, scope) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    istream_write_all(stream, xml.as_bytes())
}

pub unsafe extern "win64" fn PTConvertPrintTicketToDevMode(
    provider: HANDLE,
    stream: *mut c_void,
    _default_type: u32,
    scope: u32,
    size: *mut u32,
    dm_out: *mut *mut DEVMODEW,
    error: *mut LPWSTR,
) -> HRESULT {
    if !error.is_null() {
        std::ptr::write_unaligned(error, std::ptr::null_mut());
    }
    let Some((printer_name, hprn)) = lookup_provider_for_current_thread(provider) else {
        return E_INVALIDARG;
    };
    if stream.is_null() || size.is_null() || dm_out.is_null() {
        return E_INVALIDARG;
    }
    let mut ticket = match initialize_ticket_from_printer(hprn) {
        Ok(t) => t,
        Err(hr) => return hr,
    };
    let raw = match istream_read_all(stream) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    if let Err(hr) = parse_ticket_xml(&raw, scope, &mut ticket) {
        return hr;
    }
    let dm = ticket_to_devmode(&ticket, &printer_name);
    let dm_sz = std::mem::size_of::<DEVMODEW>();
    let mem = crate::heap::alloc(dm_sz, true) as *mut DEVMODEW;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    write_devmode_w_unaligned(mem, &dm);
    std::ptr::write_unaligned(dm_out, mem);
    std::ptr::write_unaligned(size, dm_sz as u32);
    S_OK
}

pub unsafe extern "win64" fn PTMergeAndValidatePrintTicket(
    provider: HANDLE,
    base: *mut c_void,
    delta: *mut c_void,
    scope: u32,
    result: *mut c_void,
    error: *mut LPWSTR,
) -> HRESULT {
    if !error.is_null() {
        std::ptr::write_unaligned(error, std::ptr::null_mut());
    }
    let Some((_, hprn)) = lookup_provider_for_current_thread(provider) else {
        return E_INVALIDARG;
    };
    if base.is_null() || result.is_null() {
        return E_INVALIDARG;
    }
    let mut ticket = match initialize_ticket_from_printer(hprn) {
        Ok(t) => t,
        Err(hr) => return hr,
    };
    let base_raw = match istream_read_all(base) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    if let Err(hr) = parse_ticket_xml(&base_raw, scope, &mut ticket) {
        return hr;
    }
    if !delta.is_null() {
        let delta_raw = match istream_read_all(delta) {
            Ok(b) => b,
            Err(hr) => return hr,
        };
        if let Err(hr) = parse_ticket_xml(&delta_raw, scope, &mut ticket) {
            return hr;
        }
    }
    let xml = match serialize_ticket_xml(&ticket, scope) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let hr = istream_write_all(result, xml.as_bytes());
    if hr < 0 { hr } else { S_PT_NO_CONFLICT }
}

pub unsafe extern "win64" fn PTGetPrintCapabilities(
    provider: HANDLE,
    ticket_stream: *mut c_void,
    caps_stream: *mut c_void,
    error: *mut LPWSTR,
) -> HRESULT {
    if !error.is_null() {
        std::ptr::write_unaligned(error, std::ptr::null_mut());
    }
    let Some((printer_name, hprn)) = lookup_provider_for_current_thread(provider) else {
        return E_INVALIDARG;
    };
    if ticket_stream.is_null() || caps_stream.is_null() {
        return E_INVALIDARG;
    }
    let mut ticket = match initialize_ticket_from_printer(hprn) {
        Ok(t) => t,
        Err(hr) => return hr,
    };
    let raw = match istream_read_all(ticket_stream) {
        Ok(b) => b,
        Err(hr) => return hr,
    };
    if !raw.is_empty() {
        if let Err(hr) = parse_ticket_xml(&raw, K_PT_JOB_SCOPE, &mut ticket) {
            return hr;
        }
    }
    let xml = serialize_capabilities_xml(&printer_name, ticket.orientation);
    istream_write_all(caps_stream, xml.as_bytes())
}

// ---------------------------------------------------------------------------
// Thunk / Thunk2 & COM DLL exports
// ---------------------------------------------------------------------------

unsafe fn stream_to_cotaskmem(stream: *mut c_void, out_buf: *mut *mut u8, out_len: *mut i32) -> HRESULT {
    let mut hmem: LPVOID = std::ptr::null_mut();
    let hr = GetHGlobalFromStream(stream, &mut hmem);
    if hr != S_OK {
        return hr;
    }
    let sz = crate::kernel32::memory::GlobalSize(hmem);
    let mem = CoTaskMemAlloc(sz.max(1)) as *mut u8;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    let src = crate::kernel32::memory::GlobalLock(hmem) as *const u8;
    if !src.is_null() && sz > 0 {
        std::ptr::copy_nonoverlapping(src, mem, sz);
    }
    crate::kernel32::memory::GlobalUnlock(hmem);
    std::ptr::write_unaligned(out_buf, mem);
    std::ptr::write_unaligned(out_len, sz as i32);
    S_OK
}

pub unsafe extern "win64" fn ConvertDevModeToPrintTicketThunk2(
    provider: HANDLE,
    dm: *mut u8,
    size: u32,
    scope: u32,
    ticket: *mut *mut u8,
    length: *mut i32,
) -> HRESULT {
    if dm.is_null() || ticket.is_null() || length.is_null() {
        return E_INVALIDARG;
    }
    let mut stream: *mut c_void = std::ptr::null_mut();
    let hr = CreateStreamOnHGlobal(std::ptr::null_mut(), TRUE, &mut stream);
    if hr != S_OK {
        return hr;
    }
    let mut res = PTConvertDevModeToPrintTicket(provider, size, dm as *mut DEVMODEW, scope, stream);
    if res == S_OK {
        res = stream_to_cotaskmem(stream, ticket, length);
    }
    com_call_release(stream);
    res
}

pub unsafe extern "win64" fn ConvertDevModeToPrintTicketThunk(
    provider: HANDLE,
    dm: *mut u8,
    size: u32,
    scope: u32,
    ticket: *mut *mut u8,
    length: *mut i32,
) -> HRESULT {
    ConvertDevModeToPrintTicketThunk2(provider, dm, size, scope, ticket, length)
}

pub unsafe extern "win64" fn ConvertPrintTicketToDevModeThunk2(
    provider: HANDLE,
    ticket: *mut u8,
    ticket_size: u32,
    default_type: u32,
    scope: u32,
    dm: *mut *mut u8,
    size: *mut u32,
    error: *mut LPWSTR,
) -> HRESULT {
    if ticket.is_null() || dm.is_null() || size.is_null() {
        return E_INVALIDARG;
    }
    let mut stream: *mut c_void = std::ptr::null_mut();
    let hr = CreateStreamOnHGlobal(std::ptr::null_mut(), TRUE, &mut stream);
    if hr != S_OK {
        return hr;
    }
    let slice = std::slice::from_raw_parts(ticket, ticket_size as usize);
    let mut res = istream_write_all(stream, slice);
    if res == S_OK {
        istream_seek_start(stream);
        res = PTConvertPrintTicketToDevMode(
            provider,
            stream,
            default_type,
            scope,
            size,
            dm as *mut *mut DEVMODEW,
            error,
        );
    }
    com_call_release(stream);
    res
}

pub unsafe extern "win64" fn ConvertPrintTicketToDevModeThunk(
    provider: HANDLE,
    ticket: *mut u8,
    ticket_size: u32,
    default_type: u32,
    scope: u32,
    dm: *mut *mut u8,
    size: *mut u32,
    error: *mut LPWSTR,
) -> HRESULT {
    ConvertPrintTicketToDevModeThunk2(provider, ticket, ticket_size, default_type, scope, dm, size, error)
}

pub unsafe extern "win64" fn GetPrintCapabilitiesThunk2(
    provider: HANDLE,
    ticket: *mut u8,
    ticket_size: i32,
    print_caps: *mut *mut u8,
    print_caps_length: *mut i32,
    error: *mut LPWSTR,
) -> HRESULT {
    if ticket.is_null() || ticket_size < 0 || print_caps.is_null() || print_caps_length.is_null() {
        return E_INVALIDARG;
    }
    let mut in_stream: *mut c_void = std::ptr::null_mut();
    let hr = CreateStreamOnHGlobal(std::ptr::null_mut(), TRUE, &mut in_stream);
    if hr != S_OK {
        return hr;
    }
    let slice = std::slice::from_raw_parts(ticket, ticket_size as usize);
    let mut res = istream_write_all(in_stream, slice);
    let mut caps_stream: *mut c_void = std::ptr::null_mut();
    if res == S_OK {
        istream_seek_start(in_stream);
        res = CreateStreamOnHGlobal(std::ptr::null_mut(), TRUE, &mut caps_stream);
    }
    if res == S_OK {
        res = PTGetPrintCapabilities(provider, in_stream, caps_stream, error);
    }
    if res == S_OK {
        res = stream_to_cotaskmem(caps_stream, print_caps, print_caps_length);
    }
    if !caps_stream.is_null() {
        com_call_release(caps_stream);
    }
    com_call_release(in_stream);
    res
}

pub unsafe extern "win64" fn GetPrintCapabilitiesThunk(
    provider: HANDLE,
    ticket: *mut u8,
    ticket_size: i32,
    print_caps: *mut *mut u8,
    print_caps_length: *mut i32,
    error: *mut LPWSTR,
) -> HRESULT {
    GetPrintCapabilitiesThunk2(provider, ticket, ticket_size, print_caps, print_caps_length, error)
}

pub unsafe extern "win64" fn MergeAndValidatePrintTicketThunk2(
    provider: HANDLE,
    base: *mut u8,
    base_size: i32,
    delta: *mut u8,
    delta_size: i32,
    scope: u32,
    out_ticket: *mut *mut u8,
    out_size: *mut i32,
    error: *mut LPWSTR,
) -> HRESULT {
    if base.is_null() || base_size < 0 || out_ticket.is_null() || out_size.is_null() {
        return E_INVALIDARG;
    }
    let mut s_base: *mut c_void = std::ptr::null_mut();
    let mut s_delta: *mut c_void = std::ptr::null_mut();
    let mut s_res: *mut c_void = std::ptr::null_mut();
    let hr = CreateStreamOnHGlobal(std::ptr::null_mut(), TRUE, &mut s_base);
    if hr != S_OK {
        return hr;
    }
    let mut res = istream_write_all(s_base, std::slice::from_raw_parts(base, base_size as usize));
    if res == S_OK {
        istream_seek_start(s_base);
        if !delta.is_null() && delta_size > 0 {
            res = CreateStreamOnHGlobal(std::ptr::null_mut(), TRUE, &mut s_delta);
            if res == S_OK {
                res = istream_write_all(s_delta, std::slice::from_raw_parts(delta, delta_size as usize));
                istream_seek_start(s_delta);
            }
        }
    }
    if res == S_OK {
        res = CreateStreamOnHGlobal(std::ptr::null_mut(), TRUE, &mut s_res);
    }
    if res == S_OK {
        res = PTMergeAndValidatePrintTicket(provider, s_base, s_delta, scope, s_res, error);
    }
    if res >= 0 {
        let copy_hr = stream_to_cotaskmem(s_res, out_ticket, out_size);
        if copy_hr < 0 {
            res = copy_hr;
        }
    }
    if !s_res.is_null() {
        com_call_release(s_res);
    }
    if !s_delta.is_null() {
        com_call_release(s_delta);
    }
    com_call_release(s_base);
    res
}

pub unsafe extern "win64" fn MergeAndValidatePrintTicketThunk(
    provider: HANDLE,
    base: *mut u8,
    base_size: i32,
    delta: *mut u8,
    delta_size: i32,
    scope: u32,
    out_ticket: *mut *mut u8,
    out_size: *mut i32,
    error: *mut LPWSTR,
) -> HRESULT {
    MergeAndValidatePrintTicketThunk2(
        provider,
        base,
        base_size,
        delta,
        delta_size,
        scope,
        out_ticket,
        out_size,
        error,
    )
}

pub unsafe extern "win64" fn GetDeviceDefaultPrintTicketThunk(
    provider: HANDLE,
    out_ticket: *mut *mut u8,
    out_size: *mut i32,
) -> HRESULT {
    let Some((_, hprn)) = lookup_provider_for_current_thread(provider) else {
        return E_INVALIDARG;
    };
    if out_ticket.is_null() || out_size.is_null() {
        return E_INVALIDARG;
    }
    let ticket = match initialize_ticket_from_printer(hprn) {
        Ok(t) => t,
        Err(hr) => return hr,
    };
    let xml = match serialize_ticket_xml(&ticket, K_PT_JOB_SCOPE) {
        Ok(s) => s,
        Err(hr) => return hr,
    };
    let mem = CoTaskMemAlloc(xml.len().max(1)) as *mut u8;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::copy_nonoverlapping(xml.as_ptr(), mem, xml.len());
    std::ptr::write_unaligned(out_ticket, mem);
    std::ptr::write_unaligned(out_size, xml.len() as i32);
    S_OK
}

pub unsafe extern "win64" fn GetDeviceNamespacesThunk(
    _provider: HANDLE,
    out_ns: *mut LPWSTR,
) -> HRESULT {
    if !out_ns.is_null() {
        std::ptr::write_unaligned(out_ns, std::ptr::null_mut());
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn GetSchemaVersionThunk(
    printer: LPCWSTR,
    version: *mut u32,
) -> HRESULT {
    PTQuerySchemaVersionSupport(printer, version)
}

pub unsafe extern "win64" fn DllMain(_hinst: HINSTANCE, _reason: u32, _reserved: LPVOID) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const c_void,
    _riid: *const c_void,
    ppv: *mut LPVOID,
) -> HRESULT {
    if !ppv.is_null() {
        std::ptr::write_unaligned(ppv, std::ptr::null_mut());
    }
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::ole32::CoTaskMemFree;

    #[test]
    fn provider_lifecycle_and_thread_affinity() {
        unsafe {
            let pname = to_wide_z(DEFAULT_PRINTER_NAME);
            let mut ver = 0u32;
            assert_eq!(PTQuerySchemaVersionSupport(pname.as_ptr(), &mut ver), S_OK);
            assert_eq!(ver, 1);

            let mut prov: HANDLE = std::ptr::null_mut();
            assert_eq!(PTOpenProvider(pname.as_ptr(), 0, &mut prov), E_INVALIDARG);
            assert_eq!(PTOpenProvider(pname.as_ptr(), 2, &mut prov), E_VERSION_NOT_SUPPORTED);
            assert_eq!(PTOpenProvider(pname.as_ptr(), 1, &mut prov), S_OK);
            assert!(!prov.is_null());

            // Closing from another thread must fail with E_HANDLE
            let prov_usize = prov as usize;
            let other_hr = std::thread::spawn(move || PTCloseProvider(prov_usize as HANDLE))
                .join()
                .unwrap();
            assert_eq!(other_hr, E_HANDLE);

            // Closing from owning thread succeeds
            assert_eq!(PTCloseProvider(prov), S_OK);
            assert_eq!(PTCloseProvider(prov), E_HANDLE);
        }
    }

    #[test]
    fn devmode_to_print_ticket_roundtrip_and_capabilities() {
        unsafe {
            let pname = to_wide_z(DEFAULT_PRINTER_NAME);
            let mut prov: HANDLE = std::ptr::null_mut();
            assert_eq!(PTOpenProvider(pname.as_ptr(), 1, &mut prov), S_OK);

            // Convert custom DEVMODEW to PrintTicket IStream
            let mut dm_in = default_devmode_w(DEFAULT_PRINTER_NAME);
            dm_in.dmOrientation = DMORIENT_LANDSCAPE;
            dm_in.dmPaperSize = DMPAPER_A4;
            dm_in.dmPaperWidth = 2100;
            dm_in.dmPaperLength = 2970;
            dm_in.dmCopies = 4;
            dm_in.dmScale = 75;
            dm_in.dmColor = DMCOLOR_MONOCHROME;
            dm_in.dmCollate = DMCOLLATE_TRUE;

            let mut ticket_stream: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateStreamOnHGlobal(std::ptr::null_mut(), TRUE, &mut ticket_stream), S_OK);
            assert_eq!(
                PTConvertDevModeToPrintTicket(
                    prov,
                    std::mem::size_of::<DEVMODEW>() as u32,
                    &mut dm_in,
                    K_PT_JOB_SCOPE,
                    ticket_stream,
                ),
                S_OK
            );

            // Rewind and convert PrintTicket back to DEVMODEW
            istream_seek_start(ticket_stream);
            let mut dm_sz = 0u32;
            let mut dm_out: *mut DEVMODEW = std::ptr::null_mut();
            let mut err_bstr: LPWSTR = std::ptr::null_mut();
            assert_eq!(
                PTConvertPrintTicketToDevMode(
                    prov,
                    ticket_stream,
                    0,
                    K_PT_JOB_SCOPE,
                    &mut dm_sz,
                    &mut dm_out,
                    &mut err_bstr,
                ),
                S_OK
            );
            assert_eq!(dm_sz as usize, std::mem::size_of::<DEVMODEW>());
            assert!(!dm_out.is_null());
            let parsed = std::ptr::read_unaligned(dm_out);
            assert_eq!(parsed.dmOrientation, DMORIENT_LANDSCAPE);
            assert_eq!(parsed.dmPaperSize, DMPAPER_A4);
            assert_eq!(parsed.dmCopies, 4);
            assert_eq!(parsed.dmScale, 75);
            assert_eq!(parsed.dmColor, DMCOLOR_MONOCHROME);
            assert_eq!(parsed.dmCollate, DMCOLLATE_TRUE);
            assert_eq!(PTReleaseMemory(dm_out as LPVOID), S_OK);

            // PrintCapabilities XML generation
            istream_seek_start(ticket_stream);
            let mut caps_stream: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateStreamOnHGlobal(std::ptr::null_mut(), TRUE, &mut caps_stream), S_OK);
            assert_eq!(
                PTGetPrintCapabilities(prov, ticket_stream, caps_stream, std::ptr::null_mut()),
                S_OK
            );
            istream_seek_start(caps_stream);
            let caps_bytes = istream_read_all(caps_stream).unwrap();
            let caps_xml = String::from_utf8(caps_bytes).unwrap();
            assert!(caps_xml.contains("<psf:PrintCapabilities"));
            assert!(caps_xml.contains("psk:PageMediaSize"));
            assert!(caps_xml.contains("psk:ISOA4"));

            // Thunk2 roundtrip
            let mut xml_ptr: *mut u8 = std::ptr::null_mut();
            let mut xml_len = 0i32;
            assert_eq!(
                ConvertDevModeToPrintTicketThunk2(
                    prov,
                    &mut dm_in as *mut DEVMODEW as *mut u8,
                    std::mem::size_of::<DEVMODEW>() as u32,
                    K_PT_JOB_SCOPE,
                    &mut xml_ptr,
                    &mut xml_len,
                ),
                S_OK
            );
            assert!(!xml_ptr.is_null() && xml_len > 0);
            CoTaskMemFree(xml_ptr as LPVOID);

            com_call_release(caps_stream);
            com_call_release(ticket_stream);
            assert_eq!(PTCloseProvider(prov), S_OK);
        }
    }
}
