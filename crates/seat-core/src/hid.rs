use std::collections::{HashMap, HashSet};

const MAX_FIELD_ITEMS: usize = 65_536;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub id: i32,
    pub bit: usize,
    pub size: usize,
    pub count: usize,
    pub min: i32,
    pub page: u32,
    pub array: bool,
    pub usages: Vec<u32>,
    pub first: u32,
    pub last: u32,
}

impl Field {
    pub fn usage(&self, i: usize) -> u32 {
        if !self.usages.is_empty() {
            self.usages[i.min(self.usages.len() - 1)]
        } else {
            self.first.wrapping_add(i as u32)
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct UsageRange {
    first: u32,
    last: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Layout {
    pub fields: Vec<Field>,
    pub has_ids: bool,
}

impl Layout {
    pub fn fields(&self) -> &[Field] {
        &self.fields
    }

    pub fn has_ids(&self) -> bool {
        self.has_ids
    }

    pub fn parse(descriptor: &[u8]) -> Self {
        let mut fields = Vec::new();
        let mut has_ids = false;
        let mut page: u32 = 0;
        let mut first: u32 = 0;
        let mut last: u32 = 0;
        let mut size: usize = 0;
        let mut count: usize = 0;
        let mut id: i32 = 0;
        let mut min: i32 = 0;
        let mut ranges: Vec<UsageRange> = Vec::new();
        let mut bits: HashMap<i32, usize> = HashMap::new();
        let mut saved: Vec<(u32, i32, usize, i32, usize)> = Vec::new();

        let mut i = 0;
        while i < descriptor.len() {
            let head = descriptor[i];
            if head == 0xfe {
                let Some(&len) = descriptor.get(i + 1) else {
                    break;
                };
                i = i.saturating_add(3 + usize::from(len));
                continue;
            }

            let raw_n = usize::from(head & 3);
            let n = if raw_n == 3 { 4 } else { raw_n };
            let mut v: u32 = 0;
            for k in 0..n {
                if let Some(&b) = descriptor.get(i + 1 + k) {
                    v |= u32::from(b) << (8 * k);
                }
            }
            let signed: i32 = match n {
                1 => i32::from((v as u8) as i8),
                2 => i32::from((v as u16) as i16),
                _ => v as i32,
            };
            i = i.saturating_add(1 + n);

            match head & 0xfc {
                0x04 => page = v,
                0x14 => min = signed,
                0x74 => size = v as usize,
                0x84 => {
                    id = v as i32;
                    has_ids = true;
                }
                0x94 => count = v as usize,
                0xa4 => saved.push((page, min, size, id, count)),
                0xb4 => {
                    if let Some((p, m, s, saved_id, c)) = saved.pop() {
                        page = p;
                        min = m;
                        size = s;
                        id = saved_id;
                        count = c;
                    }
                }
                0x08 => {
                    let usage = if n == 4 { v } else { (page << 16) | v };
                    ranges.push(UsageRange {
                        first: usage,
                        last: usage,
                    });
                }
                0x18 => {
                    first = if n == 4 { v } else { (page << 16) | v };
                }
                0x28 => {
                    last = if n == 4 { v } else { (page << 16) | v };
                    ranges.push(UsageRange { first, last });
                }
                0x80 => {
                    let at = bits.get(&id).copied().unwrap_or(0);
                    if (v & 1) == 0 {
                        let mut field = Field {
                            id,
                            bit: at,
                            size,
                            count,
                            min,
                            page,
                            array: (v & 2) == 0,
                            usages: Vec::new(),
                            first,
                            last,
                        };
                        if !field.array {
                            add_variable_usages(&mut field, &ranges);
                        }
                        fields.push(field);
                    }
                    bits.insert(id, at.saturating_add(size.saturating_mul(count)));
                    ranges.clear();
                    first = 0;
                    last = 0;
                }
                0x90 | 0xa0 | 0xb0 | 0xc0 => {
                    ranges.clear();
                    first = 0;
                    last = 0;
                }
                _ => {}
            }
        }

        Self { fields, has_ids }
    }

    pub fn decode(
        &self,
        report: &[u8],
        pressed: &mut HashSet<u32>,
        axes: &mut HashMap<u32, i32>,
    ) -> bool {
        if report.is_empty() {
            return false;
        }
        let id = if self.has_ids {
            i32::from(report[0])
        } else {
            0
        };
        let skip: usize = if self.has_ids { 8 } else { 0 };
        let mine: Vec<&Field> = self.fields.iter().filter(|f| f.id == id).collect();
        if mine.is_empty() {
            return false;
        }

        for f in &mine {
            let count = f.count.min(MAX_FIELD_ITEMS);
            pressed.retain(|&u| {
                if f.array {
                    (u >> 16) != f.page
                } else {
                    (0..count).all(|i| f.usage(i) != u)
                }
            });
        }

        for f in mine {
            let count = f.count.min(MAX_FIELD_ITEMS);
            for i in 0..count {
                let Some(bit) = skip
                    .checked_add(f.bit)
                    .and_then(|b| b.checked_add(i.saturating_mul(f.size)))
                else {
                    break;
                };
                let v = read_bits(report, bit, f.size, f.min < 0);
                if f.array {
                    if v > 0 && v >= f.min {
                        let delta = i64::from(v) - i64::from(f.min);
                        if let Ok(offset) = u32::try_from(delta) {
                            if let Some(usage) = f.first.checked_add(offset) {
                                if usage <= f.last {
                                    pressed.insert(usage);
                                }
                            }
                        }
                    }
                } else if f.size == 1 {
                    if v != 0 {
                        pressed.insert(f.usage(i));
                    }
                } else {
                    axes.insert(f.usage(i), v);
                }
            }
        }

        true
    }
}

// A single variable Input can combine ranges, e.g. E0..E7 then 00..67 on the Alloy FPS.
// Expand only the controls consumed by this Input, after its Report Count is known.
fn add_variable_usages(field: &mut Field, ranges: &[UsageRange]) {
    let limit = field.count.min(MAX_FIELD_ITEMS);
    for range in ranges {
        if range.first > range.last || (range.first >> 16) != (range.last >> 16) {
            continue;
        }
        for offset in 0..=(range.last - range.first) {
            if field.usages.len() >= limit {
                return;
            }
            field.usages.push(range.first + offset);
        }
    }
    // Some mice declare buttons 1..3 but send five. Windows counts on past the end of the range.
    if let Some(&last_pushed) = field.usages.last() {
        if last_pushed == field.last {
            while field.usages.len() < limit {
                let next = field.usages.last().copied().unwrap_or(0).wrapping_add(1);
                field.usages.push(next);
            }
        }
    }
}

fn read_bits(report: &[u8], bit: usize, size: usize, signed: bool) -> i32 {
    if size == 0 {
        return 0;
    }
    let mut v: i64 = 0;
    let bits = size.min(64);
    for i in 0..bits {
        let Some(b) = bit.checked_add(i) else {
            break;
        };
        if let Some(&byte) = report.get(b >> 3) {
            if ((byte >> (b & 7)) & 1) != 0 {
                v |= 1_i64 << i;
            }
        }
    }
    if signed && bits < 32 && ((v >> (bits - 1)) & 1) != 0 {
        v -= 1_i64 << bits;
    }
    v as i32
}

pub struct Lamps;

impl Lamps {
    const PAGE: u8 = 0x05;
    const LEDS: u8 = 0x08;
    const REPORT: u8 = 0x85;
    const OUTPUT: u8 = 0x91;

    pub fn find(descriptor: &[u8]) -> Option<u8> {
        let mut report: u8 = 0;
        let mut leds = false;
        let mut i = 0;
        while i < descriptor.len() {
            let head = descriptor[i];
            if head == 0xfe {
                let Some(&len) = descriptor.get(i + 1) else {
                    break;
                };
                i = i.saturating_add(3 + usize::from(len));
                continue;
            }
            let raw_n = usize::from(head & 3);
            let n = if raw_n == 3 { 4 } else { raw_n };
            if head == Self::REPORT {
                let Some(&val) = descriptor.get(i + 1) else {
                    break;
                };
                report = val;
            } else if head == Self::PAGE {
                let Some(&val) = descriptor.get(i + 1) else {
                    break;
                };
                leds = val == Self::LEDS;
            } else if head == Self::OUTPUT && leds {
                return Some(report);
            }
            i = i.saturating_add(1 + n);
        }
        None
    }

    pub fn encode_leds(report_id: u8, flags: u16) -> Vec<u8> {
        let hid = (((flags & 2) >> 1) | ((flags & 4) >> 1) | ((flags & 1) << 2)) as u8;
        if report_id == 0 {
            vec![hid]
        } else {
            vec![report_id, hid]
        }
    }
}
