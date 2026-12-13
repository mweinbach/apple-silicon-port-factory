// SPDX-License-Identifier: LGPL-2.1-or-later
//! Windows Installer MSIPatchApplicability.xsd version 1.0.0.0. Parse both
//! the historical HTTP namespace and its HTTPS spelling in the published XSD.
//! The shared reader is purely local. Declarations, external resources, and
//! element names outside the applicability schema are not accepted.

use super::*;
use crate::misc::webservices::xml::{decode_xml_bytes, parse_xml_events, XmlEvent};
use std::fmt::Write as _;

const NS: &str = "http://www.microsoft.com/msi/patch_applicability.xsd";
const SECURE_NS: &str = "https://www.microsoft.com/msi/patch_applicability.xsd";
const RELATIONS: [(&str, i32); 6] = [
    ("LessThan", validation::LESS),
    ("LessThanOrEqual", validation::LESS_EQUAL),
    ("Equal", validation::EQUAL),
    ("GreaterThanOrEqual", validation::GREATER_EQUAL),
    ("GreaterThan", validation::GREATER),
    ("None", 0),
];
const LEVELS: [(&str, i32); 4] = [
    ("Major", validation::MAJOR),
    ("MajorMinor", validation::MINOR),
    ("MajorMinorUpdate", validation::UPDATE),
    ("None", 0),
];

fn flag(options: &[(&str, i32)], s: &str) -> Option<i32> {
    options.iter().find(|(name, _)| *name == s).map(|(_, bit)| *bit)
}

fn label<'a>(options: &[(&'a str, i32)], mask: i32) -> &'a str {
    options
        .iter()
        .find(|(_, bit)| mask & bit != 0)
        .map_or("None", |&(name, _)| name)
}

#[derive(Default)]
struct Node {
    name: String,
    text: String,
    attrs: BTreeMap<String, String>,
    children: Vec<Node>,
}

impl Node {
    fn attr<'a>(&'a self, name: &str, default: &'a str) -> &'a str {
        self.attrs.get(name).map_or(default, String::as_str)
    }

    fn boolean(&self, name: &str) -> Option<bool> {
        match self.attr(name, "false") {
            "true" | "1" => Some(true),
            "false" | "0" => Some(false),
            _ => None,
        }
    }

    fn simple(&self) -> Option<&str> {
        (self.attrs.is_empty() && self.children.is_empty()).then_some(self.text.trim())
    }

    fn allowed(&self, names: &[&str]) -> bool {
        self.attrs.keys().all(|key| names.contains(&key.as_str()))
    }

    // The XSD defines an ordered sequence. Missing optional elements are
    // allowed, while a second occurrence of a single-valued field is not.
    fn fields(&self, order: &[&str]) -> Option<HashMap<&str, &Node>> {
        if !self.text.trim().is_empty() {
            return None;
        }
        let mut next = 0;
        let mut fields = HashMap::new();
        for child in &self.children {
            let offset = order.get(next..)?.iter().position(|&name| name == child.name)?;
            next += offset + 1;
            if !child.children.is_empty() {
                return None;
            }
            fields.insert(child.name.as_str(), child);
        }
        Some(fields)
    }

    fn target(&self) -> Option<Target> {
        if !self.allowed(&["MinMsiVersion"]) {
            return None;
        }
        let fields = self.fields(&[
            "TargetProductCode",
            "UpdatedProductCode",
            "TargetVersion",
            "UpdatedVersion",
            "TargetLanguage",
            "UpdatedLanguages",
            "UpgradeCode",
            "UpdatedUpgradeCode",
        ])?;
        let product = fields.get("TargetProductCode")?;
        let version = fields.get("TargetVersion")?;
        let language = fields.get("TargetLanguage")?;
        let upgrade = fields.get("UpgradeCode")?;
        let mut validation = 0;
        for (node, bit) in [
            (product, validation::PRODUCT),
            (language, validation::LANGUAGE),
            (upgrade, validation::UPGRADE),
        ] {
            if !node.allowed(&["Validate"]) {
                return None;
            }
            if node.boolean("Validate")? {
                validation |= bit;
            }
        }
        if !version.allowed(&["Validate", "ComparisonType", "ComparisonFilter"]) {
            return None;
        }
        let relation = flag(&RELATIONS, version.attr("ComparisonType", "None"))?;
        let level = flag(&LEVELS, version.attr("ComparisonFilter", "None"))?;
        if version.boolean("Validate")? {
            // Preserve an explicitly omitted relation or level when reading
            // extracted XML. check_version supplies equality and full precision
            // at evaluation time. Identical physical and XML patch descriptors
            // must compare equal when the caller provides both.
            validation |= if relation == 0 && level == 0 {
                validation::EQUAL | validation::UPDATE
            } else {
                relation | level
            };
        }
        let updated_languages = match fields.get("UpdatedLanguages") {
            None => Vec::new(),
            Some(field) => field
                .simple()?
                .split_whitespace()
                .map(|s| s.parse().ok())
                .collect::<Option<Vec<u16>>>()?,
        };
        Some(Target {
            code: code(product.text.trim())?,
            version: Version::parse(version.text.trim())?,
            language: language.text.trim().parse().ok()?,
            upgrade: code(upgrade.text.trim())?,
            updated_code: match fields.get("UpdatedProductCode") {
                None => None,
                Some(node) => Some(code(node.simple()?)?),
            },
            updated_version: match fields.get("UpdatedVersion") {
                None => None,
                Some(node) => Some(Version::parse(node.simple()?)?),
            },
            updated_languages,
            updated_upgrade: match fields.get("UpdatedUpgradeCode") {
                None => None,
                Some(node) => Some(code(node.simple()?)?),
            },
            validation,
            engine: self.attr("MinMsiVersion", "0").parse().ok()?,
        })
    }

