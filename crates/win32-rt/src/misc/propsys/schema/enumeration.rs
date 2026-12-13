// Microsoft Learn property description elements enumeratedList, enum,
// enumRange and image. Built-in values and types from the corresponding
// System.* property pages. ABI per Wine 12.0-rc2 include/propsys.idl,
// Copyright 2009 Maarten Lankhorst.
// SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;

// Keep the registered schema independent of guest pointers. Each COM
// getter creates a fresh PROPVARIANT with a caller-owned string, if needed.
#[derive(PartialEq)]
pub(in crate::misc::propsys) enum Scalar {
    Text(String),
    Number(i128),
    Double(f64),
}

impl Scalar {
    pub(super) fn parse(vt: u16, s: String) -> Option<Self> {
        let n = match vt {
            VT_LPWSTR => return Some(Self::Text(s)),
            VT_BOOL => match s.as_str() {
                "true" | "1" | "-1" => -1,
                "false" | "0" => 0,
                _ => return None,
            },
            VT_UI1 => i128::from(s.parse::<u8>().ok()?),
            VT_I2 => i128::from(s.parse::<i16>().ok()?),
            VT_UI2 => i128::from(s.parse::<u16>().ok()?),
            VT_I4 => i128::from(s.parse::<i32>().ok()?),
            VT_UI4 => i128::from(s.parse::<u32>().ok()?),
            VT_I8 => i128::from(s.parse::<i64>().ok()?),
            VT_UI8 => i128::from(s.parse::<u64>().ok()?),
            VT_R8 => {
                let n = s.parse::<f64>().ok()?;
                return n.is_finite().then_some(Self::Double(n));
            }
            _ => return None,
        };
        Some(Self::Number(n))
    }

    pub(super) fn less(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Number(x), Self::Number(y)) => x < y,
            (Self::Double(x), Self::Double(y)) => x < y,
            _ => false,
        }
    }

    unsafe fn read(vt: u16, value: *const u8) -> Result<Self, HRESULT> {
        if value.is_null() {
            return Err(E_INVALIDARG);
        }
        if matches!(pv_vt(value), VT_EMPTY | VT_NULL) {
            return Err(TYPE_E_ELEMENTNOTFOUND);
        }
        let mut owned = OwnedPropVariant { raw: [0; 24] };
        let v = if pv_vt(value) == vt {
            value
        } else {
            let hr = PropVariantChangeType(owned.raw.as_mut_ptr(), value, 0, vt);
            if hr < 0 {
                return Err(hr);
            }
            owned.raw.as_ptr()
        };
        match vt {
            VT_LPWSTR => {
                let p = v.add(8).cast::<LPCWSTR>().read_unaligned();
                let units = strings::wide_vec_unaligned(p);
                Ok(Self::Text(
                    String::from_utf16(&units).map_err(|_| E_INVALIDARG)?,
                ))
            }
            VT_BOOL => Ok(Self::Number(
                if v.add(8).cast::<i16>().read_unaligned() == 0 {
                    0
                } else {
                    -1
                },
            )),
            VT_R8 => {
                let n = v.add(8).cast::<f64>().read_unaligned();
                if !n.is_finite() {
                    return Err(E_INVALIDARG);
                }
                Ok(Self::Double(n))
            }
            _ => Ok(Self::Number(propvar_convert_number(v, 65, true)?)),
        }
    }

    pub(in crate::misc::propsys) unsafe fn publish(&self, vt: u16, out: *mut u8) -> HRESULT {
        let dest = out.add(8);
        match self {
            Self::Text(s) => {
                let p = alloc_cotask_wide(s);
                if p.is_null() {
                    return E_OUTOFMEMORY;
                }
                dest.cast::<LPWSTR>().write_unaligned(p);
            }
            Self::Double(n) => dest.cast::<f64>().write_unaligned(*n),
            Self::Number(n) => match vt {
                VT_UI1 => dest.write(*n as u8),
                VT_BOOL | VT_I2 | VT_UI2 => dest.cast::<u16>().write_unaligned(*n as u16),
                VT_I4 | VT_UI4 => dest.cast::<u32>().write_unaligned(*n as u32),
                VT_I8 | VT_UI8 => dest.cast::<u64>().write_unaligned(*n as u64),
                _ => return E_INVALIDARG,
            },
        }
        pv_set_vt(out, vt);
        S_OK
    }
}