    fn family(&self) -> Option<Family> {
        if !self.attrs.is_empty() {
            return None;
        }
        let fields = self.fields(&["PatchFamily", "ProductCode", "Sequence", "Attributes"])?;
        let product = match fields.get("ProductCode") {
            None => None,
            Some(node) => Some(node.simple()?),
        };
        let attributes = match fields.get("Attributes") {
            None => 0,
            Some(node) => node.simple()?.parse().ok()?,
        };
        Family::new(
            fields.get("PatchFamily")?.simple()?,
            product,
            fields.get("Sequence")?.simple()?,
            attributes,
        )
    }

    fn patch(self) -> Option<Patch> {
        if self.name != "MsiPatch"
            || !self.text.trim().is_empty()
            || !self.allowed(&["SchemaVersion", "PatchGUID", "MinMsiVersion", "TargetsRTM"])
            || self.attr("SchemaVersion", "1.0.0.0") != "1.0.0.0"
        {
            return None;
        }
        let mut patch = Patch {
            id: code(self.attrs.get("PatchGUID")?)?,
            engine: self.attr("MinMsiVersion", "0").parse().ok()?,
            targets_rtm: self.boolean("TargetsRTM")?,
            products: Vec::new(),
            targets: Vec::new(),
            obsolete: Vec::new(),
            families: Vec::new(),
        };
        let mut section = 0;
        for child in self.children {
            match child.name.as_str() {
                "TargetProduct" if section == 0 => patch.targets.push(child.target()?),
                "TargetProductCode" if section <= 1 => {
                    section = 1;
                    patch.products.push(code(child.simple()?)?);
                }
                "ObsoletedPatch" if section <= 2 => {
                    section = 2;
                    patch.obsolete.push(code(child.simple()?)?);
                }
                "SequenceData" => {
                    section = 3;
                    patch.families.push(child.family()?);
                }
                _ => return None,
            }
        }
        patch.checked()
    }
}

fn tree(input: &str) -> Option<Node> {
    // All supported values are GUIDs, integers, version labels and identifiers.
    // No entity expansion, DTD or unbounded namespace-stack growth is needed.
    if input.len() > MAX_XML
        || input.contains('&')
        || input.matches('<').take(65537).count() > 65536
        || input.matches("xmlns").take(17).count() > 16
    {
        return None;
    }
    // A namespace is cloned at every element by the shared XML reader.
    // Bound declaration sizes and depth before building the event vector.
    let mut depth = 0usize;
    for part in input.split('<').skip(1) {
        let (tag, _) = part.split_once('>')?;
        if tag.starts_with("!--") || tag.starts_with("![CDATA[") || tag.starts_with("?xml ") {
            continue;
        }
        if tag.starts_with(['!', '?']) || tag.len() > 1024 || tag.contains(['&', '\0']) {
            return None;
        }
        if tag.starts_with('/') {
            depth = depth.checked_sub(1)?;
        } else if !tag.trim_end().ends_with('/') {
            depth += 1;
            if depth > 3 {
                return None;
            }
        }
    }
    if depth != 0 {
        return None;
    }
    let mut stack = vec![Node::default()];
    let mut namespace = None;
    for event in parse_xml_events(input).ok()? {
        match event {
            XmlEvent::Bof
            | XmlEvent::Eof
            | XmlEvent::Comment(_)
            | XmlEvent::CDataStart
            | XmlEvent::CDataEnd => {}
            XmlEvent::Text(s) => stack.last_mut()?.text.push_str(&s),
            XmlEvent::StartElement {
                prefix,
                local_name,
                ns,
                attrs,
                ..
            } => {
                if stack.len() > 3
                    || (!prefix.is_empty() && ns.is_empty())
                    || !matches!(ns.as_str(), "" | NS | SECURE_NS)
                {
                    return None;
                }
                if namespace.get_or_insert_with(|| ns.clone()) != &ns {
                    return None;
                }
                let mut node = Node {
                    name: local_name,
                    ..Default::default()
                };
                for attr in attrs.into_iter().filter(|a| !a.is_xmlns) {
                    if !attr.prefix.is_empty() || node.attrs.insert(attr.local_name, attr.value).is_some() {
                        return None;
                    }
                }
                stack.push(node);
            }
            XmlEvent::EndElement => {
                let child = stack.pop()?;
                stack.last_mut()?.children.push(child);
            }
        }
    }
    let mut outside = stack.pop()?;
    if !stack.is_empty() || !outside.text.trim().is_empty() || outside.children.len() != 1 {
        return None;
    }
    outside.children.pop()
}

pub(super) fn parse(input: &str) -> MsiResult<Patch> {
    tree(input.trim_start_matches('\u{feff}'))
        .and_then(Node::patch)
        .ok_or(ERROR_INVALID_PATCH_XML)
}

pub(super) fn from_file(path: &str, budget: &mut usize) -> MsiResult<Patch> {
    let bytes = source(path, budget, MAX_XML).map_err(|e| {
        if e == ERROR_OUTOFMEMORY && *budget >= MAX_XML {
            ERROR_INVALID_PATCH_XML
        } else {
            e
        }
    })?;
    let input = decode_xml_bytes(&bytes, 0).map_err(|_| ERROR_INVALID_PATCH_XML)?;
    parse(&input)
}

// Inputs have already been restricted to GUIDs, dotted numbers, ASCII
// identifiers and fixed labels, so none can introduce XML markup.
pub(super) fn render(patch: &Patch) -> String {
    let mut out = format!(
        r#"<MsiPatch xmlns="{NS}" SchemaVersion="1.0.0.0" PatchGUID="{}" MinMsiVersion="{}" TargetsRTM="{}">"#,
        patch.id, patch.engine, patch.targets_rtm,
    );
    for target in &patch.targets {
        let v = target.validation;
        let _ = write!(
            out,
            r#"<TargetProduct MinMsiVersion="{}"><TargetProductCode Validate="{}">{}</TargetProductCode>"#,
            target.engine,
            v & validation::PRODUCT != 0,
            target.code
        );
        if let Some(code) = &target.updated_code {
            let _ = write!(out, "<UpdatedProductCode>{code}</UpdatedProductCode>");
        }
        let _ = write!(
            out,
            r#"<TargetVersion Validate="{}" ComparisonType="{}" ComparisonFilter="{}">{}</TargetVersion>"#,
            v & (validation::VERSION | validation::RELATIONS) != 0,
            label(&RELATIONS, v),
            label(&LEVELS, v),
            target.version.text
        );
        if let Some(updated) = &target.updated_version {
            let _ = write!(out, "<UpdatedVersion>{}</UpdatedVersion>", updated.text);
        }
        let _ = write!(
            out,
            r#"<TargetLanguage Validate="{}">{}</TargetLanguage>"#,
            v & validation::LANGUAGE != 0,
            target.language
        );
        if !target.updated_languages.is_empty() {
            let values = target
                .updated_languages
                .iter()
                .map(u16::to_string)
                .collect::<Vec<_>>()
                .join(" ");
            let _ = write!(out, "<UpdatedLanguages>{values}</UpdatedLanguages>");
        }
        let _ = write!(
            out,
            r#"<UpgradeCode Validate="{}">{}</UpgradeCode>"#,
            v & validation::UPGRADE != 0,
            target.upgrade
        );
        if let Some(code) = &target.updated_upgrade {
            let _ = write!(out, "<UpdatedUpgradeCode>{code}</UpdatedUpgradeCode>");
        }
        out.push_str("</TargetProduct>");
    }
    for product in &patch.products {
        let _ = write!(out, "<TargetProductCode>{product}</TargetProductCode>");
    }
    for old in &patch.obsolete {
        let _ = write!(out, "<ObsoletedPatch>{old}</ObsoletedPatch>");
    }
    for row in &patch.families {
        let _ = write!(out, "<SequenceData><PatchFamily>{}</PatchFamily>", row.name);
        if let Some(product) = &row.product {
            let _ = write!(out, "<ProductCode>{product}</ProductCode>");
        }
        let _ = write!(
            out,
            "<Sequence>{}</Sequence><Attributes>{}</Attributes></SequenceData>",
            row.sequence.text,
            u8::from(row.supersede)
        );
    }
    out.push_str("</MsiPatch>");
    out
}