pub(in crate::misc::propsys) enum Rule {
    Discrete(Scalar),
    EndRange(Scalar),
    Range { min: Scalar, set: Option<Scalar> },
}

pub(in crate::misc::propsys) struct Entry {
    pub rule: Rule,
    pub text: Option<String>,
    pub image: Option<String>,
}

pub(in crate::misc::propsys) struct Enumeration {
    pub vt: u16,
    pub entries: Vec<Entry>,
    pub default_text: Option<String>,
    pub use_value: bool,
}

impl Enumeration {
    // Discrete string choices compare without case. Use the runtime's
    // UTF-16 ordinal folding and leave the caller's spelling intact.
    pub(in crate::misc::propsys) fn find_text(&self, text: &[u16]) -> Option<usize> {
        self.entries.iter().position(|entry| {
            let Rule::Discrete(Scalar::Text(s)) = &entry.rule else {
                return false;
            };
            folded_name(s).eq(text.iter().copied().map(strings::wupper))
        })
    }

    pub(in crate::misc::propsys) unsafe fn find(
        &self,
        value: *const u8,
    ) -> Result<Option<usize>, HRESULT> {
        let value = Scalar::read(self.vt, value)?;
        if let Scalar::Text(text) = &value {
            return Ok(self.find_text(&text.encode_utf16().collect::<Vec<_>>()));
        }
        let mut range = None;
        for (index, entry) in self.entries.iter().enumerate() {
            match &entry.rule {
                Rule::Discrete(v) if *v == value => return Ok(Some(index)),
                Rule::EndRange(limit) if !value.less(limit) => return Ok(None),
                Rule::Range { min, .. } if !value.less(min) => range = Some(index),
                _ => {}
            }
        }
        Ok(range)
    }

    pub(in crate::misc::propsys) unsafe fn display(
        &self,
        value: *const u8,
    ) -> Result<Option<&str>, HRESULT> {
        if let Some(i) = self.find(value)? {
            if let Some(text) = &self.entries[i].text {
                return Ok(Some(text));
            }
        }
        if self.use_value {
            Ok(None)
        } else {
            self.default_text
                .as_deref()
                .map(Some)
                .ok_or(TYPE_E_ELEMENTNOTFOUND)
        }
    }
}

fn builtin(vt: u16, rules: &[(i128, Option<i128>, &str)]) -> Arc<Enumeration> {
    let entries = rules
        .iter()
        .map(|&(n, set, text)| Entry {
            rule: match set {
                Some(value) => Rule::Range {
                    min: Scalar::Number(n),
                    set: Some(Scalar::Number(value)),
                },
                None => Rule::Discrete(Scalar::Number(n)),
            },
            text: Some(text.to_owned()),
            image: None,
        })
        .collect();
    Arc::new(Enumeration {
        vt,
        entries,
        default_text: None,
        use_value: true,
    })
}

// Microsoft Learn, System.Media.Duration and System.Audio.EncodingBitrate.
// The search categories aren't the text rendered for an individual file.
// Duration boundaries are in 100 ns ticks. The final bitrate sentinel has
// no display text and must not become another selectable value.
fn media_ranges(duration: bool) -> Arc<Enumeration> {
    let mut entries = Vec::new();
    let mut add = |n, text| {
        entries.push(Entry {
            rule: Rule::Range {
                min: Scalar::Number(n),
                set: Some(Scalar::Number(n)),
            },
            text: Some(text),
            image: None,
        })
    };
    if duration {
        let minute: i128 = 600_000_000;
        add(0, "Very Short (under 1 min)".to_owned());
        for (name, low, high) in [("Short", 1i128, 5), ("Medium", 5, 30), ("Long", 30, 60)] {
            add(low * minute, format!("{name} ({low} - {high} mins)"));
        }
        add(60 * minute, "Very Long (over 60 mins)".to_owned());
    } else {
        for (name, minimum, low, high) in [
            ("Voice and AM Broadcast", 0, 0, 32),
            ("FM Broadcast", 32_769, 32, 64),
            ("High Quality", 65_537, 64, 128),
        ] {
            add(minimum, format!("{name} ({low} - {high} Kbps)"));
        }
        add(131_073, "Near CD Quality (over 128 Kbps)".to_owned());
        entries.push(Entry {
            rule: Rule::EndRange(Scalar::Number(i128::from(u32::MAX))),
            text: None,
            image: None,
        });
    }
    Arc::new(Enumeration {
        vt: if duration { VT_UI8 } else { VT_UI4 },
        entries,
        default_text: None,
        use_value: true,
    })
}

impl Description {
    pub(in crate::misc::propsys) fn enumeration(&self) -> Option<&Arc<Enumeration>> {
        static SIZE: OnceLock<Arc<Enumeration>> = OnceLock::new();
        static LENGTH: OnceLock<Arc<Enumeration>> = OnceLock::new();
        static BITRATE: OnceLock<Arc<Enumeration>> = OnceLock::new();
        static PRIORITY: OnceLock<Arc<Enumeration>> = OnceLock::new();
        static IMPORTANCE: OnceLock<Arc<Enumeration>> = OnceLock::new();
        static RATING: OnceLock<Arc<Enumeration>> = OnceLock::new();
        static STATUS: OnceLock<Arc<Enumeration>> = OnceLock::new();
        if let Some(meta) = &self.meta {
            return meta.enumeration.as_ref();
        }
        Some(match self.canonical_name.as_ref() {
            // Inclusive minima from Windows 10 1809+, independent of the
            // thresholds for rounding human-readable byte counts.
            "System.Size" => SIZE.get_or_init(|| {
                builtin(
                    VT_UI8,
                    &[
                        (0, Some(0), "Empty (0 KB)"),
                        (1, Some(1), "Tiny (0 - 16 KB)"),
                        (16_383, Some(16_383), "Small (16 KB - 1 MB)"),
                        (1_048_577, Some(1_048_577), "Medium (1 - 128 MB)"),
                        (134_217_729, Some(134_217_729), "Large (128 MB - 1 GB)"),
                        (1_073_741_825, Some(1_073_741_825), "Huge (1 - 4 GB)"),
                        (4_294_967_297, Some(4_294_967_297), "Gigantic (>4 GB)"),
                    ],
                )
            }),
            "System.Media.Duration" => LENGTH.get_or_init(|| media_ranges(true)),
            "System.Audio.EncodingBitrate" => BITRATE.get_or_init(|| media_ranges(false)),
            "System.Priority" => PRIORITY.get_or_init(|| {
                builtin(
                    VT_UI2,
                    &[(0, None, "Low"), (1, None, "Normal"), (2, None, "High")],
                )
            }),
            "System.FlagStatus" => STATUS.get_or_init(|| {
                builtin(
                    VT_I4,
                    &[
                        (0, None, "Not flagged"),
                        (1, None, "Completed"),
                        (2, None, "Follow Up"),
                    ],
                )
            }),
            "System.Importance" => IMPORTANCE.get_or_init(|| {
                builtin(
                    VT_I4,
                    &[
                        (0, Some(1), "Low"),
                        (2, Some(3), "Normal"),
                        (5, Some(5), "High"),
                    ],
                )
            }),
            "System.Rating" => RATING.get_or_init(|| {
                builtin(
                    VT_UI4,
                    &[
                        (1, Some(1), "1 Star"),
                        (13, Some(25), "2 Stars"),
                        (38, Some(50), "3 Stars"),
                        (63, Some(75), "4 Stars"),
                        (88, Some(99), "5 Stars"),
                    ],
                )
            }),
            _ => return None,
        })
    }
}
